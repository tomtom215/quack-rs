// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

use super::*;
use std::ffi::c_void;

/// An Arrow array under construction that owns its buffers and children, so
/// the raw pointers it hands out stay valid while it lives. Boxed so that
/// moving a node does not move the records its parent points at.
#[allow(
    clippy::vec_box,
    reason = "each node is built boxed, and its parent's pointers are taken before the move into this vector"
)]
struct Node {
    raw: RawArrowArray,
    data: Vec<Vec<u8>>,
    buffers: Vec<*const c_void>,
    children: Vec<Box<Self>>,
    child_ptrs: Vec<*mut RawArrowArray>,
    dictionary: Option<Box<Self>>,
}

impl Node {
    fn new(length: i64, offset: i64, null_count: i64, data: Vec<Vec<u8>>) -> Box<Self> {
        let mut raw = RawArrowArray::empty();
        raw.length = length;
        raw.offset = offset;
        raw.null_count = null_count;
        let mut node = Box::new(Self {
            raw,
            data,
            buffers: Vec::new(),
            children: Vec::new(),
            child_ptrs: Vec::new(),
            dictionary: None,
        });
        node.buffers = node
            .data
            .iter()
            .map(|b| {
                if b.is_empty() {
                    std::ptr::null()
                } else {
                    b.as_ptr().cast()
                }
            })
            .collect();
        node.raw.n_buffers = i64::try_from(node.buffers.len()).expect("buffer count");
        node.raw.buffers = node.buffers.as_mut_ptr();
        node
    }

    #[allow(clippy::vec_box, reason = "as on `Node`")]
    fn with_children(mut self: Box<Self>, children: Vec<Box<Self>>) -> Box<Self> {
        self.children = children;
        self.child_ptrs = self.children.iter_mut().map(|c| &raw mut c.raw).collect();
        self.raw.n_children = i64::try_from(self.child_ptrs.len()).expect("child count");
        self.raw.children = self.child_ptrs.as_mut_ptr();
        self
    }

    fn with_dictionary(mut self: Box<Self>, dictionary: Box<Self>) -> Box<Self> {
        self.dictionary = Some(dictionary);
        self.raw.dictionary = &raw mut self.dictionary.as_mut().expect("just set").raw;
        self
    }
}

fn i32s(values: &[i32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_ne_bytes()).collect()
}

/// An all-valid validity bitmap (the null count decides whether it is read).
fn bits(rows: usize) -> Vec<u8> {
    vec![0xFF; rows.div_ceil(8).max(1)]
}

fn leaf() -> Shape {
    Shape {
        kind: Kind::Leaf,
        children: vec![],
        dictionary: None,
        indices: None,
    }
}

/// A dictionary-encoded node with 32-bit indices over `values`.
fn dictionary_of(values: Shape) -> Shape {
    Shape {
        kind: Kind::Leaf,
        children: vec![],
        dictionary: Some(Box::new(values)),
        indices: Some(Indices::I32),
    }
}

fn of(kind: Kind, children: Vec<Shape>) -> Shape {
    Shape {
        kind,
        children,
        dictionary: None,
        indices: None,
    }
}

fn ints(length: i64, offset: i64) -> Box<Node> {
    let n = usize::try_from(length + offset).unwrap_or(0);
    Node::new(length, offset, 0, vec![vec![], i32s(&vec![7; n])])
}

/// One column, checked as the child of a record batch of `rows` rows.
fn check_column(rows: i64, column: Box<Node>, shape: Shape) -> Result<(), String> {
    let batch = Node::new(rows, 0, 0, vec![vec![]]).with_children(vec![column]);
    // SAFETY: `batch` owns every buffer and child it points at, and each
    // node matches `shape`.
    unsafe { check(&batch.raw, &[shape], 2048) }
}

#[test]
fn formats_map_to_the_kinds_duckdb_reads() {
    assert_eq!(kind_of("i", 0, None), Kind::Leaf);
    assert_eq!(kind_of("n", 0, None), Kind::Null);
    assert_eq!(kind_of("+s", 2, None), Kind::Struct);
    assert_eq!(
        kind_of("+l", 1, None),
        Kind::List {
            wide: false,
            map: false
        }
    );
    assert_eq!(
        kind_of("+m", 1, None),
        Kind::List {
            wide: false,
            map: true
        }
    );
    assert_eq!(
        kind_of("+L", 1, None),
        Kind::List {
            wide: true,
            map: false
        }
    );
    assert_eq!(kind_of("+vl", 1, None), Kind::ListView { wide: false });
    assert_eq!(kind_of("+vL", 1, None), Kind::ListView { wide: true });
    assert_eq!(kind_of("+w:4", 1, None), Kind::FixedList(4));
    assert_eq!(kind_of("+w:x", 1, None), Kind::Leaf);
    // `DuckDB` parses the size with `std::stoi`.
    for size in ["2x", " 2", "\t+2", "+2", "02", "2 "] {
        assert_eq!(
            kind_of(&format!("+w:{size}"), 1, None),
            Kind::FixedList(2),
            "{size:?}"
        );
    }
    for size in ["", "-2", "x2", "+-2", "99999999999"] {
        assert_eq!(
            kind_of(&format!("+w:{size}"), 1, None),
            Kind::Leaf,
            "{size:?}"
        );
    }
    assert_eq!(kind_of("+r", 2, None), Kind::RunEnd);
    assert_eq!(kind_of("+us:0,1", 2, None), Kind::SparseUnion);
    assert_eq!(kind_of("+us:1,0", 2, None), Kind::RecodedUnion);
    assert_eq!(
        kind_of("+us:0,1", 3, None),
        Kind::RecodedUnion,
        "fewer codes than members"
    );
    assert_eq!(kind_of("+us:0,2", 2, None), Kind::RecodedUnion);
}

#[test]
fn a_struct_inside_a_struct_with_an_offset_is_refused() {
    let shape = of(Kind::Struct, vec![of(Kind::Struct, vec![leaf()])]);
    let outer = |offset| {
        Node::new(3, offset, 0, vec![vec![]]).with_children(vec![
            Node::new(5, 0, 0, vec![vec![]]).with_children(vec![ints(5, 0)])
        ])
    };
    assert_eq!(check_column(3, outer(0), shape.clone()), Ok(()));
    let err = check_column(3, outer(2), shape).expect_err("the outer offset is dropped");
    assert!(
        err.contains("column 0: field 0: field 0: rows would be read"),
        "{err}"
    );
}

#[test]
fn a_struct_with_an_offset_inside_a_list_is_refused() {
    let shape = of(
        Kind::List {
            wide: false,
            map: false,
        },
        vec![of(Kind::Struct, vec![leaf()])],
    );
    let list = |offset| {
        Node::new(2, 0, 0, vec![vec![], i32s(&[0, 2, 4])]).with_children(vec![Node::new(
            4,
            offset,
            0,
            vec![vec![]],
        )
        .with_children(vec![ints(7, 0)])])
    };
    assert_eq!(check_column(2, list(0), shape.clone()), Ok(()));
    let err = check_column(2, list(3), shape).expect_err("the struct's offset is dropped");
    assert!(err.contains("list child: field 0"), "{err}");
}

#[test]
fn a_union_with_an_offset_or_recoded_type_ids_is_refused() {
    let shape = |kind| of(kind, vec![leaf(), leaf()]);
    let union = |offset| {
        Node::new(3, offset, 0, vec![vec![0, 1, 0, 1]]).with_children(vec![ints(4, 0), ints(4, 0)])
    };
    assert_eq!(check_column(3, union(0), shape(Kind::SparseUnion)), Ok(()));
    let err = check_column(3, union(1), shape(Kind::SparseUnion)).expect_err("offset");
    assert!(err.contains("member 0"), "{err}");
    let err = check_column(3, union(0), shape(Kind::RecodedUnion)).expect_err("codes");
    assert!(err.contains("type codes"), "{err}");
}

#[test]
fn overlapping_or_gapped_list_views_are_refused() {
    let shape = of(Kind::ListView { wide: false }, vec![leaf()]);
    let view = |offsets: &[i32], sizes: &[i32], child: i64| {
        Node::new(2, 0, 0, vec![vec![], i32s(offsets), i32s(sizes)])
            .with_children(vec![ints(child, 0)])
    };
    assert_eq!(
        check_column(2, view(&[0, 2], &[2, 1], 3), shape.clone()),
        Ok(())
    );
    let err = check_column(2, view(&[0, 0], &[3, 3], 3), shape.clone()).expect_err("overlap");
    assert!(err.contains("past its child"), "{err}");
    let err = check_column(2, view(&[0, 2], &[1, 1], 3), shape).expect_err("gap");
    assert!(err.contains("overlap or leave gaps"), "{err}");
}

#[test]
fn dictionaries_duckdb_imports_wrongly_are_refused() {
    let dict_shape = dictionary_of(leaf());
    let dict = |length, offset, nulls| {
        Node::new(
            length,
            offset,
            nulls,
            vec![bits(4200), i32s(&vec![0; 4200])],
        )
        .with_dictionary(ints(1, 0))
    };
    // Under a list starting past element 0, with NULLs: validity offset lost.
    let in_list = of(
        Kind::List {
            wide: false,
            map: false,
        },
        vec![dict_shape.clone()],
    );
    let list = |nulls| {
        Node::new(1, 0, 0, vec![vec![], i32s(&[2, 4])]).with_children(vec![dict(4, 0, nulls)])
    };
    assert_eq!(check_column(1, list(0), in_list.clone()), Ok(()));
    let err = check_column(1, list(1), in_list).expect_err("validity offset");
    assert!(err.contains("validity of dictionary indices"), "{err}");
    // More rows than the mask holds, with NULLs of its own or its struct's.
    assert_eq!(
        check_column(4096, dict(4096, 0, 0), dict_shape.clone()),
        Ok(())
    );
    let err = check_column(4096, dict(4096, 0, 1), dict_shape.clone()).expect_err("own NULLs");
    assert!(err.contains("2048-row mask"), "{err}");
    let in_struct = of(Kind::Struct, vec![dict_shape.clone()]);
    let strukt = Node::new(4096, 0, 1, vec![bits(4096)]).with_children(vec![dict(4096, 0, 0)]);
    let err = check_column(4096, strukt, in_struct).expect_err("struct NULLs");
    assert!(err.contains("enclosing struct"), "{err}");
    // A dictionary of dictionaries.
    let nested = dictionary_of(dict_shape);
    let node = Node::new(1, 0, 0, vec![vec![], i32s(&[0])]).with_dictionary(dict(1, 0, 0));
    let err = check_column(1, node, nested).expect_err("nested dictionary");
    assert!(err.contains("shares one dictionary cache"), "{err}");
}

#[test]
fn run_end_encoding_duckdb_reads_wrongly_is_refused() {
    let ree_shape = of(Kind::RunEnd, vec![leaf(), leaf()]);
    let ree = |value_nulls| {
        Node::new(3, 0, 0, vec![]).with_children(vec![
            Node::new(1, 0, 0, vec![vec![], i32s(&[3])]),
            Node::new(1, 0, value_nulls, vec![bits(1), i32s(&[20])]),
        ])
    };
    assert_eq!(check_column(3, ree(1), ree_shape.clone()), Ok(()));
    // Under a list starting past element 0, the values' validity is misread.
    let in_list = of(
        Kind::List {
            wide: false,
            map: false,
        },
        vec![ree_shape.clone()],
    );
    let list =
        |nulls| Node::new(1, 0, 0, vec![vec![], i32s(&[1, 3])]).with_children(vec![ree(nulls)]);
    assert_eq!(check_column(1, list(0), in_list.clone()), Ok(()));
    let err = check_column(1, list(1), in_list).expect_err("values' validity");
    assert!(err.contains("run-end-encoded array's values"), "{err}");
    // Under a fixed-size list, it is read as a plain array.
    let in_array = of(Kind::FixedList(3), vec![ree_shape]);
    let array = Node::new(1, 0, 0, vec![vec![]]).with_children(vec![ree(0)]);
    let err = check_column(1, array, in_array).expect_err("plain read");
    assert!(err.contains("buffers it does not have"), "{err}");
}

/// `DuckDB` allocates a vector per node sized from its row count (the chunk
/// from the batch's length, a list child reserved to its element count
/// rounded up to a power of two) as a 64-bit byte count that `malloc`
/// narrows on a 32-bit target. A run-end-encoded column declares any length
/// with a few bytes of buffers, so the length itself must be bounded.
#[test]
fn a_node_with_more_rows_than_one_vector_holds_is_refused() {
    let max = crate::vector::ops::MAX_CAPACITY as u64;
    let ree_shape = of(Kind::RunEnd, vec![leaf(), leaf()]);
    let ree = |rows: i64| {
        Node::new(rows, 0, 0, vec![]).with_children(vec![
            Node::new(1, 0, 0, vec![vec![], i32s(&[i32::MAX])]),
            Node::new(1, 0, 0, vec![vec![], i32s(&[20])]),
        ])
    };
    // A list child's reserve rounds up to a power of two, so the limit is the
    // largest power of two within `max`: `max` itself on a 64-bit target
    // (2^37), 2^27 on a 32-bit one (`max` is 2^28 - 1 there).
    let at_limit = i64::try_from(max_rows(max)).expect("fits");
    assert_eq!(
        check_column(at_limit, ree(at_limit), ree_shape.clone()),
        Ok(())
    );
    let err = check_column(at_limit + 1, ree(at_limit + 1), ree_shape).expect_err("too long");
    assert!(err.contains("more rows than one DuckDB vector"), "{err}");
    assert!(err.contains(&format!("at most {at_limit}")), "{err}");
    #[cfg(target_pointer_width = "64")]
    assert_eq!(max_rows(max), max);
    // With a 32-bit target's limit: 2^28 - 1 sixteen-byte elements.
    let wasm32 = (1_u64 << 28) - 1;
    assert!(fits_one_vector(1 << 27, wasm32));
    assert!(!fits_one_vector((1 << 27) + 1, wasm32));
    assert!(!fits_one_vector(u64::MAX, wasm32));
    assert_eq!(max_rows(wasm32), 1 << 27);
}

/// A list `DuckDB` converts as zero rows takes its empty branch whatever its
/// offsets say (`ConvertArrowListOffsetsTemplated` returns 0 and 0 for
/// `size == 0`), and that branch reads the child as a plain array. An inner
/// list of no rows whose one offset is 5 is valid Arrow; a run-end-encoded
/// child there was read from buffers it does not have (a SIGSEGV on 1.5.5).
#[test]
fn a_zero_row_list_reads_its_child_as_plain_whatever_its_offsets_say() {
    let ree_shape = of(Kind::RunEnd, vec![leaf(), leaf()]);
    let inner_shape = of(
        Kind::List {
            wide: false,
            map: false,
        },
        vec![ree_shape],
    );
    let shape = of(
        Kind::List {
            wide: false,
            map: false,
        },
        vec![inner_shape],
    );
    let column = |first: i32| {
        let ree = Node::new(5, 0, 0, vec![]).with_children(vec![
            Node::new(1, 0, 0, vec![vec![], i32s(&[5])]),
            Node::new(1, 0, 0, vec![vec![], i32s(&[42])]),
        ]);
        let inner = Node::new(0, 0, 0, vec![vec![], i32s(&[first])]).with_children(vec![ree]);
        Node::new(1, 0, 0, vec![vec![], i32s(&[0, 0])]).with_children(vec![inner])
    };
    for first in [0, 5] {
        let err = check_column(1, column(first), shape.clone()).expect_err("read as plain");
        assert!(
            err.contains("where DuckDB reads a plain one"),
            "offset {first}: {err}"
        );
    }
}

/// A dictionary-encoded child of a fixed-size list that is a MAP value: `DuckDB`
/// verifies the map by flattening the fixed-size list over its vector's
/// capacity (a map over-allocates to the chunk size), reading the dictionary
/// indices past what the conversion set (a heap over-read on 1.5.5). The same
/// fixed-size list of a dictionary is accepted at the top level and as a plain
/// list's child, where nothing over-flattens it.
#[test]
fn a_dictionary_under_a_fixed_size_list_under_a_map_is_refused() {
    let dict_shape = dictionary_of(leaf());
    let fl = |child: Shape| of(Kind::FixedList(3), vec![child]);
    // A fixed-size list INT[3] of 10 rows whose child is 30 dict indices.
    let fl_arr = || {
        Node::new(10, 0, 0, vec![vec![]]).with_children(vec![Node::new(
            30,
            0,
            0,
            vec![vec![], i32s(&[0; 30])],
        )
        .with_dictionary(ints(1, 0))])
    };
    // Map: one row of 10 entries, then rows of 0; keys int, values the array.
    let map_shape = of(
        Kind::List {
            wide: false,
            map: true,
        },
        vec![of(Kind::Struct, vec![leaf(), fl(dict_shape.clone())])],
    );
    let entries = |value: Box<Node>| {
        Node::new(10, 0, 0, vec![vec![]]).with_children(vec![
            Node::new(10, 0, 0, vec![vec![], i32s(&[0; 10])]),
            value,
        ])
    };
    let map = |value: Box<Node>| {
        Node::new(1, 0, 0, vec![vec![], i32s(&[0, 10])]).with_children(vec![entries(value)])
    };
    let err = check_column(1, map(fl_arr()), map_shape).expect_err("map over-flatten");
    assert!(err.contains("under a MAP"), "{err}");
    // The same fixed-size-list-of-dictionary at the top level is accepted.
    assert_eq!(check_column(10, fl_arr(), fl(dict_shape.clone())), Ok(()));
    // And as a plain list's child (a list flattens over its real child size).
    let list_shape = of(
        Kind::List {
            wide: false,
            map: false,
        },
        vec![fl(dict_shape)],
    );
    let list = Node::new(1, 0, 0, vec![vec![], i32s(&[0, 10])]).with_children(vec![fl_arr()]);
    assert_eq!(check_column(1, list, list_shape), Ok(()));
}

#[test]
fn a_child_count_or_dictionary_mismatch_is_refused() {
    let err = check_column(1, ints(1, 0), of(Kind::Struct, vec![leaf()])).expect_err("children");
    assert!(
        err.contains("0 child array(s) where its schema has 1"),
        "{err}"
    );
    let dict_shape = dictionary_of(leaf());
    let err = check_column(1, ints(1, 0), dict_shape).expect_err("dictionary");
    assert!(err.contains("disagree on dictionary"), "{err}");
}

#[test]
fn a_list_or_run_end_array_without_its_children_is_refused() {
    let list = Node::new(1, 0, 0, vec![vec![], i32s(&[0, 1])]);
    let err = check_column(
        1,
        list,
        of(
            Kind::List {
                wide: false,
                map: false,
            },
            vec![],
        ),
    )
    .expect_err("list");
    assert!(err.contains("child 0 is missing"), "{err}");
    let ree = Node::new(1, 0, 0, vec![]).with_children(vec![ints(1, 0)]);
    let err = check_column(1, ree, of(Kind::RunEnd, vec![leaf()])).expect_err("run end");
    assert!(err.contains("child 1 is missing"), "{err}");
}

#[test]
fn a_shape_count_that_differs_from_the_column_count_is_refused() {
    let batch = Node::new(1, 0, 0, vec![vec![]]).with_children(vec![ints(1, 0)]);
    // SAFETY: `batch` owns every buffer and child it points at.
    let err = unsafe { check(&batch.raw, &[], 2048) }.expect_err("no shapes");
    assert!(err.contains("1 column(s) but 0 schema shape(s)"), "{err}");
}

/// A fixed-size list's NULLs (its own, or an enclosing struct's) are
/// broadcast into its child's validity (`ArrowToDuckDBArray`); a `STRUCT`
/// child passes that validity on to its fields as `parent_mask`, so a
/// dictionary field of more than 2048 rows overflows the mask even though
/// neither the struct nor the dictionary has a NULL of its own. A dictionary
/// directly under the fixed-size list gets no `parent_mask` and is fine.
#[test]
fn fixed_list_nulls_reach_a_dictionary_through_a_struct() {
    let dict_shape = dictionary_of(leaf());
    let dict =
        || Node::new(2200, 0, 0, vec![vec![], i32s(&vec![0; 2200])]).with_dictionary(ints(1, 0));
    let fixed = |nulls, child: Box<Node>| {
        let valid = if nulls == 0 { vec![] } else { bits(1100) };
        Node::new(1100, 0, nulls, vec![valid]).with_children(vec![child])
    };
    let through_struct = of(
        Kind::FixedList(2),
        vec![of(Kind::Struct, vec![dict_shape.clone()])],
    );
    let strukt = || Node::new(2200, 0, 0, vec![vec![]]).with_children(vec![dict()]);
    assert_eq!(
        check_column(1100, fixed(0, strukt()), through_struct.clone()),
        Ok(())
    );
    let err = check_column(1100, fixed(1, strukt()), through_struct).expect_err("broadcast");
    assert!(err.contains("2048-row mask"), "{err}");
    let direct = of(Kind::FixedList(2), vec![dict_shape]);
    assert_eq!(check_column(1100, fixed(1, dict()), direct), Ok(()));
}

/// `null_count = -1` ("not computed") makes `GetValidityMask` copy the
/// bitmap (it tests `!= 0`) while the dictionary path's `CanContainNull`
/// tests `> 0` and ignores it: the NULL rows' indices are used as values.
/// A union has no validity bitmap, so any nonzero `null_count` makes `DuckDB`
/// read its type ids as one.
#[test]
fn an_unknown_null_count_where_duckdb_disagrees_with_itself_is_refused() {
    let dict_shape = dictionary_of(leaf());
    let dict = |nulls| {
        Node::new(3, 0, nulls, vec![vec![0b101], i32s(&[0, 7, 1])]).with_dictionary(ints(2, 0))
    };
    assert_eq!(check_column(3, dict(1), dict_shape.clone()), Ok(()));
    let err = check_column(3, dict(-1), dict_shape).expect_err("unknown dictionary nulls");
    assert!(err.contains("null_count -1"), "{err}");

    let shape = of(Kind::SparseUnion, vec![leaf(), leaf()]);
    let union = |nulls| {
        Node::new(2, 0, nulls, vec![vec![0, 0]]).with_children(vec![ints(2, 0), ints(2, 0)])
    };
    assert_eq!(check_column(2, union(0), shape.clone()), Ok(()));
    for nulls in [-1, 1] {
        let err = check_column(2, union(nulls), shape.clone()).expect_err("union null count");
        assert!(err.contains("type ids"), "{nulls}: {err}");
    }
}

/// Arrow metadata in the C Data Interface encoding: an `i32` pair count,
/// then for each pair an `i32` length and the key bytes, an `i32` length and
/// the value bytes.
fn metadata(pairs: &[(&str, &str)]) -> Vec<u8> {
    let mut out = i32::try_from(pairs.len())
        .expect("count")
        .to_ne_bytes()
        .to_vec();
    for (key, value) in pairs {
        for part in [key, value] {
            out.extend_from_slice(&i32::try_from(part.len()).expect("len").to_ne_bytes());
            out.extend_from_slice(part.as_bytes());
        }
    }
    out
}

#[test]
fn the_extension_name_is_read_from_arrow_metadata() {
    let geo = metadata(&[
        ("ARROW:extension:metadata", "{}"),
        ("ARROW:extension:name", "geoarrow.wkb"),
    ]);
    // SAFETY: each buffer is well-formed metadata that outlives the call.
    unsafe {
        assert_eq!(
            extension_name(geo.as_ptr().cast()).as_deref(),
            Some("geoarrow.wkb")
        );
        let other = metadata(&[("ARROW:extension:name", "arrow.uuid")]);
        assert_eq!(
            extension_name(other.as_ptr().cast()).as_deref(),
            Some("arrow.uuid")
        );
        let none = metadata(&[("key", "value")]);
        assert_eq!(extension_name(none.as_ptr().cast()), None);
        assert_eq!(extension_name(metadata(&[]).as_ptr().cast()), None);
        assert_eq!(extension_name(std::ptr::null()), None);
    }
    assert_eq!(
        kind_of("z", 0, Some("geoarrow.wkb")),
        Kind::CopiedIntoOneVector
    );
    assert_eq!(kind_of("z", 0, Some("arrow.json")), Kind::Leaf);
    assert_eq!(kind_of("z", 0, None), Kind::Leaf);
}

/// `geoarrow.wkb` storage is converted into a vector of `DuckDB`'s standard
/// size (2048) before the cast, so more rows than that write past it.
#[test]
fn a_geoarrow_column_of_more_than_2048_rows_is_refused() {
    let geo = of(Kind::CopiedIntoOneVector, vec![]);
    let blobs = |rows: usize| {
        let offsets: Vec<i32> = (0..=rows)
            .map(|i| i32::try_from(i).expect("fits"))
            .collect();
        Node::new(
            i64::try_from(rows).expect("fits"),
            0,
            0,
            vec![vec![], i32s(&offsets), vec![0; rows]],
        )
    };
    assert_eq!(check_column(2048, blobs(2048), geo.clone()), Ok(()));
    let err = check_column(4096, blobs(4096), geo).expect_err("past the vector");
    assert!(err.contains("geoarrow.wkb"), "{err}");
}

/// A node `DuckDB` converts as zero rows still has its descendants converted:
/// a run-end-encoded array below it is expanded at its full length, and its
/// values' validity read at the inherited offset. The walk used to stop at
/// the first zero-row node.
#[test]
fn the_walk_continues_below_a_node_of_zero_rows() {
    let ree_shape = of(Kind::RunEnd, vec![leaf(), leaf()]);
    let shape = of(
        Kind::List {
            wide: false,
            map: false,
        },
        vec![of(Kind::Struct, vec![ree_shape])],
    );
    let column = |value_nulls| {
        let ree = Node::new(100, 0, 0, vec![]).with_children(vec![
            Node::new(1, 0, 0, vec![vec![], i32s(&[100])]),
            Node::new(1, 0, value_nulls, vec![bits(1), i32s(&[20])]),
        ]);
        let strukt = Node::new(100, 0, 0, vec![vec![]]).with_children(vec![ree]);
        // One empty list whose offsets start at 100: zero child rows, read
        // from element 100 on.
        Node::new(1, 0, 0, vec![vec![], i32s(&[100, 100])]).with_children(vec![strukt])
    };
    assert_eq!(check_column(1, column(0), shape.clone()), Ok(()));
    let err = check_column(1, column(1), shape).expect_err("below a zero-row struct");
    assert!(err.contains("run-end-encoded array's values"), "{err}");
}

/// Offsets are summed down the tree; a sum past `i64::MAX` is refused rather
/// than overflowing (a panic in a debug build, a wrong comparison in release).
#[test]
fn an_offset_sum_that_overflows_is_refused() {
    let shape = of(Kind::Struct, vec![leaf()]);
    // No data buffers: the check reads none for these nodes.
    let column = Node::new(1, 1, 0, vec![vec![]]).with_children(vec![Node::new(
        1,
        i64::MAX,
        0,
        vec![vec![], vec![]],
    )]);
    let err = check_column(1, column, shape).expect_err("the sum overflows");
    assert!(
        err.contains("field 0: ") && err.contains("overflow"),
        "{err}"
    );
}

/// Only the record batch's own length and offset were checked for being
/// negative; every node's are now.
#[test]
fn a_negative_offset_or_length_below_the_top_is_refused() {
    let shape = of(Kind::Struct, vec![leaf()]);
    for (length, offset) in [(1, -1), (-1, 0)] {
        let column = Node::new(1, 0, 0, vec![vec![]]).with_children(vec![Node::new(
            length,
            offset,
            0,
            vec![vec![], vec![]],
        )]);
        let err = check_column(1, column, shape.clone()).expect_err("negative");
        assert!(
            err.contains(&format!("negative length ({length}) or offset ({offset})")),
            "{err}"
        );
    }
}

/// A list's child is read from the list's first element for its values and
/// its validity alike, so a child with NULLs under a list starting at element
/// 2 imports: `DuckDB` reads row 2 of the bitmap, where Arrow puts it.
#[test]
fn validity_under_a_list_starting_past_zero_is_accepted() {
    let shape = of(
        Kind::List {
            wide: false,
            map: false,
        },
        vec![leaf()],
    );
    let child = Node::new(4, 0, 1, vec![bits(4), i32s(&[1, 2, 3, 4])]);
    let list = Node::new(1, 0, 0, vec![vec![], i32s(&[2, 4])]).with_children(vec![child]);
    assert_eq!(check_column(1, list, shape), Ok(()));
}

// ─── Bounds DuckDB takes on trust (FFI-1) ────────────────────────────────────

fn i64s(values: &[i64]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_ne_bytes()).collect()
}

fn list_kind(wide: bool, map: bool) -> Shape {
    of(Kind::List { wide, map }, vec![leaf()])
}

/// A list's offsets are read as unsigned and never compared with its child:
/// a negative first offset, one past the child, or offsets that decrease
/// (also in the middle, where the end offsets look fine) made `DuckDB` import
/// entries that point outside the child, and reading the chunk segfaulted on
/// 1.5.6 and 2.0.0. `[i64::MIN, 0]` also overflowed `last - first` (a panic
/// under overflow checks). Offsets that exactly cover the child are fine.
#[test]
fn list_offsets_outside_the_child_are_refused() {
    let rows = |offsets: &[i32]| i64::try_from(offsets.len() - 1).expect("rows");
    // One `+l` list column over a 4-element child.
    let narrow = |offsets: &[i32]| {
        Node::new(rows(offsets), 0, 0, vec![vec![], i32s(offsets)]).with_children(vec![ints(4, 0)])
    };
    for ok in [&[0, 2][..], &[0, 4], &[1, 1], &[0, 1, 1, 4]] {
        assert_eq!(
            check_column(rows(ok), narrow(ok), list_kind(false, false)),
            Ok(()),
            "{ok:?}"
        );
    }
    for (offsets, expected) in [
        (&[-5, -3][..], "list offset -5 of row 0 is negative"),
        (
            &[2, 9],
            "run from child element 2 to 9, past the child's 4 element(s)",
        ),
        (&[3, 1], "decrease from 3 to 1 at row 0"),
        (&[0, 3, 2], "decrease from 3 to 2 at row 1"),
        (&[0, 9, 2], "decrease from 9 to 2 at row 1"),
    ] {
        let err = check_column(rows(offsets), narrow(offsets), list_kind(false, false))
            .expect_err("out of the child");
        assert!(
            err.starts_with("column 0: ") && err.contains(expected),
            "{offsets:?}: {err}"
        );
    }

    // `+L` and `+m` read their offsets the same way.
    let wide = |offsets: &[i64]| {
        Node::new(1, 0, 0, vec![vec![], i64s(offsets)]).with_children(vec![ints(4, 0)])
    };
    assert_eq!(
        check_column(1, wide(&[0, 4]), list_kind(true, false)),
        Ok(())
    );
    for (offsets, expected) in [
        (&[i64::MIN, 0][..], "is negative"),
        (&[-6, -2], "is negative"),
        (&[0, i64::MAX], "past the child's 4 element(s)"),
        (&[4, 0], "decrease from 4 to 0"),
    ] {
        let err = check_column(1, wide(offsets), list_kind(true, false)).expect_err("large list");
        assert!(err.contains(expected), "{offsets:?}: {err}");
    }
    let err = check_column(1, narrow(&[0, 9]), list_kind(false, true)).expect_err("map");
    assert!(err.contains("past the child's 4 element(s)"), "{err}");

    // The offsets of a list in a list's child are checked too.
    let inner = Node::new(2, 0, 0, vec![vec![], i32s(&[0, 1, 7])]).with_children(vec![ints(4, 0)]);
    let outer = Node::new(1, 0, 0, vec![vec![], i32s(&[0, 2])]).with_children(vec![inner]);
    let shape = of(
        Kind::List {
            wide: false,
            map: false,
        },
        vec![list_kind(false, false)],
    );
    let err = check_column(1, outer, shape).expect_err("inner offsets");
    assert!(
        err.contains("list child: list offsets run from child element 0 to 7"),
        "{err}"
    );
}

/// A list view's offsets and sizes are read as unsigned too: a negative size
/// shrinks the total `DuckDB` imports while a view still reaches past it, and
/// a negative offset passed the overlap check.
#[test]
fn negative_list_view_offsets_or_sizes_are_refused() {
    let shape = of(Kind::ListView { wide: false }, vec![leaf()]);
    let view = |offsets: &[i32], sizes: &[i32]| {
        Node::new(1, 0, 0, vec![vec![], i32s(offsets), i32s(sizes)]).with_children(vec![ints(4, 0)])
    };
    assert_eq!(check_column(1, view(&[2], &[2]), shape.clone()), Ok(()));
    let err = check_column(1, view(&[-2], &[2]), shape.clone()).expect_err("negative offset");
    assert!(
        err.contains("list view offset -2 at row 0 is negative"),
        "{err}"
    );
    let err = check_column(1, view(&[2], &[-1]), shape).expect_err("negative size");
    assert!(
        err.contains("list view size -1 at row 0 is negative"),
        "{err}"
    );
}

/// Zero is not negative: an empty view (size 0) and a view at element 0 are
/// ordinary, and only a value below zero is read as an enormous unsigned one.
#[test]
fn a_list_view_entry_of_zero_is_not_negative() {
    use super::bounds::list_view_entry;
    for (offset, size) in [(0, 0), (0, 3), (3, 0), (i64::MAX, 0), (0, i64::MAX)] {
        assert_eq!(list_view_entry(7, offset, size), Ok(()), "{offset}, {size}");
    }
    for (offset, size) in [(-1, 0), (0, -1), (i64::MIN, 0), (0, i64::MIN)] {
        assert!(
            list_view_entry(7, offset, size).is_err(),
            "{offset}, {size}"
        );
    }
}

/// Every node must hold the rows its parent reads from it: a fixed-size
/// list's child `size * rows` after the list's start, a struct's field the
/// struct's rows after its offset. `DuckDB` reads them unchecked.
#[test]
fn a_child_shorter_than_its_parent_reads_is_refused() {
    let fixed =
        |child_rows| Node::new(2, 0, 0, vec![vec![]]).with_children(vec![ints(child_rows, 0)]);
    let shape = of(Kind::FixedList(3), vec![leaf()]);
    assert_eq!(check_column(2, fixed(6), shape.clone()), Ok(()));
    let err = check_column(2, fixed(5), shape).expect_err("short fixed-size list child");
    assert!(
        err.contains("array child: the array has 5 row(s), but its parent reads 6 row(s) of it"),
        "{err}"
    );

    // A struct in a struct, at offset 1: its field needs 1 + 3 rows.
    let shape = of(Kind::Struct, vec![of(Kind::Struct, vec![leaf()])]);
    let nested = |field_rows| {
        Node::new(3, 0, 0, vec![vec![]]).with_children(vec![
            Node::new(3, 1, 0, vec![vec![]]).with_children(vec![ints(field_rows, 0)])
        ])
    };
    let err = check_column(3, nested(3), shape.clone()).expect_err("short field");
    assert!(
        err.contains(
            "field 0: field 0: the array has 3 row(s), but its parent reads 3 row(s) of it \
             from row 1"
        ),
        "{err}"
    );
    // One more row is enough (under a parent at offset 0 `DuckDB` applies
    // the inner offset correctly).
    assert_eq!(check_column(3, nested(4), shape), Ok(()));
}

/// `DuckDB` builds a dictionary's selection from its indices unchecked (it
/// only points the NULL rows at a sentinel), so an index outside the
/// dictionary is read past it. The NULL rows of the indices' own validity may
/// hold anything.
#[test]
fn dictionary_indices_outside_the_dictionary_are_refused() {
    let dict_shape = dictionary_of(leaf());
    let indices = |values: &[i32], nulls, validity: Vec<u8>| {
        let rows = i64::try_from(values.len()).expect("rows");
        Node::new(rows, 0, nulls, vec![validity, i32s(values)]).with_dictionary(ints(2, 0))
    };
    assert_eq!(
        check_column(3, indices(&[0, 1, 0], 0, vec![]), dict_shape.clone()),
        Ok(())
    );
    for (values, expected) in [
        (
            &[0, 2, 1][..],
            "dictionary index 2 at row 1 is outside the dictionary's 2",
        ),
        (&[-1, 0, 0], "dictionary index -1 at row 0"),
        (&[0, 0, i32::MAX], "dictionary index 2147483647 at row 2"),
    ] {
        let err = check_column(3, indices(values, 0, vec![]), dict_shape.clone())
            .expect_err("out of the dictionary");
        assert!(err.contains(expected), "{values:?}: {err}");
    }
    // Row 1 is NULL in the indices' own bitmap: `DuckDB` does not use it.
    assert_eq!(
        check_column(3, indices(&[0, 99, 1], 1, vec![0b101]), dict_shape.clone()),
        Ok(())
    );
    // With `null_count` 0 the bitmap is not read, so every row is used.
    let err = check_column(3, indices(&[0, 99, 1], 0, vec![0b101]), dict_shape)
        .expect_err("the bitmap is not read");
    assert!(err.contains("index 99 at row 1"), "{err}");

    // Unsigned 8-bit indices: 255 is not -1.
    let shape = Shape {
        indices: Indices::of("C"),
        ..dictionary_of(leaf())
    };
    let node = Node::new(2, 0, 0, vec![vec![], vec![1, 255]]).with_dictionary(ints(2, 0));
    let err = check_column(2, node, shape).expect_err("u8 index");
    assert!(err.contains("dictionary index 255 at row 1"), "{err}");

    // Indices whose format is not an integer type are refused outright.
    let shape = Shape {
        indices: None,
        ..dictionary_of(leaf())
    };
    let err = check_column(1, indices(&[0], 0, vec![]), shape).expect_err("not integers");
    assert!(err.contains("not of an integer type"), "{err}");
}

#[test]
fn index_formats_map_to_their_integer_types() {
    for format in ["c", "C", "s", "S", "i", "I", "l", "L"] {
        assert!(Indices::of(format).is_some(), "{format}");
    }
    for format in ["", "u", "f", "g", "+l", "i:", "n"] {
        assert_eq!(Indices::of(format), None, "{format}");
    }
    assert_eq!(Indices::of("i"), Some(Indices::I32));
}

// ── Paths no test reached (found by mutation testing, `unsafe fn` bodies exposed) ──
//
// cargo-mutants skips every `unsafe fn`, and `check_node` and its helpers are
// `unsafe fn`s, so none of the following was ever mutated in CI. Each test
// below fails when the operator or field named in its doc comment is changed.

fn dictionary_shape() -> Shape {
    dictionary_of(leaf())
}

fn int_list() -> Kind {
    Kind::List {
        wide: false,
        map: false,
    }
}

/// `copies_validity`'s `n_buffers > 0`. A run-end array has no buffers, so
/// buffer 0 does not exist; with a nonzero `null_count` the walk must not
/// look at it (`buffers` is a dangling pointer here).
#[test]
fn a_node_with_no_buffers_is_walked_without_reading_buffer_zero() {
    let ree = Node::new(3, 0, 1, vec![]).with_children(vec![
        Node::new(1, 0, 0, vec![vec![], i32s(&[3])]),
        Node::new(1, 0, 0, vec![vec![], i32s(&[20])]),
    ]);
    assert_eq!(
        check_column(3, ree, of(Kind::RunEnd, vec![leaf(), leaf()])),
        Ok(())
    );
}

/// `read_index`'s `buffers.is_null() || n_buffers <= buffer`. The array
/// declares one buffer but its `buffers` array holds the offsets as well: the
/// declared count is what bounds the read.
#[test]
fn a_buffer_the_array_does_not_declare_is_not_read() {
    let mut list =
        Node::new(2, 0, 0, vec![vec![], i32s(&[0, 2, 4])]).with_children(vec![ints(4, 0)]);
    list.raw.n_buffers = 1;
    let err = check_column(2, list, of(int_list(), vec![leaf()])).expect_err("undeclared");
    assert!(err.contains("no offsets buffer"), "{err}");
}

/// `list_view_range`'s `size > 0`: the lowest offset is the first view's, not
/// 0. Views that start at element 1 and fill the child exactly are valid.
#[test]
fn a_list_view_that_starts_past_element_zero_is_accepted() {
    let shape = of(Kind::ListView { wide: false }, vec![leaf()]);
    let view = Node::new(2, 0, 0, vec![vec![], i32s(&[1, 3]), i32s(&[2, 1])])
        .with_children(vec![ints(4, 0)]);
    assert_eq!(check_column(2, view, shape), Ok(()));
}

/// `check_node`'s `Ctx { nested: None, .. }` for a dictionary member of a union:
/// `DuckDB` converts union members from row 0, so under a list starting at
/// element 2 the member's indices are read from the wrong rows.
#[test]
fn a_dictionary_member_of_a_union_under_a_list_past_zero_is_refused() {
    let union_shape = of(Kind::SparseUnion, vec![dictionary_shape(), leaf()]);
    let list = |first: i32| {
        // The union is rebuilt per call: nodes own their buffers.
        let member = Node::new(4, 0, 0, vec![vec![], i32s(&[0; 4])]).with_dictionary(ints(1, 0));
        let union =
            Node::new(4, 0, 0, vec![vec![0, 1, 0, 1]]).with_children(vec![member, ints(4, 0)]);
        Node::new(1, 0, 0, vec![vec![], i32s(&[first, first + 2])]).with_children(vec![union])
    };
    let shape = of(int_list(), vec![union_shape]);
    assert_eq!(check_column(1, list(0), shape.clone()), Ok(()));
    let err = check_column(1, list(2), shape).expect_err("member read from row 0");
    assert!(
        err.contains("dictionary indices would be read from row"),
        "{err}"
    );
}

/// `check_node`'s `Ctx { nested: None, .. }` for a run-end member of a union,
/// and the `shape.kind == Kind::RunEnd` test that selects it: such a member
/// is read from row 0 under a list starting at element 2 and is refused,
/// while a plain member of the same union is not.
#[test]
fn only_a_run_end_member_of_a_union_is_read_from_row_zero() {
    let ree = || {
        Node::new(4, 0, 0, vec![]).with_children(vec![
            Node::new(1, 0, 0, vec![vec![], i32s(&[4])]),
            Node::new(1, 0, 0, vec![vec![], i32s(&[20])]),
        ])
    };
    let list = |member: Box<Node>| {
        let union =
            Node::new(4, 0, 0, vec![vec![0, 1, 0, 1]]).with_children(vec![member, ints(4, 0)]);
        Node::new(1, 0, 0, vec![vec![], i32s(&[2, 4])]).with_children(vec![union])
    };
    let with_ree = of(
        int_list(),
        vec![of(
            Kind::SparseUnion,
            vec![of(Kind::RunEnd, vec![leaf(), leaf()]), leaf()],
        )],
    );
    let err = check_column(1, list(ree()), with_ree).expect_err("run-end member");
    assert!(err.contains("rows would be read from row 0"), "{err}");
    let plain = of(
        int_list(),
        vec![of(Kind::SparseUnion, vec![leaf(), leaf()])],
    );
    assert_eq!(check_column(1, list(ints(4, 0)), plain), Ok(()));
}

/// `check_node`'s `ctx.size > 0 && duck != arrow` for dictionary indices, and
/// `let rows = ctx.size > 0`: a dictionary under a struct under a struct with
/// an offset is read from the wrong rows when it has rows, and not when it has none.
#[test]
fn a_dictionary_under_nested_structs_is_refused_only_when_it_has_rows() {
    let shape = of(
        Kind::Struct,
        vec![of(Kind::Struct, vec![dictionary_shape()])],
    );
    let outer = |rows: i64| {
        Node::new(rows, 2, 0, vec![vec![]])
            .with_children(vec![Node::new(5, 0, 0, vec![vec![]]).with_children(vec![
                Node::new(5, 0, 0, vec![vec![], i32s(&[0; 5])]).with_dictionary(ints(1, 0)),
            ])])
    };
    let err = check_column(3, outer(3), shape.clone()).expect_err("indices from row 0");
    assert!(
        err.contains("dictionary indices would be read from row 0 where Arrow puts them at row 2"),
        "{err}"
    );
    assert_eq!(check_column(0, outer(0), shape), Ok(()));
}

/// `let rows = ctx.size > 0`: a plain field under nested structs with an
/// offset is misread only when it has rows.
#[test]
fn a_zero_row_field_under_nested_structs_is_not_checked_for_its_start() {
    let shape = of(Kind::Struct, vec![of(Kind::Struct, vec![leaf()])]);
    let outer =
        Node::new(0, 2, 0, vec![vec![]]).with_children(vec![
            Node::new(5, 0, 0, vec![vec![]]).with_children(vec![ints(5, 0)])
        ]);
    assert_eq!(check_column(0, outer, shape), Ok(()));
}

/// `check_node`'s `own_nulls && ctx.size > 0 && validity != arrow`: the
/// validity of a dictionary's indices is misread under a list starting at 2,
/// but an empty list there converts no rows and so reads none.
#[test]
fn a_dictionary_with_nulls_under_an_empty_list_past_zero_is_accepted() {
    let shape = of(int_list(), vec![dictionary_shape()]);
    let child = Node::new(2, 0, 1, vec![bits(2), i32s(&[0, 0])]).with_dictionary(ints(1, 0));
    let list = Node::new(1, 0, 0, vec![vec![], i32s(&[2, 2])]).with_children(vec![child]);
    assert_eq!(check_column(1, list, shape), Ok(()));
}

/// `check_node`'s `Ctx { size: dictionary length, .. }`: the values of a
/// dictionary are walked with their real row count, so a list view with gaps
/// among them is found.
#[test]
fn the_values_of_a_dictionary_are_checked_for_the_layouts_duckdb_misreads() {
    let shape = dictionary_of(of(Kind::ListView { wide: false }, vec![leaf()]));
    let gapped = Node::new(2, 0, 0, vec![vec![], i32s(&[0, 2]), i32s(&[1, 1])])
        .with_children(vec![ints(3, 0)]);
    let column = Node::new(2, 0, 0, vec![vec![], i32s(&[0, 1])]).with_dictionary(gapped);
    let err = check_column(2, column, shape).expect_err("gapped values");
    assert!(
        err.contains("dictionary: ") && err.contains("overlap or leave gaps"),
        "{err}"
    );
}

/// `let empty = total == 0 && first == 0` for a fixed-size list: one with no
/// rows that starts past 0 is not empty to `DuckDB`, so its dictionary child
/// is read through the fixed-size-list route, which handles dictionaries.
#[test]
fn a_zero_row_fixed_size_list_past_zero_keeps_its_dictionary_route() {
    let shape = of(Kind::FixedList(2), vec![dictionary_shape()]);
    let child = Node::new(8, 0, 0, vec![vec![], i32s(&[0; 8])]).with_dictionary(ints(1, 0));
    let fixed = Node::new(0, 3, 0, vec![vec![]]).with_children(vec![child]);
    assert_eq!(check_column(0, fixed, shape), Ok(()));
}

/// `check_node`'s `broadcast_nulls: struct_nulls || broadcast_nulls ||
/// has_validity`: NULLs of a struct above a fixed-size list reach a dictionary
/// field below it, through the list's child struct, even though the list has
/// no NULLs itself.
#[test]
fn struct_nulls_above_a_fixed_size_list_reach_a_dictionary_below_it() {
    let shape = of(
        Kind::Struct,
        vec![of(
            Kind::FixedList(2),
            vec![of(Kind::Struct, vec![dictionary_shape()])],
        )],
    );
    let dict =
        Node::new(2200, 0, 0, vec![vec![], i32s(&vec![0; 2200])]).with_dictionary(ints(1, 0));
    let inner = Node::new(2200, 0, 0, vec![vec![]]).with_children(vec![dict]);
    let fixed = Node::new(1100, 0, 0, vec![vec![]]).with_children(vec![inner]);
    let top = Node::new(1100, 0, 1, vec![bits(1100)]).with_children(vec![fixed]);
    let err = check_column(1100, top, shape).expect_err("the struct's NULLs are broadcast");
    assert!(err.contains("2048-row mask"), "{err}");
}

/// `check_node`'s run-end `runs` and `values` contexts: both children are
/// walked with their own row counts (a child declaring more rows than one
/// vector holds is refused), and the values are read as a plain array, so a
/// dictionary there is refused.
#[test]
fn the_children_of_a_run_end_array_are_walked_with_their_own_sizes_and_route() {
    let shape = of(Kind::RunEnd, vec![leaf(), leaf()]);
    let too_many =
        i64::try_from(max_rows(crate::vector::ops::MAX_CAPACITY as u64)).expect("fits") + 1;
    let ree = |runs: i64, values: i64| {
        Node::new(5, 0, 0, vec![]).with_children(vec![
            Node::new(runs, 0, 0, vec![vec![], i32s(&[5])]),
            Node::new(values, 0, 0, vec![vec![], i32s(&[42])]),
        ])
    };
    assert_eq!(check_column(5, ree(1, 1), shape.clone()), Ok(()));
    let err = check_column(5, ree(too_many, 1), shape.clone()).expect_err("run ends");
    assert!(
        err.contains("run ends: ") && err.contains("more rows than one DuckDB vector"),
        "{err}"
    );
    let err = check_column(5, ree(1, too_many), shape).expect_err("values");
    assert!(
        err.contains("values: ") && err.contains("more rows than one DuckDB vector"),
        "{err}"
    );

    let with_dictionary = of(Kind::RunEnd, vec![leaf(), dictionary_shape()]);
    let column = Node::new(5, 0, 0, vec![]).with_children(vec![
        Node::new(1, 0, 0, vec![vec![], i32s(&[5])]),
        Node::new(1, 0, 0, vec![vec![], i32s(&[0])]).with_dictionary(ints(1, 0)),
    ]);
    let err = check_column(5, column, with_dictionary).expect_err("dictionary values");
    assert!(err.contains("where DuckDB reads a plain one"), "{err}");
}

// ── FFI-03 / FFI-07 / FFI-10 regressions ───────────────────────────────────

#[test]
fn null_children_pointer_or_negative_n_children_is_refused() {
    let shape = of(Kind::Struct, vec![leaf()]);
    let mut column = Node::new(1, 0, 0, vec![vec![]]);
    column.raw.n_children = 1;
    column.raw.children = core::ptr::null_mut();
    let err = check_column(1, column, shape.clone()).expect_err("null children ptr");
    assert!(err.contains("children pointer is null"), "{err}");

    let mut neg = Node::new(1, 0, 0, vec![vec![]]);
    neg.raw.n_children = -1;
    let err = check_column(1, neg, shape).expect_err("negative n_children");
    assert!(err.contains("negative n_children"), "{err}");

    let mut batch = Node::new(1, 0, 0, vec![vec![]]);
    batch.raw.n_children = 1;
    batch.raw.children = core::ptr::null_mut();
    let err = unsafe { check(&batch.raw, &[leaf()], 2048) }.expect_err("null batch children");
    assert!(err.contains("children pointer is null"), "{err}");
}

#[test]
fn zero_length_dictionary_with_null_indices_buffer_is_accepted() {
    let dict_shape = dictionary_of(leaf());
    let empty_dict = Node::new(0, 0, 0, vec![vec![], vec![]]).with_dictionary(ints(0, 0));
    assert_eq!(check_column(0, empty_dict, dict_shape), Ok(()));
}

#[test]
fn sparse_union_out_of_bounds_type_id_is_refused() {
    let shape = of(Kind::SparseUnion, vec![leaf(), leaf()]);
    let bad = Node::new(3, 0, 0, vec![vec![0, 2, 1]]).with_children(vec![ints(3, 0), ints(3, 0)]);
    let err = check_column(3, bad, shape.clone()).expect_err("type id 2 >= 2");
    assert!(err.contains("sparse union type id"), "{err}");

    let neg = Node::new(2, 0, 0, vec![vec![0, 0xFF]]).with_children(vec![ints(2, 0), ints(2, 0)]);
    let err = check_column(2, neg, shape).expect_err("negative type id -1");
    assert!(err.contains("sparse union type id"), "{err}");
}

#[test]
fn run_end_encoding_invalid_structure_and_non_monotonic_runs_are_refused() {
    let ree_shape = Shape {
        kind: Kind::RunEnd,
        children: vec![leaf(), leaf()],
        dictionary: None,
        indices: Some(Indices::I32),
    };
    // Fewer values than run ends.
    let short_vals = Node::new(4, 0, 0, vec![]).with_children(vec![
        Node::new(2, 0, 0, vec![vec![], i32s(&[2, 4])]),
        Node::new(1, 0, 0, vec![vec![], i32s(&[10])]),
    ]);
    let err = check_column(4, short_vals, ree_shape.clone()).expect_err("short values");
    assert!(err.contains("fewer than"), "{err}");

    // Non-empty REE with zero run ends.
    let empty_runs = Node::new(4, 0, 0, vec![]).with_children(vec![
        Node::new(0, 0, 0, vec![vec![], vec![]]),
        Node::new(0, 0, 0, vec![vec![], vec![]]),
    ]);
    let err = check_column(4, empty_runs, ree_shape.clone()).expect_err("zero runs");
    assert!(err.contains("zero run ends"), "{err}");

    // Non-monotonic run ends.
    let non_mono = Node::new(4, 0, 0, vec![]).with_children(vec![
        Node::new(2, 0, 0, vec![vec![], i32s(&[3, 3])]),
        Node::new(2, 0, 0, vec![vec![], i32s(&[10, 20])]),
    ]);
    let err = check_column(4, non_mono, ree_shape.clone()).expect_err("non-monotonic");
    assert!(err.contains("not strictly increasing"), "{err}");

    // Last run end does not cover logical length.
    let short_end = Node::new(5, 0, 0, vec![]).with_children(vec![
        Node::new(2, 0, 0, vec![vec![], i32s(&[2, 4])]),
        Node::new(2, 0, 0, vec![vec![], i32s(&[10, 20])]),
    ]);
    let err = check_column(5, short_end, ree_shape.clone()).expect_err("short last end");
    assert!(err.contains("does not cover"), "{err}");

    // Valid monotonic run ends covering logical length.
    let good = Node::new(5, 0, 0, vec![]).with_children(vec![
        Node::new(2, 0, 0, vec![vec![], i32s(&[2, 5])]),
        Node::new(2, 0, 0, vec![vec![], i32s(&[10, 20])]),
    ]);
    assert_eq!(check_column(5, good, ree_shape), Ok(()));
}

#[test]
fn node_offset_plus_size_overflow_is_refused() {
    let shape = leaf();
    let col = Node::new(1, i64::MAX, 0, vec![vec![], vec![]]);
    let err = check_column(1, col, shape).expect_err("offset + size overflow");
    assert!(err.contains("overflow"), "{err}");
}

unsafe extern "C" fn noop_schema_release(schema: *mut crate::arrow::RawArrowSchema) {
    // SAFETY: the schema record is valid until this callback nulls `release`.
    unsafe {
        (*schema).release = None;
    }
}

#[test]
fn shape_of_reads_run_end_indices_only_for_run_end_schemas() {
    use crate::arrow::RawArrowSchema;

    let run_end_fmt = c"+r";
    let list_fmt = c"+l";
    let i32_fmt = c"i";
    let str_fmt = c"u";

    let mut run_end_child_0 = RawArrowSchema::empty();
    run_end_child_0.format = i32_fmt.as_ptr();
    run_end_child_0.release = Some(noop_schema_release);
    let mut run_end_child_1 = RawArrowSchema::empty();
    run_end_child_1.format = str_fmt.as_ptr();
    run_end_child_1.release = Some(noop_schema_release);
    let mut run_end_ptrs = [
        std::ptr::from_mut(&mut run_end_child_0),
        std::ptr::from_mut(&mut run_end_child_1),
    ];
    let mut raw_run_end = RawArrowSchema::empty();
    raw_run_end.format = run_end_fmt.as_ptr();
    raw_run_end.n_children = 2;
    raw_run_end.children = run_end_ptrs.as_mut_ptr();
    raw_run_end.release = Some(noop_schema_release);
    // SAFETY: `raw_run_end` and its children stay alive across `Shape::of` and
    // `noop_schema_release` frees nothing.
    let run_end_schema = unsafe { ArrowSchema::from_raw(raw_run_end) };
    let run_end_shape = Shape::of(&run_end_schema);
    assert_eq!(run_end_shape.kind, Kind::RunEnd);
    assert_eq!(run_end_shape.indices, Some(Indices::I32));
    drop(run_end_schema);

    let mut list_child = RawArrowSchema::empty();
    list_child.format = i32_fmt.as_ptr();
    list_child.release = Some(noop_schema_release);
    let mut list_ptrs = [std::ptr::from_mut(&mut list_child)];
    let mut raw_list = RawArrowSchema::empty();
    raw_list.format = list_fmt.as_ptr();
    raw_list.n_children = 1;
    raw_list.children = list_ptrs.as_mut_ptr();
    raw_list.release = Some(noop_schema_release);
    // SAFETY: `raw_list` and its child stay alive across `Shape::of` and
    // `noop_schema_release` frees nothing.
    let list_schema = unsafe { ArrowSchema::from_raw(raw_list) };
    let list_shape = Shape::of(&list_schema);
    assert_eq!(
        list_shape.kind,
        Kind::List {
            wide: false,
            map: false,
        }
    );
    assert_eq!(list_shape.indices, None);
    drop(list_schema);
}

#[test]
fn shape_of_at_enforces_exact_max_type_nesting_boundary() {
    use crate::arrow::RawArrowSchema;
    use crate::table::type_check::MAX_TYPE_NESTING;
    unsafe extern "C" fn noop_schema_release(schema: *mut RawArrowSchema) {
        if !schema.is_null() {
            unsafe { (*schema).release = None };
        }
    }

    let i32_fmt = c"i";
    let str_fmt = c"u";

    let mut raw_leaf = RawArrowSchema::empty();
    raw_leaf.format = i32_fmt.as_ptr();
    raw_leaf.release = Some(noop_schema_release);
    // SAFETY: `raw_leaf` lives across `Shape::of_at` and release is a no-op.
    let leaf_schema = unsafe { ArrowSchema::from_raw(raw_leaf) };
    assert_eq!(
        Shape::of_at(&leaf_schema, MAX_TYPE_NESTING).kind,
        Kind::Leaf
    );
    assert_eq!(
        Shape::of_at(&leaf_schema, MAX_TYPE_NESTING + 1).kind,
        Kind::TooDeep
    );
    assert_eq!(
        Shape::of_at(&leaf_schema, MAX_TYPE_NESTING + 2).kind,
        Kind::TooDeep
    );

    let mut raw_dict_values = RawArrowSchema::empty();
    raw_dict_values.format = str_fmt.as_ptr();
    raw_dict_values.release = Some(noop_schema_release);
    let mut raw_dict = RawArrowSchema::empty();
    raw_dict.format = i32_fmt.as_ptr();
    raw_dict.dictionary = std::ptr::from_mut(&mut raw_dict_values);
    raw_dict.release = Some(noop_schema_release);
    // SAFETY: `raw_dict` and `raw_dict_values` live across `Shape::of_at`.
    let dict_schema = unsafe { ArrowSchema::from_raw(raw_dict) };
    let at_limit = Shape::of_at(&dict_schema, MAX_TYPE_NESTING);
    assert_eq!(at_limit.kind, Kind::Leaf);
    assert_eq!(
        at_limit.dictionary.as_deref().map(|d| d.kind),
        Some(Kind::TooDeep)
    );

    let list_fmt = c"+l";
    let mut child_schema = RawArrowSchema::empty();
    child_schema.format = i32_fmt.as_ptr();
    child_schema.release = Some(noop_schema_release);
    let mut child_ptrs = [std::ptr::from_mut(&mut child_schema)];
    let mut raw_list = RawArrowSchema::empty();
    raw_list.format = list_fmt.as_ptr();
    raw_list.n_children = 1;
    raw_list.children = child_ptrs.as_mut_ptr();
    raw_list.release = Some(noop_schema_release);
    // SAFETY: `raw_list` and `child_schema` stay alive across `Shape::of_at`.
    let list_schema = unsafe { ArrowSchema::from_raw(raw_list) };
    let list_at_limit = Shape::of_at(&list_schema, MAX_TYPE_NESTING);
    assert_eq!(list_at_limit.children.len(), 1);
    assert_eq!(list_at_limit.children[0].kind, Kind::TooDeep);
}
