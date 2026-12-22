// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>

//! Keep callback aborts and hangs out of the parent test process.

use super::Fixture;
use quack_rs::cast::CastFunctionBuilder;
use quack_rs::types::TypeId;
use quack_rs::vector::VectorWriter;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn isolated(case: &str) {
    // Backtraces can fill a pipe before the child exits. Keep stderr available
    // even when the timeout kills a child during a callback.
    let stderr = tempfile::NamedTempFile::new().unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "callback_lifetimes::probe",
            "--nocapture",
            "--ignored",
        ])
        .env("QUACK_CALLBACK_PROBE", case)
        .stdout(Stdio::null())
        .stderr(stderr.reopen().unwrap())
        .spawn()
        .unwrap();
    let start = Instant::now();
    let timeout = Duration::from_secs(if case == "direct" { 5 } else { 60 });
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if start.elapsed() >= timeout {
            child.kill().unwrap();
            child.wait().unwrap();
            break None;
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let bytes = std::fs::read(stderr.path()).unwrap();
    let log = String::from_utf8_lossy(&bytes);
    let Some(status) = status else {
        assert!(
            case == "direct"
                && log.contains("entered callback")
                && !log.contains("returned from SQL"),
            "{case} timed out: {log}"
        );
        return;
    };
    assert!(
        status.success() && log.contains("probe complete"),
        "{case}: {status} {log}"
    );
    assert_ne!(
        case, "direct",
        "recheck the documented re-entry restriction"
    );
}

#[test]
#[ignore = "child process entry point for the isolated callback tests"]
fn probe() {
    let Ok(case) = std::env::var("QUACK_CALLBACK_PROBE") else {
        return;
    };
    let fx = Fixture::open_without_extensions();
    match case.as_str() {
        #[cfg(feature = "duckdb-1-5")]
        "direct" | "independent" | "deferred" | "payload" => log_probe(&case),
        "grouped" | "multi" | "control" => aggregate_probe(fx, &case),
        _ => cast_probe(&fx, &case),
    }
    eprintln!("probe complete");
}

#[test]
fn cast_result_boundaries() {
    for case in ["success", "ordinary", "display", "cleanup"] {
        isolated(case);
    }
}

struct Fault(String);

impl std::fmt::Display for Fault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        assert_ne!(self.0, "display", "display failed");
        f.write_str("ordinary cast error")
    }
}
impl Drop for Fault {
    fn drop(&mut self) {
        assert_ne!(self.0, "cleanup", "cleanup failed");
    }
}

quack_rs::cast_callback_result!(cast, |_info, count, _input, output| -> Result<(), Fault> {
    let case = std::env::var("QUACK_CALLBACK_PROBE").unwrap();
    if case != "success" {
        return Err(Fault(case));
    }
    // SAFETY: The cast receives an INTEGER output vector.
    let mut writer = unsafe { VectorWriter::from_vector(output) };
    for row in 0..count as usize {
        // SAFETY: The loop is bounded by the supplied row count.
        unsafe { writer.write_i32(row, 42) };
    }
    Ok(())
});

fn cast_probe(fx: &Fixture, case: &str) {
    // SAFETY: the connection is open and cast writes INTEGER results.
    unsafe {
        CastFunctionBuilder::new(TypeId::Varchar, TypeId::Integer)
            .function(cast)
            .register(fx.con())
    }
    .unwrap();
    let sql = "SELECT 'abc'::INTEGER";
    if case == "success" {
        // SAFETY: The cast returns INTEGER.
        assert_eq!(fx.scalar(sql, |r, i| unsafe { r.read_i32(i) }), Some(42));
    } else {
        // SAFETY: The fixture keeps the connection open.
        let err = unsafe { quack_rs::query::query(fx.con(), sql) }
            .err()
            .expect("cast failed");
        let expected = match case {
            "ordinary" => "ordinary cast error",
            "display" => "display failed",
            "cleanup" => "cleanup failed",
            _ => unreachable!(),
        };
        assert!(err.to_string().contains(expected), "{err}");
        assert_eq!(
            // SAFETY: The expression returns INTEGER. The fixture checks validity.
            fx.scalar("SELECT TRY_CAST('abc' AS INTEGER)", |r, i| unsafe {
                r.read_i32(i)
            }),
            None
        );
    }
    assert_eq!(
        // SAFETY: The constant has type INTEGER.
        fx.scalar("SELECT 7", |r, i| unsafe { r.read_i32(i) }),
        Some(7)
    );
}

#[cfg(feature = "duckdb-1-5")]
#[test]
fn deferred_and_independent_logging() {
    isolated("independent");
    isolated("deferred");
    isolated("payload");
}

#[cfg(feature = "duckdb-1-5")]
#[test]
#[ignore = "bounded characterization of unsupported same-database callback SQL"]
fn direct_logging() {
    isolated("direct");
}

#[cfg(feature = "duckdb-1-5")]
fn log_probe(case: &str) {
    use quack_rs::{database::OwnedDatabase, log_storage::LogStorageBuilder};
    let db = OwnedDatabase::open_in_memory().unwrap();
    let other = OwnedDatabase::open_in_memory().unwrap();
    let con = db.connect().unwrap();
    let payload = case == "payload";
    let immediate = match case {
        "deferred" | "payload" => None,
        "independent" => Some(other.connect().unwrap()),
        _ => Some(db.connect().unwrap()),
    }
    .map(std::sync::Mutex::new);
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    LogStorageBuilder::try_new("probe")
        .unwrap()
        .write_log_entry(move |entry| {
            if entry.message != "event" {
                return;
            }
            if let Some(second) = &immediate {
                eprintln!("entered callback");
                second.lock().unwrap().query("SELECT 42").unwrap();
                eprintln!("returned from SQL");
            }
            let _ = tx.try_send(entry.message.to_owned());
            if payload {
                // Dropping this caught panic payload itself panics.
                std::panic::panic_any(Fault("cleanup".into()));
            }
        })
        .register_database(&db)
        .unwrap();
    for sql in [
        "SET logging_storage='probe'",
        "SET enable_logging=true",
        "SET logging_level='info'",
        "SELECT write_log('event')",
        "SET enable_logging=false",
    ] {
        con.query(sql).unwrap();
    }
    assert_eq!(rx.try_recv().unwrap(), "event");
    con.query("SELECT 42").unwrap();
}

#[test]
fn initializer_teardown() {
    for case in ["control", "grouped", "multi"] {
        isolated(case);
    }
}

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
static STARTED: AtomicUsize = AtomicUsize::new(0);
static DROPPED: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());

struct Tracked(usize);
impl quack_rs::aggregate::AggregateState for Tracked {}
impl Default for Tracked {
    fn default() -> Self {
        let id = STARTED.fetch_add(1, SeqCst);
        assert_ne!(id, 37, "initializer 38");
        Self(id)
    }
}
impl Drop for Tracked {
    fn drop(&mut self) {
        DROPPED.lock().unwrap().push(self.0);
    }
}

quack_rs::aggregate_update_callback!(update, |_info, _input, _states| {});
quack_rs::aggregate_combine_callback!(combine, |_info, _source, _target, _count| {});
quack_rs::aggregate_finalize_callback!(finalize, |_info, _source, result, count, offset| {
    // SAFETY: The aggregate declares an INTEGER result.
    let mut writer = unsafe { VectorWriter::from_vector(result) };
    for row in offset..offset + count {
        // SAFETY: DuckDB supplied this output range.
        unsafe { writer.write_i32(row as usize, 42) };
    }
});

fn aggregate_probe(fx: Fixture, case: &str) {
    fx.query("SET threads=1");
    // SAFETY: the connection is open and all callbacks use the declared layout.
    unsafe {
        quack_rs::aggregate::AggregateFunctionBuilder::new("tracked")
            .param(TypeId::BigInt)
            .returns(TypeId::Integer)
            .ffi_state::<Tracked>()
            .update(update)
            .combine(combine)
            .finalize(finalize)
            .register(fx.con())
    }
    .unwrap();
    let version = fx.engine_version_tuple();
    if case == "control" {
        assert_eq!(
            // SAFETY: The aggregate returns INTEGER.
            fx.scalar("SELECT tracked(i) FROM range(100) t(i)", |r, i| unsafe {
                r.read_i32(i)
            }),
            Some(42)
        );
    } else {
        let sql = if case == "multi" {
            let columns = (0..64)
                .map(|i| format!("tracked(i+{i})"))
                .collect::<Vec<_>>()
                .join(",");
            format!("SELECT {columns} FROM range(100) t(i)")
        } else {
            "SELECT tracked(i) FROM range(2000) t(i) GROUP BY i".to_owned()
        };
        // SAFETY: The fixture keeps the connection open.
        let err = unsafe { quack_rs::query::query(fx.con(), &sql) }
            .err()
            .expect("initializer panic");
        assert!(err.to_string().contains("initializer 38"), "{err}");
        assert_eq!(STARTED.load(SeqCst), 38);
        fx.query("SELECT 1");
    }
    drop(fx);
    let mut ids = DROPPED.lock().unwrap();
    ids.sort_unstable();
    let expected = if case == "control" {
        let count = STARTED.load(SeqCst);
        assert!(count > 0);
        count
    } else if case == "multi" && matches!(version, (2, 0, 0 | 1)) {
        // Upstream missing destructors. Revisit when DuckDB fixes teardown.
        0
    } else {
        37
    };
    assert_eq!(
        *ids,
        (0..expected).collect::<Vec<_>>(),
        "{version:?} {case}"
    );
}
