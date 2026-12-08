// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>

//! Build script for `quack-rs`.
//!
//! Pure Rust with zero build dependencies: forwards two compile-time ABI
//! configuration environment variables into `quack-rs` with proper Cargo
//! invalidation (`cargo:rerun-if-env-changed`):
//!
//! - `QUACK_RS_TARGET_DUCKDB_VERSION` → `QUACK_RS_BUILT_AGAINST_DUCKDB`
//! - `QUACK_RS_REQUIRE_STRICT_ABI` → `QUACK_RS_STRICT_ABI_ONLY`

use std::env;

fn main() {
    export_built_against_duckdb_version();
    export_strict_abi_requirement();
}

/// Forwards `QUACK_RS_TARGET_DUCKDB_VERSION` into the crate as
/// `QUACK_RS_BUILT_AGAINST_DUCKDB`, so `abi::built_against_version()` can read
/// it with `option_env!`.
fn export_built_against_duckdb_version() {
    println!("cargo:rerun-if-env-changed=QUACK_RS_TARGET_DUCKDB_VERSION");
    if let Ok(version) = env::var("QUACK_RS_TARGET_DUCKDB_VERSION") {
        let version = version.trim();
        if !version.is_empty() {
            // Only a strict `vX.Y.Z` release version may reach a `cargo:`
            // directive, preventing newline/directive injection (HARDEN-12).
            if !is_release_version(version) {
                println!(
                    "cargo:warning=QUACK_RS_TARGET_DUCKDB_VERSION={version:?} is not a release \
                     version (vX.Y.Z) and is ignored: the ABI check treats this build as \
                     undeclared"
                );
                return;
            }
            println!("cargo:rustc-env=QUACK_RS_BUILT_AGAINST_DUCKDB={version}");
        }
    }
}

/// Forwards `QUACK_RS_REQUIRE_STRICT_ABI` into the crate as
/// `QUACK_RS_STRICT_ABI_ONLY`, forcing `AbiPolicy::Strict` at every entry point
/// regardless of the policy named in code (F-06).
fn export_strict_abi_requirement() {
    println!("cargo:rerun-if-env-changed=QUACK_RS_REQUIRE_STRICT_ABI");
    match env::var("QUACK_RS_REQUIRE_STRICT_ABI") {
        Err(_) => {}
        Ok(value) => match value.trim() {
            "" | "0" => {}
            "1" => println!("cargo:rustc-env=QUACK_RS_STRICT_ABI_ONLY=1"),
            other => {
                println!(
                    "cargo:warning=QUACK_RS_REQUIRE_STRICT_ABI={other:?} is neither 1 nor 0; \
                     treating it as 1 (every entry point applies AbiPolicy::Strict)"
                );
                println!("cargo:rustc-env=QUACK_RS_STRICT_ABI_ONLY=1");
            }
        },
    }
}

/// `vX.Y.Z` (the `v` optional) with three parts of ASCII digits, each a `u64`.
fn is_release_version(version: &str) -> bool {
    let parts: Vec<&str> = version
        .strip_prefix('v')
        .unwrap_or(version)
        .split('.')
        .collect();
    parts.len() == 3
        && parts.iter().all(|p| {
            !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u64>().is_ok()
        })
}
