// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>

//! SQL function and macro parameter identifier validation.
//!
//! Re-exported from [`quack_rs::sql_ident`] so both the core SDK builders and
//! `quack-rs-tools` share a single authoritative keyword table and validator.

pub use quack_rs::sql_ident::{
    validate_function_name, validate_parameter_name, DUCKDB_RESERVED_KEYWORDS,
    DUCKDB_UNCALLABLE_KEYWORDS, DUCKDB_UNREFERENCEABLE_PARAMETER_KEYWORDS,
};
