// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Live `DuckDB` FFI round-trip tests covering the v0.22.0 audit remediation
//! fixes and new performance/safety APIs:
//!
//! - `PERF-02`: [`ScalarFunctionBuilder::map1_str_ref`] and [`ScalarFunctionBuilder::map1_str_cow`]
//! - `PERF-01`: [`ListBuilder::new_top_level`], [`ListBuilder::reserve`], and [`ListBuilder::push_null`]
//! - `LOW-03`: [`LogicalType::try_union_type`] rejecting empty member name `""`
//! - `LOW-04`: [`PendingResult`] borrowing connection lifetime (`'con`) past dropped [`PreparedStatement`]
//! - `HIGH-01`: [`Value::decimal`] / `as_decimal` / composite DECIMAL out-of-width rejection
//! - `CRIT-02`: `TIME_NS` sub-microsecond rounding safety under default features
//! - `MED-05`: Transactional aggregate collision diagnostic preserved on `DuckDB` 2.0
//! - `MED-02`: CRS-qualified `GEOMETRY` overload disambiguation (`duckdb-1-5-3`)
//! - `MED-06`: [`VectorReader::as_slice_uninit`] on nullable vectors
//! - `HIGH-04`: [`ChunkWriter::begin_row`] drop-guard panic safety
//! - `PERF-03`: [`FileHandle::read_to_end`] exact-size reserve & [`FileHandle::read_to_end_limit`] (`duckdb-1-5`)

use std::borrow::Cow;
use std::sync::Mutex;

use quack_rs::aggregate::{AggregateFunctionBuilder, AggregateState, FfiState};
use quack_rs::chunk_writer::ChunkWriter;
use quack_rs::data_chunk::DataChunk;
use quack_rs::database::OwnedDatabase;
use quack_rs::query::OwnedDataChunk;
use quack_rs::scalar::ScalarFunctionBuilder;
use quack_rs::table::{BindInfo, TableFunctionBuilder};
use quack_rs::types::{LogicalType, TypeId};
use quack_rs::value::Value;
use quack_rs::vector::ListBuilder;

use super::Fixture;

#[test]
fn perf02_map1_str_ref_and_map1_str_cow_handle_nulls_and_multi_chunk() {
    let fx = Fixture::open();
    unsafe {
        ScalarFunctionBuilder::map1_str_ref("audit_trim_ref", str::trim)
            .expect("build map1_str_ref")
            .register(fx.con())
            .expect("register map1_str_ref");

        ScalarFunctionBuilder::map1_str_cow("audit_lower_cow", |s: &str| {
            if s.bytes().all(|b| !b.is_ascii_uppercase()) {
                Cow::Borrowed(s)
            } else {
                Cow::Owned(s.to_ascii_lowercase())
            }
        })
        .expect("build map1_str_cow")
        .register(fx.con())
        .expect("register map1_str_cow");
    }

    // Exercise > 2048 rows (multiple chunks) with NULLs, inline (<=12B), and
    // long (>12B) strings.
    let mismatches = fx
        .scalar(
            "SELECT count(*) FROM ( \
                SELECT CASE WHEN i % 5 = 0 THEN NULL \
                            WHEN i % 2 = 0 THEN '  hello_' || i || '  ' \
                            ELSE '   LONG_STRING_VALUE_EXCEEDING_INLINE_' || i || '   ' END AS s \
                FROM range(5000) t(i) \
             ) WHERE audit_trim_ref(s) IS DISTINCT FROM trim(s) \
                  OR audit_lower_cow(s) IS DISTINCT FROM lower(s)",
            |r, i| unsafe { r.read_i64(i) },
        )
        .expect("count");
    assert_eq!(mismatches, 0);

    // Pure all-valid fast path (no NULLs in input column).
    let fast_mismatches = fx
        .scalar(
            "SELECT count(*) FROM ( \
                SELECT '  MiXeD_' || i || '  ' AS s FROM range(4096) t(i) \
             ) WHERE audit_trim_ref(s) <> trim(s) OR audit_lower_cow(s) <> lower(s)",
            |r, i| unsafe { r.read_i64(i) },
        )
        .expect("fast count");
    assert_eq!(fast_mismatches, 0);
}

#[test]
fn perf01_list_builder_new_top_level_reserve_and_push_null() {
    quack_rs::scalar_callback!(audit_make_list, |_info, input, output| {
        let chunk = unsafe { DataChunk::from_raw(input) };
        let n = chunk.size();
        let reader = unsafe { chunk.reader(0) };
        let total: usize = (0..n)
            .map(|row| {
                if unsafe { reader.is_valid(row) } {
                    let v = unsafe { reader.read_i64(row) };
                    if v < 0 {
                        0
                    } else {
                        (v % 5) as usize
                    }
                } else {
                    0
                }
            })
            .sum();
        let mut lb = unsafe { ListBuilder::new_top_level(output) };
        assert!(unsafe { lb.reserve(total) });
        for row in 0..n {
            if !unsafe { reader.is_valid(row) } {
                unsafe { lb.push_null(row) };
                continue;
            }
            let v = unsafe { reader.read_i64(row) };
            if v < 0 {
                unsafe { lb.push_null(row) };
            } else {
                let len = (v % 5) as usize;
                unsafe {
                    lb.push_row(row, len, |w, base| {
                        for j in 0..len {
                            if j == 2 {
                                w.set_null(base + j);
                            } else {
                                w.write_i64(base + j, v * 10 + j as i64);
                            }
                        }
                    });
                }
            }
        }
        unsafe { lb.try_finish() }.expect("try_finish");
    });

    let fx = Fixture::open();
    unsafe {
        ScalarFunctionBuilder::try_new("audit_make_list")
            .expect("name")
            .param(TypeId::BigInt)
            .returns_logical(LogicalType::list(TypeId::BigInt))
            .function(audit_make_list)
            .register(fx.con())
            .expect("register");
    }

    let mismatches = fx
        .scalar(
            "SELECT count(*) FROM ( \
                SELECT CASE WHEN i % 7 = 0 THEN NULL WHEN i % 11 = 0 THEN -1 ELSE i END AS x \
                FROM range(4500) t(i) \
             ) WHERE audit_make_list(x) IS DISTINCT FROM ( \
                CASE WHEN x IS NULL OR x < 0 THEN NULL \
                     ELSE list_transform(range(x % 5), lambda j: CASE WHEN j = 2 THEN NULL ELSE x * 10 + j END) \
                END \
             )",
            |r, i| unsafe { r.read_i64(i) },
        )
        .expect("count");
    assert_eq!(mismatches, 0);
}

#[test]
fn low03_union_empty_member_name_is_rejected_live() {
    let _fx = Fixture::open();
    let err = LogicalType::try_union_type(&[("", TypeId::Integer)])
        .expect_err("empty UNION member name must be rejected");
    assert!(
        err.to_string().contains("empty UNION member name"),
        "unexpected error: {err}"
    );
}

#[test]
fn low04_pending_result_outlives_dropped_prepared_statement() {
    let _fx = Fixture::open();
    let db = OwnedDatabase::open_in_memory().expect("open");
    let con = db.connect().expect("connect");

    // Start pending execution, then immediately drop `PreparedStatement`.
    let mut pending = {
        let stmt = con
            .prepare("SELECT sum(i)::BIGINT FROM range($1::BIGINT) t(i)")
            .expect("prepare");
        stmt.bind_i64(1, 500).expect("bind");
        stmt.pending().expect("pending")
    };

    let mut state = pending.check_state();
    while !state.is_finished() {
        state = pending.execute_task();
    }
    let mut res = pending.execute().expect("execute");
    let chunk = res.next_chunk().expect("chunk").expect("some");
    assert_eq!(unsafe { chunk.reader(0).read_i64(0) }, 124_750);
}

#[test]
fn high01_decimal_out_of_width_is_rejected_in_value_and_composite() {
    let _fx = Fixture::open();

    // Width 4 holds -9999..=9999; 70_000 would silently wrap/truncate without check.
    let err = Value::decimal(4, 0, 70_000).expect_err("out-of-width decimal");
    assert!(
        err.as_str().contains("DECIMAL(4, 0)"),
        "expected DECIMAL(4, 0) diagnostic, got: {err}"
    );
    let ok = Value::decimal(4, 2, -9_999).expect("boundary decimal");
    let dec = ok.as_decimal().expect("read decimal");
    assert_eq!((dec.width, dec.scale, dec.value), (4, 2, -9_999));

    // Composite STRUCT containing a valid DECIMAL extracts cleanly.
    let st_ty = LogicalType::struct_type_from_logical(&[("d", LogicalType::decimal(4, 2))]);
    let st_val = Value::struct_value(&st_ty, &[ok]).expect("struct_value");
    let field = st_val.struct_child(0).expect("child 0");
    let fdec = field.as_decimal().expect("child decimal");
    assert_eq!((fdec.width, fdec.scale, fdec.value), (4, 2, -9_999));
}

#[test]
fn crit02_time_ns_sub_microsecond_boundary_is_safe_on_default_features() {
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Probe {
        NotRun,
        Refused,
        Micros(i64),
    }

    static OBSERVED: Mutex<Probe> = Mutex::new(Probe::NotRun);

    quack_rs::table_bind_callback!(probe_time_ns_bind, |info| {
        let bind = unsafe { BindInfo::new(info) };
        let val = unsafe { Value::from_raw(bind.get_parameter(0)) };
        // `as_time()` on TIME_NS '23:59:59.999999999' must NEVER SIGABRT even
        // under default features (without `duckdb-1-5`).
        let got = val.as_time().map_or(Probe::Refused, Probe::Micros);
        *OBSERVED.lock().expect("lock") = got;
        bind.add_result_column("ok", TypeId::BigInt);
    });
    quack_rs::table_init_callback!(probe_time_ns_init, |_info| {});
    quack_rs::table_scan_callback!(probe_time_ns_scan, |_info, output| {
        unsafe { libduckdb_sys::duckdb_data_chunk_set_size(output, 0) };
    });

    let fx = Fixture::open();
    if fx.engine_version_tuple() < (1, 5, 0) {
        return;
    }
    unsafe {
        TableFunctionBuilder::try_new("audit_probe_time_ns")
            .expect("name")
            .param(TypeId::Any)
            .bind(probe_time_ns_bind)
            .init(probe_time_ns_init)
            .scan(probe_time_ns_scan)
            .register(fx.con())
            .expect("register");
    }

    *OBSERVED.lock().expect("lock") = Probe::NotRun;
    let _ = fx.query("SELECT * FROM audit_probe_time_ns(TIME_NS '23:59:59.999999999')");
    let observed = *OBSERVED.lock().expect("lock");
    assert_ne!(observed, Probe::NotRun, "bind callback must have run");
    // Valid TIME_NS '23:59:59.999999999' (86_399_999_999_999 ns) is in range
    // on both DuckDB 1.5.x and 2.x; casting to TIME rounds it to 24:00:00
    // (86_400_000_000 µs), which is valid on both engine lines.
    assert_eq!(observed, Probe::Micros(86_400_000_000));

    // Actual CRIT-02 out-of-range payloads (-1, -499, 86_400_000_000_001,
    // 86_400_000_000_499) round to 0 µs or 24:00:00 µs under TIME_NS -> TIME
    // and previously caused SIGABRT on `as_str()` or silently returned `Some`
    // on `as_time()`. Verify both `as_time()` and `as_str()` refuse them cleanly.
    #[cfg(feature = "duckdb-1-5")]
    {
        for bad_nanos in [-1i64, -499, 86_400_000_000_001, 86_400_000_000_499] {
            let val = unsafe {
                Value::from_raw(libduckdb_sys::duckdb_create_time_ns(
                    libduckdb_sys::duckdb_time_ns { nanos: bad_nanos },
                ))
            };
            assert_eq!(val.as_time(), None, "nanos={bad_nanos} must be refused");
            assert!(
                val.as_str().is_err(),
                "nanos={bad_nanos} as_str must return Err without SIGABRT"
            );
        }
    }
}

#[test]
fn med05_transactional_aggregate_collision_preserves_diagnostic_on_duckdb_2() {
    #[derive(Default)]
    struct DummyAgg;
    impl AggregateState for DummyAgg {}

    quack_rs::aggregate_update_callback!(dummy_update, |_info, _input, _states| {});
    quack_rs::aggregate_combine_callback!(dummy_combine, |_info, _src, _tgt, _count| {});
    quack_rs::aggregate_finalize_callback!(
        dummy_finalize,
        |_info, _states, output, count, offset| {
            let mut w = unsafe { quack_rs::vector::VectorWriter::from_vector(output) };
            for i in 0..count {
                unsafe { w.write_i64((offset + i) as usize, 0) };
            }
        }
    );

    let fx = Fixture::open();
    // Inside an explicit transaction (just like entry_point_v2! default
    // Registration::Transactional), attempting to register a colliding aggregate
    // name must surface the collision diagnostic, NOT "Current transaction is aborted".
    fx.query("BEGIN TRANSACTION");
    let res = unsafe {
        AggregateFunctionBuilder::try_new("sum")
            .expect("name")
            .param(TypeId::BigInt)
            .returns(TypeId::BigInt)
            .state_size(FfiState::<DummyAgg>::size_callback)
            .init(FfiState::<DummyAgg>::init_callback)
            .update(dummy_update)
            .combine(dummy_combine)
            .finalize(dummy_finalize)
            .destructor(FfiState::<DummyAgg>::destroy_callback)
            .register(fx.con())
    };
    let err = res.expect_err("registering aggregate colliding with built-in 'sum' must fail");
    let msg = err.as_str();
    assert!(
        !msg.contains("Current transaction is aborted"),
        "MED-05 regression: diagnostic masked by aborted transaction: {msg}"
    );
    assert!(
        msg.contains("sum")
            && (msg.contains("already")
                || msg.contains("clash")
                || msg.contains("exists")
                || msg.contains("will not merge")),
        "expected collision diagnostic naming 'sum', got: {msg}"
    );
    // Cleanly roll back the transaction so the fixture tears down cleanly.
    drop(unsafe { quack_rs::query::query(fx.con(), "ROLLBACK") });
}

#[cfg(feature = "duckdb-1-5-3")]
#[test]
fn med02_crs_qualified_geometry_collision_is_rejected() {
    use quack_rs::scalar::{ScalarFunctionSetBuilder, ScalarOverloadBuilder};

    let fx = Fixture::open();
    if fx.engine_version_tuple() < (1, 5, 2) {
        return;
    }

    quack_rs::scalar_callback!(geom_noop, |_info, input, output| {
        let chunk = unsafe { DataChunk::from_raw(input) };
        let mut w = unsafe { quack_rs::vector::VectorWriter::from_vector(output) };
        for i in 0..chunk.size() {
            unsafe { w.write_i64(i, 1) };
        }
    });

    let mut q = fx.query("SELECT CAST(NULL AS GEOMETRY('OGC:CRS84'))");
    let g1 = q.next_chunk().expect("chunk").expect("some");
    let raw_vec = unsafe { g1.vector(0) };
    let clone_crs_type =
        || unsafe { LogicalType::from_raw(libduckdb_sys::duckdb_vector_get_column_type(raw_vec)) };

    // 1. Register `audit_geom_ov(GEOMETRY('OGC:CRS84')) -> BIGINT`, then attempt
    //    to register `audit_geom_ov(GEOMETRY) -> BIGINT`. DuckDB's binder cannot
    //    disambiguate them, so `ExistingScalars` must collapse `GEOMETRY(...)`
    //    and reject the second registration.
    unsafe {
        ScalarFunctionBuilder::try_new("audit_geom_ov")
            .expect("name")
            .param_logical(clone_crs_type())
            .returns(TypeId::BigInt)
            .function(geom_noop)
            .register(fx.con())
            .expect("first CRS-qualified GEOMETRY registration succeeds");
    }
    let err_existing = unsafe {
        ScalarFunctionBuilder::try_new("audit_geom_ov")
            .expect("name")
            .param(TypeId::Geometry)
            .returns(TypeId::BigInt)
            .function(geom_noop)
            .register(fx.con())
    }
    .expect_err("MED-02: bare GEOMETRY colliding with GEOMETRY('OGC:CRS84') must be rejected");
    assert!(
        err_existing.as_str().contains("audit_geom_ov"),
        "expected collision error naming 'audit_geom_ov', got: {err_existing}"
    );

    // 2. Within a single ScalarFunctionSet, bare GEOMETRY and GEOMETRY('OGC:CRS84')
    //    also share the GEOMETRY overload key and must be rejected.
    let set_dup = ScalarFunctionSetBuilder::try_new("audit_geom_dup")
        .expect("name")
        .overload(
            ScalarOverloadBuilder::new()
                .param(TypeId::Geometry)
                .returns(TypeId::BigInt)
                .function(geom_noop),
        )
        .overload(
            ScalarOverloadBuilder::new()
                .param_logical(clone_crs_type())
                .returns(TypeId::BigInt)
                .function(geom_noop),
        );
    let err_set = unsafe { set_dup.register(fx.con()) }
        .expect_err("bare GEOMETRY and GEOMETRY('OGC:CRS84') in one set must be rejected");
    assert!(
        err_set.as_str().contains("same arguments"),
        "expected duplicate overload error, got: {err_set}"
    );
}

#[test]
fn med06_as_slice_uninit_reads_valid_lanes_on_nullable_vector() {
    let fx = Fixture::open();
    let mut res =
        fx.query("SELECT CASE WHEN i % 2 = 0 THEN i::BIGINT ELSE NULL END FROM range(16) t(i)");
    let chunk = res.next_chunk().expect("next").expect("chunk");
    let reader = unsafe { chunk.reader(0) };
    let lanes = unsafe { reader.as_slice_uninit::<i64>() };
    assert_eq!(lanes.len(), 16);
    for (row, lane) in lanes.iter().enumerate() {
        if row % 2 == 0 {
            assert!(unsafe { reader.is_valid(row) });
            assert_eq!(unsafe { lane.assume_init() }, row as i64);
        } else {
            assert!(!unsafe { reader.is_valid(row) });
        }
    }
}

#[test]
fn high04_chunk_writer_begin_row_does_not_leak_uncommitted_row_on_panic() {
    let _fx = Fixture::open();
    let chunk = OwnedDataChunk::new(&[LogicalType::new(TypeId::BigInt)]).expect("chunk");
    {
        let mut cw = unsafe { ChunkWriter::new(chunk.as_raw()) };
        let mut col0 = unsafe { cw.writer(0) };
        {
            let row0 = cw.begin_row().expect("row 0");
            unsafe { col0.write_i64(row0.index(), 42) };
            row0.commit();
        }
        // Start row 1 and unwind before committing.
        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let row1 = cw.begin_row().expect("row 1");
            unsafe { col0.write_i64(row1.index(), 99) };
            panic!("simulated failure mid-row");
        }));
        assert!(panicked.is_err());
        // Row 1 was NOT committed, so ChunkWriter count must still be 1.
        assert_eq!(cw.row_count(), 1);
    }
    assert_eq!(chunk.size(), 1);
    assert_eq!(unsafe { chunk.reader(0).read_i64(0) }, 42);
}

#[cfg(feature = "duckdb-1-5")]
#[test]
fn perf03_file_handle_read_to_end_exact_size_and_limit() {
    use std::ffi::CString;

    use quack_rs::client_context::ClientContext;
    use quack_rs::error_data::DuckDbErrorType;
    use quack_rs::file_system::{FileOpenOptions, FileSystem};

    let fx = Fixture::open();
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("tiny.txt");
    std::fs::write(&path, b"0123456789").expect("write");
    let c_path = CString::new(path.to_str().expect("utf8")).expect("no NUL");

    let ctx = unsafe { ClientContext::from_connection(fx.con()) }.expect("client context");
    let fs = FileSystem::from_client_context(&ctx).expect("file system");

    // 1. Exact-size reserve on a 10-byte file (must NOT allocate 64 KiB!).
    let handle = fs
        .open(&c_path, &FileOpenOptions::read_only())
        .expect("open tiny.txt");
    let mut buf = Vec::new();
    let n = handle.read_to_end(&mut buf).expect("read_to_end");
    assert_eq!(n, 10);
    assert_eq!(buf, b"0123456789");
    assert!(
        buf.capacity() <= 64,
        "PERF-03 regression: 10-byte file over-allocated {} bytes",
        buf.capacity()
    );
    handle.close().expect("close");

    // 2. `read_to_end_limit` accepts exact bound and rejects smaller bound.
    let handle_ok = fs
        .open(&c_path, &FileOpenOptions::read_only())
        .expect("open for exact limit");
    let mut buf_ok = Vec::new();
    assert_eq!(
        handle_ok.read_to_end_limit(&mut buf_ok, 10).expect("exact"),
        10
    );
    assert_eq!(buf_ok, b"0123456789");
    handle_ok.close().expect("close");

    let handle_err = fs
        .open(&c_path, &FileOpenOptions::read_only())
        .expect("open for tight limit");
    let mut buf_err = Vec::new();
    let err = handle_err
        .read_to_end_limit(&mut buf_err, 5)
        .expect_err("10-byte file must exceed 5-byte limit");
    assert_eq!(err.error_type(), DuckDbErrorType::OutOfRange);
    assert_eq!(buf_err.len(), 5);
    handle_err.close().expect("close");
}
