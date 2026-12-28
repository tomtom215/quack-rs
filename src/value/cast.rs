// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Casting a value to any logical type, and reading `ARRAY` and `UNION`
//! values, whose contents the C API has no direct reader for.
//!
//! `duckdb_get_list_size` / `duckdb_get_list_child` read a `LIST` only and
//! `duckdb_get_struct_child` a `STRUCT` only (`duckdb_value-c.cpp`, 1.4.4,
//! 1.5.6 and 2.0.0 alike): an `ARRAY` reads as empty and a `UNION` as having
//! no fields. A cast gets around both, and the cast here cannot throw through
//! the C API: it is the one-element-`LIST` construction the scalar getters'
//! `Value::cast_copy` uses, whose `duckdb_create_list_value` runs
//! `Value::LIST` (and so `DefaultCastAs`) inside `try { } catch (...)` on all
//! three releases.

use libduckdb_sys::{
    duckdb_array_type_child_type, duckdb_create_list_value, duckdb_get_list_child,
    duckdb_get_value_type,
};

use super::temporal_checks::cast_guard;
use super::Value;
use crate::types::{LogicalType, TypeId};

impl Value {
    /// The value cast to `ty`, as a new owned handle, or `None` when `DuckDB`
    /// refuses the cast. No checks of its own: every caller decides first
    /// whether the payload is safe to cast.
    ///
    /// `Value::LIST(child_type, values)` casts each value with
    /// `DefaultCastAs(child_type)`, which throws on a failed cast, and
    /// `duckdb_create_list_value` catches the throw and returns null. The
    /// child is then copied back out (`duckdb_get_list_child`).
    // Every path past the null-handle check calls DuckDB, so a `--lib` mutation run
    // with no engine cannot reach it; covered end to end in tests/ffi_roundtrip.
    #[cfg_attr(test, mutants::skip)]
    pub(super) fn cast_into(&self, ty: &LogicalType) -> Option<Self> {
        if self.raw.is_null() {
            return None;
        }
        let mut child = self.raw;
        // SAFETY: `ty` is a live type owned by the caller; `child` points to
        // exactly one live handle, matching `value_count == 1`. DuckDB copies
        // and casts it, and catches every exception the cast throws.
        let list = unsafe { duckdb_create_list_value(ty.as_raw(), &raw mut child, 1) };
        // SAFETY: `list` is null (never dereferenced by `Value`) or an owned
        // handle returned by DuckDB.
        let list = unsafe { Self::from_raw(list) };
        if list.is_null() {
            return None;
        }
        // SAFETY: `list` is a live, non-NULL `LIST` with one child.
        let copy = unsafe { duckdb_get_list_child(list.raw, 0) };
        // SAFETY: `copy` is null or a new owned handle.
        let copy = unsafe { Self::from_raw(copy) };
        (!copy.is_null()).then_some(copy)
    }

    /// Casts the value to `target`, as SQL's `TRY_CAST(value AS target)`
    /// does, and returns the result as a new owned value; `None` when the cast
    /// fails.
    ///
    /// This is the general form of the casting `as_*` getters, for any
    /// [`LogicalType`] — nested ones included — and the way to read the
    /// values the C API has no reader for:
    ///
    /// - an `ARRAY` cast to a `LIST` of its element type reads with
    ///   [`list_items`][Self::list_items] (or use
    ///   [`array_items`][Self::array_items], which does exactly that);
    /// - a `UNION` cast to `VARCHAR` is its active member as text
    ///   (`DuckDB` casts a `UNION` only to `VARCHAR` or to another `UNION`);
    ///   `Value::union_tag` (feature `duckdb-1-5`) says which member it is;
    /// - a `VARCHAR` cast to `LIST(INTEGER)`, `STRUCT(..)` or `DATE` parses
    ///   it the way SQL does.
    ///
    /// A SQL `NULL` casts to a `NULL` of the target type (`Some`), as in SQL.
    /// `self` is never modified.
    ///
    /// Returns `None` when the handle is null, the cast fails (`'abc'` to
    /// `INTEGER`, a `LIST` to `INTEGER`, an `ARRAY` to a `LIST` of the wrong
    /// size), `target` is `ANY` / `INVALID` or a type quack-rs does not
    /// know, or the value holds a payload `DuckDB` cannot convert safely: the
    /// same timestamp, time and `DECIMAL` payloads
    /// [`as_str`][Self::as_str] refuses to render (see
    /// [`UNRENDERABLE`][super::UNRENDERABLE]), anywhere inside the value.
    /// Those payloads do not come from SQL's own constructors, but from
    /// functions such as `make_timestamp(-9223372036854775808)`; converting
    /// one throws, or overflows a signed multiply, inside `DuckDB`. A `UNION`
    /// whose member types include a timestamp, time or `DECIMAL` is refused
    /// whatever its member holds, because the member cannot be read to check
    /// it first.
    ///
    /// Works on every supported `DuckDB` (1.4.4 to 2.0.x): it uses only
    /// stable C API calls.
    ///
    /// # Example
    ///
    /// Reading an `INTEGER[3]` parameter of a table function (needs a live
    /// engine, so it is not run here):
    ///
    /// ```rust,no_run
    /// use quack_rs::types::{LogicalType, TypeId};
    /// use quack_rs::value::Value;
    ///
    /// # fn demo(param: &Value) -> Option<Vec<i32>> {
    /// let as_list = param.try_cast(&LogicalType::list(TypeId::Integer))?;
    /// as_list.list_items().iter().map(Value::as_i32).collect()
    /// # }
    /// ```
    // Every path past the null-handle check calls DuckDB, so a `--lib` mutation run
    // with no engine cannot reach it; covered end to end in tests/ffi_roundtrip.
    #[cfg_attr(test, mutants::skip)]
    #[must_use]
    pub fn try_cast(&self, target: &LogicalType) -> Option<Self> {
        if self.raw.is_null() {
            return None;
        }
        // SAFETY: `target` is a live handle (a `LogicalType` invariant), and
        // a non-null `Value` means the C API is initialised.
        let target_id = unsafe { target.try_get_type_id() }?;
        if !self.is_sql_null() && !self.payload_casts_safely(target) {
            return None;
        }
        let copy = self.cast_into(target)?;
        (copy.type_id() == Some(target_id)).then_some(copy)
    }

    /// Whether every payload inside this (non-NULL) value is one `DuckDB`
    /// converts without throwing through the C API or overflowing: the
    /// `renderable` check (`render_guard.rs`), element by element (including
    /// nested `ARRAY`s), followed by recursive `cast_guard` checks across both
    /// scalar and nested container targets (`PREC-05`).
    // Every path past the null-handle check calls DuckDB, so a `--lib` mutation run
    // with no engine cannot reach it; covered end to end in tests/ffi_roundtrip.
    #[cfg_attr(test, mutants::skip)]
    pub(super) fn payload_casts_safely(&self, target: &LogicalType) -> bool {
        if !self.renderable() {
            return false;
        }
        self.nested_cast_guards_pass(target, 0)
    }

    /// Whether this value's logical type equals `target` (same type id, alias,
    /// decimal precision/scale, geometry CRS, array size, and child types).
    ///
    /// When `true`, `DuckDB`'s composite constructors copy the value unchanged
    /// without invoking `DefaultCastAs`.
    #[cfg_attr(test, mutants::skip)]
    pub(super) fn has_exact_logical_type(&self, target: &LogicalType) -> bool {
        if self.raw.is_null() {
            return false;
        }
        // SAFETY: `self.raw` is a live non-null value; returned type is borrowed.
        let src_ty = unsafe { duckdb_get_value_type(self.raw) };
        if src_ty.is_null() {
            return false;
        }
        // SAFETY: both `src_ty` and `target.as_raw()` are live logical types.
        unsafe { logical_types_equal(src_ty, target.as_raw(), 0) }
    }

    /// Recursively checks [`cast_guard`] at the current value and across any
    /// nested `LIST`, `ARRAY`, `MAP`, `STRUCT`, or `UNION` children matching `target`.
    ///
    /// Fails closed (returns `false`) if nesting exceeds 64 levels or if child
    /// types/elements cannot be inspected.
    #[cfg_attr(test, mutants::skip)]
    fn nested_cast_guards_pass(&self, target: &LogicalType, depth: usize) -> bool {
        const MAX_DEPTH: usize = 64;
        if depth >= MAX_DEPTH {
            return false;
        }
        if self.raw.is_null() || self.is_sql_null() {
            return true;
        }
        let Some(source) = self.type_id() else {
            return false;
        };
        // SAFETY: `target` is a live `LogicalType`.
        let Some(target_id) = (unsafe { target.try_get_type_id() }) else {
            return false;
        };
        if let Some(guard) = cast_guard(source, target_id) {
            if !self
                .temporal_payload(source)
                .is_some_and(|v| guard.accepts(v))
            {
                return false;
            }
        }
        match (source, target_id) {
            (TypeId::List | TypeId::Array, TypeId::List | TypeId::Array) => {
                self.list_or_array_cast_guards_pass(target, target_id, depth + 1)
            }
            (TypeId::Map, TypeId::Map) => self.map_cast_guards_pass(target, depth + 1),
            (TypeId::Map, TypeId::List | TypeId::Array) => {
                self.map_to_list_or_array_cast_guards_pass(target, target_id, depth + 1)
            }
            (TypeId::List | TypeId::Array, TypeId::Map) => {
                self.list_or_array_to_map_cast_guards_pass(target, depth + 1)
            }
            (TypeId::Struct, TypeId::Struct) => self.struct_cast_guards_pass(target, depth + 1),
            (_, TypeId::Union) => self.union_target_cast_guards_pass(source, target, depth + 1),
            _ => true,
        }
    }

    /// Recursively verifies [`cast_guard`] on every element of a `LIST`/`ARRAY`
    /// cast target. Fails closed if the child type or elements cannot be read.
    #[cfg_attr(test, mutants::skip)]
    fn list_or_array_cast_guards_pass(
        &self,
        target: &LogicalType,
        target_id: TypeId,
        next_depth: usize,
    ) -> bool {
        let raw_child = if target_id == TypeId::List {
            // SAFETY: `target` is a live LIST logical type.
            unsafe { libduckdb_sys::duckdb_list_type_child_type(target.as_raw()) }
        } else {
            // SAFETY: `target` is a live ARRAY logical type.
            unsafe { duckdb_array_type_child_type(target.as_raw()) }
        };
        if raw_child.is_null() {
            return false;
        }
        // SAFETY: `raw_child` is a non-null owned logical type.
        let child_ty = unsafe { LogicalType::from_raw(raw_child) };
        let Some(items) = self.array_items() else {
            return false;
        };
        items
            .iter()
            .all(|item| item.nested_cast_guards_pass(&child_ty, next_depth))
    }

    /// Recursively verifies [`cast_guard`] on every key/value entry of a `MAP`
    /// cast target. Fails closed if the target key/value types or entries are
    /// unavailable.
    #[cfg_attr(test, mutants::skip)]
    fn map_cast_guards_pass(&self, target: &LogicalType, next_depth: usize) -> bool {
        // SAFETY: `target` is a live MAP logical type.
        let raw_k = unsafe { libduckdb_sys::duckdb_map_type_key_type(target.as_raw()) };
        if raw_k.is_null() {
            return false;
        }
        // SAFETY: `raw_k` is a non-null owned logical type.
        let k_ty = unsafe { LogicalType::from_raw(raw_k) };
        // SAFETY: `target` is a live MAP logical type.
        let raw_v = unsafe { libduckdb_sys::duckdb_map_type_value_type(target.as_raw()) };
        if raw_v.is_null() {
            return false;
        }
        // SAFETY: `raw_v` is a non-null owned logical type.
        let v_ty = unsafe { LogicalType::from_raw(raw_v) };
        let len = self.map_len();
        (0..len).all(|i| {
            self.map_key(i)
                .is_some_and(|k| k.nested_cast_guards_pass(&k_ty, next_depth))
                && self
                    .map_value(i)
                    .is_some_and(|v| v.nested_cast_guards_pass(&v_ty, next_depth))
        })
    }

    /// Verifies [`cast_guard`] for `MAP -> LIST(STRUCT(key, value))` /
    /// `ARRAY(STRUCT(key, value), N)` casts (`MED-08`).
    #[cfg_attr(test, mutants::skip)]
    fn map_to_list_or_array_cast_guards_pass(
        &self,
        target: &LogicalType,
        target_id: TypeId,
        next_depth: usize,
    ) -> bool {
        let raw_child = if target_id == TypeId::List {
            // SAFETY: `target` is a live LIST logical type.
            unsafe { libduckdb_sys::duckdb_list_type_child_type(target.as_raw()) }
        } else {
            // SAFETY: `target` is a live ARRAY logical type.
            unsafe { duckdb_array_type_child_type(target.as_raw()) }
        };
        if raw_child.is_null() {
            return false;
        }
        // SAFETY: `raw_child` is a non-null owned logical type.
        let child_ty = unsafe { LogicalType::from_raw(raw_child) };
        // SAFETY: `child_ty` is a live logical type.
        if unsafe { child_ty.try_get_type_id() } != Some(TypeId::Struct) {
            return true;
        }
        // SAFETY: `child_ty` is a live STRUCT logical type.
        let field_count = usize::try_from(unsafe {
            libduckdb_sys::duckdb_struct_type_child_count(child_ty.as_raw())
        })
        .unwrap_or(0);
        if field_count != 2 {
            return true;
        }
        // SAFETY: `field_count == 2`, so indices 0 and 1 are in bounds.
        let raw_f0 = unsafe { libduckdb_sys::duckdb_struct_type_child_type(child_ty.as_raw(), 0) };
        if raw_f0.is_null() {
            return false;
        }
        // SAFETY: `raw_f0` is a non-null owned logical type.
        let f0 = unsafe { LogicalType::from_raw(raw_f0) };
        // SAFETY: `field_count == 2`, so index 1 is in bounds.
        let raw_f1 = unsafe { libduckdb_sys::duckdb_struct_type_child_type(child_ty.as_raw(), 1) };
        if raw_f1.is_null() {
            return false;
        }
        // SAFETY: `raw_f1` is a non-null owned logical type.
        let f1 = unsafe { LogicalType::from_raw(raw_f1) };
        let len = self.map_len();
        (0..len).all(|i| {
            self.map_key(i)
                .is_some_and(|k| k.nested_cast_guards_pass(&f0, next_depth))
                && self
                    .map_value(i)
                    .is_some_and(|v| v.nested_cast_guards_pass(&f1, next_depth))
        })
    }

    /// Verifies [`cast_guard`] for `LIST/ARRAY(STRUCT(k, v)) -> MAP(K, V)` casts (`MED-08`).
    #[cfg_attr(test, mutants::skip)]
    fn list_or_array_to_map_cast_guards_pass(
        &self,
        target: &LogicalType,
        next_depth: usize,
    ) -> bool {
        // SAFETY: `target` is a live MAP logical type.
        let raw_k = unsafe { libduckdb_sys::duckdb_map_type_key_type(target.as_raw()) };
        if raw_k.is_null() {
            return false;
        }
        // SAFETY: `raw_k` is a non-null owned logical type.
        let k_ty = unsafe { LogicalType::from_raw(raw_k) };
        // SAFETY: `target` is a live MAP logical type.
        let raw_v = unsafe { libduckdb_sys::duckdb_map_type_value_type(target.as_raw()) };
        if raw_v.is_null() {
            return false;
        }
        // SAFETY: `raw_v` is a non-null owned logical type.
        let v_ty = unsafe { LogicalType::from_raw(raw_v) };
        let Some(items) = self.array_items() else {
            return false;
        };
        items.iter().all(|item| {
            if item.is_sql_null() || item.type_id() != Some(TypeId::Struct) {
                return true;
            }
            item.struct_child(0)
                .is_some_and(|k| k.nested_cast_guards_pass(&k_ty, next_depth))
                && item
                    .struct_child(1)
                    .is_some_and(|v| v.nested_cast_guards_pass(&v_ty, next_depth))
        })
    }

    /// Verifies [`cast_guard`] when casting into a `UNION` target (`MED-08`).
    ///
    /// If any member matches `self`'s exact logical type, `DuckDB` picks that
    /// member without casting; otherwise every member type is checked so no
    /// implicit target cast can hit a throwing/overflowing temporal conversion.
    #[cfg_attr(test, mutants::skip)]
    fn union_target_cast_guards_pass(
        &self,
        source: TypeId,
        target: &LogicalType,
        next_depth: usize,
    ) -> bool {
        if source == TypeId::Union {
            // `renderable()` already refused any `UNION` containing a checked
            // temporal/decimal/opaque member type.
            return true;
        }
        // SAFETY: `target` is a live UNION logical type.
        let count = usize::try_from(unsafe {
            libduckdb_sys::duckdb_union_type_member_count(target.as_raw())
        })
        .unwrap_or(0);
        if count == 0 {
            return false;
        }
        let mut members = Vec::with_capacity(count);
        for idx in 0..count {
            // SAFETY: `idx < count`.
            let raw_ty = unsafe {
                libduckdb_sys::duckdb_union_type_member_type(
                    target.as_raw(),
                    idx as libduckdb_sys::idx_t,
                )
            };
            if raw_ty.is_null() {
                return false;
            }
            // SAFETY: `raw_ty` is a non-null owned logical type.
            let ty = unsafe { LogicalType::from_raw(raw_ty) };
            if self.has_exact_logical_type(&ty) {
                return true;
            }
            members.push(ty);
        }
        members
            .iter()
            .all(|member_ty| self.nested_cast_guards_pass(member_ty, next_depth))
    }

    /// Recursively verifies [`cast_guard`] on every field of a `STRUCT` cast
    /// target (matching by case-insensitive field name when both structs are
    /// named, or positionally otherwise). Fails closed if any target child type
    /// or field value cannot be read.
    #[cfg_attr(test, mutants::skip)]
    fn struct_cast_guards_pass(&self, target: &LogicalType, next_depth: usize) -> bool {
        // SAFETY: `target` is a live STRUCT logical type.
        let tgt_count = usize::try_from(unsafe {
            libduckdb_sys::duckdb_struct_type_child_count(target.as_raw())
        })
        .unwrap_or(0);
        let src_names = self.struct_field_names();
        let mut tgt_fields = Vec::with_capacity(tgt_count);
        for idx in 0..tgt_count {
            // SAFETY: `idx < tgt_count`.
            let raw_ty = unsafe {
                libduckdb_sys::duckdb_struct_type_child_type(
                    target.as_raw(),
                    idx as libduckdb_sys::idx_t,
                )
            };
            if raw_ty.is_null() {
                return false;
            }
            // SAFETY: `raw_ty` is a non-null owned logical type.
            let ty = unsafe { LogicalType::from_raw(raw_ty) };
            // SAFETY: `idx < tgt_count`; DuckDB allocates the name with duckdb_malloc.
            let name_ptr = unsafe {
                libduckdb_sys::duckdb_struct_type_child_name(
                    target.as_raw(),
                    idx as libduckdb_sys::idx_t,
                )
            };
            let name = if name_ptr.is_null() {
                String::new()
            } else {
                // SAFETY: `name_ptr` is NUL-terminated and owned by us.
                let s = unsafe { std::ffi::CStr::from_ptr(name_ptr) }
                    .to_string_lossy()
                    .into_owned();
                // SAFETY: freed once here.
                unsafe { libduckdb_sys::duckdb_free(name_ptr.cast()) };
                s
            };
            tgt_fields.push((name, ty));
        }
        let named_match = !src_names.is_empty()
            && src_names.iter().all(|n| !n.is_empty())
            && !tgt_fields.is_empty()
            && tgt_fields.iter().all(|(n, _)| !n.is_empty());
        for (i, src_name) in src_names.iter().enumerate() {
            let tgt_ty = if named_match {
                tgt_fields
                    .iter()
                    .find(|(tn, _)| tn.eq_ignore_ascii_case(src_name))
                    .map(|(_, ty)| ty)
            } else {
                tgt_fields.get(i).map(|(_, ty)| ty)
            };
            if let Some(tgt_ty) = tgt_ty {
                let Some(child) = self.struct_child(i) else {
                    return false;
                };
                if !child.nested_cast_guards_pass(tgt_ty, next_depth) {
                    return false;
                }
            }
        }
        true
    }

    /// An `ARRAY` value cast to a `LIST` of its own element type; `None` for
    /// any other value.
    ///
    /// The cast cannot convert an element: `ArrayToListCast` binds its
    /// element cast with `GetCastFunction(child, child)`, which is `NopCast`
    /// when the two types are equal (`cast_function_set.cpp`, 1.4.4, 1.5.6
    /// and 2.0.0), so no element payload is read. That is what lets
    /// [`try_cast`][Self::try_cast] check the elements before a real cast.
    // Every path past the null-handle check calls DuckDB, so a `--lib` mutation run
    // with no engine cannot reach it; covered end to end in tests/ffi_roundtrip.
    #[cfg_attr(test, mutants::skip)]
    pub(super) fn array_as_list(&self) -> Option<Self> {
        if self.type_id() != Some(TypeId::Array) {
            return None;
        }
        // SAFETY: `self.raw` is a live, non-null value (`type_id` returned
        // `Some`). The type is owned by the value and is only read here.
        let array_type = unsafe { duckdb_get_value_type(self.raw) };
        // SAFETY: `array_type` is a live `ARRAY` type. DuckDB returns a new
        // type the caller owns, or null.
        let element = unsafe { duckdb_array_type_child_type(array_type) };
        if element.is_null() {
            return None;
        }
        // SAFETY: `element` is a non-null, owned handle; `LogicalType`
        // destroys it on drop.
        let element = unsafe { LogicalType::from_raw(element) };
        let list_type = LogicalType::try_list_from_logical(&element).ok()?;
        self.cast_into(&list_type)
    }

    /// The elements of an `ARRAY` (or a `LIST`) value, in order; `None` for
    /// a null handle, a SQL `NULL` or a value of any other type.
    ///
    /// [`list_items`][Self::list_items] reads a `LIST` only, and an `ARRAY`
    /// value read through it looks empty: the C API has no `ARRAY` reader.
    /// This casts an `ARRAY(T, n)` to `LIST(T)` first — a cast that copies
    /// the elements unchanged — so a fixed-size-list parameter of a table
    /// function, a `COPY` option or a scalar bind argument can be read.
    /// Each element is an owned [`Value`] of type `T`, read with the usual
    /// getters.
    ///
    /// Works on every supported `DuckDB` (1.4.4 to 2.0.x).
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use quack_rs::value::Value;
    ///
    /// # fn demo(point: &Value) -> Option<(f64, f64)> {
    /// // A `DOUBLE[2]` parameter.
    /// let items = point.array_items()?;
    /// Some((items.first()?.as_f64()?, items.get(1)?.as_f64()?))
    /// # }
    /// ```
    // Every path past the null-handle check calls DuckDB, so a `--lib` mutation run
    // with no engine cannot reach it; covered end to end in tests/ffi_roundtrip.
    #[cfg_attr(test, mutants::skip)]
    #[must_use]
    pub fn array_items(&self) -> Option<Vec<Self>> {
        if self.is_sql_null() {
            return None;
        }
        match self.type_id()? {
            TypeId::List => Some(self.list_items()),
            TypeId::Array => Some(self.array_as_list()?.list_items()),
            _ => None,
        }
    }
}

#[cfg(feature = "duckdb-1-5")]
impl Value {
    /// The tag of a `UNION` value: the 0-based index of its active member,
    /// in the order the `UNION` type declares them (`DuckDB` 1.5.0+).
    ///
    /// Returns `None` for a null handle, a SQL `NULL` and any value that is
    /// not a `UNION`.
    ///
    /// The member's name is entry `tag + 1` of
    /// [`struct_field_names`][Self::struct_field_names] (a `UNION` lists its
    /// hidden tag field first). Its value reads as text
    /// with [`try_cast`][Self::try_cast] to `VARCHAR`, the only scalar type
    /// `DuckDB` casts a `UNION` to; a member whose value is `NULL` reads as
    /// the text `"NULL"` there (`UnionToVarcharCast`), which cannot be told
    /// apart from a `VARCHAR` member holding that text.
    ///
    /// # How
    ///
    /// The C API reads a `UNION` value's tag nowhere: `duckdb_get_struct_child`
    /// refuses a `UNION`, and no cast yields the tag. A `UNION` is stored as a
    /// `STRUCT` whose field 0 is the `UTINYINT` tag, so this references the
    /// value into a one-row vector of its own type
    /// (`duckdb_vector_reference_value`) and reads field 0 there. Requires
    /// `duckdb-1-5`: `duckdb_create_vector` and
    /// `duckdb_vector_reference_value` sit in the unstable region of the C API
    /// struct.
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use quack_rs::types::{LogicalType, TypeId};
    /// use quack_rs::value::Value;
    ///
    /// # fn demo(arg: &Value) -> Option<String> {
    /// // A `UNION(num INTEGER, str VARCHAR)` parameter.
    /// let tag = arg.union_tag()?;
    /// let member = arg.struct_field_names().get(usize::from(tag) + 1)?.clone();
    /// let text = arg.try_cast(&LogicalType::new(TypeId::Varchar))?.as_str().ok()?;
    /// Some(format!("{member} = {text}"))
    /// # }
    /// ```
    // Every path past the null-handle check calls DuckDB, so a `--lib` mutation run
    // with no engine cannot reach it; covered end to end in tests/ffi_roundtrip.
    #[cfg_attr(test, mutants::skip)]
    #[must_use]
    pub fn union_tag(&self) -> Option<u8> {
        /// Destroys a vector `duckdb_create_vector` returned.
        struct OwnedVector(libduckdb_sys::duckdb_vector);
        impl Drop for OwnedVector {
            fn drop(&mut self) {
                // SAFETY: `self.0` came from `duckdb_create_vector`, is
                // non-null, and is destroyed exactly once, here.
                unsafe { libduckdb_sys::duckdb_destroy_vector(&raw mut self.0) };
            }
        }

        if self.is_sql_null() || self.type_id() != Some(TypeId::Union) {
            return None;
        }
        // SAFETY: `self.raw` is a live, non-null `UNION` value; its type is
        // owned by the value and only read (copied) below.
        let union_type = unsafe { duckdb_get_value_type(self.raw) };
        // SAFETY: `union_type` is live; `duckdb_create_vector` copies it and
        // catches every exception, returning null on failure.
        let vector = unsafe { libduckdb_sys::duckdb_create_vector(union_type, 1) };
        if vector.is_null() {
            return None;
        }
        let vector = OwnedVector(vector);
        // SAFETY: the vector was created from this value's own type, which is
        // what `Vector::Reference(const Value &)` requires (it asserts the
        // type ids match and lays the value out by the vector's type); the
        // value is non-NULL, so every field, the tag included, is written at
        // row 0.
        unsafe { libduckdb_sys::duckdb_vector_reference_value(vector.0, self.raw) };
        // SAFETY: a `UNION` vector is a `STRUCT` vector whose child 0 is the
        // tag; index 0 exists for every `UNION` type.
        let tags = unsafe { libduckdb_sys::duckdb_struct_vector_get_child(vector.0, 0) };
        if tags.is_null() {
            return None;
        }
        // SAFETY: `tags` is a flat or constant `UTINYINT` vector owned by
        // `vector`, which is still alive.
        let data = unsafe { libduckdb_sys::duckdb_vector_get_data(tags) }.cast::<u8>();
        if data.is_null() {
            return None;
        }
        // SAFETY: row 0 of a one-row `UTINYINT` vector, written by
        // `duckdb_vector_reference_value` above.
        Some(unsafe { *data })
    }
}

/// Wraps two nullable owned `duckdb_logical_type` handles in RAII [`LogicalType`]
/// (preventing leaks if either is null) and compares them recursively.
///
/// # Safety
///
/// Each non-null pointer must be an owned `duckdb_logical_type` handle returned
/// by a `DuckDB` getter.
#[cfg_attr(test, mutants::skip)]
unsafe fn owned_logical_types_equal(
    raw_a: libduckdb_sys::duckdb_logical_type,
    raw_b: libduckdb_sys::duckdb_logical_type,
    depth: usize,
) -> bool {
    // SAFETY: each non-null pointer is an owned handle per the caller's contract.
    let la = (!raw_a.is_null()).then(|| unsafe { LogicalType::from_raw(raw_a) });
    // SAFETY: as above.
    let lb = (!raw_b.is_null()).then(|| unsafe { LogicalType::from_raw(raw_b) });
    let (Some(la), Some(lb)) = (la, lb) else {
        return false;
    };
    // SAFETY: both handles are live.
    unsafe { logical_types_equal(la.as_raw(), lb.as_raw(), depth) }
}

/// Compares `count` named child types (for `STRUCT` or `UNION`) by name and type.
///
/// # Safety
///
/// `a` and `b` must be live composite handles of the matching kind, and `count`
/// must equal the child/member count of both.
#[cfg_attr(test, mutants::skip)]
unsafe fn named_children_equal(
    a: libduckdb_sys::duckdb_logical_type,
    b: libduckdb_sys::duckdb_logical_type,
    count: libduckdb_sys::idx_t,
    depth: usize,
    get_name: unsafe fn(
        libduckdb_sys::duckdb_logical_type,
        libduckdb_sys::idx_t,
    ) -> *mut std::os::raw::c_char,
    get_type: unsafe fn(
        libduckdb_sys::duckdb_logical_type,
        libduckdb_sys::idx_t,
    ) -> libduckdb_sys::duckdb_logical_type,
) -> bool {
    for idx in 0..count {
        // SAFETY: `idx < count`; returned names are owned by us and freed inside helper.
        if !unsafe { c_strings_equal_and_free(get_name(a, idx), get_name(b, idx)) } {
            return false;
        }
        // SAFETY: `idx < count`; returned child handles are wrapped in RAII immediately.
        let ca = unsafe { get_type(a, idx) };
        // SAFETY: as above.
        let cb = unsafe { get_type(b, idx) };
        // SAFETY: both non-null pointers are owned handles returned by `get_type`.
        if !unsafe { owned_logical_types_equal(ca, cb, depth) } {
            return false;
        }
    }
    true
}

/// Depth-bounded structural equality check for two live `duckdb_logical_type`
/// handles. Returns `false` (conservative: triggers full cast validation) on
/// unknown types, excessive nesting, or any mismatch.
///
/// # Safety
///
/// `a` and `b` must be non-null, live `duckdb_logical_type` handles.
#[cfg_attr(test, mutants::skip)]
unsafe fn logical_types_equal(
    a: libduckdb_sys::duckdb_logical_type,
    b: libduckdb_sys::duckdb_logical_type,
    depth: usize,
) -> bool {
    const MAX_DEPTH: usize = 64;
    if depth >= MAX_DEPTH || a.is_null() || b.is_null() {
        return false;
    }
    // SAFETY: `a` and `b` are live logical types.
    let (raw_a, raw_b) = unsafe {
        (
            libduckdb_sys::duckdb_get_type_id(a),
            libduckdb_sys::duckdb_get_type_id(b),
        )
    };
    if raw_a != raw_b {
        return false;
    }
    let Some(id) = TypeId::try_from_duckdb_type(raw_a) else {
        return false;
    };
    // SAFETY: `a` and `b` are live; returned strings (if non-null) are owned by us.
    let same_alias = unsafe {
        c_strings_equal_and_free(
            libduckdb_sys::duckdb_logical_type_get_alias(a),
            libduckdb_sys::duckdb_logical_type_get_alias(b),
        )
    };
    if !same_alias {
        return false;
    }
    // SAFETY: `a` and `b` are live handles sharing `TypeId` `id`.
    unsafe { composite_types_equal(id, a, b, depth) }
}

/// Compares type-specific parameters/children of two live `duckdb_logical_type`
/// handles that already share `id` and alias.
///
/// # Safety
///
/// `a` and `b` must be non-null, live `duckdb_logical_type` handles with `TypeId` `id`.
#[cfg_attr(test, mutants::skip)]
unsafe fn composite_types_equal(
    id: TypeId,
    a: libduckdb_sys::duckdb_logical_type,
    b: libduckdb_sys::duckdb_logical_type,
    depth: usize,
) -> bool {
    use libduckdb_sys::{
        duckdb_array_type_array_size, duckdb_decimal_scale, duckdb_decimal_width,
        duckdb_list_type_child_type, duckdb_map_type_key_type, duckdb_map_type_value_type,
        duckdb_struct_type_child_count, duckdb_struct_type_child_name,
        duckdb_struct_type_child_type, duckdb_union_type_member_count,
        duckdb_union_type_member_name, duckdb_union_type_member_type,
    };

    match id {
        TypeId::Decimal => {
            // SAFETY: both handles are live DECIMAL logical types.
            unsafe {
                duckdb_decimal_width(a) == duckdb_decimal_width(b)
                    && duckdb_decimal_scale(a) == duckdb_decimal_scale(b)
            }
        }
        TypeId::List => {
            // SAFETY: both handles are live LIST logical types.
            unsafe {
                owned_logical_types_equal(
                    duckdb_list_type_child_type(a),
                    duckdb_list_type_child_type(b),
                    depth + 1,
                )
            }
        }
        TypeId::Array => {
            // SAFETY: both handles are live ARRAY logical types.
            unsafe {
                duckdb_array_type_array_size(a) == duckdb_array_type_array_size(b)
                    && owned_logical_types_equal(
                        duckdb_array_type_child_type(a),
                        duckdb_array_type_child_type(b),
                        depth + 1,
                    )
            }
        }
        TypeId::Map => {
            // SAFETY: both handles are live MAP logical types.
            unsafe {
                owned_logical_types_equal(
                    duckdb_map_type_key_type(a),
                    duckdb_map_type_key_type(b),
                    depth + 1,
                ) && owned_logical_types_equal(
                    duckdb_map_type_value_type(a),
                    duckdb_map_type_value_type(b),
                    depth + 1,
                )
            }
        }
        TypeId::Struct => {
            // SAFETY: both handles are live STRUCT logical types.
            unsafe {
                let n = duckdb_struct_type_child_count(a);
                n == duckdb_struct_type_child_count(b)
                    && named_children_equal(
                        a,
                        b,
                        n,
                        depth + 1,
                        duckdb_struct_type_child_name,
                        duckdb_struct_type_child_type,
                    )
            }
        }
        TypeId::Union => {
            // SAFETY: both handles are live UNION logical types.
            unsafe {
                let n = duckdb_union_type_member_count(a);
                n == duckdb_union_type_member_count(b)
                    && named_children_equal(
                        a,
                        b,
                        n,
                        depth + 1,
                        duckdb_union_type_member_name,
                        duckdb_union_type_member_type,
                    )
            }
        }
        #[cfg(feature = "duckdb-1-5-3")]
        TypeId::Geometry => {
            // SAFETY: both handles are live GEOMETRY logical types.
            unsafe {
                c_strings_equal_and_free(
                    libduckdb_sys::duckdb_geometry_type_get_crs(a),
                    libduckdb_sys::duckdb_geometry_type_get_crs(b),
                )
            }
        }
        // Conservative on `ENUM` (in `renders_at_any_payload`).
        TypeId::Enum => false,
        _ => true,
    }
}

/// Compares two optional `duckdb_malloc`-allocated C strings and frees both.
///
/// # Safety
///
/// Each non-null pointer must be a valid NUL-terminated string allocated by
/// `DuckDB` and owned by the caller.
#[cfg_attr(test, mutants::skip)]
unsafe fn c_strings_equal_and_free(
    a: *mut std::os::raw::c_char,
    b: *mut std::os::raw::c_char,
) -> bool {
    let eq = match (a.is_null(), b.is_null()) {
        (true, true) => true,
        (false, false) => {
            // SAFETY: both pointers are non-null NUL-terminated C strings.
            unsafe { std::ffi::CStr::from_ptr(a) == std::ffi::CStr::from_ptr(b) }
        }
        _ => false,
    };
    if !a.is_null() {
        // SAFETY: non-null `duckdb_malloc` string freed once.
        unsafe { libduckdb_sys::duckdb_free(a.cast()) };
    }
    if !b.is_null() {
        // SAFETY: non-null `duckdb_malloc` string freed once.
        unsafe { libduckdb_sys::duckdb_free(b.cast()) };
    }
    eq
}
