// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Detecting overloads that accept the same call.
//!
//! `DuckDB` accepts a function set in which two overloads take identical
//! arguments — registration succeeds — and then fails *every* call to it with
//! "Could not choose a best candidate function"; with varargs the same happens
//! for the calls both overloads accept (see [`shapes_overlap`]). Nothing
//! points back at the registration. The set builders call [`reject_duplicate_overloads`] before
//! allocating any `DuckDB` handle so the mistake is reported where it was made.
//!
//! Shared by the scalar and aggregate set builders.

use std::fmt::Write as _;
use std::os::raw::c_char;

use libduckdb_sys::{
    duckdb_array_type_array_size, duckdb_array_type_child_type, duckdb_decimal_scale,
    duckdb_decimal_width, duckdb_enum_dictionary_size, duckdb_enum_dictionary_value, duckdb_free,
    duckdb_get_type_id, duckdb_list_type_child_type, duckdb_logical_type,
    duckdb_logical_type_get_alias, duckdb_map_type_key_type, duckdb_map_type_value_type,
    duckdb_scalar_function, duckdb_scalar_function_set_varargs, duckdb_struct_type_child_count,
    duckdb_struct_type_child_name, duckdb_struct_type_child_type, duckdb_union_type_member_count,
    duckdb_union_type_member_name, duckdb_union_type_member_type, idx_t,
    DUCKDB_TYPE_DUCKDB_TYPE_ARRAY, DUCKDB_TYPE_DUCKDB_TYPE_DECIMAL, DUCKDB_TYPE_DUCKDB_TYPE_ENUM,
    DUCKDB_TYPE_DUCKDB_TYPE_LIST, DUCKDB_TYPE_DUCKDB_TYPE_MAP, DUCKDB_TYPE_DUCKDB_TYPE_STRUCT,
    DUCKDB_TYPE_DUCKDB_TYPE_UNION,
};

use crate::error::ExtensionError;
use crate::types::logical_type::SlotCheck;
use crate::types::{LogicalType, TypeId};

/// One declared parameter, however it was declared.
///
/// `L` is always [`LogicalType`] outside this module's tests, which use a
/// stand-in so the interleaving can be checked without a live `DuckDB`.
pub enum ParamRef<'a, L = LogicalType> {
    /// Declared with `param(TypeId)`.
    Id(TypeId),
    /// Declared with `param_logical(LogicalType)`.
    Logical(&'a L),
    /// The overload's varargs type, which `DuckDB` counts as part of the
    /// signature (`ScalarFunction::Equal`). Always last.
    Varargs(&'a L),
    /// As [`Varargs`][Self::Varargs], declared with `varargs(TypeId)`.
    VarargsId(TypeId),
}

/// A varargs type as declared.
///
/// A `TypeId` is kept as one until registration, where it is checked with the
/// other slots and only then turned into a handle, so a composite id is an
/// error from `register` rather than a panic from the setter.
#[derive(Debug)]
pub enum Varargs {
    /// Declared with `varargs(TypeId)`.
    Id(TypeId),
    /// Declared with `varargs_logical(LogicalType)`.
    Logical(LogicalType),
}

impl Varargs {
    /// This varargs type as the last entry of a signature.
    pub const fn param_ref(&self) -> ParamRef<'_> {
        match self {
            Self::Id(id) => ParamRef::VarargsId(*id),
            Self::Logical(lt) => ParamRef::Varargs(lt),
        }
    }

    /// Runs `check` on a `TypeId` varargs type; `slot` names it.
    pub fn check(&self, check: SlotCheck, slot: &str) -> Result<(), ExtensionError> {
        match self {
            Self::Id(id) => check(*id, slot),
            Self::Logical(_) => Ok(()),
        }
    }

    /// Sets this varargs type on `func` (`duckdb_scalar_function_set_varargs`,
    /// which copies the type).
    ///
    /// # Safety
    ///
    /// `func` must be a live scalar function handle, and a `TypeId` varargs
    /// type must have passed [`check`][Self::check], so building it cannot hit
    /// the composite-type panic in [`LogicalType::new`].
    pub unsafe fn set_on(&self, func: duckdb_scalar_function) {
        let built;
        let ty = match self {
            Self::Id(id) => {
                built = LogicalType::new(*id);
                &built
            }
            Self::Logical(lt) => lt,
        };
        // SAFETY: `func` is live per this function's contract, and `ty` is a
        // live handle for the duration of the call.
        unsafe { duckdb_scalar_function_set_varargs(func, ty.as_raw()) };
    }
}

/// The parameters in the order the set builders hand them to `DuckDB`.
///
/// This mirrors the interleaving loop in both `register` implementations
/// exactly — including what it does with an out-of-order logical position — so
/// the signature compared here is the one `DuckDB` actually receives.
pub fn merged_params<'a, L>(
    params: &'a [TypeId],
    logical: &'a [(usize, L)],
) -> Vec<ParamRef<'a, L>> {
    let mut out = Vec::with_capacity(params.len() + logical.len());
    let mut simple_idx = 0;
    let mut logical_idx = 0;
    for pos in 0..params.len() + logical.len() {
        if logical_idx < logical.len() && logical[logical_idx].0 == pos {
            out.push(ParamRef::Logical(&logical[logical_idx].1));
            logical_idx += 1;
        } else if simple_idx < params.len() {
            out.push(ParamRef::Id(params[simple_idx]));
            simple_idx += 1;
        }
    }
    out
}

/// One overload's argument shape: its fixed parameter types and its varargs
/// type, if any, each rendered to a string that is equal exactly when the
/// types are.
#[derive(Debug, Clone, Copy)]
pub struct Shape<'a> {
    /// The fixed parameter types, in order.
    pub fixed: &'a [String],
    /// The varargs type, if the overload takes varargs.
    pub varargs: Option<&'a str>,
}

impl Shape<'_> {
    /// The type this overload expects at argument `index`, for a call with
    /// more than `index` arguments that it accepts.
    fn at(&self, index: usize) -> Option<&str> {
        self.fixed.get(index).map(String::as_str).or(self.varargs)
    }
}

/// Whether some call matches `a` and `b` with identical argument types, so
/// `DuckDB` can prefer neither.
///
/// A fixed overload accepts exactly `fixed.len()` arguments; a varargs one
/// accepts `fixed.len()` or more, the extra ones of its varargs type (none
/// included: `f(ANY...)` matches `f()`). Two overloads collide when an
/// argument count both accept sees the same type at every position. Types are
/// compared as rendered, so `f(BIGINT)` and `f(ANY...)` do not collide —
/// `DuckDB` resolves that call to the exact match, which is cheaper — while
/// `f(BIGINT)` and `f(BIGINT, BIGINT...)` do, at one argument.
#[must_use]
pub fn shapes_overlap(a: Shape<'_>, b: Shape<'_>) -> bool {
    let (la, lb) = (a.fixed.len(), b.fixed.len());
    let arity = match (a.varargs.is_some(), b.varargs.is_some()) {
        (false, false) if la == lb => la,
        (false, true) if la >= lb => la,
        (true, false) if lb >= la => lb,
        (true, true) => la.max(lb),
        _ => return false,
    };
    (0..arity).all(|i| a.at(i) == b.at(i))
}

/// Why two overloads whose types differ as written still collide, appended
/// to the error when they do not collide structurally.
pub const OVERLOAD_RULE: &str = "DuckDB's overload resolution tells these types apart by \
     type alone: it ignores a DECIMAL's width and scale, a MAP's key and value types and an \
     ENUM's members, also inside a LIST, ARRAY, STRUCT or UNION, and matches STRUCT fields and \
     UNION members by name in any order and case";

/// Fails if two overloads accept the same argument list.
///
/// `signatures[i]` is overload `i`'s merged parameter list. Types are compared
/// the way `DuckDB`'s overload resolution compares them
/// (`CastRules::ImplicitCast`, read at v1.4.4, v1.5.6 and v2.0.0): a call
/// whose argument types are one overload's parameter types matches every
/// overload whose types cast to them at no cost, and `DuckDB` cannot prefer
/// one of several at the same cost. That cost is zero, besides for identical
/// types, between any two `DECIMAL`s, any two `MAP`s and any two `ENUM`s
/// (only the type id is compared), and so between two `LIST`s, or two
/// same-size `ARRAY`s, whose children are such a pair, and between `STRUCT`s
/// (or `UNION`s) with the same field names, matched in any order and case,
/// and such field types. Types are therefore compared as [`Render::Overload`]
/// renders them, while two different aliases, `STRUCT` field names, `ARRAY`
/// sizes, or element types (`LIST(INTEGER)` and `LIST(VARCHAR)`) keep two
/// overloads apart. Varargs are expanded as
/// [`shapes_overlap`] describes, so `{f(BIGINT), f(BIGINT, BIGINT...)}` is
/// rejected too, because `f(1)` matches both.
///
/// Not detected (no two types compare equal, though `DuckDB` resolves some
/// calls at zero cost to both): a `LIST(T)` beside an `ARRAY(T, n)` (a call
/// with a `T[]` argument fails as ambiguous, one with `T[n]` resolves), and a
/// `UNION` whose members are a subset of another's (a call with the smaller
/// union fails); both checked on `DuckDB` 2.0.0 and 1.4.4.
///
/// # Safety
///
/// Every [`ParamRef::Logical`] and [`ParamRef::Varargs`] must hold a live
/// logical type, and the C API
/// must be initialised if any is present. A signature made only of
/// [`ParamRef::Id`]s makes no `DuckDB` call.
pub unsafe fn reject_duplicate_overloads(
    name: &str,
    signatures: &[Vec<ParamRef<'_>>],
) -> Result<(), ExtensionError> {
    let keys: Vec<(Vec<String>, Option<String>)> = signatures
        .iter()
        // SAFETY: forwarded from this function's own contract.
        .map(|params| unsafe { signature_parts(params, Render::Overload) })
        .collect();
    let key_shapes = as_shapes(&keys);
    match first_overlap(&key_shapes) {
        None => Ok(()),
        Some((first, second)) => {
            // Render exact parameter types only for the two colliding overloads
            // on the error path, halving FFI/allocation work on valid sets (`PERF-08`).
            // SAFETY: forwarded from this function's own contract.
            let exact_first = unsafe { signature_parts(&signatures[first], Render::Exact) };
            // SAFETY: as above.
            let exact_second = unsafe { signature_parts(&signatures[second], Render::Exact) };
            let shape_first = Shape {
                fixed: &exact_first.0,
                varargs: exact_first.1.as_deref(),
            };
            let shape_second = Shape {
                fixed: &exact_second.0,
                varargs: exact_second.1.as_deref(),
            };
            let why = if shapes_overlap(shape_first, shape_second) {
                String::new()
            } else {
                format!(" ({OVERLOAD_RULE})")
            };
            Err(ExtensionError::new(format!(
                "function set '{name}': overload {first} ({a}) and overload {second} ({b}) \
                 accept the same arguments{why}; DuckDB would accept the set but fail every \
                 such call with \"Could not choose a best candidate function\"",
                a = display_shape(shape_first),
                b = display_shape(shape_second),
            )))
        }
    }
}

/// Rendered signatures as [`Shape`]s, borrowing them.
fn as_shapes(parts: &[(Vec<String>, Option<String>)]) -> Vec<Shape<'_>> {
    parts
        .iter()
        .map(|(fixed, varargs)| Shape {
            fixed,
            varargs: varargs.as_deref(),
        })
        .collect()
}

/// The indices of the first pair of overlapping shapes, lowest `(second, first)`
/// first. Uses an `O(1)` hash map for fixed-arity overloads so non-varargs sets
/// scale linearly (`PERF-08`), falling back to pairwise comparison only against
/// varargs overloads.
fn first_overlap(shapes: &[Shape<'_>]) -> Option<(usize, usize)> {
    let mut fixed_seen: std::collections::HashMap<&[String], usize> =
        std::collections::HashMap::with_capacity(shapes.len());
    let mut varargs_seen: Vec<usize> = Vec::new();
    for (j, &shape) in shapes.iter().enumerate() {
        if shape.varargs.is_none() {
            let mut earliest = fixed_seen.get(shape.fixed).copied();
            for &i in &varargs_seen {
                if earliest.is_some_and(|e| i >= e) {
                    break;
                }
                if shapes_overlap(shapes[i], shape) {
                    earliest = Some(i);
                    break;
                }
            }
            if let Some(i) = earliest {
                return Some((i, j));
            }
            fixed_seen.insert(shape.fixed, j);
        } else {
            if let Some(i) = shapes[..j]
                .iter()
                .position(|&earlier| shapes_overlap(earlier, shape))
            {
                return Some((i, j));
            }
            varargs_seen.push(j);
        }
    }
    None
}

/// Renders a shape for an error message: `BIGINT, VARCHAR...`, or `()` for
/// none.
fn display_shape(shape: Shape<'_>) -> String {
    let mut out = shape.fixed.join(", ");
    if let Some(varargs) = shape.varargs {
        if !out.is_empty() {
            out.push_str(", ");
        }
        out.push_str(varargs);
        out.push_str("...");
    }
    if out.is_empty() {
        out.push_str("()");
    }
    out
}

/// How [`describe`] renders a type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Render {
    /// Every parameter, as written: `DECIMAL(18,3)`, `STRUCT` fields in order.
    /// Equal exactly when the types are; used in messages.
    Exact,
    /// As `DuckDB`'s overload resolution tells types apart: `DECIMAL`, `MAP`
    /// and `ENUM` by type id alone, named `STRUCT` fields and `UNION` members
    /// lower-cased and sorted by name. Two types render equal exactly when
    /// each casts to the other at no cost (outside the pairs
    /// [`reject_duplicate_overloads`] lists as not detected).
    Overload,
}

/// Renders each parameter, and the varargs type, as `how` says.
///
/// # Safety
///
/// As [`reject_duplicate_overloads`].
unsafe fn signature_parts(params: &[ParamRef<'_>], how: Render) -> (Vec<String>, Option<String>) {
    let mut fixed = Vec::with_capacity(params.len());
    let mut varargs = None;
    for param in params {
        let mut out = String::new();
        match param {
            ParamRef::Id(id) => fixed.push(id.sql_name().to_owned()),
            ParamRef::Logical(lt) => {
                // SAFETY: the handle is live per this function's contract.
                unsafe { describe(lt.as_raw(), &mut out, how) };
                fixed.push(out);
            }
            ParamRef::Varargs(lt) => {
                // SAFETY: as above.
                unsafe { describe(lt.as_raw(), &mut out, how) };
                varargs = Some(out);
            }
            ParamRef::VarargsId(id) => varargs = Some(id.sql_name().to_owned()),
        }
    }
    (fixed, varargs)
}

/// A child logical type handle, destroyed on drop.
///
/// A non-null handle is also held as a [`LogicalType`], whose own `Drop`
/// destroys it; a null one (an accessor that could not describe the child) is
/// never passed to `duckdb_destroy_logical_type`.
struct Owned {
    /// The handle, or null.
    raw: duckdb_logical_type,
    /// Destroys `raw` on drop; `None` exactly when `raw` is null.
    _guard: Option<LogicalType>,
}

impl Owned {
    /// Takes ownership of `raw`.
    ///
    /// # Safety
    ///
    /// `raw` must be null, or a handle returned by a `*_child_type` style
    /// accessor, which transfers ownership to the caller.
    unsafe fn new(raw: duckdb_logical_type) -> Self {
        Self {
            raw,
            // SAFETY: non-null, and ours to destroy, per this function's contract.
            _guard: (!raw.is_null()).then(|| unsafe { LogicalType::from_raw(raw) }),
        }
    }
}

/// Copies and frees a `DuckDB`-allocated C string. Null becomes `"?"`.
///
/// # Safety
///
/// `ptr` must be null or a string `DuckDB` allocated for the caller to free.
unsafe fn take_c_string(ptr: *mut c_char) -> String {
    if ptr.is_null() {
        return String::from("?");
    }
    // SAFETY: `ptr` is a live NUL-terminated string per this function's contract.
    let s = unsafe { std::ffi::CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned();
    // SAFETY: `ptr` was allocated by DuckDB for us to free, and is freed once.
    unsafe { duckdb_free(ptr.cast()) };
    s
}

/// Appends a rendering of `ty` to `out`, as `how` says.
///
/// # Safety
///
/// `ty` must be a live logical type handle.
unsafe fn describe(ty: duckdb_logical_type, out: &mut String, how: Render) {
    // SAFETY: forwarded from this function's own contract.
    unsafe { describe_at(ty, out, 0, how) }
}

/// [`describe`] at nesting level `depth`; deeper than
/// [`MAX_TYPE_NESTING`](crate::table::type_check::MAX_TYPE_NESTING) it writes
/// `...` rather than recurse until the stack overflows (so two types that
/// agree down to that depth compare equal).
///
/// # Safety
///
/// `ty` must be a live logical type handle.
unsafe fn describe_at(ty: duckdb_logical_type, out: &mut String, depth: usize, how: Render) {
    if depth > crate::table::type_check::MAX_TYPE_NESTING {
        out.push_str("...");
        return;
    }
    // SAFETY: (whole body) `ty` is a live handle per this function's `# Safety`
    // clause; `duckdb_logical_type_get_alias` and `duckdb_get_type_id` need
    // only that. Every other accessor is called in the arm for the type id it
    // checks (logical_types-c.cpp), so none returns null here: each child
    // handle is a fresh `new LogicalType` owned by an `Owned` guard, and is
    // live when it is passed on to the recursive `describe`. The loop indices
    // stay below the count DuckDB reported (`child_count`, `member_count`,
    // `dictionary_size`), which the index accessors only `D_ASSERT`. Every
    // returned string is a `strdup` copy that `take_c_string` frees once.
    unsafe {
        let alias = duckdb_logical_type_get_alias(ty);
        if !alias.is_null() {
            let _ = write!(out, "{}:", take_c_string(alias));
        }
        let raw = duckdb_get_type_id(ty);
        let coarse = how == Render::Overload;
        match raw {
            // `DuckDB` resolves overloads of these by type id alone
            // (`ImplicitCast`'s `from.id() == to.id()` case).
            DUCKDB_TYPE_DUCKDB_TYPE_DECIMAL if coarse => out.push_str("DECIMAL"),
            DUCKDB_TYPE_DUCKDB_TYPE_MAP if coarse => out.push_str("MAP"),
            DUCKDB_TYPE_DUCKDB_TYPE_ENUM if coarse => out.push_str("ENUM"),
            DUCKDB_TYPE_DUCKDB_TYPE_DECIMAL => {
                let _ = write!(
                    out,
                    "DECIMAL({},{})",
                    duckdb_decimal_width(ty),
                    duckdb_decimal_scale(ty)
                );
            }
            DUCKDB_TYPE_DUCKDB_TYPE_LIST => {
                let child = Owned::new(duckdb_list_type_child_type(ty));
                out.push_str("LIST(");
                describe_at(child.raw, out, depth + 1, how);
                out.push(')');
            }
            DUCKDB_TYPE_DUCKDB_TYPE_ARRAY => {
                let child = Owned::new(duckdb_array_type_child_type(ty));
                out.push_str("ARRAY(");
                describe_at(child.raw, out, depth + 1, how);
                let _ = write!(out, ", {})", duckdb_array_type_array_size(ty));
            }
            DUCKDB_TYPE_DUCKDB_TYPE_MAP => {
                let key = Owned::new(duckdb_map_type_key_type(ty));
                let value = Owned::new(duckdb_map_type_value_type(ty));
                out.push_str("MAP(");
                describe_at(key.raw, out, depth + 1, how);
                out.push_str(", ");
                describe_at(value.raw, out, depth + 1, how);
                out.push(')');
            }
            DUCKDB_TYPE_DUCKDB_TYPE_STRUCT => {
                let members = (0..duckdb_struct_type_child_count(ty))
                    .map(|i| {
                        describe_member(
                            duckdb_struct_type_child_name(ty, i),
                            duckdb_struct_type_child_type(ty, i),
                            depth + 1,
                            how,
                        )
                    })
                    .collect();
                push_members(out, "STRUCT(", members, how);
            }
            DUCKDB_TYPE_DUCKDB_TYPE_UNION => {
                let members = (0..duckdb_union_type_member_count(ty))
                    .map(|i| {
                        describe_member(
                            duckdb_union_type_member_name(ty, i),
                            duckdb_union_type_member_type(ty, i),
                            depth + 1,
                            how,
                        )
                    })
                    .collect();
                push_members(out, "UNION(", members, how);
            }
            DUCKDB_TYPE_DUCKDB_TYPE_ENUM => {
                out.push_str("ENUM(");
                for i in 0..idx_t::from(duckdb_enum_dictionary_size(ty)) {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    let _ = write!(
                        out,
                        "{:?}",
                        take_c_string(duckdb_enum_dictionary_value(ty, i))
                    );
                }
                out.push(')');
            }
            other => match TypeId::try_from_duckdb_type(other) {
                Some(id) => out.push_str(id.sql_name()),
                None => {
                    let _ = write!(out, "TYPE#{other}");
                }
            },
        }
    }
}

/// One `STRUCT` field or `UNION` member as `(name, "name" type)`, taking
/// ownership of both handles. [`Render::Overload`] lower-cases the name, as
/// `DuckDB` matches fields (and, before 2.0.0, union members)
/// case-insensitively.
///
/// # Safety
///
/// `name` must be null or a `DuckDB`-allocated string, and `ty` a logical type
/// handle the caller owns.
unsafe fn describe_member(
    name: *mut c_char,
    ty: duckdb_logical_type,
    depth: usize,
    how: Render,
) -> (String, String) {
    // SAFETY: forwarded from this function's own contract.
    let ty = unsafe { Owned::new(ty) };
    // SAFETY: forwarded from this function's own contract.
    let mut name = unsafe { take_c_string(name) };
    if how == Render::Overload {
        name = name.to_lowercase();
    }
    let mut out = format!("{name:?} ");
    // SAFETY: `ty` is a live handle owned by the guard above.
    unsafe { describe_at(ty.raw, &mut out, depth, how) };
    (name, out)
}

/// Appends `open`, the rendered members and `)`. [`Render::Overload`] sorts
/// them by name, as `DuckDB` matches two named structs' fields by name in
/// any order; a struct with an unnamed field is matched by position, so its
/// fields keep their order.
fn push_members(out: &mut String, open: &str, mut members: Vec<(String, String)>, how: Render) {
    if how == Render::Overload && members.iter().all(|(name, _)| !name.is_empty()) {
        members.sort();
    }
    out.push_str(open);
    for (i, (_, member)) in members.iter().enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(member);
    }
    out.push(')');
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Owned parts for a [`Shape`]: fixed types and an optional varargs type.
    fn parts(fixed: &[&str], varargs: Option<&str>) -> (Vec<String>, Option<String>) {
        (
            fixed.iter().map(|t| (*t).to_owned()).collect(),
            varargs.map(str::to_owned),
        )
    }

    fn shape(p: &(Vec<String>, Option<String>)) -> Shape<'_> {
        Shape {
            fixed: &p.0,
            varargs: p.1.as_deref(),
        }
    }

    fn overlap(a: &(Vec<String>, Option<String>), b: &(Vec<String>, Option<String>)) -> bool {
        let forward = shapes_overlap(shape(a), shape(b));
        assert_eq!(forward, shapes_overlap(shape(b), shape(a)), "symmetric");
        forward
    }

    #[test]
    fn fixed_signatures_overlap_only_when_identical() {
        let bigint = parts(&["BIGINT"], None);
        assert!(overlap(&bigint, &bigint));
        assert!(!overlap(&bigint, &parts(&["INTEGER"], None)));
        assert!(!overlap(&bigint, &parts(&["BIGINT", "BIGINT"], None)));
        assert!(!overlap(&bigint, &parts(&[], None)));
        assert!(overlap(&parts(&[], None), &parts(&[], None)));
    }

    /// The three shapes the fourth audit's F6 registered against `DuckDB`
    /// 1.5.5, each of which failed calls with "Could not choose a best
    /// candidate function".
    #[test]
    fn varargs_overlap_the_way_duckdb_found_them_ambiguous() {
        assert!(overlap(
            &parts(&["BIGINT"], None),
            &parts(&["BIGINT"], Some("BIGINT"))
        ));
        assert!(overlap(&parts(&[], None), &parts(&[], Some("ANY"))));
        assert!(overlap(
            &parts(&[], Some("BIGINT")),
            &parts(&["BIGINT"], Some("BIGINT"))
        ));
    }

    #[test]
    fn varargs_overlap_only_where_an_argument_count_sees_equal_types() {
        // An exact match is cheaper than ANY, so DuckDB resolves it.
        assert!(!overlap(
            &parts(&["BIGINT"], None),
            &parts(&[], Some("ANY"))
        ));
        // f(VARCHAR, BIGINT...) takes at least one argument.
        assert!(!overlap(
            &parts(&[], None),
            &parts(&["VARCHAR"], Some("BIGINT"))
        ));
        // Different varargs types still meet where neither has extra
        // arguments: both accept `f('x')`.
        assert!(overlap(
            &parts(&["VARCHAR"], Some("BIGINT")),
            &parts(&["VARCHAR"], Some("DOUBLE"))
        ));
        // Same varargs, different fixed prefix.
        assert!(!overlap(
            &parts(&["VARCHAR"], Some("BIGINT")),
            &parts(&["DOUBLE"], Some("BIGINT"))
        ));
        // A fixed type that differs from the other's varargs type.
        assert!(!overlap(
            &parts(&["BIGINT", "DOUBLE"], None),
            &parts(&["BIGINT"], Some("BIGINT"))
        ));
    }

    #[test]
    fn two_varargs_meet_at_the_longer_fixed_prefix() {
        assert!(overlap(
            &parts(&["VARCHAR"], Some("BIGINT")),
            &parts(&["VARCHAR", "BIGINT", "BIGINT"], Some("BIGINT"))
        ));
        assert!(!overlap(
            &parts(&["VARCHAR"], Some("BIGINT")),
            &parts(&["VARCHAR", "DOUBLE"], Some("BIGINT"))
        ));
    }

    #[test]
    fn the_first_overlapping_pair_is_reported_lowest_first() {
        let all = [
            parts(&["DOUBLE"], None),
            parts(&["BIGINT"], None),
            parts(&["VARCHAR"], None),
            parts(&["BIGINT"], None),
            parts(&["DOUBLE"], None),
        ];
        let shapes: Vec<Shape<'_>> = all
            .iter()
            .map(|p| Shape {
                fixed: &p.0,
                varargs: p.1.as_deref(),
            })
            .collect();
        // Overload 3 is the first to overlap an earlier one (1).
        assert_eq!(first_overlap(&shapes), Some((1, 3)));
        assert_eq!(first_overlap(&shapes[..3]), None);
    }

    #[test]
    fn shapes_display_as_signatures() {
        let p = parts(&["BIGINT", "VARCHAR"], Some("DOUBLE"));
        let shape = Shape {
            fixed: &p.0,
            varargs: p.1.as_deref(),
        };
        assert_eq!(display_shape(shape), "BIGINT, VARCHAR, DOUBLE...");
        let empty = parts(&[], None);
        assert_eq!(
            display_shape(Shape {
                fixed: &empty.0,
                varargs: None
            }),
            "()"
        );
        let only_varargs = parts(&[], Some("ANY"));
        assert_eq!(
            display_shape(Shape {
                fixed: &only_varargs.0,
                varargs: only_varargs.1.as_deref()
            }),
            "ANY..."
        );
    }

    #[test]
    fn the_error_names_both_overloads_and_the_signature() {
        let sigs = vec![
            vec![ParamRef::Id(TypeId::BigInt), ParamRef::Id(TypeId::Varchar)],
            vec![ParamRef::Id(TypeId::Double)],
            vec![ParamRef::Id(TypeId::BigInt), ParamRef::Id(TypeId::Varchar)],
        ];
        // SAFETY: only `ParamRef::Id`, so no DuckDB call is made.
        let err = unsafe { reject_duplicate_overloads("my_fn", &sigs) }.expect_err("duplicate");
        let msg = err.as_str();
        assert!(msg.contains("my_fn"), "{msg}");
        assert!(
            msg.contains("overload 0 (BIGINT, VARCHAR) and overload 2 (BIGINT, VARCHAR)"),
            "{msg}"
        );
    }

    /// `merged_params` with `&str` stand-ins for the logical types, rendered
    /// as `Id(..)` / `Logical(..)` so a whole ordering compares at once.
    fn merged(params: &[TypeId], logical: &[(usize, &'static str)]) -> Vec<String> {
        merged_params(params, logical)
            .iter()
            .map(|p| match p {
                ParamRef::Id(id) => format!("Id({})", id.sql_name()),
                ParamRef::Logical(name) => format!("Logical({name})"),
                ParamRef::Varargs(name) => format!("Varargs({name})"),
                ParamRef::VarargsId(id) => format!("VarargsId({})", id.sql_name()),
            })
            .collect()
    }

    /// A varargs type declared by `TypeId` renders without `DuckDB` and takes
    /// part in the comparison: `f(BIGINT...)` accepts one `BIGINT`, so beside
    /// `f(BIGINT)` the call `f(1)` is ambiguous, while `f(DOUBLE...)` is not.
    #[test]
    fn varargs_by_type_id_is_part_of_the_signature() {
        let sigs = vec![
            vec![ParamRef::Id(TypeId::BigInt)],
            vec![ParamRef::VarargsId(TypeId::BigInt)],
        ];
        // SAFETY: no logical handles, so no DuckDB call is made.
        let err = unsafe { reject_duplicate_overloads("f", &sigs) }
            .expect_err("f(BIGINT) vs f(BIGINT...)");
        assert!(
            err.as_str().contains("(BIGINT) and overload 1 (BIGINT...)"),
            "{err}"
        );
        let sigs = vec![
            vec![ParamRef::Id(TypeId::BigInt)],
            vec![ParamRef::VarargsId(TypeId::Double)],
        ];
        // SAFETY: as above.
        unsafe { reject_duplicate_overloads("f", &sigs) }.expect("f(BIGINT) vs f(DOUBLE...)");

        let sigs = vec![
            vec![
                ParamRef::Id(TypeId::Varchar),
                ParamRef::VarargsId(TypeId::BigInt),
            ],
            vec![
                ParamRef::Id(TypeId::Varchar),
                ParamRef::VarargsId(TypeId::BigInt),
            ],
        ];
        // SAFETY: as above.
        let err = unsafe { reject_duplicate_overloads("f", &sigs) }.expect_err("duplicate");
        assert!(err.as_str().contains("(VARCHAR, BIGINT...)"), "{err}");
    }

    #[test]
    fn merged_params_places_logical_params_at_their_positions() {
        assert_eq!(
            merged(
                &[TypeId::BigInt, TypeId::Varchar, TypeId::Double],
                &[(0, "a"), (2, "b")]
            ),
            vec![
                "Logical(a)",
                "Id(BIGINT)",
                "Logical(b)",
                "Id(VARCHAR)",
                "Id(DOUBLE)",
            ]
        );
        // A trailing logical parameter, after every simple one.
        assert_eq!(
            merged(&[TypeId::BigInt, TypeId::Varchar], &[(2, "z")]),
            vec!["Id(BIGINT)", "Id(VARCHAR)", "Logical(z)"]
        );
        // Only logical parameters.
        assert_eq!(
            merged(&[], &[(0, "a"), (1, "b")]),
            vec!["Logical(a)", "Logical(b)"]
        );
        assert_eq!(merged(&[], &[]), Vec::<String>::new());
    }

    #[test]
    fn merged_params_mirrors_register_for_out_of_order_positions() {
        // `register` walks positions 0..total and only takes a logical type
        // when the next one's position is the current one. A position past the
        // end is never reached, so that logical type is left out and the slot
        // it would have filled stays empty.
        assert_eq!(
            merged(&[TypeId::BigInt], &[(5, "late")]),
            vec!["Id(BIGINT)"]
        );
        // Positions listed out of order: (2) blocks the queue, so (0) is never
        // reached either, and the simple parameters fill the first slots.
        assert_eq!(
            merged(&[TypeId::BigInt], &[(2, "two"), (0, "zero")]),
            vec!["Id(BIGINT)", "Logical(two)"]
        );
    }

    /// Named members are sorted for the overload key (`DuckDB` matches named
    /// struct fields by name), kept in order for the exact rendering, and
    /// kept in order for the key too when a name is empty (matched by
    /// position).
    #[test]
    fn members_sort_by_name_only_for_the_overload_key_of_a_named_type() {
        let members = || {
            vec![
                ("b".to_owned(), "\"b\" INTEGER".to_owned()),
                ("a".to_owned(), "\"a\" VARCHAR".to_owned()),
            ]
        };
        let render = |members, how| {
            let mut out = String::new();
            push_members(&mut out, "STRUCT(", members, how);
            out
        };
        assert_eq!(
            render(members(), Render::Overload),
            "STRUCT(\"a\" VARCHAR, \"b\" INTEGER)"
        );
        assert_eq!(
            render(members(), Render::Exact),
            "STRUCT(\"b\" INTEGER, \"a\" VARCHAR)"
        );
        let unnamed = vec![
            (String::new(), "\"\" INTEGER".to_owned()),
            (String::new(), "\"\" BIGINT".to_owned()),
        ];
        assert_eq!(
            render(unnamed, Render::Overload),
            "STRUCT(\"\" INTEGER, \"\" BIGINT)"
        );
        assert_eq!(render(Vec::new(), Render::Overload), "STRUCT()");
    }

    #[test]
    fn a_null_child_handle_is_held_but_never_destroyed() {
        // SAFETY: null is allowed; dropping it must not reach
        // `duckdb_destroy_logical_type`, which would panic without a live
        // DuckDB here.
        let child = unsafe { Owned::new(std::ptr::null_mut()) };
        assert!(child.raw.is_null());
        drop(child);
    }

    #[test]
    fn merged_params_keeps_simple_params_in_order() {
        let merged = merged_params::<LogicalType>(&[TypeId::BigInt, TypeId::Varchar], &[]);
        let ids: Vec<_> = merged
            .iter()
            .map(|p| match p {
                ParamRef::Id(id) => Some(*id),
                ParamRef::Logical(_) | ParamRef::Varargs(_) | ParamRef::VarargsId(_) => None,
            })
            .collect();
        assert_eq!(ids, vec![Some(TypeId::BigInt), Some(TypeId::Varchar)]);
    }

    /// A composite varargs id is refused by `check`, naming the slot and the
    /// type, so `register` reports it instead of `set_on` hitting the
    /// composite-type panic in `LogicalType::new`. The refusal happens before
    /// any `DuckDB` call, so no live runtime is needed.
    #[test]
    fn a_composite_varargs_id_is_refused_naming_the_slot() {
        for id in [TypeId::List, TypeId::Struct, TypeId::Decimal] {
            let err = Varargs::Id(id)
                .check(LogicalType::check_slot, "scalar function varargs")
                .expect_err("a composite id cannot be built from the id alone");
            let msg = err.as_str();
            assert!(msg.starts_with("scalar function varargs: "), "{msg}");
            assert!(msg.contains(id.sql_name()), "{msg}");
            // Points at the `*_logical` setter that does accept the type.
            assert!(msg.contains("_logical"), "{msg}");
        }
    }
}
