// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! The values `duckdb_data_chunk_to_arrow` exports as different values, with
//! no error (`docs/upstream-duckdb-reports.md`, item 16), found before the
//! export so that [`data_chunk_to_arrow`][super::data_chunk_to_arrow] can
//! refuse the chunk:
//!
//! - an `INTERVAL`, exported as Arrow's `month_day_nano`, whose microseconds
//!   times 1000 overflow an `i64` (`DuckDB` multiplies without a check);
//! - a `HUGEINT` or `UHUGEINT` exported as `decimal128(38, 0)` — always for
//!   `UHUGEINT`, and for `HUGEINT` unless `arrow_lossless_conversion` is set —
//!   with more than 38 digits, which `decimal128(38, 0)` cannot hold (a
//!   `UHUGEINT` of 2^127 or more comes back negative).
//!
//! Which rules apply is read from the Arrow format `DuckDB` would use for
//! each type under the same options. Only columns whose type contains an
//! affected type are examined: each is copied flat (a chunk's vectors may be
//! dictionary or constant vectors, which the C API cannot index) and walked
//! through `LIST`, `MAP`, `STRUCT`, `UNION` and `ARRAY`, checking only rows
//! that are valid under valid parents.

use libduckdb_sys::{
    duckdb_array_type_array_size, duckdb_interval, duckdb_list_entry, duckdb_logical_type,
    duckdb_vector, duckdb_vector_get_column_type, duckdb_vector_get_data,
    duckdb_vector_get_validity,
};

use super::{to_arrow_schema, ArrowOptions, ArrowSchema, RawArrowArray};
use crate::data_chunk::DataChunk;
use crate::error_data::{DuckDbErrorType, ErrorData};
use crate::selection_vector::SelectionVector;
use crate::types::{LogicalType, TypeId};
use crate::vector::complex::{ArrayVector, ListVector, MapVector, StructVector};
use crate::vector::ops::{copy_selected, OwnedVector};

/// The largest magnitude `decimal128(38, 0)` holds: `10^38 - 1`.
const DECIMAL38_MAX: u128 = 10_u128.pow(38) - 1;

/// Whether an interval with `micros` microseconds exports exactly as
/// `month_day_nano`, whose nanoseconds are `micros * 1000` in an `i64`.
pub(super) const fn interval_exports_exactly(micros: i64) -> bool {
    micros.checked_mul(1000).is_some()
}

/// Whether a `HUGEINT` fits `decimal128(38, 0)`.
pub(super) const fn hugeint_fits_decimal38(value: i128) -> bool {
    value.unsigned_abs() <= DECIMAL38_MAX
}

/// Whether a `UHUGEINT` fits `decimal128(38, 0)`.
pub(super) const fn uhugeint_fits_decimal38(value: u128) -> bool {
    value <= DECIMAL38_MAX
}

/// Whether an Arrow format string is a decimal (`d:precision,scale[,bits]`).
pub(super) fn is_decimal_format(format: &str) -> bool {
    format.starts_with("d:")
}

/// Which of the affected types this export converts lossily.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Rules {
    /// `INTERVAL` is exported as `month_day_nano`.
    pub interval: bool,
    /// `HUGEINT` is exported as a decimal.
    pub hugeint: bool,
    /// `UHUGEINT` is exported as a decimal.
    pub uhugeint: bool,
}

impl Rules {
    /// Whether a value of type `id` is checked under these rules.
    #[cfg(test)]
    pub(super) const fn applies(self, id: Option<TypeId>) -> bool {
        match id {
            Some(TypeId::Interval) => self.interval,
            Some(TypeId::HugeInt) => self.hugeint,
            Some(TypeId::UHugeInt) => self.uhugeint,
            _ => false,
        }
    }

    /// Reads the rules from the formats `DuckDB` gives the affected types
    /// under `options`.
    pub(super) fn of(options: &ArrowOptions<'_>) -> Result<Self, ErrorData> {
        let interval = LogicalType::new(TypeId::Interval);
        let hugeint = LogicalType::new(TypeId::HugeInt);
        let uhugeint = LogicalType::new(TypeId::UHugeInt);
        let schema = to_arrow_schema(
            options,
            &[("i", &interval), ("h", &hugeint), ("u", &uhugeint)],
        )?;
        let format = |i| {
            schema
                .child(i)
                .and_then(super::ArrowSchema::format)
                .unwrap_or("")
        };
        Ok(Self {
            interval: format(0) == "tin",
            hugeint: is_decimal_format(format(1)),
            uhugeint: is_decimal_format(format(2)),
        })
    }
}

/// Whether row `row` of a vector whose validity mask is `validity` is valid.
///
/// # Safety
///
/// `validity` is null or the mask of a vector with more than `row` rows.
#[inline]
unsafe fn is_valid(validity: *mut u64, row: usize) -> bool {
    if validity.is_null() {
        return true;
    }
    // SAFETY: `validity` covers more than `row` bits per caller's contract.
    let word = unsafe { *validity.add(row >> 6) };
    (word & (1_u64 << (row & 63))) != 0
}

/// The child rows of the valid `rows` of a `LIST` or `MAP` with `entries`.
#[cfg(test)]
pub(super) fn list_child_rows(
    entries: &[duckdb_list_entry],
    rows: &[usize],
    valid: impl Fn(usize) -> bool,
) -> Vec<usize> {
    rows.iter()
        .filter(|&&row| valid(row))
        .flat_map(|&row| {
            let entry = entries[row];
            #[allow(
                clippy::cast_possible_truncation,
                reason = "a list entry indexes a child vector in memory, so it fits a usize"
            )]
            (entry.offset..entry.offset + entry.length).map(|i| i as usize)
        })
        .collect()
}

/// The child rows of the valid `rows` of an `ARRAY` of `size` elements.
#[cfg(test)]
pub(super) fn array_child_rows(
    size: usize,
    rows: &[usize],
    valid: impl Fn(usize) -> bool,
) -> Vec<usize> {
    rows.iter()
        .filter(|&&row| valid(row))
        .flat_map(|&row| row * size..(row + 1) * size)
        .collect()
}

/// Pre-computed traversal plan for a column containing at least one checked
/// leaf (`INTERVAL`, `HUGEINT`, or `UHUGEINT`), built in a single `O(nodes)`
/// pass over the column's `LogicalType` with strict nesting bound
/// [`crate::table::type_check::MAX_TYPE_NESTING`] (`MED-09`, `PERF-07`).
///
/// Storing the plan up front eliminates per-level `duckdb_vector_get_column_type`
/// and `contains_checked` FFI amplification (`O(D^2)` -> `O(D)`) and skips
/// unchecked sibling fields inside `STRUCT`/`UNION` columns completely.
enum CheckPlan {
    Interval,
    HugeInt,
    UHugeInt,
    List { is_map: bool, child: Box<Self> },
    Array { size: usize, child: Box<Self> },
    Struct { children: Vec<(usize, Self)> },
}

/// Wraps an optional owned child `duckdb_logical_type` in RAII [`LogicalType`]
/// and builds its [`CheckPlan`].
///
/// # Safety
///
/// `raw_child` must be null or an owned `duckdb_logical_type` handle.
unsafe fn build_owned_plan(
    raw_child: duckdb_logical_type,
    rules: Rules,
    depth: usize,
) -> Result<Option<CheckPlan>, ErrorData> {
    if raw_child.is_null() {
        return Ok(None);
    }
    // SAFETY: `raw_child` is a non-null owned handle per the caller's contract.
    let owned = unsafe { LogicalType::from_raw(raw_child) };
    // SAFETY: `owned` is live.
    unsafe { build_plan(owned.as_raw(), rules, depth) }
}

/// Builds `(physical_field_idx, CheckPlan)` entries for `STRUCT` or `UNION`
/// children (`field_offset` is `0` for `STRUCT`, `1` for `UNION` after the tag).
///
/// # Safety
///
/// `ty` must be a live composite logical type with at least `count` children.
unsafe fn build_composite_children(
    ty: duckdb_logical_type,
    count: usize,
    field_offset: usize,
    get_child: unsafe fn(duckdb_logical_type, libduckdb_sys::idx_t) -> duckdb_logical_type,
    rules: Rules,
    depth: usize,
) -> Result<Option<CheckPlan>, ErrorData> {
    let mut children = Vec::new();
    for i in 0..count {
        // SAFETY: `i < count`; returned handle is wrapped immediately in `build_owned_plan`.
        let raw_child = unsafe { get_child(ty, i as libduckdb_sys::idx_t) };
        // SAFETY: `raw_child` is null or owned.
        if let Some(sub) = unsafe { build_owned_plan(raw_child, rules, depth) }? {
            children.push((i + field_offset, sub));
        }
    }
    Ok((!children.is_empty()).then_some(CheckPlan::Struct { children }))
}

/// Builds a [`CheckPlan`] for `ty` under `rules` at nesting level `depth`.
///
/// Returns `Ok(None)` when no checked leaf exists anywhere under `ty`,
/// `Ok(Some(plan))` when at least one checked leaf must be inspected, and
/// `Err` if nesting exceeds [`crate::table::type_check::MAX_TYPE_NESTING`].
///
/// # Safety
///
/// `ty` must be a live logical type.
unsafe fn build_plan(
    ty: duckdb_logical_type,
    rules: Rules,
    depth: usize,
) -> Result<Option<CheckPlan>, ErrorData> {
    use libduckdb_sys::{
        duckdb_array_type_child_type, duckdb_get_type_id, duckdb_list_type_child_type,
        duckdb_map_type_key_type, duckdb_map_type_value_type, duckdb_struct_type_child_count,
        duckdb_struct_type_child_type, duckdb_union_type_member_count,
        duckdb_union_type_member_type, DUCKDB_TYPE_DUCKDB_TYPE_ARRAY as ARRAY,
        DUCKDB_TYPE_DUCKDB_TYPE_LIST as LIST, DUCKDB_TYPE_DUCKDB_TYPE_MAP as MAP,
        DUCKDB_TYPE_DUCKDB_TYPE_STRUCT as STRUCT, DUCKDB_TYPE_DUCKDB_TYPE_UNION as UNION,
    };
    if depth > crate::table::type_check::MAX_TYPE_NESTING {
        return Err(ErrorData::new(
            DuckDbErrorType::InvalidInput,
            &format!(
                "data_chunk_to_arrow: column type nesting exceeds maximum depth of {}",
                crate::table::type_check::MAX_TYPE_NESTING
            ),
        ));
    }
    // SAFETY: `ty` is live per this function's contract.
    let raw_id = unsafe { duckdb_get_type_id(ty) };
    // SAFETY: each child type accessor matches `raw_id` and returns an owned
    // handle wrapped immediately via `build_owned_plan`.
    unsafe {
        match raw_id {
            LIST => Ok(
                build_owned_plan(duckdb_list_type_child_type(ty), rules, depth + 1)?.map(|child| {
                    CheckPlan::List {
                        is_map: false,
                        child: Box::new(child),
                    }
                }),
            ),
            MAP => {
                let mut children = Vec::new();
                if let Some(sub) = build_owned_plan(duckdb_map_type_key_type(ty), rules, depth + 1)?
                {
                    children.push((0, sub));
                }
                if let Some(sub) =
                    build_owned_plan(duckdb_map_type_value_type(ty), rules, depth + 1)?
                {
                    children.push((1, sub));
                }
                Ok((!children.is_empty()).then(|| CheckPlan::List {
                    is_map: true,
                    child: Box::new(CheckPlan::Struct { children }),
                }))
            }
            ARRAY => {
                let size = usize::try_from(duckdb_array_type_array_size(ty)).unwrap_or(0);
                Ok(
                    build_owned_plan(duckdb_array_type_child_type(ty), rules, depth + 1)?.map(
                        |child| CheckPlan::Array {
                            size,
                            child: Box::new(child),
                        },
                    ),
                )
            }
            STRUCT => {
                let count = usize::try_from(duckdb_struct_type_child_count(ty)).unwrap_or(0);
                build_composite_children(
                    ty,
                    count,
                    0,
                    duckdb_struct_type_child_type,
                    rules,
                    depth + 1,
                )
            }
            UNION => {
                // Physical layout of a UNION is a STRUCT with tag at child 0
                // and member `m` at child `m + 1`.
                let count = usize::try_from(duckdb_union_type_member_count(ty)).unwrap_or(0);
                build_composite_children(
                    ty,
                    count,
                    1,
                    duckdb_union_type_member_type,
                    rules,
                    depth + 1,
                )
            }
            _ => match TypeId::try_from_duckdb_type(raw_id) {
                Some(TypeId::Interval) if rules.interval => Ok(Some(CheckPlan::Interval)),
                Some(TypeId::HugeInt) if rules.hugeint => Ok(Some(CheckPlan::HugeInt)),
                Some(TypeId::UHugeInt) if rules.uhugeint => Ok(Some(CheckPlan::UHugeInt)),
                _ => Ok(None),
            },
        }
    }
}

/// Calls `f` on every maximal contiguous run of valid rows within `range`
/// without allocating a temporary `Vec<usize>` (`PERF-07`).
///
/// # Safety
///
/// `validity` must be null or cover every row index in `range`.
unsafe fn find_in_valid_runs(
    validity: *mut u64,
    range: core::ops::Range<usize>,
    mut f: impl FnMut(core::ops::Range<usize>) -> Option<String>,
) -> Option<String> {
    if range.is_empty() {
        return None;
    }
    if validity.is_null() {
        return f(range);
    }
    let mut run_start: Option<usize> = None;
    for row in range.clone() {
        // SAFETY: `row` is inside `range`, which `validity` covers per contract.
        if unsafe { is_valid(validity, row) } {
            if run_start.is_none() {
                run_start = Some(row);
            }
        } else if let Some(start) = run_start.take() {
            if let Some(found) = f(start..row) {
                return Some(found);
            }
        }
    }
    if let Some(start) = run_start {
        return f(start..range.end);
    }
    None
}

/// Streams through `range` of flat `vector` according to `plan` with zero
/// intermediate `Vec<usize>` allocations (`PERF-07`, `MED-09`).
///
/// # Safety
///
/// `vector` must be a live flat vector (with flat children) matching `plan`
/// whose capacity covers every index in `range`.
unsafe fn check_vector_range(
    vector: duckdb_vector,
    range: core::ops::Range<usize>,
    plan: &CheckPlan,
) -> Option<String> {
    if range.is_empty() {
        return None;
    }
    // SAFETY: `vector` is live per caller's contract.
    let validity = unsafe { duckdb_vector_get_validity(vector) };
    // SAFETY: in every arm, `vector` is a live flat vector matching `plan`,
    // and each child handle and index range comes from `DuckDB`'s layout.
    unsafe {
        match plan {
            CheckPlan::List { is_map, child } => {
                let entries = duckdb_vector_get_data(vector).cast::<duckdb_list_entry>();
                let child_vec = if *is_map {
                    MapVector::struct_child(vector)
                } else {
                    ListVector::get_child(vector)
                };
                for row in range {
                    if !is_valid(validity, row) {
                        continue;
                    }
                    let entry = *entries.add(row);
                    if entry.length == 0 {
                        continue;
                    }
                    #[allow(
                        clippy::cast_possible_truncation,
                        reason = "a list entry indexes a child vector in memory, so it fits a usize"
                    )]
                    let child_range =
                        (entry.offset as usize)..((entry.offset + entry.length) as usize);
                    if let Some(found) = check_vector_range(child_vec, child_range, child) {
                        return Some(found);
                    }
                }
                None
            }
            CheckPlan::Array { size, child } => {
                if *size == 0 {
                    return None;
                }
                let child_vec = ArrayVector::get_child(vector);
                find_in_valid_runs(validity, range, |run| {
                    let child_range = (run.start * size)..(run.end * size);
                    check_vector_range(child_vec, child_range, child)
                })
            }
            CheckPlan::Struct { children } => children.iter().find_map(|(field_idx, subplan)| {
                let child_vec = StructVector::get_child(vector, *field_idx);
                find_in_valid_runs(validity, range.clone(), |run| {
                    check_vector_range(child_vec, run, subplan)
                })
            }),
            CheckPlan::Interval => {
                let data = duckdb_vector_get_data(vector).cast::<duckdb_interval>();
                range
                    .filter(|&row| is_valid(validity, row))
                    .find_map(|row| {
                        let v = *data.add(row);
                        (!interval_exports_exactly(v.micros)).then(|| {
                            format!(
                                "an INTERVAL of {} microseconds, whose nanoseconds overflow \
                                 Arrow's i64",
                                v.micros
                            )
                        })
                    })
            }
            CheckPlan::HugeInt => {
                let data = duckdb_vector_get_data(vector);
                range
                    .filter(|&row| is_valid(validity, row))
                    .find_map(|row| {
                        let v = hugeint_at(data, row);
                        (!hugeint_fits_decimal38(v)).then(|| {
                            format!(
                                "the HUGEINT {v}, which has more digits than decimal128(38, 0) holds"
                            )
                        })
                    })
            }
            CheckPlan::UHugeInt => {
                let data = duckdb_vector_get_data(vector);
                range
                    .filter(|&row| is_valid(validity, row))
                    .find_map(|row| {
                        let v = uhugeint_at(data, row);
                        (!uhugeint_fits_decimal38(v)).then(|| {
                            format!(
                                "the UHUGEINT {v}, which has more digits than decimal128(38, 0) holds"
                            )
                        })
                    })
            }
        }
    }
}

/// Row `row` of a `HUGEINT` vector's data buffer.
///
/// # Safety
///
/// `data` must be a `HUGEINT` vector's data buffer with more than `row` rows.
const unsafe fn hugeint_at(data: *mut std::ffi::c_void, row: usize) -> i128 {
    // SAFETY: the caller's contract. The row is read as DuckDB's own
    // `{lower, upper}` struct, not as an `i128`, whose halves are the other
    // way round on a big-endian target.
    let raw = unsafe { data.cast::<libduckdb_sys::duckdb_hugeint>().add(row).read() };
    crate::value::hugeint_to_i128(raw)
}

/// Row `row` of a `UHUGEINT` vector's data buffer.
///
/// # Safety
///
/// `data` must be a `UHUGEINT` vector's data buffer with more than `row` rows.
const unsafe fn uhugeint_at(data: *mut std::ffi::c_void, row: usize) -> u128 {
    // SAFETY: as in `hugeint_at`.
    let raw = unsafe {
        data.cast::<libduckdb_sys::duckdb_uhugeint>()
            .add(row)
            .read()
    };
    crate::value::uhugeint_to_u128(raw)
}

/// Refuses `chunk` if `duckdb_data_chunk_to_arrow` would export one of its
/// values as a different value; see the [module docs](self).
///
/// # Errors
///
/// [`DuckDbErrorType::InvalidInput`] naming the column and the value, or
/// whatever `DuckDB` reports while the check copies a column or reads the
/// export's formats.
pub(super) fn check_chunk(options: &ArrowOptions<'_>, chunk: &DataChunk) -> Result<(), ErrorData> {
    let rules = options.export_rules()?;
    if rules
        == (Rules {
            interval: false,
            hugeint: false,
            uhugeint: false,
        })
    {
        return Ok(());
    }
    let size = chunk.size();
    if size == 0 {
        return Ok(());
    }
    // Reuse a single identity SelectionVector across all checked columns in
    // this chunk (`PERF-07`).
    let mut identity: Option<SelectionVector> = None;
    for column in 0..chunk.column_count() {
        // SAFETY: `column` is in range for the chunk.
        let source = unsafe { chunk.vector(column) };
        // SAFETY: `source` is a live vector; the type is owned by `ty`.
        let ty = unsafe { LogicalType::from_raw(duckdb_vector_get_column_type(source)) };
        // SAFETY: `ty` is live.
        let Some(plan) = (unsafe { build_plan(ty.as_raw(), rules, 0) })? else {
            continue;
        };
        let failed = |e: crate::error::ExtensionError| {
            ErrorData::new(
                DuckDbErrorType::InvalidInput,
                &format!("data_chunk_to_arrow: copying column {column} to check it: {e}"),
            )
        };
        let flat = OwnedVector::new(&ty, size).map_err(failed)?;
        let sel = if let Some(sel) = identity.as_ref() {
            sel
        } else {
            let mut created = SelectionVector::new(size).map_err(failed)?;
            for (i, slot) in created.as_mut_slice().iter_mut().enumerate() {
                // `size` is at most a vector's capacity, far below `u32::MAX`.
                *slot = u32::try_from(i).unwrap_or(u32::MAX);
            }
            identity.insert(created)
        };
        // SAFETY: `source` and `flat` have the same type, `flat` has room for
        // `size` rows, and the identity selection names rows `0..size` of the
        // chunk. The copy is flat, children included, so the walk may index
        // it directly.
        let found = unsafe {
            copy_selected(source, flat.as_raw(), sel, size, 0, 0);
            check_vector_range(flat.as_raw(), 0..size, &plan)
        };
        if let Some(what) = found {
            return Err(ErrorData::new(
                DuckDbErrorType::InvalidInput,
                &format!(
                    "data_chunk_to_arrow: column {column} holds {what}. DuckDB would export it \
                     as a different value without an error (docs/upstream-duckdb-reports.md, \
                     item 16), so the chunk is refused"
                ),
            ));
        }
    }
    Ok(())
}

/// Buffers a node of Arrow `format` must have, when the format fixes it and
/// `DuckDB` has been seen to write another count: plain (non-view) binary and
/// UTF-8, which have validity, offsets and data.
fn expected_buffers(format: &str) -> Option<i64> {
    matches!(format, "z" | "Z" | "u" | "U").then_some(3)
}

/// The first node of `array` whose buffer count contradicts the format its
/// `schema` declares, as a path of child indices.
///
/// # Safety
///
/// `array` must be a valid Arrow array whose tree mirrors `schema`'s (the
/// same node counts, child for child), as `DuckDB` exports them.
unsafe fn layout_mismatch(schema: &ArrowSchema, array: &RawArrowArray) -> Option<String> {
    // SAFETY: forwarded from this function's contract.
    unsafe { layout_mismatch_at(schema, array, 0) }
}

/// Depth-bounded worker for [`layout_mismatch`] (`MED-09`).
///
/// # Safety
///
/// As [`layout_mismatch`].
unsafe fn layout_mismatch_at(
    schema: &ArrowSchema,
    array: &RawArrowArray,
    depth: usize,
) -> Option<String> {
    if depth > crate::table::type_check::MAX_TYPE_NESTING {
        return Some(format!(
            "Arrow schema nesting exceeds maximum depth of {}",
            crate::table::type_check::MAX_TYPE_NESTING
        ));
    }
    let format = schema.format().unwrap_or("");
    if let Some(want) = expected_buffers(format) {
        if array.n_buffers != want {
            return Some(format!(
                "format {format:?} declares {want} buffers, the array has {}",
                array.n_buffers
            ));
        }
    }
    let children = usize::try_from(array.n_children).unwrap_or(0);
    for i in 0..children.min(schema.child_count()) {
        let (Some(child_schema), false) = (schema.child(i), array.children.is_null()) else {
            continue;
        };
        // SAFETY: `i < n_children` and a valid array's children are live.
        let Some(child) = (unsafe { (*array.children.add(i)).as_ref() }) else {
            continue;
        };
        // SAFETY: the child mirrors `child_schema` as its parent mirrors `schema`.
        if let Some(found) = unsafe { layout_mismatch_at(child_schema, child, depth + 1) } {
            return Some(format!("child {i}: {found}"));
        }
    }
    // SAFETY: a valid array's dictionary is null or live, and mirrors the
    // schema's.
    if let (Some(values), Some(dict)) = (schema.dictionary(), unsafe { array.dictionary.as_ref() })
    {
        // SAFETY: as above.
        return unsafe { layout_mismatch_at(values, dict, depth + 1) }
            .map(|found| format!("dictionary: {found}"));
    }
    None
}

/// Checks `array`, just exported from `chunk` under `options`, against the
/// schema `DuckDB` declares for the chunk's types: before 1.5.5, `BIGNUM` (and
/// from 1.5.0 `GEOMETRY`) under `arrow_output_version = '1.4'` were written as
/// binary views (four buffers) while the schema declared plain binary (three),
/// which an importer reads as offsets (`docs/upstream-duckdb-reports.md`,
/// item 34).
///
/// # Safety
///
/// `array` must be what `duckdb_data_chunk_to_arrow` produced from `chunk`
/// under `options`.
pub(super) unsafe fn check_layout(
    options: &ArrowOptions<'_>,
    chunk: &DataChunk,
    array: &super::ArrowArray,
) -> Result<(), ErrorData> {
    // DuckDB 1.5.5+ (including 2.0.x) fixed the BIGNUM/GEOMETRY binary-view
    // mismatch (docs/upstream-duckdb-reports.md, item 34), so skip the extra
    // ArrowSchema allocation on known-good engines (`P5`).
    if crate::abi::cached_engine_version().is_some_and(|v| v >= (1, 5, 5)) {
        return Ok(());
    }
    let types: Vec<LogicalType> = (0..chunk.column_count())
        .map(|column| {
            // SAFETY: `column` is in range; the returned type is owned.
            unsafe { LogicalType::from_raw(duckdb_vector_get_column_type(chunk.vector(column))) }
        })
        .collect();
    // Only chunks containing BIGNUM (`Varint`) or `Geometry` at any nesting
    // depth are affected by item 34; skip schema construction for other chunks.
    let needs_layout_check = types.iter().any(|ty| {
        // SAFETY: `ty` is a live logical type owned by `types`.
        unsafe {
            crate::table::type_check::contains_type(ty.as_raw(), &|raw| {
                matches!(
                    TypeId::try_from_duckdb_type(raw),
                    Some(TypeId::Varint | TypeId::Geometry)
                )
            })
        }
    });
    if !needs_layout_check {
        return Ok(());
    }
    let names: Vec<String> = (0..types.len()).map(|i| format!("c{i}")).collect();
    let columns: Vec<(&str, &LogicalType)> =
        names.iter().map(String::as_str).zip(types.iter()).collect();
    let schema = to_arrow_schema(options, &columns)?;
    // SAFETY: `array.as_ptr()` is live for `array`'s lifetime.
    let raw = unsafe { &*array.as_ptr() };
    // SAFETY: DuckDB exported `raw` from these types, so it mirrors `schema`.
    unsafe { layout_mismatch(&schema, raw) }.map_or(Ok(()), |found| {
        Err(ErrorData::new(
            DuckDbErrorType::InvalidInput,
            &format!(
                "data_chunk_to_arrow: the exported array contradicts its declared schema ({found}). \
                 DuckDB before 1.5.5 writes BIGNUM and GEOMETRY as binary views under \
                 arrow_output_version = '1.4' while declaring plain binary \
                 (docs/upstream-duckdb-reports.md, item 34); set arrow_output_version = '1.0' \
                 or upgrade DuckDB"
            ),
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `DuckDB` lays out `HUGEINT` / `UHUGEINT` as `{lower, upper}`, each in
    /// the target's byte order, so a native 128-bit read has the halves
    /// swapped on a big-endian target. Run under Miri with
    /// `--target s390x-unknown-linux-gnu` for that case.
    #[test]
    fn hugeint_rows_are_read_as_duckdb_lays_them_out() {
        use libduckdb_sys::{duckdb_hugeint, duckdb_uhugeint};
        let signed = [
            duckdb_hugeint { lower: 0, upper: 1 },
            duckdb_hugeint {
                lower: u64::MAX,
                upper: -1,
            },
        ];
        let unsigned = [duckdb_uhugeint {
            lower: 5,
            upper: 1 << 63,
        }];
        // SAFETY: two and one rows of the matching layouts.
        unsafe {
            let data = signed.as_ptr().cast_mut().cast();
            assert_eq!(hugeint_at(data, 0), 1_i128 << 64);
            assert_eq!(hugeint_at(data, 1), -1);
            let data = unsigned.as_ptr().cast_mut().cast();
            assert_eq!(uhugeint_at(data, 0), (1_u128 << 127) | 5);
        }
    }

    unsafe extern "C" fn keep_schema(schema: *mut crate::arrow::RawArrowSchema) {
        // SAFETY: called with a live record; this test owns everything it
        // points at.
        unsafe { (*schema).release = None };
    }

    /// A struct schema with one child of `format`, and a struct array whose
    /// child has `buffers` buffers; `layout_mismatch`'s verdict on the pair.
    fn mismatch(format: &str, buffers: i64) -> Option<String> {
        use crate::arrow::RawArrowSchema;
        let formats = [
            std::ffi::CString::new("+s").expect("no NUL"),
            std::ffi::CString::new(format).expect("no NUL"),
        ];
        let mut child_schema = RawArrowSchema::empty();
        child_schema.format = formats[1].as_ptr();
        child_schema.release = Some(keep_schema);
        let mut schema_children = [std::ptr::from_mut(&mut child_schema)];
        let mut root = RawArrowSchema::empty();
        root.format = formats[0].as_ptr();
        root.n_children = 1;
        root.children = schema_children.as_mut_ptr();
        root.release = Some(keep_schema);
        // SAFETY: `root` and everything it points at outlive `schema`, and
        // `keep_schema` frees nothing.
        let schema = unsafe { ArrowSchema::from_raw(root) };

        let mut child = RawArrowArray::empty();
        child.n_buffers = buffers;
        let mut array_children = [std::ptr::from_mut(&mut child)];
        let mut array = RawArrowArray::empty();
        array.n_children = 1;
        array.children = array_children.as_mut_ptr();
        // SAFETY: `array` mirrors `schema` and its child pointer is live.
        unsafe { layout_mismatch(&schema, &array) }
    }

    #[test]
    fn an_array_whose_buffer_count_contradicts_its_declared_format_is_found() {
        assert_eq!(mismatch("z", 3), None);
        assert_eq!(mismatch("u", 3), None);
        assert_eq!(mismatch("vz", 4), None);
        assert_eq!(mismatch("i", 2), None);
        let found = mismatch("z", 4).expect("BIGNUM before 1.5.5");
        assert!(
            found.contains("child 0") && found.contains("3 buffers"),
            "{found}"
        );
        assert!(mismatch("U", 2).is_some());
    }

    #[test]
    fn an_interval_exports_exactly_while_its_nanoseconds_fit_an_i64() {
        let edge = i64::MAX / 1000;
        assert!(interval_exports_exactly(edge));
        assert!(interval_exports_exactly(-edge));
        assert!(interval_exports_exactly(0));
        assert!(!interval_exports_exactly(edge + 1));
        assert!(!interval_exports_exactly(-edge - 1));
        assert!(!interval_exports_exactly(i64::MIN));
    }

    #[test]
    fn decimal128_holds_38_digits() {
        let max = 10_i128.pow(38) - 1;
        assert!(hugeint_fits_decimal38(max));
        assert!(hugeint_fits_decimal38(-max));
        assert!(!hugeint_fits_decimal38(max + 1));
        assert!(!hugeint_fits_decimal38(-max - 1));
        assert!(!hugeint_fits_decimal38(i128::MIN));
        assert!(uhugeint_fits_decimal38(max.unsigned_abs()));
        assert!(!uhugeint_fits_decimal38(max.unsigned_abs() + 1));
        assert!(!uhugeint_fits_decimal38(1 << 127));
        assert!(!uhugeint_fits_decimal38(u128::MAX));
    }

    #[test]
    fn a_decimal_format_is_d_colon() {
        assert!(is_decimal_format("d:38,0"));
        assert!(is_decimal_format("d:38,0,128"));
        assert!(!is_decimal_format("w:16"));
        assert!(!is_decimal_format("tin"));
        assert!(!is_decimal_format(""));
    }

    #[test]
    fn rules_apply_only_to_the_types_they_name() {
        let all = Rules {
            interval: true,
            hugeint: true,
            uhugeint: true,
        };
        let none = Rules {
            interval: false,
            hugeint: false,
            uhugeint: false,
        };
        for id in [TypeId::Interval, TypeId::HugeInt, TypeId::UHugeInt] {
            assert!(all.applies(Some(id)), "{id:?}");
            assert!(!none.applies(Some(id)), "{id:?}");
        }
        let only_hugeint = Rules {
            interval: false,
            hugeint: true,
            uhugeint: false,
        };
        assert!(only_hugeint.applies(Some(TypeId::HugeInt)));
        assert!(!only_hugeint.applies(Some(TypeId::UHugeInt)));
        assert!(!only_hugeint.applies(Some(TypeId::Interval)));
        for id in [
            Some(TypeId::BigInt),
            Some(TypeId::Decimal),
            Some(TypeId::List),
            None,
        ] {
            assert!(!all.applies(id), "{id:?}");
        }
    }

    #[test]
    fn child_rows_come_from_valid_parents_only() {
        let entries = [
            duckdb_list_entry {
                offset: 0,
                length: 2,
            },
            duckdb_list_entry {
                offset: 2,
                length: 0,
            },
            duckdb_list_entry {
                offset: 2,
                length: 3,
            },
        ];
        assert_eq!(
            list_child_rows(&entries, &[0, 1, 2], |_| true),
            [0, 1, 2, 3, 4]
        );
        assert_eq!(list_child_rows(&entries, &[0, 1, 2], |r| r != 2), [0, 1]);
        assert_eq!(list_child_rows(&entries, &[2], |_| true), [2, 3, 4]);
        assert_eq!(array_child_rows(3, &[0, 2], |_| true), [0, 1, 2, 6, 7, 8]);
        assert_eq!(array_child_rows(3, &[0, 2], |r| r == 2), [6, 7, 8]);
        assert_eq!(array_child_rows(0, &[0, 1], |_| true), [] as [usize; 0]);
    }
}
