// SPDX-License-Identifier: MIT
use libduckdb_sys::duckdb_connection;
use quack_rs::table_description::TableDescription;
use quack_rs_tools::testing::InMemoryDb;

fn open_raw_connection() -> (libduckdb_sys::duckdb_database, duckdb_connection) {
    let _db = InMemoryDb::open().unwrap();
    let mut db: libduckdb_sys::duckdb_database = core::ptr::null_mut();
    let mut con: duckdb_connection = core::ptr::null_mut();
    unsafe {
        assert_eq!(
            libduckdb_sys::duckdb_open(core::ptr::null(), &raw mut db),
            libduckdb_sys::DuckDBSuccess
        );
        assert_eq!(
            libduckdb_sys::duckdb_connect(db, &raw mut con),
            libduckdb_sys::DuckDBSuccess
        );
    }
    (db, con)
}

unsafe fn close_raw_connection(mut con: duckdb_connection, mut db: libduckdb_sys::duckdb_database) {
    unsafe {
        libduckdb_sys::duckdb_disconnect(&raw mut con);
        libduckdb_sys::duckdb_close(&raw mut db);
    }
}

#[test]
fn describe_existing_table() {
    let (db, con) = open_raw_connection();
    unsafe {
        assert_eq!(
            libduckdb_sys::duckdb_query(
                con,
                c"CREATE TABLE test_tbl (id INTEGER, name VARCHAR, score DOUBLE)".as_ptr(),
                core::ptr::null_mut()
            ),
            libduckdb_sys::DuckDBSuccess
        );
    }
    let desc = unsafe { TableDescription::create(con, "main", "test_tbl") }.unwrap();
    #[cfg(feature = "duckdb-1-5")]
    assert_eq!(desc.column_count(), 3);
    assert_eq!(desc.column_name(0), Some("id".to_string()));
    assert_eq!(desc.column_name(1), Some("name".to_string()));
    assert_eq!(desc.column_name(2), Some("score".to_string()));
    assert_eq!(desc.column_name(99), None);
    #[cfg(feature = "duckdb-1-5")]
    {
        assert!(desc.column_type(0).is_some());
        assert!(desc.column_type(99).is_none());
    }
    drop(desc);
    unsafe { close_raw_connection(con, db) };
}

#[test]
fn describe_nonexistent_table_returns_error() {
    let (db, con) = open_raw_connection();
    let result = unsafe { TableDescription::create(con, "main", "no_such_table") };
    assert!(result.err().unwrap().to_string().contains("no_such_table"));
    unsafe { close_raw_connection(con, db) };
}

#[test]
fn describe_schema_null_byte_rejected() {
    let (db, con) = open_raw_connection();
    let result = unsafe { TableDescription::create(con, "bad\0schema", "t") };
    assert!(result.err().unwrap().to_string().contains("null byte"));
    unsafe { close_raw_connection(con, db) };
}

#[test]
fn describe_table_null_byte_rejected() {
    let (db, con) = open_raw_connection();
    let result = unsafe { TableDescription::create(con, "main", "bad\0table") };
    assert!(result.err().unwrap().to_string().contains("null byte"));
    unsafe { close_raw_connection(con, db) };
}
