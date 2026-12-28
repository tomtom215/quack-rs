// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Valid Arrow layouts `duckdbdata_chunk_from_arrow` imports wrongly,
//! refused by `data_chunk_from_arrow` (`src/arrow/import_layout.rs`;
//! `docs/upstream-duckdb-reports.md`, items 9 and 24 to 28), each next to a
//! neighbouring layout that `DuckDB` imports correctly and that must still be
//! accepted, with the values the Arrow specification gives.
//!
//! The arrays are built by hand: `DuckDB`'s own export never produces these
//! layouts, but other producers do (a slice of a nested array keeps its
//! offsets below the top level).

use std::any::Any;
use std::ffi::{c_void, CString};
use std::ptr;

use quack_rs::arrow::{
    data_chunk_from_arrow, schema_from_arrow, ArrowArray, ArrowSchema, RawArrowArray,
    RawArrowSchema,
};
use quack_rs::error_data::DuckDbErrorType;
use quack_rs::query::{OwnedConnection, OwnedDataChunk};

use super::Fixture;

unsafe extern "C" fn release_array(array: *mut RawArrowArray) {
    // SAFETY: called with a valid pointer; the specification requires the
    // callback to null its own `release`. The test owns every buffer.
    unsafe { (*array).release = None };
}

unsafe extern "C" fn release_schema(schema: *mut RawArrowSchema) {
    // SAFETY: as above.
    unsafe { (*schema).release = None };
}

/// A schema node that owns its strings and children.
#[allow(
    clippy::vec_box,
    reason = "each node is built boxed, and its parent's pointers are taken before the move into this vector"
)]
struct Sch {
    raw: RawArrowSchema,
    strings: [CString; 2],
    children: Vec<Box<Self>>,
    child_ptrs: Vec<*mut RawArrowSchema>,
    dictionary: Option<Box<Self>>,
    metadata: Vec<u8>,
}

#[allow(clippy::vec_box, reason = "as on `Sch`")]
fn sch(format: &str, children: Vec<Box<Sch>>) -> Box<Sch> {
    let strings = [
        CString::new(format).expect("format"),
        CString::new(format!("f{}", children.len())).expect("name"),
    ];
    let mut raw = RawArrowSchema::empty();
    raw.format = strings[0].as_ptr();
    raw.name = strings[1].as_ptr();
    raw.flags = 2; // nullable
    raw.release = Some(release_schema);
    let mut node = Box::new(Sch {
        raw,
        strings,
        children,
        child_ptrs: Vec::new(),
        dictionary: None,
        metadata: Vec::new(),
    });
    node.child_ptrs = node.children.iter_mut().map(|c| &raw mut c.raw).collect();
    node.raw.n_children = node.child_ptrs.len() as i64;
    node.raw.children = if node.child_ptrs.is_empty() {
        ptr::null_mut()
    } else {
        node.child_ptrs.as_mut_ptr()
    };
    node
}

/// `node` tagged with the Arrow extension type `name` (metadata in the C Data
/// Interface encoding: a pair count, then length-prefixed key and value).
fn extension(name: &str, mut node: Box<Sch>) -> Box<Sch> {
    let mut out = 1_i32.to_ne_bytes().to_vec();
    for part in ["ARROW:extension:name", name] {
        out.extend_from_slice(&i32::try_from(part.len()).expect("len").to_ne_bytes());
        out.extend_from_slice(part.as_bytes());
    }
    node.metadata = out;
    node.raw.metadata = node.metadata.as_ptr().cast();
    node
}

/// `node` with the field name `name`.
fn named(name: &str, mut node: Box<Sch>) -> Box<Sch> {
    node.strings[1] = CString::new(name).expect("name");
    node.raw.name = node.strings[1].as_ptr();
    node
}

fn dict_sch(indices: &str, values: Box<Sch>) -> Box<Sch> {
    let mut node = sch(indices, vec![]);
    node.dictionary = Some(values);
    node.raw.dictionary = &raw mut node.dictionary.as_mut().expect("just set").raw;
    node
}

/// An array node that owns its buffers and children.
#[allow(
    clippy::vec_box,
    reason = "each node is built boxed, and its parent's pointers are taken before the move into this vector"
)]
struct Arr {
    raw: RawArrowArray,
    data: Vec<Vec<u8>>,
    buffers: Vec<*const c_void>,
    children: Vec<Box<Self>>,
    child_ptrs: Vec<*mut RawArrowArray>,
    dictionary: Option<Box<Self>>,
}

/// `buffers[i]` empty means a null buffer.
#[allow(clippy::vec_box, reason = "as on `Arr`")]
fn arr(
    length: i64,
    offset: i64,
    null_count: i64,
    data: Vec<Vec<u8>>,
    children: Vec<Box<Arr>>,
) -> Box<Arr> {
    let mut raw = RawArrowArray::empty();
    raw.length = length;
    raw.offset = offset;
    raw.null_count = null_count;
    raw.release = Some(release_array);
    let mut node = Box::new(Arr {
        raw,
        data,
        buffers: Vec::new(),
        children,
        child_ptrs: Vec::new(),
        dictionary: None,
    });
    node.buffers = node
        .data
        .iter()
        .map(|b| {
            if b.is_empty() {
                ptr::null()
            } else {
                b.as_ptr().cast()
            }
        })
        .collect();
    node.raw.n_buffers = node.buffers.len() as i64;
    node.raw.buffers = node.buffers.as_mut_ptr();
    node.child_ptrs = node.children.iter_mut().map(|c| &raw mut c.raw).collect();
    node.raw.n_children = node.child_ptrs.len() as i64;
    node.raw.children = if node.child_ptrs.is_empty() {
        ptr::null_mut()
    } else {
        node.child_ptrs.as_mut_ptr()
    };
    node
}

fn with_dict(mut node: Box<Arr>, values: Box<Arr>) -> Box<Arr> {
    node.dictionary = Some(values);
    node.raw.dictionary = &raw mut node.dictionary.as_mut().expect("just set").raw;
    node
}

fn bytes<T: Copy>(v: &[T]) -> Vec<u8> {
    // SAFETY: `T` is a plain integer type here; its bytes are initialised.
    unsafe { std::slice::from_raw_parts(v.as_ptr().cast::<u8>(), std::mem::size_of_val(v)) }
        .to_vec()
}

/// A validity bitmap with bit `i` set for `valid[i]`.
fn bitmap(valid: &[bool]) -> Vec<u8> {
    let mut out = vec![0_u8; valid.len().div_ceil(8).max(1)];
    for (i, &v) in valid.iter().enumerate() {
        if v {
            out[i / 8] |= 1 << (i % 8);
        }
    }
    out
}

/// An `int32` array of `values` at `offset` (the values include the rows
/// before the offset).
fn ints(values: &[i32], offset: i64) -> Box<Arr> {
    arr(
        values.len() as i64 - offset,
        offset,
        0,
        vec![vec![], bytes(values)],
        vec![],
    )
}

/// Dictionary values `[5, 6]` with one padding element past their length:
/// `data_chunk_from_arrow`'s Safety section requires it when the indices can
/// be NULL (`DuckDB` reads a sentinel entry there, upstream item 29).
fn padded_dictionary() -> Box<Arr> {
    arr(2, 0, 0, vec![vec![], bytes(&[5_i32, 6, 0])], vec![])
}

fn connect(fx: &Fixture) -> OwnedConnection {
    // SAFETY: the fixture's database outlives the connection.
    unsafe { OwnedConnection::open(fx.db()) }.expect("connect")
}

/// Imports a one-column batch of `rows` rows whose column has `schema` and
/// `column`. The array records are returned with the chunk: the chunk reads
/// their buffers, so they must outlive it.
fn import_one(
    con: &OwnedConnection,
    schema: Box<Sch>,
    column: Box<Arr>,
    rows: i64,
) -> Result<(OwnedDataChunk, Vec<Box<dyn Any>>), String> {
    let root_schema = sch("+s", vec![schema]);
    // SAFETY: a bitwise copy of the record: `release_schema` frees nothing, so
    // the copy and the original may both be released, and `root_schema` owns
    // everything the record points at and is kept alive below.
    let mut schema = unsafe { ArrowSchema::from_raw(ptr::read(&raw const root_schema.raw)) };
    // SAFETY: `con` is live.
    let converted =
        unsafe { schema_from_arrow(con.as_raw(), &mut schema) }.map_err(|e| e.to_string())?;
    let root = arr(rows, 0, 0, vec![vec![]], vec![column]);
    // SAFETY: a bitwise copy of the record, as above: `release_array` frees
    // nothing, and `root` owns everything the record points at and is returned
    // with the chunk.
    let array = unsafe { ArrowArray::from_raw(ptr::read(&raw const root.raw)) };
    // SAFETY: `con` is live, `converted` came from it, and the array conforms
    // to the schema it was built with.
    let chunk = unsafe { data_chunk_from_arrow(con.as_raw(), array, &converted) }.map_err(|e| {
        assert_eq!(e.error_type(), DuckDbErrorType::InvalidInput, "{e}");
        e.to_string()
    })?;
    Ok((chunk, vec![Box::new(root), Box::new(root_schema)]))
}

/// The imported column's rows as text, through a table of `sql_type`.
fn render(con: &OwnedConnection, chunk: &OwnedDataChunk, sql_type: &str) -> Vec<String> {
    con.execute("DROP TABLE IF EXISTS layout").expect("drop");
    con.execute(&format!("CREATE TABLE layout (v {sql_type})"))
        .expect("create");
    // SAFETY: `con` is live and the table exists.
    let appender = unsafe { quack_rs::appender::Appender::new(con.as_raw(), None, c"layout") }
        .expect("appender");
    appender.append_chunk(chunk).expect("append");
    appender.close().expect("close");
    let mut result = con
        .query("SELECT COALESCE(v::VARCHAR, 'NULL') FROM layout ORDER BY rowid")
        .expect("select");
    let mut out = Vec::new();
    while let Some(chunk) = result.next_chunk().expect("fetch") {
        // SAFETY: one VARCHAR column.
        let reader = unsafe { chunk.reader(0) };
        for row in 0..chunk.size() {
            // SAFETY: `row < size`, and COALESCE made every row valid.
            out.push(unsafe { reader.read_str(row) }.to_owned());
        }
    }
    out
}

fn refused(result: Result<(OwnedDataChunk, Vec<Box<dyn Any>>), String>, what: &str) {
    match result {
        Ok(_) => panic!("imported: {what}"),
        Err(message) => assert!(message.contains(what), "{message}"),
    }
}

fn imports(
    con: &OwnedConnection,
    schema: Box<Sch>,
    column: Box<Arr>,
    rows: i64,
    sql_type: &str,
) -> Vec<String> {
    let (chunk, _keep) =
        import_one(con, schema, column, rows).expect("a layout DuckDB imports correctly");
    render(con, &chunk, sql_type)
}

/// A struct with an offset inside a list: `DuckDB` drops the struct's offset.
/// The same rows with the offset on the struct's field instead import right.
#[test]
fn a_struct_with_an_offset_inside_a_list_is_refused() {
    let fx = Fixture::open();
    let con = connect(&fx);
    let schema = || sch("+l", vec![sch("+s", vec![named("a", sch("i", vec![]))])]);
    let data = [0, 1, 2, 30, 40, 50, 60];
    let list = |struct_offset, int_offset| {
        arr(
            2,
            0,
            0,
            vec![vec![], bytes(&[0_i32, 2, 4])],
            vec![arr(
                4,
                struct_offset,
                0,
                vec![vec![]],
                vec![ints(&data, int_offset)],
            )],
        )
    };
    refused(
        import_one(&con, schema(), list(3, 0), 2),
        "list child: field 0",
    );
    assert_eq!(
        imports(&con, schema(), list(0, 3), 2, "STRUCT(a INTEGER)[]"),
        ["[{'a': 30}, {'a': 40}]", "[{'a': 50}, {'a': 60}]"]
    );
}

/// A struct inside a struct whose offset is not zero: the inner struct's
/// fields get only the inner offset.
#[test]
fn a_struct_inside_a_struct_with_an_offset_is_refused() {
    let fx = Fixture::open();
    let con = connect(&fx);
    let schema = || {
        sch(
            "+s",
            vec![named("a", sch("+s", vec![named("b", sch("i", vec![]))]))],
        )
    };
    let data = [10, 20, 30, 40, 50];
    let column = |outer, inner| {
        arr(
            3,
            outer,
            0,
            vec![vec![]],
            vec![arr(5 - inner, inner, 0, vec![vec![]], vec![ints(&data, 0)])],
        )
    };
    refused(
        import_one(&con, schema(), column(2, 0), 3),
        "field 0: field 0",
    );
    assert_eq!(
        imports(
            &con,
            schema(),
            column(0, 2),
            3,
            "STRUCT(a STRUCT(b INTEGER))"
        ),
        ["{'a': {'b': 30}}", "{'a': {'b': 40}}", "{'a': {'b': 50}}"]
    );
}

/// A sparse union with an offset: its members are converted from row 0. The
/// same rows with the offset on the members import right.
#[test]
fn a_union_with_an_offset_is_refused() {
    let fx = Fixture::open();
    let con = connect(&fx);
    let schema = || {
        sch(
            "+us:0,1",
            vec![named("a", sch("i", vec![])), named("b", sch("i", vec![]))],
        )
    };
    let members = |offset| {
        vec![
            ints(&[0, 100, 0, 102], offset),
            ints(&[0, 0, 11, 0], offset),
        ]
    };
    let union = |union_offset, member_offset, ids: &[i8]| {
        arr(3, union_offset, 0, vec![bytes(ids)], members(member_offset))
    };
    refused(
        import_one(&con, schema(), union(1, 0, &[0, 0, 1, 0]), 3),
        "member 0",
    );
    assert_eq!(
        imports(
            &con,
            schema(),
            union(0, 1, &[0, 1, 0]),
            3,
            "UNION(a INTEGER, b INTEGER)"
        ),
        ["100", "11", "102"]
    );
}

/// A sparse union whose `+us:` codes are not `0, 1`: `DuckDB` uses the codes
/// as member indices.
#[test]
fn a_union_with_recoded_type_ids_is_refused() {
    let fx = Fixture::open();
    let con = connect(&fx);
    let union = || {
        arr(
            2,
            0,
            0,
            vec![bytes(&[1_i8, 0])],
            vec![ints(&[1, 2], 0), ints(&[3, 4], 0)],
        )
    };
    refused(
        import_one(
            &con,
            sch(
                "+us:1,0",
                vec![named("a", sch("i", vec![])), named("b", sch("i", vec![]))],
            ),
            union(),
            2,
        ),
        "type codes",
    );
    assert_eq!(
        imports(
            &con,
            sch(
                "+us:0,1",
                vec![named("a", sch("i", vec![])), named("b", sch("i", vec![]))]
            ),
            union(),
            2,
            "UNION(a INTEGER, b INTEGER)"
        ),
        ["3", "2"]
    );
}

/// A dictionary with NULLs under a list that starts past element 0: its
/// validity is read without the list's offset.
#[test]
fn a_dictionary_with_nulls_under_a_list_starting_past_zero_is_refused() {
    let fx = Fixture::open();
    let con = connect(&fx);
    let schema = || sch("+l", vec![dict_sch("i", sch("i", vec![]))]);
    let list = |nulls: bool| {
        let valid = [true, true, true, !nulls];
        let dict = arr(
            4,
            0,
            i64::from(nulls),
            vec![bitmap(&valid), bytes(&[0_i32, 0, 1, 1])],
            vec![],
        );
        arr(
            1,
            0,
            0,
            vec![vec![], bytes(&[2_i32, 4])],
            vec![with_dict(dict, padded_dictionary())],
        )
    };
    refused(
        import_one(&con, schema(), list(true), 1),
        "validity of dictionary indices",
    );
    assert_eq!(
        imports(&con, schema(), list(false), 1, "INTEGER[]"),
        ["[6, 6]"]
    );
}

/// A run-end-encoded array with NULL values under an offset struct: the
/// values' validity is read from the struct's offset, not run 0.
#[test]
fn a_run_end_encoded_array_below_an_offset_is_refused() {
    let fx = Fixture::open();
    let con = connect(&fx);
    let schema = || {
        sch(
            "+s",
            vec![sch(
                "+r",
                vec![
                    named("run_ends", sch("i", vec![])),
                    named("values", sch("i", vec![])),
                ],
            )],
        )
    };
    let column = |offset| {
        let values = arr(
            2,
            0,
            1,
            vec![bitmap(&[false, true]), bytes(&[0_i32, 20])],
            vec![],
        );
        let ree = arr(4, 0, 0, vec![], vec![ints(&[2, 4], 0), values]);
        arr(2, offset, 0, vec![vec![]], vec![ree])
    };
    refused(
        import_one(&con, schema(), column(2), 2),
        "run-end-encoded array's values",
    );
    assert_eq!(
        imports(&con, schema(), column(0), 2, "STRUCT(f2 INTEGER)"),
        ["{'f2': NULL}", "{'f2': NULL}"]
    );
}

/// A dictionary-encoded child of a fixed-size list that is a MAP value:
/// `DuckDB` verifies the map by flattening the fixed-size list over its
/// vector's capacity (which the map over-allocates to the chunk size), reading
/// the dictionary index selection vector past the elements the conversion set
/// (a heap over-read; a crash on 1.5.0-1.5.2, an `ASan` report on 1.5.5 --- upstream
/// item 24). A plain integer value in the same shape imports.
#[test]
fn a_dictionary_fixed_list_map_value_is_refused() {
    let fx = Fixture::open();
    let con = connect(&fx);
    // MAP(INTEGER, INTEGER[3]); the value's INTEGER child is dict-encoded.
    let value_sch = |dict: bool| {
        let item = if dict {
            dict_sch("i", sch("i", vec![]))
        } else {
            sch("i", vec![])
        };
        named("value", sch("+w:3", vec![named("item", item)]))
    };
    let schema = |dict: bool| {
        sch(
            "+m",
            vec![sch(
                "+s",
                vec![named("key", sch("i", vec![])), value_sch(dict)],
            )],
        )
    };
    // One row of 10 entries, then 21 empty rows: 22 rows, chunk capacity 22,
    // but the value fixed-list holds 10 rows -> the map over-allocates it.
    let column = |dict: bool| {
        let item = if dict {
            with_dict(
                arr(30, 0, 0, vec![vec![], bytes(&[0_i32; 30])], vec![]),
                arr(1, 0, 0, vec![vec![], bytes(&[7_i32])], vec![]),
            )
        } else {
            arr(
                30,
                0,
                0,
                vec![vec![], bytes(&(0..30).collect::<Vec<i32>>())],
                vec![],
            )
        };
        let value = arr(10, 0, 0, vec![vec![]], vec![item]);
        let key = arr(
            10,
            0,
            0,
            vec![vec![], bytes(&(0..10).collect::<Vec<i32>>())],
            vec![],
        );
        let entries = arr(10, 0, 0, vec![vec![]], vec![key, value]);
        let mut offs = vec![0_i32];
        offs.extend(std::iter::repeat_n(10, 22));
        arr(22, 0, 0, vec![vec![], bytes(&offs)], vec![entries])
    };
    refused(
        import_one(&con, schema(true), column(true), 22),
        "under a MAP",
    );
    // The same map with a plain integer value imports.
    assert_eq!(
        imports(
            &con,
            schema(false),
            column(false),
            22,
            "MAP(INTEGER, INTEGER[3])"
        )
        .len(),
        22
    );
}

/// A list `DuckDB` converts as zero rows reads its child as a plain array,
/// whatever its offsets say (upstream item 24). An inner list of no rows under
/// an empty outer row, whose one offset is 5, with a run-end-encoded child
/// crashed the import (SIGSEGV in `DirectConversion` on 1.5.5): the walk took
/// the list for non-empty because its offset was not 0. A plain child in the
/// same place imports.
#[test]
fn a_run_end_child_of_a_zero_row_list_is_refused_whatever_its_offsets() {
    let fx = Fixture::open();
    let con = connect(&fx);
    let schema = |child: Box<Sch>| sch("+l", vec![sch("+l", vec![child])]);
    let ree_schema = || {
        sch(
            "+r",
            vec![
                named("run_ends", sch("i", vec![])),
                named("values", sch("i", vec![])),
            ],
        )
    };
    let column = |first: i32, child: Box<Arr>| {
        let inner = arr(0, 0, 0, vec![vec![], bytes(&[first])], vec![child]);
        arr(1, 0, 0, vec![vec![], bytes(&[0_i32, 0])], vec![inner])
    };
    let ree = || {
        let values = arr(1, 0, 0, vec![vec![], bytes(&[42_i32])], vec![]);
        arr(5, 0, 0, vec![], vec![ints(&[5], 0), values])
    };
    for first in [0, 5] {
        refused(
            import_one(&con, schema(ree_schema()), column(first, ree()), 1),
            "where DuckDB reads a plain one",
        );
    }
    assert_eq!(
        imports(
            &con,
            schema(sch("i", vec![])),
            column(5, ints(&[1, 2, 3, 4, 5], 0)),
            1,
            "INTEGER[][]"
        ),
        ["[]"]
    );
}

/// List views that overlap: `DuckDB` scans `sum(sizes)` elements from the
/// lowest offset, past the child. Views that leave no gap import right.
#[test]
fn overlapping_list_views_are_refused() {
    let fx = Fixture::open();
    let con = connect(&fx);
    let schema = || sch("+vl", vec![sch("i", vec![])]);
    let view = |offsets: &[i32], sizes: &[i32]| {
        arr(
            2,
            0,
            0,
            vec![vec![], bytes(offsets), bytes(sizes)],
            vec![ints(&[1, 2, 3], 0)],
        )
    };
    refused(
        import_one(&con, schema(), view(&[0, 0], &[3, 3]), 2),
        "past its child",
    );
    refused(
        import_one(&con, schema(), view(&[0, 2], &[1, 1]), 2),
        "overlap or leave gaps",
    );
    assert_eq!(
        imports(&con, schema(), view(&[2, 0], &[1, 2]), 2, "INTEGER[]"),
        ["[3]", "[1, 2]"]
    );
    // LOW-01: valid ListView whose row 0 is empty (`size == 0`) with a non-zero
    // offset on row 1 must not falsely seed `lowest` from row 0's offset.
    let view4 = |offsets: &[i32], sizes: &[i32]| {
        arr(
            2,
            0,
            0,
            vec![vec![], bytes(offsets), bytes(sizes)],
            vec![ints(&[10, 20, 30, 40], 0)],
        )
    };
    assert_eq!(
        imports(&con, schema(), view4(&[0, 2], &[0, 2]), 2, "INTEGER[]"),
        ["[]", "[30, 40]"]
    );
}

/// A dictionary of more than 2048 rows under a struct with NULL rows: the
/// struct's NULLs are copied into a 2048-row mask past a heap buffer.
#[test]
fn a_dictionary_under_null_struct_rows_past_2048_is_refused() {
    let fx = Fixture::open();
    let con = connect(&fx);
    let schema = || sch("+s", vec![dict_sch("i", sch("i", vec![]))]);
    let column = |rows: usize| {
        let valid: Vec<bool> = (0..rows).map(|i| i % 3 != 0).collect();
        let dict = arr(
            rows as i64,
            0,
            0,
            vec![vec![], bytes(&vec![1_i32; rows])],
            vec![],
        );
        arr(
            rows as i64,
            0,
            rows.div_ceil(3) as i64,
            vec![bitmap(&valid)],
            vec![with_dict(dict, padded_dictionary())],
        )
    };
    refused(
        import_one(&con, schema(), column(4096), 4096),
        "2048-row mask",
    );
    let rendered = imports(&con, schema(), column(2048), 2048, "STRUCT(f0 INTEGER)");
    assert_eq!(rendered.len(), 2048);
    assert_eq!(rendered[0], "NULL");
    assert_eq!(rendered[1], "{'f0': 6}");
}

/// A dictionary whose values are dictionary-encoded: both share one cache.
#[test]
fn a_nested_dictionary_is_refused() {
    let fx = Fixture::open();
    let con = connect(&fx);
    let inner = with_dict(
        arr(2, 0, 0, vec![vec![], bytes(&[1_i32, 0])], vec![]),
        ints(&[5, 6], 0),
    );
    let outer = with_dict(
        arr(2, 0, 0, vec![vec![], bytes(&[0_i32, 1])], vec![]),
        inner,
    );
    refused(
        import_one(
            &con,
            dict_sch("i", dict_sch("i", sch("i", vec![]))),
            outer,
            2,
        ),
        "shares one dictionary cache",
    );
}

/// A null-type field inside a struct imports as a constant vector, which the
/// readers would index as flat; the column is flattened, so every row reads
/// NULL.
#[test]
fn null_type_children_read_null_in_every_row() {
    let fx = Fixture::open();
    let con = connect(&fx);
    let null_field = arr(3, 0, 3, vec![], vec![]);
    let column = arr(3, 0, 0, vec![vec![]], vec![null_field, ints(&[1, 2, 3], 0)]);
    let (chunk, _keep) = import_one(
        &con,
        sch("+s", vec![sch("n", vec![]), sch("i", vec![])]),
        column,
        3,
    )
    .expect("import");
    // SAFETY: column 0 is a two-field struct; the chunk outlives the reader.
    let field = unsafe { chunk.struct_field_reader(0, 0) };
    for row in 0..3 {
        // SAFETY: `row < 3`.
        assert!(!unsafe { field.is_valid(row) }, "row {row}");
    }
}

/// `null_count = -1` ("not computed") where `DuckDB` reads it two ways: a
/// dictionary's NULL rows came back as values (a garbage integer from past
/// the dictionary), and a union's type ids were read as a validity bitmap
/// (every row NULL). Both are refused; the same arrays with the true count
/// import right (upstream items 31 and 32).
#[test]
fn an_unknown_null_count_duckdb_misreads_is_refused() {
    let fx = Fixture::open();
    let con = connect(&fx);
    let dict_schema = || dict_sch("i", sch("i", vec![]));
    let dict = |nulls| {
        let indices = arr(
            3,
            0,
            nulls,
            vec![vec![0b101], bytes(&[0_i32, 1, 1])],
            vec![],
        );
        with_dict(indices, padded_dictionary())
    };
    refused(
        import_one(&con, dict_schema(), dict(-1), 3),
        "null_count -1",
    );
    assert_eq!(
        imports(&con, dict_schema(), dict(1), 3, "INTEGER"),
        ["5", "NULL", "6"]
    );

    let union_schema = || {
        sch(
            "+us:0,1",
            vec![named("a", sch("i", vec![])), named("b", sch("i", vec![]))],
        )
    };
    let union = |nulls| {
        arr(
            2,
            0,
            nulls,
            vec![bytes(&[0_i8, 1])],
            vec![ints(&[1, 2], 0), ints(&[3, 4], 0)],
        )
    };
    refused(import_one(&con, union_schema(), union(-1), 2), "type ids");
    assert_eq!(
        imports(
            &con,
            union_schema(),
            union(0),
            2,
            "UNION(a INTEGER, b INTEGER)"
        ),
        ["1", "4"]
    );
}

/// `geoarrow.wkb` is converted by copying its storage into one vector of
/// `DuckDB`'s standard size (2048) before the cast to `GEOMETRY`: a batch of
/// 4096 points wrote past it (heap corruption or SIGSEGV). Refused past 2048
/// rows; 2048 import right.
#[test]
fn a_geoarrow_column_of_more_than_2048_rows_is_refused() {
    let fx = Fixture::open();
    let con = connect(&fx);
    let schema = || extension("geoarrow.wkb", sch("z", vec![]));
    let points = |rows: usize| {
        // WKB POINT(i 0): byte order, type 1, then x and y as f64.
        let mut data = Vec::new();
        let mut offsets = vec![0_i32];
        for i in 0..rows {
            data.push(1_u8);
            data.extend_from_slice(&1_u32.to_le_bytes());
            data.extend_from_slice(&f64::from(u32::try_from(i).expect("fits")).to_le_bytes());
            data.extend_from_slice(&0_f64.to_le_bytes());
            offsets.push(i32::try_from(data.len()).expect("fits"));
        }
        arr(
            rows as i64,
            0,
            0,
            vec![vec![], bytes(&offsets), data],
            vec![],
        )
    };
    refused(
        import_one(&con, schema(), points(4096), 4096),
        "geoarrow.wkb",
    );
    let rendered = imports(&con, schema(), points(2048), 2048, "GEOMETRY");
    assert_eq!(rendered.len(), 2048);
    assert_eq!(rendered[2047], "POINT (2047 0)");
}

/// `DuckDB` reads a fixed-size list's size with `std::stoi`, which stops at
/// the first non-digit and skips leading blanks and a `+`: `+w:2x` is an
/// `INTEGER[2]` to it. quack-rs parsed the size strictly, took `+w:2x` for a
/// leaf and skipped the checks below it, so the fixed-size list → struct →
/// dictionary layout refused under `+w:2` got through under `+w:2x`.
#[test]
fn a_fixed_size_list_format_is_read_as_duckdb_reads_it() {
    let fx = Fixture::open();
    let con = connect(&fx);
    let rendered = imports(
        &con,
        sch("+w:2x", vec![sch("i", vec![])]),
        arr(2, 0, 0, vec![vec![]], vec![ints(&[1, 2, 3, 4], 0)]),
        2,
        "INTEGER[2]",
    );
    assert_eq!(rendered, ["[1, 2]", "[3, 4]"]);

    let rows = 1500_usize;
    for format in ["+w:2", "+w:2x", "+w: 2", "+w:+2"] {
        let valid: Vec<bool> = (0..rows).map(|i| i % 3 != 0).collect();
        let indices = arr(
            (2 * rows) as i64,
            0,
            0,
            vec![vec![], bytes(&vec![1_i32; 2 * rows])],
            vec![],
        );
        let strukt = arr(
            (2 * rows) as i64,
            0,
            0,
            vec![vec![]],
            vec![with_dict(indices, padded_dictionary())],
        );
        let list = arr(
            rows as i64,
            0,
            rows.div_ceil(3) as i64,
            vec![bitmap(&valid)],
            vec![strukt],
        );
        refused(
            import_one(
                &con,
                sch(
                    format,
                    vec![sch("+s", vec![dict_sch("i", sch("i", vec![]))])],
                ),
                list,
                rows as i64,
            ),
            "2048-row mask",
        );
    }
}

// ─── Bounds DuckDB takes on trust (FFI-1) ────────────────────────────────────

/// Imports `column`, which must be refused with `what`. Imported instead, its
/// rows are first read back, as the extension would read them: for these
/// layouts that read is out of bounds (before they were refused, a list
/// offset of -5 made it a SIGSEGV on 1.5.6 and 2.0.0, reviewer `ffi`), so
/// the test fails with the signal the defect causes rather than a tidy panic.
fn refused_before_read(
    con: &OwnedConnection,
    schema: Box<Sch>,
    column: Box<Arr>,
    rows: i64,
    sql_type: &str,
    what: &str,
) {
    match import_one(con, schema, column, rows) {
        Ok((chunk, _keep)) => {
            let read = render(con, &chunk, sql_type);
            panic!("imported, and read back as {read:?}: {what}");
        }
        Err(message) => assert!(message.contains(what), "{what}: {message}"),
    }
}

/// A list's offsets that are negative, decreasing or past its child, for
/// `+l`, `+L` and `+m`; a fixed-size list's child shorter than its rows; and
/// a dictionary index past the dictionary: `DuckDB` imports each without a
/// check and reads it out of bounds later. Each is refused before `DuckDB`
/// sees it, beside a neighbouring valid layout that imports with the values
/// the Arrow specification gives.
#[test]
fn list_offsets_and_indices_outside_their_child_are_refused_before_duckdb_reads_them() {
    let fx = Fixture::open();
    let con = connect(&fx);
    let child = || ints(&[1, 2, 3, 4], 0);
    let narrow = |offsets: &[i32]| {
        let rows = offsets.len() as i64 - 1;
        arr(rows, 0, 0, vec![vec![], bytes(offsets)], vec![child()])
    };
    let list = || sch("+l", vec![sch("i", vec![])]);
    assert_eq!(
        imports(&con, list(), narrow(&[0, 2, 4]), 2, "INTEGER[]"),
        ["[1, 2]", "[3, 4]"]
    );
    for (offsets, what) in [
        (&[-5, -3][..], "list offset -5 of row 0 is negative"),
        (&[2, 9], "past the child's 4 element(s)"),
        (&[0, 9, 2], "decrease from 9 to 2 at row 1"),
    ] {
        let rows = offsets.len() as i64 - 1;
        refused_before_read(&con, list(), narrow(offsets), rows, "INTEGER[]", what);
    }

    let large = |offsets: &[i64]| arr(1, 0, 0, vec![vec![], bytes(offsets)], vec![child()]);
    let large_list = || sch("+L", vec![sch("i", vec![])]);
    assert_eq!(
        imports(&con, large_list(), large(&[1, 4]), 1, "INTEGER[]"),
        ["[2, 3, 4]"]
    );
    refused_before_read(
        &con,
        large_list(),
        large(&[-6, -2]),
        1,
        "INTEGER[]",
        "list offset -6 of row 0 is negative",
    );

    let map = |end: i32| {
        let entries = arr(4, 0, 0, vec![vec![]], vec![child(), child()]);
        arr(1, 0, 0, vec![vec![], bytes(&[0_i32, end])], vec![entries])
    };
    let map_schema = || {
        sch(
            "+m",
            vec![sch(
                "+s",
                vec![
                    named("key", sch("i", vec![])),
                    named("value", sch("i", vec![])),
                ],
            )],
        )
    };
    assert_eq!(
        imports(&con, map_schema(), map(2), 1, "MAP(INTEGER, INTEGER)"),
        ["{1=1, 2=2}"]
    );
    refused_before_read(
        &con,
        map_schema(),
        map(9),
        1,
        "MAP(INTEGER, INTEGER)",
        "past the child's 4 element(s)",
    );

    let fixed = |child: Box<Arr>| arr(2, 0, 0, vec![vec![]], vec![child]);
    let fixed_schema = || sch("+w:3", vec![sch("i", vec![])]);
    assert_eq!(
        imports(
            &con,
            fixed_schema(),
            fixed(ints(&[1, 2, 3, 4, 5, 6], 0)),
            2,
            "INTEGER[3]"
        ),
        ["[1, 2, 3]", "[4, 5, 6]"]
    );
    refused_before_read(
        &con,
        fixed_schema(),
        fixed(ints(&[1, 2, 3, 4, 5], 0)),
        2,
        "INTEGER[3]",
        "the array has 5 row(s), but its parent reads 6 row(s) of it",
    );

    let indices = |values: &[i32]| {
        with_dict(
            arr(2, 0, 0, vec![vec![], bytes(values)], vec![]),
            padded_dictionary(),
        )
    };
    let dict_schema = || dict_sch("i", sch("i", vec![]));
    assert_eq!(
        imports(&con, dict_schema(), indices(&[1, 0]), 2, "INTEGER"),
        ["6", "5"]
    );
    refused_before_read(
        &con,
        dict_schema(),
        indices(&[0, 100_000]),
        2,
        "INTEGER",
        "dictionary index 100000 at row 1 is outside the dictionary's 2 value(s)",
    );
}
