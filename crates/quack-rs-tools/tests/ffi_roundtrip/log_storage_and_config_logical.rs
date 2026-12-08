// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Live FFI round-trip tests for Phase 5/6 `duckdb-1-5` APIs:
//! - [`LogStorageBuilder`] (live entry capture, panic guard, drop-once-on-close,
//!   and `DuckDB` L20 duplicate-name double-free regression including concurrent
//!   duplicate attempts)
//! - [`ConfigOptionBuilder::logical_type`] and
//!   [`ConfigOptionBuilder::default_value_typed`] (complex `LIST`, `DECIMAL`,
//!   `STRUCT`, typed scalar defaults, and mismatch/null/pseudo-type refusals)

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use quack_rs::config_option::{ConfigOptionBuilder, ConfigOptionScope};
use quack_rs::database::OwnedDatabase;
use quack_rs::log_storage::LogStorageBuilder;
use quack_rs::types::{LogicalType, TypeId};
use quack_rs::value::Value;

use super::Fixture;

struct DropCounter(Arc<AtomicUsize>);

impl Drop for DropCounter {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[derive(Debug)]
struct CapturedEntry {
    timestamp_micros: i64,
    level: String,
    log_type: String,
    message: String,
}

// ─── LogStorageBuilder ───────────────────────────────────────────────────────

#[test]
fn log_storage_captures_live_entries_and_drops_once_on_database_close() {
    let _fx = Fixture::open();
    let entries: Arc<Mutex<Vec<CapturedEntry>>> = Arc::new(Mutex::new(Vec::new()));
    let drops = Arc::new(AtomicUsize::new(0));

    {
        let db = OwnedDatabase::open_in_memory().expect("open_in_memory");
        let entries_cb = Arc::clone(&entries);
        let counter = DropCounter(Arc::clone(&drops));
        LogStorageBuilder::try_new("quack_live_log")
            .expect("valid name")
            .write_log_entry(move |entry| {
                let _ = &counter;
                entries_cb.lock().expect("lock").push(CapturedEntry {
                    timestamp_micros: entry.timestamp_micros,
                    level: entry.level.to_owned(),
                    log_type: entry.log_type.to_owned(),
                    message: entry.message.to_owned(),
                });
            })
            .register_database(&db)
            .expect("register log storage");

        assert_eq!(
            drops.load(Ordering::SeqCst),
            0,
            "callback must remain alive while database is open"
        );

        let con = db.connect().expect("connect");
        con.execute_one("SET logging_storage = 'quack_live_log'")
            .expect("set logging_storage");
        con.execute_one("SET enable_logging = true")
            .expect("enable logging");
        con.execute_one("SET logging_level = 'info'")
            .expect("set logging_level");
        let _ = con
            .query_one(
                "SELECT write_log('quack_live_probe', level := 'info', \
                 scope := 'connection', log_type := 'quack_test')",
            )
            .expect("write_log");

        let found = entries.lock().expect("lock").iter().any(|e| {
            e.message.contains("quack_live_probe")
                && e.level.eq_ignore_ascii_case("INFO")
                && e.log_type == "quack_test"
                && e.timestamp_micros > 0
        });
        assert!(
            found,
            "expected captured probe entry, got: {:?}",
            entries.lock().expect("lock")
        );
    }

    assert_eq!(
        drops.load(Ordering::SeqCst),
        1,
        "callback must be dropped exactly once when OwnedDatabase closes"
    );
}

/// Regression test for `DuckDB` L20: in `DuckDB` 1.5.0–2.0.1,
/// `duckdb_register_log_storage` invokes the extra-data destructor on a
/// duplicate name and leaves the pointer intact so `duckdb_destroy_log_storage`
/// invokes it a second time. `LogStorageBuilder`'s pinned live-pointer registry
/// must turn every duplicate registration into a clean `Err` with exactly one
/// drop — both sequentially and concurrently across threads.
#[test]
fn log_storage_duplicate_name_does_not_double_free() {
    let _fx = Fixture::open();
    let first_drops = Arc::new(AtomicUsize::new(0));
    let mem_first_drops = Arc::new(AtomicUsize::new(0));

    {
        let db = OwnedDatabase::open_in_memory().expect("open_in_memory");
        let first_counter = DropCounter(Arc::clone(&first_drops));
        LogStorageBuilder::try_new("quack_dup_log")
            .expect("name")
            .write_log_entry(move |_| {
                let _ = &first_counter;
            })
            .register_database(&db)
            .expect("initial registration succeeds");
        assert_eq!(first_drops.load(Ordering::SeqCst), 0);

        // Sequential duplicate registrations against our own name.
        for iter in 0..5 {
            let dup_drops = Arc::new(AtomicUsize::new(0));
            let dup_counter = DropCounter(Arc::clone(&dup_drops));
            let err = LogStorageBuilder::try_new("quack_dup_log")
                .expect("name")
                .write_log_entry(move |_| {
                    let _ = &dup_counter;
                })
                .register_database(&db)
                .expect_err("duplicate log storage name must fail");
            assert!(
                err.as_str().contains("quack_dup_log"),
                "iter {iter}: unexpected error {err}"
            );
            assert_eq!(
                dup_drops.load(Ordering::SeqCst),
                1,
                "iter {iter}: failed registration must drop callback exactly once"
            );
            assert_eq!(
                first_drops.load(Ordering::SeqCst),
                0,
                "iter {iter}: original registered callback must remain alive"
            );
        }

        // Registering `"memory"` succeeds once (DuckDB handles built-in
        // `"memory"` / `"stdout"` / `"file"` outside `registered_log_storages`
        // across 1.5–2.0), and a second registration fails cleanly with one drop.
        let mem_first = DropCounter(Arc::clone(&mem_first_drops));
        LogStorageBuilder::try_new("memory")
            .expect("name")
            .write_log_entry(move |_| {
                let _ = &mem_first;
            })
            .register_database(&db)
            .expect("initial 'memory' log storage registration succeeds");
        assert_eq!(mem_first_drops.load(Ordering::SeqCst), 0);

        let mem_dup_drops = Arc::new(AtomicUsize::new(0));
        let mem_dup = DropCounter(Arc::clone(&mem_dup_drops));
        assert!(
            LogStorageBuilder::try_new("memory")
                .expect("name")
                .write_log_entry(move |_| {
                    let _ = &mem_dup;
                })
                .register_database(&db)
                .is_err(),
            "duplicate 'memory' storage name must be rejected"
        );
        assert_eq!(mem_dup_drops.load(Ordering::SeqCst), 1);

        // Concurrent duplicate registrations across threads stress the pinned
        // `LIVE_EXTRA_DATA` ABA registry under real heap allocation/reuse.
        std::thread::scope(|scope| {
            let handles: Vec<_> = (0..4)
                .map(|_| {
                    scope.spawn(|| {
                        let thread_db =
                            OwnedDatabase::open_in_memory().expect("thread open_in_memory");
                        let owner_drops = Arc::new(AtomicUsize::new(0));
                        let owner_counter = DropCounter(Arc::clone(&owner_drops));
                        LogStorageBuilder::try_new("quack_concurrent_dup")
                            .expect("name")
                            .write_log_entry(move |_| {
                                let _ = &owner_counter;
                            })
                            .register_database(&thread_db)
                            .expect("initial thread registration");
                        for _ in 0..4 {
                            let d = Arc::new(AtomicUsize::new(0));
                            let c = DropCounter(Arc::clone(&d));
                            let res = LogStorageBuilder::try_new("quack_concurrent_dup")
                                .expect("name")
                                .write_log_entry(move |_| {
                                    let _ = &c;
                                })
                                .register_database(&thread_db);
                            assert!(res.is_err(), "concurrent duplicate must fail");
                            assert_eq!(
                                d.load(Ordering::SeqCst),
                                1,
                                "concurrent failed registration must drop callback exactly once"
                            );
                        }
                        assert_eq!(owner_drops.load(Ordering::SeqCst), 0);
                        drop(thread_db);
                        assert_eq!(owner_drops.load(Ordering::SeqCst), 1);
                    })
                })
                .collect();
            for h in handles {
                h.join().expect("thread must not panic or abort");
            }
        });

        assert_eq!(first_drops.load(Ordering::SeqCst), 0);
    }

    assert_eq!(
        first_drops.load(Ordering::SeqCst),
        1,
        "original callback must drop exactly once when database closes"
    );
    assert_eq!(
        mem_first_drops.load(Ordering::SeqCst),
        1,
        "initial 'memory' callback must drop exactly once when database closes"
    );
}

#[test]
fn log_storage_panicking_callback_is_caught_at_ffi_boundary() {
    let _fx = Fixture::open();
    let db = OwnedDatabase::open_in_memory().expect("open_in_memory");
    LogStorageBuilder::try_new("quack_panic_log")
        .expect("name")
        .write_log_entry(|_| {
            panic!("intentional panic inside custom log storage callback");
        })
        .register_database(&db)
        .expect("register");

    let con = db.connect().expect("connect");
    con.execute_one("SET logging_storage = 'quack_panic_log'")
        .expect("set storage");
    con.execute_one("SET enable_logging = true")
        .expect("enable");
    con.execute_one("SET logging_level = 'info'")
        .expect("set level");
    let _ = con
        .query_one("SELECT write_log('trigger panic', level := 'info', scope := 'connection')")
        .expect("write_log must not abort process");

    let mut res = con.query_one("SELECT 99::BIGINT").expect("follow-up query");
    let chunk = res.next_chunk().expect("fetch").expect("chunk");
    assert_eq!(unsafe { chunk.reader(0).read_i64(0) }, 99);
}

// ─── ConfigOptionBuilder::logical_type & default_value_typed ─────────────────

#[test]
fn config_option_logical_type_roundtrips_list_decimal_struct_and_typed_scalar() {
    let fx = Fixture::open();

    // 1. LIST(VARCHAR)
    let list_default = Value::list_value(
        &LogicalType::new(TypeId::Varchar),
        &[Value::varchar("alpha"), Value::varchar("beta")],
    )
    .expect("list value");
    unsafe {
        ConfigOptionBuilder::try_new("quack_lt_list")
            .expect("name")
            .description("list logical_type option")
            .expect("desc")
            .logical_type(LogicalType::list(TypeId::Varchar))
            .default_value_typed(list_default)
            .scope(ConfigOptionScope::Session)
            .register(fx.con())
    }
    .expect("register list config option");

    assert_eq!(
        fx.scalar(
            "SELECT len(current_setting('quack_lt_list'))::BIGINT",
            |r, i| unsafe { r.read_i64(i) }
        ),
        Some(2)
    );
    assert_eq!(
        fx.scalar(
            "SELECT list_extract(current_setting('quack_lt_list'), 1)",
            |r, i| unsafe { r.read_str(i).to_owned() }
        ),
        Some("alpha".to_owned())
    );
    assert_eq!(
        fx.scalar(
            "SELECT list_extract(current_setting('quack_lt_list'), 2)",
            |r, i| unsafe { r.read_str(i).to_owned() }
        ),
        Some("beta".to_owned())
    );

    fx.query("SET quack_lt_list = ['gamma']");
    assert_eq!(
        fx.scalar(
            "SELECT len(current_setting('quack_lt_list'))::BIGINT",
            |r, i| unsafe { r.read_i64(i) }
        ),
        Some(1)
    );
    assert_eq!(
        fx.scalar(
            "SELECT list_extract(current_setting('quack_lt_list'), 1)",
            |r, i| unsafe { r.read_str(i).to_owned() }
        ),
        Some("gamma".to_owned())
    );

    fx.query("RESET quack_lt_list");
    assert_eq!(
        fx.scalar(
            "SELECT len(current_setting('quack_lt_list'))::BIGINT",
            |r, i| unsafe { r.read_i64(i) }
        ),
        Some(2)
    );

    // 2. DECIMAL(10, 2)
    let dec_default = Value::decimal(10, 2, 12_345).expect("decimal value");
    unsafe {
        ConfigOptionBuilder::try_new("quack_lt_decimal")
            .expect("name")
            .logical_type(LogicalType::decimal(10, 2))
            .default_value_typed(dec_default)
            .scope(ConfigOptionScope::Global)
            .register(fx.con())
    }
    .expect("register decimal config option");

    assert_eq!(
        fx.scalar(
            "SELECT current_setting('quack_lt_decimal')::VARCHAR",
            |r, i| unsafe { r.read_str(i).to_owned() }
        ),
        Some("123.45".to_owned())
    );
    fx.query("SET quack_lt_decimal = 99.50");
    assert_eq!(
        fx.scalar(
            "SELECT current_setting('quack_lt_decimal')::VARCHAR",
            |r, i| unsafe { r.read_str(i).to_owned() }
        ),
        Some("99.50".to_owned())
    );
    fx.query("RESET quack_lt_decimal");
    assert_eq!(
        fx.scalar(
            "SELECT current_setting('quack_lt_decimal')::VARCHAR",
            |r, i| unsafe { r.read_str(i).to_owned() }
        ),
        Some("123.45".to_owned())
    );

    // 3. STRUCT(k VARCHAR, v INTEGER)
    let struct_ty = LogicalType::struct_type(&[("k", TypeId::Varchar), ("v", TypeId::Integer)]);
    let struct_default =
        Value::struct_value(&struct_ty, &[Value::varchar("hi"), Value::integer(7)])
            .expect("struct value");
    unsafe {
        ConfigOptionBuilder::try_new("quack_lt_struct")
            .expect("name")
            .logical_type(struct_ty)
            .default_value_typed(struct_default)
            .register(fx.con())
    }
    .expect("register struct config option");

    assert_eq!(
        fx.scalar(
            "SELECT struct_extract(current_setting('quack_lt_struct'), 'k')",
            |r, i| unsafe { r.read_str(i).to_owned() }
        ),
        Some("hi".to_owned())
    );
    assert_eq!(
        fx.scalar(
            "SELECT struct_extract(current_setting('quack_lt_struct'), 'v')",
            |r, i| unsafe { r.read_i32(i) }
        ),
        Some(7)
    );

    // 4. Scalar `option_type` paired with `default_value_typed`.
    unsafe {
        ConfigOptionBuilder::try_new("quack_typed_scalar")
            .expect("name")
            .option_type(TypeId::BigInt)
            .default_value_typed(Value::bigint(42))
            .register(fx.con())
    }
    .expect("register typed scalar config option");

    assert_eq!(
        fx.scalar(
            "SELECT current_setting('quack_typed_scalar')::BIGINT",
            |r, i| unsafe { r.read_i64(i) }
        ),
        Some(42)
    );
}

#[test]
fn config_option_logical_type_rejects_mismatched_and_invalid_inputs_safely() {
    let fx = Fixture::open();

    // `logical_type` paired with string `default_value` instead of `default_value_typed`.
    let err = unsafe {
        ConfigOptionBuilder::try_new("quack_lt_bad_str_default")
            .expect("name")
            .logical_type(LogicalType::list(TypeId::Varchar))
            .default_value("['a']")
            .expect("default_value")
            .register(fx.con())
    }
    .expect_err("logical_type requires default_value_typed");
    assert!(err.as_str().contains("default_value_typed"), "{err}");

    // Top-level type mismatch (`LIST(VARCHAR)` vs `BIGINT`).
    let err = unsafe {
        ConfigOptionBuilder::try_new("quack_lt_bad_top_type")
            .expect("name")
            .logical_type(LogicalType::list(TypeId::Varchar))
            .default_value_typed(Value::bigint(1))
            .register(fx.con())
    }
    .expect_err("mismatched top-level type must fail");
    assert!(err.as_str().contains("does not match"), "{err}");

    // Nested child type mismatch (`LIST(INTEGER)` vs `LIST(VARCHAR)` holding non-numeric text):
    // must be caught by `try_cast` and return `Err` without aborting the process.
    let bad_list = Value::list_value(
        &LogicalType::new(TypeId::Varchar),
        &[Value::varchar("not_an_integer")],
    )
    .expect("varchar list");
    let err = unsafe {
        ConfigOptionBuilder::try_new("quack_lt_bad_child_type")
            .expect("name")
            .logical_type(LogicalType::list(TypeId::Integer))
            .default_value_typed(bad_list)
            .register(fx.con())
    }
    .expect_err("incompatible nested child type must fail without aborting");
    assert!(err.as_str().contains("not compatible"), "{err}");

    // `ANY` and nested `LIST(ANY)` logical types are refused.
    for (name, lt) in [
        ("quack_lt_any", LogicalType::new(TypeId::Any)),
        ("quack_lt_list_any", LogicalType::list(TypeId::Any)),
    ] {
        let err = unsafe {
            ConfigOptionBuilder::try_new(name)
                .expect("name")
                .logical_type(lt)
                .default_value_typed(Value::bigint(1))
                .register(fx.con())
        }
        .expect_err("ANY logical_type must be refused");
        assert!(err.as_str().contains("ANY"), "{name}: {err}");
    }

    // Scalar `option_type` with mismatched `default_value_typed`.
    let err = unsafe {
        ConfigOptionBuilder::try_new("quack_scalar_mismatch")
            .expect("name")
            .option_type(TypeId::BigInt)
            .default_value_typed(Value::varchar("42"))
            .register(fx.con())
    }
    .expect_err("scalar typed default mismatch must fail");
    assert!(err.as_str().contains("does not match"), "{err}");

    // Null raw Value handle passed to `default_value_typed`.
    let err = unsafe {
        ConfigOptionBuilder::try_new("quack_lt_null_handle")
            .expect("name")
            .logical_type(LogicalType::list(TypeId::Varchar))
            .default_value_typed(Value::from_raw(std::ptr::null_mut()))
            .register(fx.con())
    }
    .expect_err("null Value handle must be refused");
    assert!(err.as_str().contains("null"), "{err}");

    // Typed SQL NULL defaults must be refused on both `logical_type` and `option_type`
    // because DuckDB treats a SQL NULL default as an unset option.
    let typed_null_list = Value::null_value()
        .try_cast(&LogicalType::list(TypeId::Varchar))
        .expect("typed null list");
    let err = unsafe {
        ConfigOptionBuilder::try_new("quack_lt_sql_null")
            .expect("name")
            .logical_type(LogicalType::list(TypeId::Varchar))
            .default_value_typed(typed_null_list)
            .register(fx.con())
    }
    .expect_err("typed SQL NULL list default must be refused");
    assert!(err.as_str().contains("SQL NULL"), "{err}");

    let typed_null_bigint = Value::null_value()
        .try_cast(&LogicalType::new(TypeId::BigInt))
        .expect("typed null bigint");
    let err = unsafe {
        ConfigOptionBuilder::try_new("quack_scalar_sql_null")
            .expect("name")
            .option_type(TypeId::BigInt)
            .default_value_typed(typed_null_bigint)
            .register(fx.con())
    }
    .expect_err("typed SQL NULL scalar default must be refused");
    assert!(err.as_str().contains("SQL NULL"), "{err}");

    // Existing built-in setting name is refused even with `logical_type`.
    let dup_list = Value::list_value(&LogicalType::new(TypeId::Varchar), &[Value::varchar("x")])
        .expect("list");
    let err = unsafe {
        ConfigOptionBuilder::try_new("threads")
            .expect("name")
            .logical_type(LogicalType::list(TypeId::Varchar))
            .default_value_typed(dup_list)
            .register(fx.con())
    }
    .expect_err("shadowing built-in setting must fail");
    assert!(err.as_str().contains("already exists"), "{err}");
}
