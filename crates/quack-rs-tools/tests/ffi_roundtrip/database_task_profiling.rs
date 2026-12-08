// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Live FFI round-trip tests for Phase 5/6 stable-prefix APIs:
//! - [`OwnedDatabase`] (`open_in_memory`, `open`, `open_with_config`, `connect`,
//!   `from_raw` / `into_raw`, `Send`)
//! - [`PendingResult`] & [`PendingState`] (`pending`, `check_state`,
//!   `execute_task`, `execute`, `error`, `is_finished`, early drop)
//! - [`ProfilingInfo`] (`from_connection`, `from_raw_connection`, `metrics`,
//!   `value`, `child_count`, `child`, `children`)
//! - [`TaskState`] & cooperative scheduler helpers (`execute_tasks`,
//!   `execute_n_tasks`, `finish`, `is_finished`, `execution_is_finished`)
//! - Single-statement atomic execution (`execute_one` / `query_one`)

use std::ffi::CString;

use quack_rs::config::DbConfig;
use quack_rs::database::OwnedDatabase;
use quack_rs::profiling::ProfilingInfo;
use quack_rs::query::{execute_one, query_one, PendingState};
use quack_rs::task_state::{
    execute_tasks, execution_is_finished, execution_is_finished_raw, TaskState,
};
use quack_rs::types::TypeId;

use super::Fixture;

fn single_i64(con: &quack_rs::query::OwnedConnection, sql: &str) -> i64 {
    let mut res = con.query_one(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    let chunk = res
        .next_chunk()
        .expect("fetch chunk")
        .expect("expected one chunk");
    assert_eq!(chunk.size(), 1, "{sql} must return one row");
    unsafe { chunk.reader(0).read_i64(0) }
}

fn single_str(con: &quack_rs::query::OwnedConnection, sql: &str) -> String {
    let mut res = con.query_one(sql).unwrap_or_else(|e| panic!("{sql}: {e}"));
    let chunk = res
        .next_chunk()
        .expect("fetch chunk")
        .expect("expected one chunk");
    assert_eq!(chunk.size(), 1, "{sql} must return one row");
    unsafe { chunk.reader(0).read_str(0).to_owned() }
}

// ─── OwnedDatabase ───────────────────────────────────────────────────────────

#[test]
fn owned_database_in_memory_connect_and_raw_roundtrip() {
    let _fx = Fixture::open();
    let db = OwnedDatabase::open_in_memory().expect("open_in_memory");
    assert!(!db.as_raw().is_null());

    {
        let con = db.connect().expect("connect");
        con.execute_one("CREATE TABLE items(n BIGINT)")
            .expect("create table");
        let inserted = con
            .execute_one("INSERT INTO items VALUES (10), (32)")
            .expect("insert");
        assert_eq!(inserted, 2);
        assert_eq!(single_i64(&con, "SELECT sum(n)::BIGINT FROM items"), 42);
    }

    // `into_raw` -> `from_raw` transfers ownership without double-closing.
    let raw = db.into_raw();
    assert!(!raw.is_null());
    let db = unsafe { OwnedDatabase::from_raw(raw) };
    let con = db.connect().expect("reconnect after from_raw");
    assert_eq!(single_i64(&con, "SELECT count(*)::BIGINT FROM items"), 2);
}

#[test]
fn owned_database_file_persistence_and_open_with_config() {
    let _fx = Fixture::open();
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("owned_db_roundtrip.duckdb");
    let c_path = CString::new(db_path.to_str().expect("utf-8 tempdir path")).expect("cstr path");

    {
        let db = OwnedDatabase::open(Some(c_path.as_c_str())).expect("open file db");
        let con = db.connect().expect("connect");
        con.execute_one("CREATE TABLE persisted(v BIGINT)")
            .expect("create");
        con.execute_one("INSERT INTO persisted VALUES (7), (8), (9)")
            .expect("insert");
    }

    // Reopen the same file with an explicit DbConfig (`threads = 2`).
    let mut cfg = DbConfig::new()
        .expect("DbConfig::new")
        .set("threads", "2")
        .expect("set threads");
    let db = OwnedDatabase::open_with_config(Some(c_path.as_c_str()), Some(&mut cfg))
        .expect("reopen with config");
    let con = db.connect().expect("connect");
    assert_eq!(
        single_i64(&con, "SELECT sum(v)::BIGINT FROM persisted"),
        24,
        "rows must persist across close and reopen"
    );
    assert_eq!(
        single_str(&con, "SELECT current_setting('threads')::VARCHAR"),
        "2"
    );

    // An unrecognized configuration parameter fails cleanly with a message.
    let mut bad_cfg = DbConfig::new()
        .expect("DbConfig::new")
        .set("quack_rs_nonexistent_option_xyz", "1")
        .expect("unknown option accepted until open");
    let err = OwnedDatabase::open_with_config(None, Some(&mut bad_cfg))
        .expect_err("unknown option must fail open");
    assert!(!err.as_str().is_empty(), "error must carry a diagnostic");
}

#[test]
fn owned_database_is_send_across_threads() {
    let _fx = Fixture::open();
    let db = OwnedDatabase::open_in_memory().expect("open_in_memory");
    let con = db.connect().expect("connect");
    con.execute_one("CREATE TABLE t(x BIGINT)").expect("create");
    con.execute_one("INSERT INTO t VALUES (123)")
        .expect("insert");
    drop(con);

    let result = std::thread::spawn(move || {
        let worker_con = db.connect().expect("worker connect");
        single_i64(&worker_con, "SELECT x FROM t")
    })
    .join()
    .expect("worker thread must not panic");
    assert_eq!(result, 123);
}

// ─── PendingResult & PendingState ────────────────────────────────────────────

#[test]
fn pending_result_steps_to_completion_and_checks_states() {
    let _fx = Fixture::open();

    // Verify DuckDB's `duckdb_pending_execution_is_finished` agrees with
    // `PendingState::is_terminal` for every state variant.
    for state in [
        PendingState::Ready,
        PendingState::NotReady,
        PendingState::Error,
        PendingState::NoTasksAvailable,
    ] {
        assert_eq!(
            state.is_finished(),
            state.is_terminal(),
            "is_finished mismatch for {state:?}"
        );
    }

    let db = OwnedDatabase::open_in_memory().expect("open_in_memory");
    let con = db.connect().expect("connect");
    let stmt = con
        .prepare("SELECT sum(i)::BIGINT FROM range($1::BIGINT) t(i)")
        .expect("prepare");
    stmt.bind_i64(1, 1000).expect("bind");

    let mut pending = stmt.pending().expect("pending");
    assert!(!pending.as_raw().is_null());
    assert!(pending.error().is_none());

    let mut state = pending.check_state();
    let mut steps = 0usize;
    while !state.is_finished() {
        assert!(!state.is_terminal());
        if state == PendingState::NoTasksAvailable {
            std::thread::yield_now();
        }
        state = pending.execute_task();
        steps += 1;
        assert!(steps < 100_000, "pending loop did not converge");
    }
    assert_eq!(state, PendingState::Ready);
    assert!(pending.error().is_none());

    let mut res = pending.execute().expect("execute pending");
    let chunk = res.next_chunk().expect("fetch").expect("one chunk");
    assert_eq!(chunk.size(), 1);
    assert_eq!(unsafe { chunk.reader(0).read_i64(0) }, 499_500);
}

#[test]
fn pending_result_surfaces_execution_error() {
    let _fx = Fixture::open();
    let db = OwnedDatabase::open_in_memory().expect("open_in_memory");
    let con = db.connect().expect("connect");
    let stmt = con
        .prepare("SELECT CAST(i::VARCHAR || $1::VARCHAR AS INTEGER) FROM range(4) t(i)")
        .expect("prepare");
    stmt.bind_str(1, "_not_an_int").expect("bind");

    let mut pending = stmt.pending().expect("pending");
    let mut state = pending.check_state();
    let mut steps = 0usize;
    while !state.is_finished() {
        if state == PendingState::NoTasksAvailable {
            std::thread::yield_now();
        }
        state = pending.execute_task();
        steps += 1;
        assert!(steps < 100_000, "erroring pending loop did not converge");
    }
    if state == PendingState::Error {
        let msg = pending
            .error()
            .expect("PendingState::Error must carry a message");
        assert_ne!(msg, "");
    }
    let err = pending
        .execute()
        .map(drop)
        .expect_err("invalid cast must fail pending execution");
    assert_ne!(err.as_str(), "");
}

#[test]
fn pending_result_early_drop_leaves_connection_usable() {
    let _fx = Fixture::open();
    let db = OwnedDatabase::open_in_memory().expect("open_in_memory");
    let con = db.connect().expect("connect");

    {
        let stmt = con
            .prepare("SELECT sum(i)::BIGINT FROM range(10000) t(i)")
            .expect("prepare");
        let pending = stmt.pending().expect("pending");
        let _ = pending.check_state();
        // Drop `pending` without calling `execute()`.
    }

    assert_eq!(single_i64(&con, "SELECT 77::BIGINT"), 77);
}

// ─── ProfilingInfo ───────────────────────────────────────────────────────────

fn walk_profiling_tree(
    node: &ProfilingInfo<'_>,
    operators: &mut Vec<String>,
    metric_entries: &mut usize,
) {
    assert!(!node.as_raw().is_null());
    let metrics = node.metrics().expect("every node has a metrics MAP");
    assert_eq!(metrics.type_id(), Some(TypeId::Map));
    *metric_entries += metrics.map_len();
    assert!(node.value(c"__quack_rs_nonexistent_metric__").is_none());
    if let Some(name) = node
        .value(c"OPERATOR_TYPE")
        .or_else(|| node.value(c"type"))
        .and_then(|op| op.as_str().ok())
        .filter(|name| !name.is_empty())
    {
        operators.push(name);
    }
    let count = node.child_count();
    assert!(node.child(count).is_none(), "out-of-bounds child is None");
    let children = node.children();
    assert_eq!(children.len(), count);
    for child in &children {
        walk_profiling_tree(child, operators, metric_entries);
    }
}

#[test]
fn profiling_info_inspects_metrics_values_and_operator_tree() {
    let _fx = Fixture::open();
    let db = OwnedDatabase::open_in_memory().expect("open_in_memory");
    let mut con = db.connect().expect("connect");

    // Profiling is off by default on a fresh connection.
    assert!(ProfilingInfo::from_connection(&mut con).is_none());

    con.execute_one("SET enable_profiling = 'no_output'")
        .expect("enable profiling");
    assert_eq!(
        single_i64(&con, "SELECT sum(i)::BIGINT FROM range(1000) t(i)"),
        499_500
    );

    {
        let root = ProfilingInfo::from_connection(&mut con).expect("profiling root");
        assert!(
            root.child_count() >= 1,
            "profiled aggregate query must have at least one child operator"
        );
        let mut operators = Vec::new();
        let mut metric_entries = 0usize;
        walk_profiling_tree(&root, &mut operators, &mut metric_entries);
        assert!(
            !operators.is_empty(),
            "profiling tree must expose at least one OPERATOR_TYPE"
        );
        assert!(
            metric_entries > 0,
            "profiling tree metrics MAPs must be non-empty"
        );
    }

    // Raw connection accessor returns the same active tree.
    let raw_root = unsafe { ProfilingInfo::from_raw_connection(con.as_raw()) };
    assert!(raw_root.is_some());
}

// ─── TaskState & cooperative execution ───────────────────────────────────────

/// RAII guard that always calls [`TaskState::finish`] on drop (even during
/// unwinding), so a scoped worker thread running `execute_tasks()` can never
/// block `std::thread::scope` indefinitely if an assertion panics.
struct FinishGuard<'a, 'db>(&'a TaskState<'db>);

impl Drop for FinishGuard<'_, '_> {
    fn drop(&mut self) {
        self.0.finish();
    }
}

#[test]
fn task_state_cooperative_worker_and_execution_is_finished() {
    let _fx = Fixture::open();
    // Reserve the entire thread budget for external threads (`threads == external_threads`),
    // so DuckDB spawns zero internal worker threads that could steal `ts.finish()`'s
    // scheduler wakeup from our scoped external worker thread.
    let mut cfg = DbConfig::new()
        .expect("DbConfig::new")
        .set("threads", "2")
        .expect("set threads")
        .set("external_threads", "2")
        .expect("set external_threads");
    let db = OwnedDatabase::open_with_config(None, Some(&mut cfg)).expect("open_with_config");
    let con = db.connect().expect("connect");

    let ts = TaskState::new(&db).expect("TaskState::new");
    assert!(!ts.as_raw().is_null());
    assert!(!ts.is_finished());

    // Bounded task execution and database-level helper both succeed cleanly.
    let _ = ts.execute_n_tasks(4);
    execute_tasks(&db, 4);

    // Scoped worker thread borrows `&ts` while the main thread runs SQL and
    // then signals `finish()`, guaranteeing `Drop` runs only after the worker
    // exits. `FinishGuard` ensures `ts.finish()` always runs even if an
    // assertion panics, so `std::thread::scope` can never block forever waiting
    // on the cooperative worker.
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| {
            ts.execute_tasks();
        });
        let finish_guard = FinishGuard(&ts);
        assert_eq!(
            single_i64(&con, "SELECT sum(i)::BIGINT FROM range(500) t(i)"),
            124_750
        );
        drop(finish_guard);
        assert!(ts.is_finished());
        worker.join().expect("worker must exit cleanly");
    });

    // Safe and raw `execution_is_finished` wrappers agree on the connection state.
    assert_eq!(
        execution_is_finished(&con),
        unsafe { execution_is_finished_raw(con.as_raw()) },
        "safe and raw execution_is_finished wrappers must agree"
    );

    // `from_raw_database` constructs a valid TaskState as well.
    let raw_ts = unsafe { TaskState::from_raw_database(db.as_raw()) }.expect("from_raw_database");
    assert!(!raw_ts.is_finished());
    raw_ts.finish();
    assert!(raw_ts.is_finished());
}

// ─── execute_one & query_one ─────────────────────────────────────────────────

#[test]
fn query_one_and_execute_one_enforce_single_statement_atomically() {
    let fx = Fixture::open();
    let db = OwnedDatabase::open_in_memory().expect("open_in_memory");
    let con = db.connect().expect("connect");

    con.execute_one("CREATE TABLE t(x BIGINT)")
        .expect("create table");
    assert_eq!(
        con.execute_one("INSERT INTO t VALUES (1), (2), (3)")
            .expect("insert 3"),
        3
    );
    // Single statement with surrounding whitespace and trailing semicolon.
    assert_eq!(single_i64(&con, "  SELECT sum(x)::BIGINT FROM t;  "), 6);

    // Zero-statement inputs are refused before execution.
    for empty in ["", "   ", "-- comment only", ";"] {
        let Err(err) = con.execute_one(empty) else {
            panic!("empty input {empty:?} must fail");
        };
        assert!(!err.as_str().is_empty(), "{empty:?}");
        assert!(con.query_one(empty).is_err(), "query_one({empty:?})");
    }

    // Interior NUL byte is refused.
    assert!(con.execute_one("SELECT 1\0").is_err());
    assert!(con.query_one("SELECT 1\0").is_err());

    // Multi-statement strings are rejected BEFORE anything runs.
    let multi = "INSERT INTO t VALUES (100); SELECT 1";
    let err = con
        .execute_one(multi)
        .expect_err("multi-statement execute_one must fail");
    assert!(
        err.as_str().contains("expected exactly 1"),
        "unexpected error: {err}"
    );
    assert!(con.query_one(multi).is_err());
    assert_eq!(
        single_i64(&con, "SELECT count(*)::BIGINT FROM t"),
        3,
        "first statement in multi-statement string must NOT have executed"
    );

    // DuckDB 2.0 partial-execution hazard: valid statement followed by syntax error.
    let partial_hazard = "INSERT INTO t VALUES (999); SELECT FROM BAD SYNTAX";
    assert!(con.execute_one(partial_hazard).is_err());
    assert!(con.query_one(partial_hazard).is_err());
    assert_eq!(
        single_i64(&con, "SELECT count(*)::BIGINT FROM t"),
        3,
        "valid prefix before syntax error must NOT execute"
    );

    // Bind error on a single statement surfaces DuckDB's diagnostic.
    let bind_err = con
        .query_one("SELECT * FROM quack_rs_no_such_table")
        .map(drop)
        .expect_err("missing table");
    assert_ne!(bind_err.as_str(), "");

    // Free functions on a raw `duckdb_connection`.
    unsafe { execute_one(fx.con(), "CREATE TEMP TABLE q1_free(a BIGINT)") }
        .expect("free execute_one");
    assert_eq!(
        unsafe { execute_one(fx.con(), "INSERT INTO q1_free VALUES (11), (22)") }
            .expect("free insert"),
        2
    );
    let mut free_res =
        unsafe { query_one(fx.con(), "SELECT sum(a)::BIGINT FROM q1_free") }.expect("free query");
    let chunk = free_res.next_chunk().expect("fetch").expect("chunk");
    assert_eq!(unsafe { chunk.reader(0).read_i64(0) }, 33);
}
