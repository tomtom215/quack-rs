// SPDX-License-Identifier: MIT
use quack_rs::datetime;
use quack_rs::value::Value;
use quack_rs_tools::testing::InMemoryDb;

#[cfg(feature = "duckdb-1-5")]
fn rendered(value: &Value) -> String {
    value.display_string().expect("DuckDB should render")
}

#[cfg(feature = "duckdb-1-5")]
#[test]
fn scalar_constructors_render_as_duckdb_would() {
    let _db = InMemoryDb::open().expect("open in-memory DuckDB");
    assert_eq!(rendered(&Value::boolean(true)), "true");
    assert_eq!(rendered(&Value::bigint(-42)), "-42");
    assert_eq!(rendered(&Value::varchar("hello")), "'hello'");
    assert_eq!(rendered(&Value::date(0)), "'1970-01-01'::DATE");
    assert_eq!(
        rendered(&Value::timestamp(0).expect("in range")),
        "'1970-01-01 00:00:00'::TIMESTAMP"
    );
    assert!(Value::null_value().display_string().is_some());
}

#[test]
fn temporal_constructors_round_trip_through_accessors() {
    let _db = InMemoryDb::open().expect("open in-memory DuckDB");
    let days = unsafe {
        datetime::date_to_days(datetime::Date {
            year: 2026,
            month: 8,
            day: 18,
        })
    }
    .expect("valid date");
    assert_eq!(Value::date(days).as_date(), Some(days));
    let micros = 1_700_000_000_000_000_i64;
    assert_eq!(
        Value::timestamp(micros).expect("in range").as_timestamp(),
        Some(micros)
    );
    assert_eq!(Value::bigint(i64::MIN).as_i64(), Some(i64::MIN));
    assert_eq!(Value::bigint(i64::MAX).as_i64(), Some(i64::MAX));
}

#[test]
fn as_str_truncates_at_an_embedded_nul() {
    let _db = InMemoryDb::open().expect("open in-memory DuckDB");
    let value = Value::varchar("a\0b");
    assert_eq!(value.as_str().expect("utf8"), "a");
}

#[test]
fn uuid_round_trips_including_the_high_bit() {
    let _db = InMemoryDb::open().expect("open in-memory DuckDB");
    for bits in [0_u128, 1, u128::MAX, 1 << 127, (1 << 127) - 1] {
        assert_eq!(Value::uuid(bits).as_uuid(), Some(bits));
    }
}

#[test]
fn list_and_map_accessors_bounds_check() {
    let _db = InMemoryDb::open().expect("open in-memory DuckDB");
    let scalar = Value::bigint(1);
    assert_eq!(scalar.list_len(), 0);
    assert!(scalar.list_child(0).is_none());
    assert_eq!(scalar.map_len(), 0);
    assert!(scalar.map_key(0).is_none());
    assert!(scalar.map_value(0).is_none());
}

#[test]
fn accessors_on_a_null_handle_do_not_crash() {
    let _db = InMemoryDb::open().expect("open in-memory DuckDB");
    let value = unsafe { Value::from_raw(std::ptr::null_mut()) };
    assert!(value.is_null());
    assert!(value.as_str().is_err());
    #[cfg(feature = "duckdb-1-5")]
    assert!(value.display_string().is_none());
    assert!(value.struct_child(0).is_none());
}

#[test]
fn blob_value_non_utf8_bytes_round_trip() {
    let _db = InMemoryDb::open().expect("should initialize DuckDB");
    let payload = [
        0x80u8, 0xF0, 0x01, 0x42, 0xFF, 0x00, 0xFE, 0x7F, 0xAA, 0x55, 0xC0, 0xAF, 0x90,
    ];
    let len = u64::try_from(payload.len()).unwrap();
    let raw = unsafe { libduckdb_sys::duckdb_create_blob(payload.as_ptr(), len) };
    let value = unsafe { Value::from_raw(raw) };
    assert_eq!(value.as_blob().expect("blob"), payload);
}

#[test]
fn blob_value_empty_bytes_round_trip() {
    let _db = InMemoryDb::open().expect("should initialize DuckDB");
    let payload = [];
    let raw = unsafe { libduckdb_sys::duckdb_create_blob(payload.as_ptr(), 0) };
    let value = unsafe { Value::from_raw(raw) };
    assert_eq!(value.as_blob().expect("blob"), Vec::<u8>::new());
}
