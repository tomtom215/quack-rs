// SPDX-License-Identifier: MIT
use libduckdb_sys::duckdb_connection;
use quack_rs::client_context::ClientContext;
use quack_rs_tools::testing::InMemoryDb;

fn open_raw_connection() -> (libduckdb_sys::duckdb_database, duckdb_connection) {
    let _db = InMemoryDb::open().unwrap();
    let mut db: libduckdb_sys::duckdb_database = core::ptr::null_mut();
    let mut con: duckdb_connection = core::ptr::null_mut();
    unsafe {
        let rc = libduckdb_sys::duckdb_open(core::ptr::null(), &raw mut db);
        assert_eq!(rc, libduckdb_sys::DuckDBSuccess);
        let rc = libduckdb_sys::duckdb_connect(db, &raw mut con);
        assert_eq!(rc, libduckdb_sys::DuckDBSuccess);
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
fn from_connection_succeeds() {
    let (db, con) = open_raw_connection();
    let ctx = unsafe { ClientContext::from_connection(con) };
    assert!(ctx.is_ok(), "{:?}", ctx.err());
    drop(ctx.unwrap());
    unsafe { close_raw_connection(con, db) };
}

#[test]
fn connection_id_distinguishes_connections_and_is_stable() {
    let (db, con) = open_raw_connection();
    let mut con2: duckdb_connection = core::ptr::null_mut();
    let rc = unsafe { libduckdb_sys::duckdb_connect(db, &raw mut con2) };
    assert_eq!(rc, libduckdb_sys::DuckDBSuccess);
    let ctx = unsafe { ClientContext::from_connection(con) }.unwrap();
    let ctx_again = unsafe { ClientContext::from_connection(con) }.unwrap();
    let ctx2 = unsafe { ClientContext::from_connection(con2) }.unwrap();
    assert_eq!(ctx.connection_id(), ctx_again.connection_id());
    assert_ne!(ctx.connection_id(), ctx2.connection_id());
    drop((ctx, ctx_again, ctx2));
    unsafe {
        libduckdb_sys::duckdb_disconnect(&raw mut con2);
        close_raw_connection(con, db);
    }
}

#[test]
fn config_option_of_a_null_setting_is_none_not_an_abort() {
    let (db, con) = open_raw_connection();
    let ctx = unsafe { ClientContext::from_connection(con) }.unwrap();
    assert_eq!(ctx.config_option(c"enable_profiling"), None);
    assert!(ctx.config_option(c"threads").is_some());
    drop(ctx);
    unsafe { close_raw_connection(con, db) };
}

#[test]
fn config_option_returns_some_for_known_setting() {
    let (db, con) = open_raw_connection();
    let ctx = unsafe { ClientContext::from_connection(con) }.unwrap();
    let threads = ctx.config_option(c"threads");
    assert!(threads.is_some());
    let val: usize = threads.unwrap().parse().expect("numeric");
    assert!(val > 0);
    drop(ctx);
    unsafe { close_raw_connection(con, db) };
}

#[test]
fn catalog_is_found_by_name_inside_a_transaction() {
    let (db, con) = open_raw_connection();
    unsafe {
        libduckdb_sys::duckdb_query(con, c"BEGIN TRANSACTION".as_ptr(), core::ptr::null_mut());
    }
    let ctx = unsafe { ClientContext::from_connection(con) }.unwrap();
    assert!(unsafe { ctx.catalog(c"") }.is_none());
    let catalog = unsafe { ctx.catalog(c"memory") }.expect("memory catalog");
    assert_eq!(catalog.type_name(), Some("duckdb"));
    drop(catalog);
    drop(ctx);
    unsafe {
        libduckdb_sys::duckdb_query(con, c"ROLLBACK".as_ptr(), core::ptr::null_mut());
        close_raw_connection(con, db);
    }
}
