// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>

//! Pure-Rust integration tests for `quack-rs-tools`: `AggregateTestHarness`,
//! `MockVector*`, `MockRegistrar`, `scaffold`, and `validate`.

#![allow(
    clippy::undocumented_unsafe_blocks,
    reason = "integration tests construct mock FFI fixtures whose invariants are the test setup"
)]

use quack_rs::aggregate::AggregateState;
use quack_rs::types::TypeId;

#[derive(Default, Debug, PartialEq, Clone)]
struct SumState {
    total: i64,
}
impl AggregateState for SumState {}

#[derive(Default, Debug, PartialEq, Clone)]
struct RetentionState {
    n_conditions: usize,
    counts: [u64; 32],
}
impl AggregateState for RetentionState {}

#[test]
fn harness_sum_correctness() {
    use quack_rs_tools::testing::AggregateTestHarness;

    let result =
        AggregateTestHarness::<SumState>::aggregate([10_i64, 20, 30, 40, 50], |s, v| s.total += v);
    assert_eq!(result.total, 150);
}

#[test]
fn harness_empty_aggregate_is_default() {
    use quack_rs_tools::testing::AggregateTestHarness;

    let result = AggregateTestHarness::<SumState>::aggregate(std::iter::empty::<i64>(), |s, v| {
        s.total += v;
    });
    assert_eq!(result.total, 0);
}

#[test]
fn harness_combine_propagates_config() {
    use quack_rs_tools::testing::AggregateTestHarness;

    let mut source = AggregateTestHarness::<RetentionState>::new();
    source.update(|s| {
        s.n_conditions = 3;
        s.counts[0] += 100;
        s.counts[1] += 50;
        s.counts[2] += 25;
    });

    let mut target = AggregateTestHarness::<RetentionState>::new();
    target.combine(&source, |src, tgt| {
        tgt.n_conditions = src.n_conditions;
        for i in 0..src.n_conditions {
            tgt.counts[i] += src.counts[i];
        }
    });

    let result = target.finalize();
    assert_eq!(result.n_conditions, 3, "config field must be propagated");
    assert_eq!(result.counts[0], 100);
    assert_eq!(result.counts[1], 50);
    assert_eq!(result.counts[2], 25);
}

#[test]
fn harness_combine_bug_demo_missing_config() {
    use quack_rs_tools::testing::AggregateTestHarness;

    let mut source = AggregateTestHarness::<RetentionState>::new();
    source.update(|s| {
        s.n_conditions = 3;
        s.counts[0] += 100;
    });

    let mut target = AggregateTestHarness::<RetentionState>::new();
    target.combine(&source, |src, tgt| {
        for i in 0..32 {
            tgt.counts[i] += src.counts[i];
        }
    });

    let result = target.finalize();
    assert_eq!(result.n_conditions, 0, "this is the bug: config is lost");
    assert_eq!(result.counts[0], 100, "data is preserved");
}

// Cargo replaces the manifest and includes Cargo.toml.orig in the archive.
// Never interpret an unpacking directory's ancestors as the SDK checkout.
fn checkout_root() -> Option<&'static std::path::Path> {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    if dir.join("Cargo.toml.orig").is_file() {
        return None;
    }
    let root = dir.parent()?.parent()?;
    root.join("crates/quack-rs-tools").eq(dir).then_some(root)
}

#[test]
fn scaffold_generated_code_compiles() {
    use quack_rs_tools::scaffold::{generate_scaffold, ScaffoldConfig};
    use std::fs;
    use std::process::Command;

    let config = ScaffoldConfig {
        name: "test_ext".to_string(),
        description: "Scaffold compile test: \"quoted\", C:\\path \u{2014} caf\u{e9}\n\
                      second line # not a comment"
            .to_string(),
        version: "0.1.0".to_string(),
        license: "MIT".to_string(),
        maintainer: "CI".to_string(),
        github_repo: "test/test-ext".to_string(),
        excluded_platforms: vec![],
        ..ScaffoldConfig::default()
    };

    let files = generate_scaffold(&config).unwrap();

    let tmp = tempfile::Builder::new()
        .prefix("quack_rs_scaffold_compile_test_")
        .tempdir()
        .unwrap();
    let tmp = tmp.path().to_path_buf();
    fs::create_dir_all(tmp.join("src")).unwrap();

    // In an archive, test exactly the registry dependency the user gets.
    let sdk = checkout_root().map(|root| {
        format!(
            "quack-rs = {{ path = {:?} }}",
            root.display().to_string().replace('\\', "/")
        )
    });

    for f in &files {
        let dest = tmp.join(&f.path);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).unwrap();
        }

        if let ("Cargo.toml", Some(path_dep)) = (f.path.as_str(), sdk.as_ref()) {
            let patched: String = f
                .content
                .lines()
                .map(|line| {
                    if line.trim_start().starts_with("quack-rs = {") {
                        path_dep.as_str()
                    } else {
                        line
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            assert!(
                patched.contains(path_dep.as_str()),
                "the quack-rs dependency line was not rewritten to a path dep"
            );
            fs::write(&dest, patched).unwrap();
        } else {
            fs::write(&dest, &f.content).unwrap();
        }
    }

    let output = Command::new("cargo")
        .args(["test", "--lib"])
        .current_dir(&tmp)
        .output()
        .expect("failed to run cargo test");

    let _ = fs::remove_dir_all(&tmp);

    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "Scaffold-generated code failed to compile or its tests failed!\nstdout:\n{}\nstderr:\n{}",
        stdout,
        String::from_utf8_lossy(&output.stderr),
    );
    let passed: usize = stdout
        .lines()
        .find_map(|line| line.strip_prefix("test result: ok. "))
        .and_then(|rest| rest.split(' ').next())
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    assert!(
        passed > 0,
        "the generated project's `cargo test` ran no tests:\n{stdout}"
    );
}

#[test]
fn mock_vector_writer_basic_write_and_read() {
    use quack_rs_tools::testing::{MockDuckValue, MockVectorWriter};

    let mut w = MockVectorWriter::new(4);
    w.write_i64(0, 42);
    w.write_i64(1, -7);
    w.set_null(2);
    w.write_varchar(3, "hello");

    assert_eq!(w.try_get_i64(0), Some(42));
    assert_eq!(w.try_get_i64(1), Some(-7));
    assert!(w.is_null(2));
    assert_eq!(w.try_get_str(3), Some("hello"));
    assert_eq!(w.try_get_i64(3), None);
    assert!(matches!(w.get(0), Some(MockDuckValue::I64(42))));
}

#[test]
fn mock_vector_writer_set_null_after_write() {
    use quack_rs_tools::testing::MockVectorWriter;

    let mut w = MockVectorWriter::new(1);
    w.write_i64(0, 100);
    assert!(!w.is_null(0));
    w.set_null(0);
    assert!(w.is_null(0));
    assert_eq!(w.try_get_i64(0), None);
}

#[test]
#[should_panic(expected = "out of bounds for a mock vector of capacity 0")]
fn mock_vector_writer_refuses_to_grow_beyond_its_capacity() {
    use quack_rs_tools::testing::MockVectorWriter;

    let mut w = MockVectorWriter::new(0);
    w.write_i64(3, 99);
}

#[test]
fn mock_vector_writer_boolean_and_interval() {
    use quack_rs::interval::DuckInterval;
    use quack_rs_tools::testing::MockVectorWriter;

    let mut w = MockVectorWriter::new(2);
    w.write_bool(0, true);
    let iv = DuckInterval {
        months: 1,
        days: 2,
        micros: 3,
    };
    w.write_interval(1, iv);

    assert_eq!(w.try_get_bool(0), Some(true));
    assert_eq!(w.try_get_interval(1), Some(iv));
}

#[test]
fn mock_vector_reader_from_i64s() {
    use quack_rs_tools::testing::MockVectorReader;

    let r = MockVectorReader::from_i64s([Some(10), None, Some(-5)]);
    assert_eq!(r.row_count(), 3);
    assert!(r.is_valid(0));
    assert!(!r.is_valid(1));
    assert!(r.is_valid(2));
    assert_eq!(r.try_get_i64(0), Some(10));
    assert_eq!(r.try_get_i64(1), None);
    assert_eq!(r.try_get_i64(2), Some(-5));
}

#[test]
fn mock_vector_reader_from_strs() {
    use quack_rs_tools::testing::MockVectorReader;

    let r = MockVectorReader::from_strs([Some("alpha"), None, Some("beta")]);
    assert_eq!(r.try_get_str(0), Some("alpha"));
    assert_eq!(r.try_get_str(1), None);
    assert_eq!(r.try_get_str(2), Some("beta"));
    assert!(!r.is_valid(1));
}

#[test]
#[should_panic(expected = "out of bounds")]
fn mock_vector_reader_out_of_bounds() {
    use quack_rs_tools::testing::MockVectorReader;

    let r = MockVectorReader::from_i64s([Some(1)]);
    let _ = r.try_get_i64(100);
}

#[test]
fn mock_vector_pattern_extract_and_test_logic() {
    use quack_rs_tools::testing::{MockVectorReader, MockVectorWriter};

    fn clamp_values(reader: &MockVectorReader, writer: &mut MockVectorWriter, lo: i64, hi: i64) {
        for i in 0..reader.row_count() {
            if reader.is_valid(i) {
                let v = reader.try_get_i64(i).unwrap_or(0);
                writer.write_i64(i, v.clamp(lo, hi));
            } else {
                writer.set_null(i);
            }
        }
    }

    let reader = MockVectorReader::from_i64s([Some(-5), Some(3), None, Some(15)]);
    let mut writer = MockVectorWriter::new(4);
    clamp_values(&reader, &mut writer, 0, 10);

    assert_eq!(writer.try_get_i64(0), Some(0));
    assert_eq!(writer.try_get_i64(1), Some(3));
    assert!(writer.is_null(2));
    assert_eq!(writer.try_get_i64(3), Some(10));
}

#[test]
fn mock_vector_writer_u32_round_trip() {
    use quack_rs_tools::testing::MockVectorWriter;

    let mut w = MockVectorWriter::new(1);
    w.write_u32(0, 123_456);
    assert!(matches!(
        w.get(0),
        Some(quack_rs_tools::testing::MockDuckValue::U32(123_456))
    ));
}

#[test]
fn mock_vector_writer_u64_round_trip() {
    use quack_rs_tools::testing::MockVectorWriter;

    let mut w = MockVectorWriter::new(1);
    w.write_u64(0, 9_876_543_210);
    assert!(matches!(
        w.get(0),
        Some(quack_rs_tools::testing::MockDuckValue::U64(9_876_543_210))
    ));
}

#[test]
fn mock_vector_writer_f32_round_trip() {
    use quack_rs_tools::testing::MockVectorWriter;

    let mut w = MockVectorWriter::new(1);
    w.write_f32(0, 2.5);
    match w.get(0) {
        Some(quack_rs_tools::testing::MockDuckValue::F32(v)) => {
            assert!((v - 2.5_f32).abs() < f32::EPSILON);
        }
        other => panic!("expected F32, got {other:?}"),
    }
}

#[test]
fn mock_vector_writer_write_str_alias() {
    use quack_rs_tools::testing::MockVectorWriter;

    let mut w = MockVectorWriter::new(1);
    w.write_str(0, "via_alias");
    assert_eq!(w.try_get_str(0), Some("via_alias"));
}

mod mock_callbacks {
    use libduckdb_sys::{
        duckdb_aggregate_state, duckdb_bind_info, duckdb_data_chunk, duckdb_function_info,
        duckdb_init_info, duckdb_vector, idx_t,
    };

    pub const unsafe extern "C" fn scalar(
        _: duckdb_function_info,
        _: duckdb_data_chunk,
        _: duckdb_vector,
    ) {
    }
    pub const unsafe extern "C" fn state_size(_: duckdb_function_info) -> idx_t {
        0
    }
    pub const unsafe extern "C" fn state_init(_: duckdb_function_info, _: duckdb_aggregate_state) {}
    pub const unsafe extern "C" fn update(
        _: duckdb_function_info,
        _: duckdb_data_chunk,
        _: *mut duckdb_aggregate_state,
    ) {
    }
    pub const unsafe extern "C" fn combine(
        _: duckdb_function_info,
        _: *mut duckdb_aggregate_state,
        _: *mut duckdb_aggregate_state,
        _: idx_t,
    ) {
    }
    pub const unsafe extern "C" fn finalize(
        _: duckdb_function_info,
        _: *mut duckdb_aggregate_state,
        _: duckdb_vector,
        _: idx_t,
        _: idx_t,
    ) {
    }
    pub const unsafe extern "C" fn bind(_: duckdb_bind_info) {}
    pub const unsafe extern "C" fn init(_: duckdb_init_info) {}
    pub const unsafe extern "C" fn scan(_: duckdb_function_info, _: duckdb_data_chunk) {}
    pub const unsafe extern "C" fn cast(
        _: duckdb_function_info,
        _: idx_t,
        _: duckdb_vector,
        _: duckdb_vector,
    ) -> bool {
        true
    }
}

#[test]
fn mock_registrar_records_scalar_function() {
    use quack_rs::connection::Registrar;
    use quack_rs::scalar::ScalarFunctionBuilder;
    use quack_rs_tools::testing::MockRegistrar;

    let mock = MockRegistrar::new();
    let b = ScalarFunctionBuilder::new("word_count")
        .param(TypeId::Varchar)
        .returns(TypeId::BigInt)
        .function(mock_callbacks::scalar);
    unsafe { mock.register_scalar(b).unwrap() };

    assert!(mock.has_scalar("word_count"));
    assert_eq!(mock.scalar_names(), vec!["word_count"]);
    assert_eq!(mock.total_registrations(), 1);
}

#[test]
fn mock_registrar_records_aggregate_function() {
    use quack_rs::aggregate::AggregateFunctionBuilder;
    use quack_rs::connection::Registrar;
    use quack_rs_tools::testing::MockRegistrar;

    let mock = MockRegistrar::new();
    let b = AggregateFunctionBuilder::new("my_agg")
        .param(TypeId::BigInt)
        .returns(TypeId::BigInt)
        .state_size(mock_callbacks::state_size)
        .init(mock_callbacks::state_init)
        .update(mock_callbacks::update)
        .combine(mock_callbacks::combine)
        .finalize(mock_callbacks::finalize);
    unsafe { mock.register_aggregate(b).unwrap() };

    assert!(mock.has_aggregate("my_agg"));
    assert_eq!(mock.total_registrations(), 1);
}

#[test]
fn mock_registrar_records_table_function() {
    use quack_rs::connection::Registrar;
    use quack_rs::table::TableFunctionBuilder;
    use quack_rs_tools::testing::MockRegistrar;

    let mock = MockRegistrar::new();
    let b = TableFunctionBuilder::new("my_table_fn")
        .bind(mock_callbacks::bind)
        .init(mock_callbacks::init)
        .scan(mock_callbacks::scan);
    unsafe { mock.register_table(b).unwrap() };

    assert!(mock.has_table("my_table_fn"));
    assert_eq!(mock.total_registrations(), 1);
}

#[test]
fn mock_registrar_records_sql_macro() {
    use quack_rs::connection::Registrar;
    use quack_rs::sql_macro::SqlMacro;
    use quack_rs_tools::testing::MockRegistrar;

    let mock = MockRegistrar::new();
    let m = SqlMacro::scalar("clamp", &["x", "lo", "hi"], "greatest(lo, least(hi, x))").unwrap();
    unsafe { mock.register_sql_macro(m).unwrap() };

    assert!(mock.has_sql_macro("clamp"));
    assert_eq!(mock.total_registrations(), 1);
}

#[test]
fn mock_registrar_records_cast() {
    use quack_rs::cast::CastFunctionBuilder;
    use quack_rs::connection::Registrar;
    use quack_rs_tools::testing::{CastRecord, MockRegistrar};

    let mock = MockRegistrar::new();
    let b =
        CastFunctionBuilder::new(TypeId::Varchar, TypeId::Integer).function(mock_callbacks::cast);
    unsafe { mock.register_cast(b).unwrap() };

    let casts = mock.casts();
    assert_eq!(casts.len(), 1);
    assert_eq!(
        casts[0],
        CastRecord {
            source: Some(TypeId::Varchar),
            target: Some(TypeId::Integer),
        }
    );
}

#[test]
fn mock_registrar_used_as_generic_registrar() {
    use quack_rs::connection::Registrar;
    use quack_rs::error::ExtensionError;
    use quack_rs::scalar::ScalarFunctionBuilder;
    use quack_rs::sql_macro::SqlMacro;
    use quack_rs_tools::testing::MockRegistrar;

    fn register_all(reg: &impl Registrar) -> Result<(), ExtensionError> {
        let upper = ScalarFunctionBuilder::new("upper_ext")
            .param(TypeId::Varchar)
            .returns(TypeId::Varchar)
            .function(mock_callbacks::scalar);
        let m = SqlMacro::scalar("pi", &[], "3.14159265358979").unwrap();
        unsafe {
            reg.register_scalar(upper)?;
            reg.register_sql_macro(m)?;
        }
        Ok(())
    }

    let mock = MockRegistrar::new();
    register_all(&mock).unwrap();

    assert_eq!(mock.total_registrations(), 2);
    assert!(mock.has_scalar("upper_ext"));
    assert!(mock.has_sql_macro("pi"));
    assert!(!mock.has_scalar("pi"));
}

#[test]
fn typed_table_function_builds_through_mock_registrar() {
    use quack_rs::connection::Registrar;
    use quack_rs::table::TableFunctionBuilder;
    use quack_rs_tools::testing::MockRegistrar;

    #[derive(Clone)]
    struct State {
        #[allow(dead_code, reason = "test fixture state")]
        remaining: u64,
    }

    let typed = TableFunctionBuilder::new("count_down")
        .param(TypeId::BigInt)
        .with_state::<State, _>(|_bind| Ok(State { remaining: 3 }))
        .scan(|_state, _chunk| Ok(()));

    assert_eq!(typed.name(), "count_down");

    let builder = typed.build().expect("build succeeds");
    let mock = MockRegistrar::new();
    unsafe { mock.register_table(builder).unwrap() };
    assert!(mock.has_table("count_down"));
}

fn release_profile_value(manifest: &str, key: &str) -> Option<String> {
    let mut in_profile = false;
    for line in manifest.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_profile = line == "[profile.release]";
            continue;
        }
        if !in_profile || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        if k.trim() == key {
            return Some(v.trim().trim_matches('"').to_owned());
        }
    }
    None
}

#[test]
fn the_example_obeys_the_crates_own_release_profile_rules() {
    use quack_rs_tools::validate::validate_release_profile;

    let license = include_bytes!("../LICENSE");
    assert!(license.starts_with(b"MIT License"));
    let Some(root) = checkout_root() else {
        // hello-ext is a checkout fixture. The generated release profile
        // is independently validated in this suite, including in archives.
        return;
    };
    assert_eq!(std::fs::read(root.join("LICENSE")).unwrap(), license);
    let path = root.join("examples/hello-ext/Cargo.toml");
    let manifest =
        std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let manifest = manifest.as_str();
    let panic = release_profile_value(manifest, "panic")
        .expect("the example must state its panic strategy explicitly");
    let lto = release_profile_value(manifest, "lto").unwrap_or_default();
    let opt = release_profile_value(manifest, "opt-level").unwrap_or_default();
    let cgu = release_profile_value(manifest, "codegen-units").unwrap_or_default();

    let check = validate_release_profile(&panic, &lto, &opt, &cgu)
        .unwrap_or_else(|e| panic!("examples/hello-ext/Cargo.toml: {e}"));
    assert!(check.is_fully_optimized());
}

#[test]
fn every_manifest_states_the_same_bindings_requirement() {
    fn requirement(manifest: &str, what: &str) -> String {
        let line = manifest
            .lines()
            .find(|l| l.trim_start().starts_with("libduckdb-sys = {"))
            .unwrap_or_else(|| panic!("{what}: no `libduckdb-sys = {{` line"));
        let rest = line
            .split_once("version = \"")
            .unwrap_or_else(|| panic!("{what}: no version in {line:?}"))
            .1;
        rest.split('"').next().expect("closing quote").to_owned()
    }

    let packaged = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml.orig");
    let manifest = if packaged.is_file() {
        packaged
    } else {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml")
    };
    let expected = requirement(
        &std::fs::read_to_string(manifest).unwrap(),
        "tools manifest",
    );

    let config = quack_rs_tools::scaffold::ScaffoldConfig {
        name: "my_ext".to_string(),
        description: "x".to_string(),
        maintainer: "Jane Doe".to_string(),
        github_repo: "janedoe/my-ext".to_string(),
        ..quack_rs_tools::scaffold::ScaffoldConfig::default()
    };
    let files = quack_rs_tools::scaffold::generate_scaffold(&config).expect("scaffold");
    let generated = files
        .iter()
        .find(|f| f.path == "Cargo.toml")
        .expect("Cargo.toml");
    assert_eq!(
        requirement(&generated.content, "the scaffold's Cargo.toml"),
        expected
    );

    let Some(root) = checkout_root() else { return };
    let read = |rel: &str| {
        std::fs::read_to_string(root.join(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
    };
    for rel in [
        "Cargo.toml",
        "examples/hello-ext/Cargo.toml",
        "fuzz/Cargo.toml",
        "benches/engine/Cargo.toml",
        "book/doctest/Cargo.toml",
    ] {
        assert_eq!(requirement(&read(rel), rel), expected, "{rel}");
    }
}

#[test]
fn the_scaffold_generates_a_profile_its_own_validator_accepts() {
    use quack_rs_tools::scaffold::{generate_scaffold, ScaffoldConfig};
    use quack_rs_tools::validate::validate_release_profile;

    let files = generate_scaffold(&ScaffoldConfig {
        name: "profile_probe".to_string(),
        description: "Checks the generated release profile".to_string(),
        version: "0.1.0".to_string(),
        license: "MIT".to_string(),
        maintainer: "tomtom215".to_string(),
        github_repo: "tomtom215/duckdb-profile-probe".to_string(),
        excluded_platforms: vec![],
        ..Default::default()
    })
    .expect("scaffold");

    let manifest = &files
        .iter()
        .find(|f| f.path == "Cargo.toml")
        .expect("the scaffold writes a Cargo.toml")
        .content;

    let panic = release_profile_value(manifest, "panic")
        .expect("the generated profile must state its panic strategy explicitly");
    let lto = release_profile_value(manifest, "lto").unwrap_or_default();
    let opt = release_profile_value(manifest, "opt-level").unwrap_or_default();
    let cgu = release_profile_value(manifest, "codegen-units").unwrap_or_default();

    let check = validate_release_profile(&panic, &lto, &opt, &cgu)
        .unwrap_or_else(|e| panic!("generated Cargo.toml: {e}"));
    assert!(check.is_fully_optimized());
}
