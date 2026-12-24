// SPDX-License-Identifier: MIT
//! Compile the companion-crate paths used in LESSONS.md and architecture.md.

use quack_rs_tools::scaffold::{generate_scaffold, ScaffoldConfig};
use quack_rs_tools::validate::{semver::classify_extension_version, validate_platform};

#[test]
fn public_tools_imports() {
    let _generator = generate_scaffold;
    let _config = std::any::type_name::<ScaffoldConfig>();
    validate_platform("linux_amd64").unwrap();
    classify_extension_version("1.2.3").unwrap();
}

#[cfg(feature = "_duckdb-testing")]
#[test]
fn live_database_import() {
    use quack_rs_tools::testing::InMemoryDb;

    let _open = InMemoryDb::open;
}
