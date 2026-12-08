// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>

//! Companion tooling crate for [`quack_rs`]: community extension validators,
//! project scaffolding, test harnesses / mock vectors / live `InMemoryDb`, and
//! the `append_metadata` / `quack_scaffold` CLI binaries.
//!
//! Splitting these utilities out of `quack-rs` keeps every downstream `DuckDB`
//! extension's compile graph lean (pure-Rust SDK with zero YAML/SPDX/scaffold
//! code, zero `cc` build dependency, and zero optional `duckdb` dependency).

#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![cfg_attr(
    test,
    allow(
        clippy::undocumented_unsafe_blocks,
        reason = "unit tests construct mock FFI fixtures whose invariants are the test setup"
    )
)]

pub mod append_metadata;
pub mod scaffold;
pub mod testing;
pub mod validate;
