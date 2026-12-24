// SPDX-License-Identifier: MIT
//! Compile the companion-crate paths used in LESSONS.md and architecture.md.

use quack_rs_tools::scaffold::{generate_scaffold, ScaffoldConfig};
use quack_rs_tools::validate::{semver::classify_extension_version, validate_platform};

#[test]
fn public_tools_imports() {
    let config = ScaffoldConfig {
        name: "my_analytics".into(),
        description: "Analytics functions for DuckDB".into(),
        maintainer: "Jane Doe".into(),
        github_repo: "janedoe/duckdb-my-analytics".into(),
        ..ScaffoldConfig::default()
    };
    let files = generate_scaffold(&config).unwrap();
    assert!(files.iter().any(|file| file.path == "Cargo.toml"));
    validate_platform("linux_amd64").unwrap();
    classify_extension_version("1.2.3").unwrap();
}

#[cfg(feature = "_duckdb-testing")]
#[test]
fn live_database_import() {
    use quack_rs_tools::testing::InMemoryDb;

    let db = InMemoryDb::open().unwrap();
    assert_eq!(db.query_one::<i32>("SELECT 42").unwrap(), 42);
}
