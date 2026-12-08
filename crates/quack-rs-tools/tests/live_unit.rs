// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>

//! Live-DuckDB unit tests moved out of `quack-rs/src/` when `testing::InMemoryDb`
//! was split into `quack-rs-tools`.

#![cfg(feature = "_duckdb-testing")]
#![allow(
    clippy::undocumented_unsafe_blocks,
    reason = "live-DuckDB tests construct raw FFI fixtures whose invariants are the test setup"
)]

mod live_unit {
    mod abi;
    #[cfg(feature = "duckdb-1-5")]
    mod client_context;
    #[cfg(feature = "duckdb-1-5")]
    mod copy_info;
    mod datetime;
    #[cfg(feature = "duckdb-1-5")]
    mod instance_cache;
    mod logical_type;
    mod query;
    #[cfg(feature = "duckdb-1-5")]
    mod selection_vector;
    mod table_description;
    mod value;
    #[cfg(feature = "duckdb-1-5")]
    mod vector_ops;
}
