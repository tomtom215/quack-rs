// SPDX-License-Identifier: MIT
use quack_rs::types::logical_type::MAX_UNION_MEMBERS;
use quack_rs::types::{LogicalType, TypeId};
use quack_rs_tools::testing::InMemoryDb;

#[test]
fn try_constructors_reject_interior_null_bytes() {
    let _db = InMemoryDb::open().expect("open in-memory DuckDB");
    assert!(LogicalType::try_struct_type(&[("a\0b", TypeId::BigInt)]).is_err());
    assert!(LogicalType::try_union_type(&[("a\0b", TypeId::BigInt)]).is_err());
    assert!(LogicalType::try_enum_type(&["ok", "a\0b"]).is_err());
    let lt = LogicalType::try_new(TypeId::BigInt).expect("BIGINT");
    assert!(unsafe { lt.try_set_alias("a\0b") }.is_err());
}

#[test]
fn try_constructor_errors_name_the_failing_step() {
    let _db = InMemoryDb::open().expect("open in-memory DuckDB");
    let Err(err) = LogicalType::try_enum_type(&["a\0b"]) else {
        panic!("try_enum_type must reject an interior NUL");
    };
    assert!(err.to_string().contains("null byte"), "{err}");
}

#[test]
fn type_ids_from_duckdb_1_4_resolve_without_any_feature() {
    use libduckdb_sys::{
        duckdb_create_logical_type, DUCKDB_TYPE_DUCKDB_TYPE_ANY, DUCKDB_TYPE_DUCKDB_TYPE_BIGNUM,
        DUCKDB_TYPE_DUCKDB_TYPE_SQLNULL, DUCKDB_TYPE_DUCKDB_TYPE_TIME_NS,
    };
    let _db = InMemoryDb::open().expect("open in-memory DuckDB");
    for (raw, want) in [
        (DUCKDB_TYPE_DUCKDB_TYPE_TIME_NS, TypeId::TimeNs),
        (DUCKDB_TYPE_DUCKDB_TYPE_BIGNUM, TypeId::Varint),
        (DUCKDB_TYPE_DUCKDB_TYPE_ANY, TypeId::Any),
        (DUCKDB_TYPE_DUCKDB_TYPE_SQLNULL, TypeId::SqlNull),
    ] {
        let ty = unsafe { LogicalType::from_raw(duckdb_create_logical_type(raw)) };
        let got = unsafe { libduckdb_sys::duckdb_get_type_id(ty.as_raw()) };
        if raw == DUCKDB_TYPE_DUCKDB_TYPE_TIME_NS
            && got == libduckdb_sys::DUCKDB_TYPE_DUCKDB_TYPE_INVALID
        {
            continue;
        }
        unsafe {
            assert_eq!(ty.try_get_type_id(), Some(want));
            assert_eq!(ty.get_type_id(), want);
        }
    }
}

#[test]
fn struct_and_union_constructors_apply_duckdbs_name_rules() {
    let _db = InMemoryDb::open().expect("open in-memory DuckDB");
    assert!(
        LogicalType::try_struct_type(&[("a", TypeId::Integer), ("a", TypeId::Integer)]).is_err()
    );
    assert!(
        LogicalType::try_struct_type(&[("a", TypeId::Integer), ("A", TypeId::Integer)]).is_err()
    );
    assert!(
        LogicalType::try_union_type(&[("m", TypeId::Integer), ("M", TypeId::Varchar)]).is_err()
    );
    assert!(LogicalType::try_struct_type(&[("", TypeId::Integer), ("", TypeId::Integer)]).is_ok());

    let owned: Vec<String> = (0..=MAX_UNION_MEMBERS).map(|i| format!("m{i}")).collect();
    let members: Vec<(&str, TypeId)> = owned
        .iter()
        .map(|n| (n.as_str(), TypeId::Integer))
        .collect();
    assert!(LogicalType::try_union_type(&members[..MAX_UNION_MEMBERS]).is_ok());
    let err = LogicalType::try_union_type(&members).expect_err("one member too many");
    assert!(
        err.to_string()
            .contains(&format!("at most {MAX_UNION_MEMBERS}")),
        "{err}"
    );
}

#[test]
fn decimal_and_array_have_fallible_forms() {
    let _db = InMemoryDb::open().expect("open in-memory DuckDB");
    assert!(LogicalType::try_decimal(18, 3).is_ok());
    for (w, s) in [(0, 0), (39, 0), (5, 6)] {
        let err = LogicalType::try_decimal(w, s).expect_err("out of range");
        assert_eq!(err.api_func(), "duckdb_create_decimal_type");
    }
    assert!(LogicalType::try_array(TypeId::Float, 99_999).is_ok());
    assert!(LogicalType::try_array(TypeId::Float, 100_000).is_err());
    assert!(LogicalType::try_array(TypeId::Struct, 3).is_err());
    let element = LogicalType::new(TypeId::Integer);
    assert!(LogicalType::try_list_from_logical(&element).is_ok());
    assert!(LogicalType::try_map_from_logical(&element, &element).is_ok());
}

#[test]
fn try_constructors_build_valid_types() {
    let _db = InMemoryDb::open().expect("open in-memory DuckDB");
    let s = LogicalType::try_struct_type(&[("x", TypeId::BigInt), ("y", TypeId::Varchar)])
        .expect("struct");
    unsafe {
        assert_eq!(s.get_type_id(), TypeId::Struct);
        assert_eq!(s.struct_child_count(), 2);
        assert_eq!(s.struct_child_name(0), "x");
    }
    let u = LogicalType::try_union_type(&[("a", TypeId::BigInt), ("b", TypeId::Double)])
        .expect("union");
    unsafe {
        assert_eq!(u.get_type_id(), TypeId::Union);
        assert_eq!(u.union_member_count(), 2);
    }
    let e = LogicalType::try_enum_type(&["red", "green", "blue"]).expect("enum");
    unsafe {
        assert_eq!(e.get_type_id(), TypeId::Enum);
        assert_eq!(e.enum_dictionary_size(), 3);
        assert_eq!(e.enum_dictionary_value(1), "green");
    }
    let nested = LogicalType::try_struct_type_from_logical(&[(
        "inner",
        LogicalType::try_list(TypeId::Integer).expect("list"),
    )])
    .expect("nested struct");
    unsafe {
        assert_eq!(nested.get_type_id(), TypeId::Struct);
        assert_eq!(nested.struct_child_type(0).get_type_id(), TypeId::List);
    }
}
