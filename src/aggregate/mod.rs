// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Builders for registering `DuckDB` aggregate functions.
//!
//! This module provides two builder types:
//!
//! - [`AggregateFunctionBuilder`]: Register a single aggregate function with
//!   one fixed signature. Supports complex parameter types via
//!   [`param_logical`][AggregateFunctionBuilder::param_logical] and complex
//!   return types via [`returns_logical`][AggregateFunctionBuilder::returns_logical].
//! - [`AggregateFunctionSetBuilder`]: Register a function set — several
//!   overloads under one name, differing in arity (the variadic case, since
//!   `DuckDB` has no aggregate varargs), in parameter types, or in **return
//!   type**. `DuckDB` resolves an overload from its parameter types and arity
//!   alone, so each may return something different. Set it per overload with
//!   [`AggregateOverloadBuilder::returns`] /
//!   [`returns_logical`][AggregateOverloadBuilder::returns_logical], or once on
//!   the set as a default via
//!   [`AggregateFunctionSetBuilder::returns_logical`]. Complex parameter types
//!   go through [`AggregateOverloadBuilder::param_logical`].
//!
//! # Pitfalls solved
//!
//! - **L6** ([Problem 2][super]): The builder enforces that every function in a
//!   function set has its name set individually. Without this, `DuckDB` silently
//!   returns `DuckDBError` when you call `duckdb_register_aggregate_function_set`,
//!   and the function is never registered.
//! - **L7**: [`LogicalType`][crate::types::LogicalType] handles memory management
//!   for all type handles.
//!
//! # Example: Single function
//!
//! ```rust,no_run
//! use quack_rs::aggregate::{AggregateFunctionBuilder, AggregateState, FfiState};
//! use quack_rs::types::TypeId;
//! use quack_rs::vector::VectorWriter;
//! use libduckdb_sys::{duckdb_connection, duckdb_function_info, duckdb_aggregate_state,
//!                     duckdb_data_chunk, duckdb_vector, idx_t};
//!
//! #[derive(Default)]
//! struct Count(i64);
//! impl AggregateState for Count {}
//!
//! // Update gets one state pointer per input row. Rows can share a state.
//! unsafe extern "C" fn update(_: duckdb_function_info, input: duckdb_data_chunk,
//!                             states: *mut duckdb_aggregate_state) {
//!     let chunk = unsafe { quack_rs::data_chunk::DataChunk::from_raw(input) };
//!     let reader = unsafe { chunk.reader(0) };
//!     for row in 0..chunk.size() {
//!         if unsafe { reader.is_valid(row) } {
//!             if let Some(s) = unsafe { FfiState::<Count>::with_state_mut(*states.add(row)) } {
//!                 s.0 += 1;
//!             }
//!         }
//!     }
//! }
//!
//! unsafe extern "C" fn combine(_: duckdb_function_info, source: *mut duckdb_aggregate_state,
//!                              target: *mut duckdb_aggregate_state, count: idx_t) {
//!     for i in 0..count as usize {
//!         let n = unsafe { FfiState::<Count>::with_state(*source.add(i)) }.map_or(0, |s| s.0);
//!         if let Some(t) = unsafe { FfiState::<Count>::with_state_mut(*target.add(i)) } {
//!             t.0 += n;
//!         }
//!     }
//! }
//!
//! unsafe extern "C" fn finalize(_: duckdb_function_info, states: *mut duckdb_aggregate_state,
//!                               result: duckdb_vector, count: idx_t, offset: idx_t) {
//!     let mut writer = unsafe { VectorWriter::from_vector(result) };
//!     for i in 0..count as usize {
//!         let n = unsafe { FfiState::<Count>::with_state(*states.add(i)) }.map_or(0, |s| s.0);
//!         unsafe { writer.write_i64(offset as usize + i, n) };
//!     }
//! }
//!
//! // SAFETY: the caller supplies an open connection. All callbacks use Count.
//! unsafe fn register(con: duckdb_connection) -> Result<(), quack_rs::error::ExtensionError> {
//!     unsafe {
//!         AggregateFunctionBuilder::new("my_count")
//!             .param(TypeId::BigInt)
//!             .returns(TypeId::BigInt)
//!             .ffi_state::<Count>()
//!             .update(update)
//!             .combine(combine)
//!             .finalize(finalize)
//!             .register(con)
//!     }
//! }
//! ```

pub mod builder;
pub mod callbacks;
pub mod info;
pub mod state;

pub use builder::{
    AggregateFunctionBuilder, AggregateFunctionSetBuilder, AggregateOverloadBuilder,
};
// Callback signature aliases, re-exported at the module root for symmetry with
// `scalar` and `table`.
pub use callbacks::{CombineFn, DestroyFn, FinalizeFn, StateInitFn, StateSizeFn, UpdateFn};
pub use info::AggregateFunctionInfo;
pub use state::{AggregateState, FfiState};
