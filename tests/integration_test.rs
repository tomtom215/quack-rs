// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Pure-Rust integration tests for `quack-rs` (core SDK).
//!
//! Tooling integration tests (`AggregateTestHarness`, `MockVector*`,
//! `MockRegistrar`, `scaffold`, `validate`) live in
//! `crates/quack-rs-tools/tests/tools_integration.rs`.

#![allow(
    clippy::undocumented_unsafe_blocks,
    reason = "integration tests construct raw FFI fixtures whose invariants are the test setup"
)]

use quack_rs::aggregate::AggregateState;
use quack_rs::interval::{interval_to_micros, interval_to_micros_saturating, DuckInterval};
use quack_rs::sql_macro::{MacroBody, SqlMacro};
use quack_rs::types::TypeId;

// ---------------------------------------------------------------------------
// interval tests
// ---------------------------------------------------------------------------

#[test]
fn interval_zero_is_zero_micros() {
    let iv = DuckInterval {
        months: 0,
        days: 0,
        micros: 0,
    };
    assert_eq!(interval_to_micros(iv), Some(0));
    assert_eq!(interval_to_micros_saturating(iv), 0);
}

#[test]
fn interval_one_day_in_micros() {
    let iv = DuckInterval {
        months: 0,
        days: 1,
        micros: 0,
    };
    assert_eq!(interval_to_micros(iv), Some(86_400_000_000));
}

#[test]
fn interval_one_month_in_micros() {
    let iv = DuckInterval {
        months: 1,
        days: 0,
        micros: 0,
    };
    assert_eq!(interval_to_micros(iv), Some(30 * 86_400_000_000_i64));
}

#[test]
fn interval_combined_fields() {
    let iv = DuckInterval {
        months: 1,
        days: 1,
        micros: 1_000_000,
    };
    let expected = 31 * 86_400_000_000_i64 + 1_000_000;
    assert_eq!(interval_to_micros(iv), Some(expected));
}

#[test]
fn interval_overflow_returns_none() {
    let iv = DuckInterval {
        months: i32::MAX,
        days: i32::MAX,
        micros: i64::MAX,
    };
    assert_eq!(interval_to_micros(iv), None);
}

#[test]
fn interval_saturating_overflow_returns_max() {
    let iv = DuckInterval {
        months: i32::MAX,
        days: i32::MAX,
        micros: i64::MAX,
    };
    assert_eq!(interval_to_micros_saturating(iv), i64::MAX);
}

#[test]
fn interval_saturating_underflow_returns_min() {
    let iv = DuckInterval {
        months: i32::MIN,
        days: i32::MIN,
        micros: i64::MIN,
    };
    assert_eq!(interval_to_micros_saturating(iv), i64::MIN);
}

#[test]
fn interval_negative_values() {
    let iv = DuckInterval {
        months: -1,
        days: -1,
        micros: -1,
    };
    let expected = -31 * 86_400_000_000_i64 - 1;
    assert_eq!(interval_to_micros(iv), Some(expected));
}

// ---------------------------------------------------------------------------
// TypeId round-trip and display tests
// ---------------------------------------------------------------------------

#[test]
fn type_id_enum_sql_names_are_correct() {
    assert_eq!(TypeId::Boolean.sql_name(), "BOOLEAN");
    assert_eq!(TypeId::TinyInt.sql_name(), "TINYINT");
    assert_eq!(TypeId::SmallInt.sql_name(), "SMALLINT");
    assert_eq!(TypeId::Integer.sql_name(), "INTEGER");
    assert_eq!(TypeId::BigInt.sql_name(), "BIGINT");
    assert_eq!(TypeId::UTinyInt.sql_name(), "UTINYINT");
    assert_eq!(TypeId::USmallInt.sql_name(), "USMALLINT");
    assert_eq!(TypeId::UInteger.sql_name(), "UINTEGER");
    assert_eq!(TypeId::UBigInt.sql_name(), "UBIGINT");
    assert_eq!(TypeId::Float.sql_name(), "FLOAT");
    assert_eq!(TypeId::Double.sql_name(), "DOUBLE");
    assert_eq!(TypeId::Timestamp.sql_name(), "TIMESTAMP");
    assert_eq!(TypeId::TimestampTz.sql_name(), "TIMESTAMPTZ");
    assert_eq!(TypeId::Date.sql_name(), "DATE");
    assert_eq!(TypeId::Time.sql_name(), "TIME");
    assert_eq!(TypeId::Interval.sql_name(), "INTERVAL");
    assert_eq!(TypeId::Varchar.sql_name(), "VARCHAR");
    assert_eq!(TypeId::Blob.sql_name(), "BLOB");
    assert_eq!(TypeId::Uuid.sql_name(), "UUID");
}

#[test]
fn type_id_display_matches_sql_name() {
    use std::fmt::Write as _;
    let types = [
        TypeId::Boolean,
        TypeId::BigInt,
        TypeId::Varchar,
        TypeId::Timestamp,
        TypeId::Interval,
    ];
    for t in types {
        let mut s = String::new();
        write!(s, "{t}").unwrap();
        assert_eq!(s, t.sql_name());
    }
}

#[test]
fn type_id_copy_and_eq() {
    let a = TypeId::BigInt;
    let b = a;
    assert_eq!(a, b);
}

// ---------------------------------------------------------------------------
// AggregateState / FfiState lifecycle tests
// ---------------------------------------------------------------------------

#[test]
fn ffi_state_size_matches_pointer() {
    use quack_rs::aggregate::FfiState;

    #[derive(Default)]
    struct TestState {
        _value: i64,
    }
    impl AggregateState for TestState {}

    assert_eq!(
        FfiState::<TestState>::size(),
        2 * std::mem::size_of::<*mut TestState>()
    );
}

// ---------------------------------------------------------------------------
// ExtensionError integration tests
// ---------------------------------------------------------------------------

#[test]
fn extension_error_message_preserved() {
    use quack_rs::error::ExtensionError;

    let err = ExtensionError::new("something went wrong");
    assert_eq!(err.as_str(), "something went wrong");
    assert!(err.to_string().contains("something went wrong"));
}

#[test]
fn extension_error_from_string() {
    use quack_rs::error::ExtensionError;

    let err: ExtensionError = "test error".into();
    assert_eq!(err.as_str(), "test error");
}

#[test]
fn extension_error_to_c_string_no_null() {
    use quack_rs::error::ExtensionError;

    let err = ExtensionError::new("no null here");
    let c = err.to_c_string();
    assert_eq!(c.to_str().unwrap(), "no null here");
}

#[test]
fn extension_error_keeps_the_text_after_a_null_byte() {
    use quack_rs::error::ExtensionError;

    let err = ExtensionError::new("before\0after");
    let c = err.to_c_string();
    assert_eq!(c.to_str().unwrap(), "before?after");
}

#[test]
fn extension_error_implements_std_error() {
    use quack_rs::error::ExtensionError;
    use std::error::Error;

    let err = ExtensionError::new("std error test");
    let boxed: Box<dyn Error> = Box::new(err.clone());
    assert!(boxed.to_string().contains("std error test"));
    assert!(err.source().is_none());
}

#[test]
fn extension_error_question_mark_operator() {
    use quack_rs::error::ExtensionError;

    fn fallible(fail: bool) -> Result<i32, ExtensionError> {
        if fail {
            return Err(ExtensionError::new("forced failure"));
        }
        Ok(42)
    }

    assert_eq!(fallible(false).unwrap(), 42);
    assert_eq!(fallible(true).unwrap_err().as_str(), "forced failure");
}

// ---------------------------------------------------------------------------
// VectorReader / VectorWriter pure-Rust logic tests
// ---------------------------------------------------------------------------

#[test]
fn vector_reader_validity_null_means_all_valid() {
    let validity_ptr: *mut u64 = std::ptr::null_mut();
    assert!(validity_ptr.is_null(), "null validity means all rows valid");
}

#[test]
fn vector_reader_boolean_as_u8_pattern() {
    let test_bytes: &[u8] = &[0x00, 0x01, 0x02, 0xFF];
    let results: Vec<bool> = test_bytes.iter().map(|&b| b != 0).collect();
    assert_eq!(results, [false, true, true, true]);
}

#[test]
fn duck_string_view_inline_format() {
    use quack_rs::vector::DuckStringView;

    let mut bytes = [0u8; 16];
    let s = b"hello";
    bytes[0..4].copy_from_slice(&u32::try_from(s.len()).unwrap_or(u32::MAX).to_ne_bytes());
    bytes[4..4 + s.len()].copy_from_slice(s);

    let view = DuckStringView::inline_from_bytes(&bytes).expect("inline value");
    assert_eq!(view.len(), 5);
    assert!(!view.is_empty());
    assert_eq!(view.as_str(), Some("hello"));
}

#[test]
fn duck_string_view_empty_string() {
    use quack_rs::vector::DuckStringView;

    let bytes = [0u8; 16];
    let view = DuckStringView::inline_from_bytes(&bytes).expect("inline value");
    assert_eq!(view.len(), 0);
    assert!(view.is_empty());
}

// ---------------------------------------------------------------------------
// SqlMacro pure-Rust tests
// ---------------------------------------------------------------------------

#[test]
fn sql_macro_scalar_to_sql_no_params() {
    let m = SqlMacro::scalar("pi", &[], "3.14159265358979").unwrap();
    assert_eq!(
        m.to_sql(),
        r#"CREATE OR REPLACE MACRO "pi"() AS (3.14159265358979)"#
    );
}

#[test]
fn sql_macro_scalar_to_sql_multiple_params() {
    let m = SqlMacro::scalar("add", &["a", "b"], "a + b").unwrap();
    assert_eq!(
        m.to_sql(),
        r#"CREATE OR REPLACE MACRO "add"("a", "b") AS (a + b)"#
    );
}

#[test]
fn sql_macro_scalar_clamp_to_sql() {
    let m = SqlMacro::scalar("clamp", &["x", "lo", "hi"], "greatest(lo, least(hi, x))").unwrap();
    assert_eq!(
        m.to_sql(),
        r#"CREATE OR REPLACE MACRO "clamp"("x", "lo", "hi") AS (greatest(lo, least(hi, x)))"#
    );
}

#[test]
fn sql_macro_table_to_sql() {
    let m = SqlMacro::table(
        "active_rows",
        &["tbl"],
        "SELECT * FROM tbl WHERE active = true",
    )
    .unwrap();
    assert_eq!(
        m.to_sql(),
        r#"CREATE OR REPLACE MACRO "active_rows"("tbl") AS TABLE SELECT * FROM tbl WHERE active = true"#
    );
}

#[test]
fn sql_macro_invalid_name_rejected() {
    assert!(SqlMacro::scalar("my-macro", &[], "1").is_err());
    assert!(SqlMacro::scalar("", &[], "1").is_err());
    assert!(SqlMacro::scalar("1func", &[], "1").is_err());
    assert!(SqlMacro::scalar("my macro", &[], "1").is_err());
    assert!(SqlMacro::scalar("MyMacro", &[], "1").is_ok());
}

#[test]
fn sql_macro_invalid_param_rejected() {
    assert!(SqlMacro::scalar("f", &["a-b"], "1").is_err());
    assert!(SqlMacro::scalar("f", &[""], "1").is_err());
    assert!(SqlMacro::scalar("f", &["a b"], "1").is_err());
    assert!(SqlMacro::scalar("f", &["MixedCase"], "1").is_ok());
}

#[test]
fn sql_macro_valid_underscore_param() {
    assert!(SqlMacro::scalar("f", &["_x", "_y"], "1").is_ok());
}

#[test]
fn sql_macro_name_and_params_accessors() {
    let m = SqlMacro::scalar("my_fn", &["a", "b"], "a + b").unwrap();
    assert_eq!(m.name(), "my_fn");
    assert_eq!(m.params(), ["a", "b"]);
}

#[test]
fn sql_macro_body_accessor_scalar() {
    let m = SqlMacro::scalar("f", &["x"], "x * 2").unwrap();
    assert_eq!(m.body(), &MacroBody::Scalar("x * 2".to_string()));
}

#[test]
fn sql_macro_body_accessor_table() {
    let m = SqlMacro::table("t", &[], "SELECT 42 AS answer").unwrap();
    assert_eq!(
        m.body(),
        &MacroBody::Table("SELECT 42 AS answer".to_string())
    );
}

#[test]
fn sql_macro_clone_produces_equal_sql() {
    let m = SqlMacro::scalar("f", &["x"], "x + 1").unwrap();
    let m2 = m.clone();
    assert_eq!(m.to_sql(), m2.to_sql());
}

#[test]
fn sql_macro_error_mentions_bad_param_name() {
    let err = SqlMacro::scalar("f", &["bad param"], "1").unwrap_err();
    assert!(err.as_str().contains("bad param"));
}

// ---------------------------------------------------------------------------
// Builder accessor tests
// ---------------------------------------------------------------------------

#[test]
fn scalar_builder_name_accessor() {
    use quack_rs::scalar::ScalarFunctionBuilder;

    let b = ScalarFunctionBuilder::new("my_scalar").returns(TypeId::BigInt);
    assert_eq!(b.name(), "my_scalar");
}

#[test]
fn aggregate_builder_name_accessor() {
    use quack_rs::aggregate::AggregateFunctionBuilder;

    let b = AggregateFunctionBuilder::new("my_agg").returns(TypeId::BigInt);
    assert_eq!(b.name(), "my_agg");
}

#[test]
fn table_builder_name_accessor() {
    use quack_rs::table::TableFunctionBuilder;

    let b = TableFunctionBuilder::new("my_table");
    assert_eq!(b.name(), "my_table");
}

#[test]
fn typed_table_function_requires_scan_closure() {
    use quack_rs::table::TableFunctionBuilder;

    #[derive(Clone)]
    struct State;
    let typed = TableFunctionBuilder::new("needs_scan").with_state::<State, _>(|_bind| Ok(State));

    match typed.build() {
        Err(e) => assert!(e.as_str().contains("scan closure not set")),
        Ok(_) => panic!("expected an error when scan is missing"),
    }
}

#[test]
fn cast_builder_source_target_accessors() {
    use quack_rs::cast::CastFunctionBuilder;

    let b = CastFunctionBuilder::new(TypeId::Varchar, TypeId::Integer);
    assert_eq!(b.source(), Some(TypeId::Varchar));
    assert_eq!(b.target(), Some(TypeId::Integer));
}

// ─── Documentation parity tests ─────────────────────────────────────────────

#[test]
fn documented_pitfall_counts_match_lessons_md() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    if !root.join("book").is_dir() {
        eprintln!("SKIPPED documented_pitfall_counts_match_lessons_md: book/ is not packaged");
        return;
    }
    let lessons = std::fs::read_to_string(root.join("LESSONS.md")).expect("LESSONS.md");
    let actual = lessons
        .lines()
        .filter(|l| {
            l.strip_prefix("## ")
                .and_then(|h| h.split_once(':'))
                .is_some_and(|(id, _)| {
                    id.len() >= 2
                        && matches!(id.as_bytes()[0], b'L' | b'P')
                        && id[1..].bytes().all(|b| b.is_ascii_digit())
                })
        })
        .count();
    assert!(
        actual > 0,
        "no `## L<n>:` / `## P<n>:` headings found in LESSONS.md"
    );

    let mut files = vec![root.join("README.md"), root.join("src/lib.rs")];
    let mut dirs = vec![root.join("book/src")];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "md")
                && path.file_name().is_some_and(|n| n != "changelog.md")
            {
                files.push(path);
            }
        }
    }
    let mut wrong = Vec::new();
    for file in &files {
        let text =
            std::fs::read_to_string(file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        let words: Vec<&str> = text.split_whitespace().collect();
        for (i, w) in words.iter().enumerate() {
            let digits = w.trim_matches(|c: char| !c.is_ascii_digit());
            let Ok(n) = digits.parse::<usize>() else {
                continue;
            };
            let window = &words[i + 1..words.len().min(i + 5)];
            let near = window.iter().any(|w| w.starts_with("pitfall"));
            let historical = window.iter().any(|w| w.contains("undocumented"))
                || i.checked_sub(1).is_some_and(|p| words[p] == "first");
            if near && !historical && n != actual {
                wrong.push(format!("{}: says {n}", file.display()));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "LESSONS.md documents {actual} pitfalls, but:\n{}",
        wrong.join("\n")
    );
}

#[test]
fn architecture_module_table_matches_lib_rs() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let doc_path = root.join("docs/architecture.md");
    if !doc_path.is_file() {
        eprintln!("SKIPPED architecture_module_table_matches_lib_rs: docs/ is not packaged");
        return;
    }
    let lib = std::fs::read_to_string(root.join("src/lib.rs")).expect("src/lib.rs");
    let mut modules = std::collections::BTreeMap::new();
    let mut previous = "";
    for line in lib.lines() {
        if let Some(name) = line
            .strip_prefix("pub mod ")
            .and_then(|r| r.strip_suffix(';'))
        {
            let gate = previous
                .trim()
                .strip_prefix("#[cfg(feature = \"")
                .and_then(|r| r.strip_suffix("\")]"))
                .map(str::to_owned);
            modules.insert(name.to_owned(), gate);
        }
        if !line.trim().is_empty() {
            previous = line;
        }
    }
    assert!(
        !modules.is_empty(),
        "no `pub mod` lines found in src/lib.rs"
    );

    let doc = std::fs::read_to_string(&doc_path).expect("docs/architecture.md");
    let table = doc
        .split("### Module responsibilities")
        .nth(1)
        .expect("docs/architecture.md: no \"### Module responsibilities\" section")
        .split("\n---")
        .next()
        .unwrap_or_default();
    let mut rows: Vec<(String, Vec<String>)> = Vec::new();
    for line in table.lines() {
        let Some(cell) = line.strip_prefix("| `") else {
            continue;
        };
        let path = cell.split('`').next().unwrap_or_default().to_owned();
        let required = line
            .split("requires `")
            .skip(1)
            .filter_map(|r| r.split('`').next())
            .map(str::to_owned)
            .collect();
        rows.push((path, required));
    }

    let mut problems = Vec::new();
    for (name, gate) in &modules {
        let prefix = format!("{name}::");
        let own = rows.iter().find(|(p, _)| p == name);
        let subs: Vec<_> = rows
            .iter()
            .filter(|(p, _)| p.starts_with(&prefix))
            .collect();
        match (own, gate) {
            (None, _) if subs.is_empty() => problems.push(format!(
                "`{name}` is a `pub mod` in src/lib.rs but has no `{name}` or `{name}::*` row"
            )),
            (None, Some(f)) => {
                for (p, required) in subs.iter().filter(|(_, r)| !r.contains(f)) {
                    problems.push(format!(
                        "`{p}`: src/lib.rs gates `{name}` on {f:?}, but the row says it requires {required:?}"
                    ));
                }
            }
            (None, None) => {}
            (Some((_, required)), _) => {
                let expected: Vec<String> = gate.iter().cloned().collect();
                if *required != expected {
                    problems.push(format!(
                        "`{name}`: src/lib.rs gates it on {gate:?}, but its row says it requires {required:?}"
                    ));
                }
            }
        }
    }
    for (path, _) in &rows {
        let top = path.split("::").next().unwrap_or_default();
        if !modules.contains_key(top) {
            problems.push(format!(
                "`{path}` has a row but `{top}` is not a `pub mod` in src/lib.rs"
            ));
        }
    }
    assert!(
        problems.is_empty(),
        "docs/architecture.md's module-responsibilities table is stale:\n{}",
        problems.join("\n")
    );
}

#[test]
fn documentation_never_recommends_panic_abort() {
    const NEGATIONS: &[&str] = &[
        "never",
        "reject",
        "inert",
        "disable",
        "terminat",
        "dies",
        "kill",
        "abort the",
        "aborts",
        "crash",
        "nothing can be caught",
        "cannot catch",
    ];
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    if !root.join("book").is_dir() {
        eprintln!("SKIPPED documentation_never_recommends_panic_abort: book/ is not packaged");
        return;
    }
    let mut files = vec![
        root.join("README.md"),
        root.join("LESSONS.md"),
        root.join("CONTRIBUTING.md"),
        root.join("SECURITY.md"),
        root.join("examples/hello-ext/README.md"),
    ];
    let mut dirs = vec![root.join("book/src"), root.join("docs")];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap_or_else(|e| panic!("{}: {e}", dir.display())) {
            let path = entry.expect("dir entry").path();
            if path.is_dir() {
                dirs.push(path);
            } else if path.extension().is_some_and(|e| e == "md")
                && path.file_name().is_some_and(|n| n != "changelog.md")
            {
                files.push(path);
            }
        }
    }
    let mut offenders = Vec::new();
    for file in &files {
        let text =
            std::fs::read_to_string(file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        for paragraph in text.split("\n\n") {
            let lower = paragraph.to_lowercase();
            let warns = NEGATIONS.iter().any(|n| lower.contains(n))
                || lower
                    .split(|c: char| !c.is_alphanumeric())
                    .any(|w| w == "not");
            if lower.contains("panic = \"abort\"") && !warns {
                offenders.push(format!("{}:\n{paragraph}", file.display()));
            }
        }
    }
    assert!(
        offenders.is_empty(),
        "these paragraphs mention panic = \"abort\" without warning against it:\n\n{}",
        offenders.join("\n\n")
    );
}

// ─── Entry-point macro arguments ─────────────────────────────────────────────

quack_rs::entry_point!(
    panicking_policy_init,
    { panic!("policy expression") },
    |_con| Ok(())
);

fn register_that_panics(
) -> fn(&quack_rs::connection::Connection) -> Result<(), quack_rs::error::ExtensionError> {
    panic!("register expression")
}

quack_rs::entry_point_v2!(panicking_register_init, register_that_panics());

#[test]
fn a_panicking_entry_point_argument_fails_the_load_instead_of_aborting() {
    unsafe {
        assert!(!panicking_policy_init(
            std::ptr::null_mut(),
            std::ptr::null()
        ));
        assert!(!panicking_register_init(
            std::ptr::null_mut(),
            std::ptr::null()
        ));
    }
}
