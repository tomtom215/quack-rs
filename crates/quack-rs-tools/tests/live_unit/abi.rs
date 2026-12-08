// SPDX-License-Identifier: MIT
use quack_rs::abi::*;
use quack_rs_tools::testing::InMemoryDb;

#[test]
fn engine_version_is_readable_and_parses() {
    let _db = InMemoryDb::open().expect("open in-memory DuckDB");
    let version = unsafe { engine_version() }.expect("duckdb_library_version()");
    assert!(
        parse_version(&version).is_some(),
        "engine reported an unparseable version: {version:?}"
    );
}

#[test]
fn linked_engine_layout_matches_the_compiled_bindings() {
    let _db = InMemoryDb::open().expect("open in-memory DuckDB");
    let version = unsafe { engine_version() }.expect("duckdb_library_version()");
    assert_eq!(
        expected_slot_count(&version),
        Some(compiled_slot_count()),
        "KNOWN_LAYOUTS mismatch for DuckDB {version}"
    );
}

#[test]
fn check_reports_compatibility_against_the_linked_engine() {
    let _db = InMemoryDb::open().expect("open in-memory DuckDB");
    let result = unsafe { check() };
    assert!(result.is_compatible(), "ABI check failed: {result:?}");
    assert!(result.error_message().is_none());
}
