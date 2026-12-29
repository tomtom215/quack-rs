// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Tests pinning what the generated files must contain for the project to
//! build, load and stay ABI-safe. Split from `tests.rs` to keep both files
//! within the project's size budget.

use super::*;

fn valid_config() -> ScaffoldConfig {
    ScaffoldConfig {
        name: "my_analytics".to_string(),
        description: "Fast analytics functions".to_string(),
        maintainer: "Jane Doe".to_string(),
        github_repo: "janedoe/duckdb-my-analytics".to_string(),
        ..ScaffoldConfig::default()
    }
}

fn unstable_config(target: &str) -> ScaffoldConfig {
    ScaffoldConfig {
        use_unstable_c_api: true,
        target_duckdb_version: target.to_string(),
        ..valid_config()
    }
}

fn file<'a>(files: &'a [GeneratedFile], path: &str) -> &'a str {
    &files
        .iter()
        .find(|f| f.path == path)
        .unwrap_or_else(|| panic!("{path} not generated"))
        .content
}

/// A hyphenated name used to generate `entry_point!(my-ext_init_c_api, …)` and
/// `[lib] name = "my-ext"` — a project that does not compile, and a symbol
/// `DuckDB` (which derives it from the file name) could never find anyway.
#[test]
fn hyphenated_extension_name_is_rejected() {
    let config = ScaffoldConfig {
        name: "my-ext".to_string(),
        ..valid_config()
    };
    let err = generate_scaffold(&config).unwrap_err();
    assert!(err.as_str().contains("'-'"), "{err}");
}

/// The scaffold used to generate `s3_init_c_api` for `name: s3`, an extension
/// `INSTALL s3 FROM community` can never fetch (`DuckDB` asks for `httpfs`), and
/// projects named after core extensions, which the FAQ says must be renamed.
#[test]
fn a_name_duckdb_reserves_is_refused() {
    for name in ["s3", "md", "json", "parquet", "httpfs", "quack"] {
        let config = ScaffoldConfig {
            name: name.to_string(),
            ..valid_config()
        };
        let err = generate_scaffold(&config).expect_err(name);
        assert!(
            err.as_str().contains("alias") || err.as_str().contains("has to be renamed"),
            "{name}: {err}"
        );
    }
}

/// `docs.hello_world` is rendered on the community-extensions site as the
/// example to copy; it used to call `<name>_version()`, which the scaffold
/// never registers.
#[test]
fn description_hello_world_calls_a_function_the_scaffold_registers() {
    let files = generate_scaffold(&valid_config()).unwrap();
    let yml = file(&files, "description.yml");
    let lib = file(&files, "src/lib.rs");
    assert!(yml.contains("SELECT my_analytics_hello('world');"), "{yml}");
    assert!(lib.contains("\"my_analytics_hello\""), "{lib}");
    assert!(!yml.contains("_version()"), "{yml}");
}

/// A `C_STRUCT_UNSTABLE` build must compile against exactly the release it
/// declares. With `libduckdb-sys` left at `>=1.4.4, <2`, bumping
/// `TARGET_DUCKDB_VERSION` without touching the lock file made the extension
/// declare (via `QUACK_RS_TARGET_DUCKDB_VERSION`) a release whose headers it
/// was not compiled against — and when quack-rs has no layout entry for that
/// release, `abi::decide` trusts the declaration and reports `Compatible`.
#[test]
fn unstable_scaffold_pins_libduckdb_sys_to_the_target_release() {
    let cases = [
        ("v1.5.5", "~1.10505.0"),
        ("v1.5.0", "~1.10500.0"),
        ("v1.5.12", "~1.10512.0"),
        ("v1.4.4", "=1.4.4"),
    ];
    for (target, requirement) in cases {
        let files = generate_scaffold(&unstable_config(target)).unwrap();
        let cargo = file(&files, "Cargo.toml");
        let expected = format!(
            "libduckdb-sys = {{ version = \"{requirement}\", default-features = false, \
             features = [\"loadable-extension\"] }}"
        );
        assert!(cargo.contains(&expected), "{target}: {cargo}");
        assert!(!cargo.contains(">=1.4.4, <1.20100"), "{target}: {cargo}");
    }
}

/// `C_STRUCT` uses only the frozen stable prefix, so any bindings quack-rs
/// supports work — up to, not including, the `DuckDB` 2.1 ones (1.20100.x),
/// which `<2` admitted. The default features are off: they include nothing a
/// loadable extension uses.
#[test]
fn stable_scaffold_leaves_libduckdb_sys_open() {
    let files = generate_scaffold(&valid_config()).unwrap();
    let cargo = file(&files, "Cargo.toml");
    assert!(
        cargo.contains(
            "libduckdb-sys = { version = \">=1.4.4, <1.20100\", default-features = false, \
             features = [\"loadable-extension\"] }"
        ),
        "{cargo}"
    );
    let makefile = file(&files, "Makefile");
    assert!(!makefile.contains("check_duckdb_pin"), "{makefile}");
    assert!(!makefile.contains("DUCKDB_TEST_VERSION"), "{makefile}");
}

#[test]
fn unstable_makefile_tests_against_and_verifies_the_target_release() {
    let files = generate_scaffold(&unstable_config("v1.5.5")).unwrap();
    let makefile = file(&files, "Makefile");
    // extension-ci-tools pip-installs `duckdb==$(DUCKDB_TEST_VERSION)`, and
    // defaults to the latest release when it is unset — which a binary pinned
    // to one release cannot load.
    assert!(
        makefile.contains("DUCKDB_TEST_VERSION=$(patsubst v%,%,$(TARGET_DUCKDB_VERSION))"),
        "{makefile}"
    );
    // The build refuses to run when the resolved bindings disagree with the
    // declared release.
    assert!(makefile.contains("check_duckdb_pin:"), "{makefile}");
    assert!(
        makefile.contains("release: check_duckdb_pin build_extension_library_release"),
        "{makefile}"
    );
    assert!(
        makefile.contains("debug: check_duckdb_pin build_extension_library_debug"),
        "{makefile}"
    );
    assert!(
        makefile.contains("cargo tree -e normal -i libduckdb-sys --depth 0 --prefix none"),
        "{makefile}"
    );
}

#[test]
fn unstable_scaffold_rejects_a_release_libduckdb_sys_cannot_encode() {
    // libduckdb-sys encodes DuckDB 1.Y.Z as crate version 1.(10000 + 100·Y + Z);
    // there is no scheme for a minor or patch of 100 or more, nor for 0.x, so
    // no pin can be derived.
    for target in ["v1.100.0", "v1.5.100", "v0.10.3"] {
        let err = generate_scaffold(&unstable_config(target)).unwrap_err();
        assert!(err.as_str().contains("libduckdb-sys"), "{target}: {err}");
    }
}

/// `DuckDB` 2.0 sends every `C_STRUCT_UNSTABLE` binary to the C API v2 entry
/// point (`<name>_init_c_api_v2`), which the V1 scaffold template does not export
/// (quack-rs exports it only behind `capi-v2-unstable` via `v2_entry_point!`):
/// verified against the v2.0.0 CLI ("did not contain function
/// \"`hello_ext_init_c_api_v2`\""). The scaffold refuses and names the stamping
/// that loads there.
#[test]
fn unstable_scaffold_refuses_duckdb_2_and_names_c_api_v1_5_6() {
    for target in ["v2.0.0", "v2.1.0", "v3.0.0"] {
        let err = generate_scaffold(&unstable_config(target)).unwrap_err();
        assert!(err.as_str().contains("_init_c_api_v2"), "{target}: {err}");
        assert!(err.as_str().contains("\"v1.5.6\""), "{target}: {err}");
        assert!(err.as_str().contains("v2_entry_point!"), "{target}: {err}");
        assert!(
            err.as_str().contains("capi-v2-unstable"),
            "for {target}: {err}"
        );
        assert!(
            !err.as_str().contains("does not generate"),
            "{target}: {err}"
        );
    }
}

/// `C_STRUCT` with C API v1.5.6: the stamping for an extension using the
/// `duckdb-1-5*` features that `DuckDB` v1.5.6 and v2.0.0 both load. Its
/// bindings are pinned to v1.5.6's (546 slots, a prefix of v2.0.0's 548), the
/// build refuses other bindings, and it is built with the distribution's
/// (2.0) extension-ci-tools, not a 1.x release branch.
#[test]
fn c_api_v1_5_6_scaffold_pins_the_v1_5_6_bindings() {
    let config = ScaffoldConfig {
        use_unstable_c_api: false,
        target_duckdb_version: quack_rs::DUCKDB_API_VERSION_1_5_6.to_string(),
        ..valid_config()
    };
    let files = generate_scaffold(&config).unwrap();
    let makefile = file(&files, "Makefile");
    assert!(makefile.contains("USE_UNSTABLE_C_API=0"), "{makefile}");
    assert!(
        makefile.contains("TARGET_DUCKDB_VERSION=v1.5.6"),
        "{makefile}"
    );
    assert!(
        makefile.contains("export QUACK_RS_TARGET_DUCKDB_VERSION = $(TARGET_DUCKDB_VERSION)"),
        "{makefile}"
    );
    assert!(
        makefile.contains("release: check_duckdb_pin build_extension_library_release"),
        "{makefile}"
    );
    // Tested against the newest DuckDB, not pinned to 1.5.6.
    assert!(!makefile.contains("DUCKDB_TEST_VERSION"), "{makefile}");
    let cargo = file(&files, "Cargo.toml");
    assert!(cargo.contains("version = \"~1.10506.0\""), "{cargo}");
    assert!(file(&files, ".gitmodules").contains("\tbranch = v2.0-cyanoptera\n"));
}

/// Any other `C_STRUCT` target is a `DuckDB` release pasted in (LESSONS.md P2).
#[test]
fn stable_abi_accepts_only_the_declared_c_api_versions() {
    for bad in ["v1.5.5", "v1.5.7", "v2.0.0", "v1.3.0"] {
        let config = ScaffoldConfig {
            target_duckdb_version: bad.to_string(),
            ..valid_config()
        };
        let err = generate_scaffold(&config).unwrap_err();
        assert!(err.as_str().contains("\"v1.5.6\""), "{bad}: {err}");
    }
}

/// Regression: the generated project's `cargo test` ran zero tests, and its
/// `SQLLogicTest` file held nothing but `require` and commented-out examples, so
/// both CI steps passed whatever the extension did.
#[test]
fn generated_lib_rs_carries_a_real_unit_test() {
    let files = generate_scaffold(&valid_config()).unwrap();
    let lib = file(&files, "src/lib.rs");
    assert!(lib.contains("#[cfg(test)]"), "{lib}");
    assert!(lib.contains("#[test]"), "{lib}");
    // The test exercises the function `register` actually registers.
    assert!(lib.contains("|name: &str| greet(name)"), "{lib}");
    assert!(
        lib.contains(r#"assert_eq!(greet("world"), format!("Hello from {EXTENSION}! world"));"#),
        "{lib}"
    );
}

#[test]
fn generated_sqllogictest_queries_the_hello_function_with_its_expected_output() {
    let files = generate_scaffold(&valid_config()).unwrap();
    let test = file(&files, "test/sql/my_analytics.test");
    assert!(
        test.contains(
            "\nquery T\nSELECT my_analytics_hello('world');\n----\nHello from my_analytics! world\n"
        ),
        "{test}"
    );
    // Every uncommented statement is something the scaffold registers.
    for line in test.lines().filter(|l| l.starts_with("SELECT")) {
        assert!(line.contains("my_analytics_hello("), "{line}");
    }
}

/// Regression (P4): a freshly generated project has a `.gitmodules` but no
/// submodule gitlink, so `git submodule update --init` is a silent no-op and
/// `make` then failed on a bare "No such file or directory" for the include.
/// The Makefile must name the command that actually fixes it.
#[test]
fn makefile_explains_a_missing_extension_ci_tools_checkout() {
    let files = generate_scaffold(&valid_config()).unwrap();
    let makefile = file(&files, "Makefile");
    let check = makefile
        .find("ifeq ($(wildcard extension-ci-tools/makefiles/c_api_extensions/base.Makefile),)")
        .expect("a check for the submodule");
    let include = makefile
        .find("include extension-ci-tools/")
        .expect("the include");
    assert!(check < include, "{makefile}");
    assert!(
        makefile.contains(
            "git submodule add -b v2.0-cyanoptera https://github.com/duckdb/extension-ci-tools.git extension-ci-tools"
        ),
        "{makefile}"
    );
}

#[test]
fn med14_rejects_windows_reserved_names_and_rust_keywords() {
    for bad in ["con", "nul", "aux", "prn", "com1", "lpt9"] {
        let cfg = ScaffoldConfig {
            name: bad.to_string(),
            ..valid_config()
        };
        let err = generate_scaffold(&cfg).unwrap_err();
        assert!(err.as_str().contains("Windows reserved"), "{bad}: {err}");
    }
    for kw in ["match", "self", "type", "fn", "async", "try"] {
        let cfg = ScaffoldConfig {
            name: kw.to_string(),
            ..valid_config()
        };
        let err = generate_scaffold(&cfg).unwrap_err();
        assert!(err.as_str().contains("Rust keyword"), "{kw}: {err}");
    }
}

#[test]
fn med14_scaffolds_duckdb_2_0_and_capi_v2_unstable_projects() {
    let v2_v1 = ScaffoldConfig {
        use_duckdb_2_0: true,
        target_duckdb_version: quack_rs::DUCKDB_API_VERSION_1_5_6.to_string(),
        ..valid_config()
    };
    let scaffold = generate_scaffold_with_warnings(&v2_v1).unwrap();
    assert!(scaffold.warnings.is_empty(), "{:?}", scaffold.warnings);
    let cargo = file(&scaffold.files, "Cargo.toml");
    assert!(cargo.contains("features = [\"duckdb-2-0\"]"), "{cargo}");
    assert!(cargo.contains("version = \"~1.20001.0\""), "{cargo}");
    let mk = file(&scaffold.files, "Makefile");
    assert!(mk.contains("USE_UNSTABLE_C_API=0"), "{mk}");
    assert!(mk.contains("TARGET_DUCKDB_VERSION=v1.5.6"), "{mk}");
    assert!(
        mk.contains("QUACK_RS_TARGET_DUCKDB_VERSION = v2.0.1"),
        "{mk}"
    );

    let capi_v2 = ScaffoldConfig {
        use_c_api_v2: true,
        target_duckdb_version: DISTRIBUTION_DUCKDB_VERSION.to_string(),
        ..valid_config()
    };
    let scaffold_v2 = generate_scaffold_with_warnings(&capi_v2).unwrap();
    assert!(
        scaffold_v2
            .warnings
            .iter()
            .any(|w| w.starts_with("use_c_api_v2:")),
        "{:?}",
        scaffold_v2.warnings
    );
    let cargo_v2 = file(&scaffold_v2.files, "Cargo.toml");
    assert!(
        cargo_v2.contains("features = [\"capi-v2-unstable\"]"),
        "{cargo_v2}"
    );
    assert!(cargo_v2.contains("version = \"~1.20001.0\""), "{cargo_v2}");
    assert!(cargo_v2.contains("# Pinned to the bindings"), "{cargo_v2}");
    assert!(cargo.contains("# Pinned to the DuckDB"), "{cargo}");
    let lib_v2 = file(&scaffold_v2.files, "src/lib.rs");
    assert!(lib_v2.contains("quack_rs::v2_entry_point!"), "{lib_v2}");
    assert!(lib_v2.contains("my_analytics_init_c_api_v2"), "{lib_v2}");
    // Short name (<= 60 arg chars) stays single-line; long name (> 60) wraps multiline.
    assert!(
        lib_v2.contains(
            "quack_rs::v2_entry_point!(my_analytics_init_c_api_v2, |ext, ctx| register(ext, ctx));"
        ),
        "{lib_v2}"
    );
    let long_v2 = generate_scaffold_with_warnings(&ScaffoldConfig {
        name: "very_long_extension_name".to_string(),
        ..capi_v2
    })
    .unwrap();
    let long_lib_v2 = file(&long_v2.files, "src/lib.rs");
    assert!(
        long_lib_v2.contains(
            "quack_rs::v2_entry_point!(\n    very_long_extension_name_init_c_api_v2,\n    |ext, ctx| register(ext, ctx)\n);"
        ),
        "{long_lib_v2}"
    );
    let mk_v2 = file(&scaffold_v2.files, "Makefile");
    assert!(mk_v2.contains("USE_UNSTABLE_C_API=1"), "{mk_v2}");
    assert!(mk_v2.contains("TARGET_DUCKDB_VERSION=v2.0.1"), "{mk_v2}");
    assert!(file(&scaffold_v2.files, ".gitmodules").contains("\tbranch = v2.0-cyanoptera\n"));

    // Generated crate name & linked DuckDB host library collisions.
    for crate_name in ["std", "quack_rs", "libduckdb_sys"] {
        let err = generate_scaffold(&ScaffoldConfig {
            name: crate_name.to_string(),
            ..valid_config()
        })
        .unwrap_err();
        assert!(
            err.as_str().contains("generated Rust crate name"),
            "{crate_name}: {err}"
        );
    }
    let duckdb_err = generate_scaffold(&ScaffoldConfig {
        name: "duckdb".to_string(),
        ..valid_config()
    })
    .unwrap_err();
    assert!(
        duckdb_err.as_str().contains("libduckdb"),
        "duckdb: {duckdb_err}"
    );
}
