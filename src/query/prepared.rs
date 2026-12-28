// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Inspecting and executing a [`PreparedStatement`]; `bind.rs` binds its parameters.

use std::ffi::CString;

use libduckdb_sys::{
    duckdb_bind_parameter_index, duckdb_clear_bindings, duckdb_destroy_prepare,
    duckdb_destroy_result, duckdb_execute_prepared, duckdb_parameter_name,
    duckdb_prepared_statement, duckdb_result, duckdb_result_error, idx_t, DuckDBSuccess,
};

use super::cstr::{c_str_error_to_owned, c_str_to_owned};
use super::{no_error_message, PreparedStatement, QueryResult};
use crate::error::ExtensionError;

impl<'con> PreparedStatement<'con> {
    /// Number of `?` / `$name` parameters in the statement (cached at prepare
    /// time, `PERF-06`).
    #[inline]
    #[must_use]
    pub fn parameter_count(&self) -> usize {
        let cached = self.param_count.get();
        if cached != usize::MAX {
            return cached;
        }
        // Only reached for statements constructed via `const unsafe fn from_raw`.
        // SAFETY: `self.statement` is valid for this value's lifetime.
        let count =
            usize::try_from(unsafe { libduckdb_sys::duckdb_nparams(self.statement) }).unwrap_or(0);
        self.param_count.set(count);
        count
    }

    /// Name of the parameter at 1-based `index`, or `None` when `index` is out
    /// of range.
    ///
    /// Every parameter has a name: a named one (`$foo`) returns it with its
    /// case preserved (while [`parameter_index`][Self::parameter_index]
    /// matches case-insensitively), and a positional one (`?`) returns its
    /// 1-based position as text — `"1"`, `"2"`, ….
    #[must_use]
    pub fn parameter_name(&self, index: usize) -> Option<String> {
        if index == 0 || index > self.parameter_count() {
            return None;
        }
        // SAFETY: `index` was bounds-checked; DuckDB owns the returned string.
        let ptr = unsafe { duckdb_parameter_name(self.statement, index as idx_t) };
        // SAFETY: `ptr` is null or NUL-terminated.
        let name = unsafe { c_str_to_owned(ptr) };
        // DuckDB allocates the name; free it once copied.
        if !ptr.is_null() {
            // SAFETY: `ptr` came from DuckDB's allocator.
            unsafe { libduckdb_sys::duckdb_free(ptr.cast_mut().cast()) };
        }
        name
    }

    /// 1-based index of the named parameter, or `None` if there is no such
    /// parameter.
    #[must_use]
    pub fn parameter_index(&self, name: &str) -> Option<usize> {
        let c_name = CString::new(name).ok()?;
        let mut index: idx_t = 0;
        // SAFETY: `self.statement` is valid; `c_name` outlives the call.
        let state =
            unsafe { duckdb_bind_parameter_index(self.statement, &raw mut index, c_name.as_ptr()) };
        (state == DuckDBSuccess).then(|| usize::try_from(index).unwrap_or(0))
    }

    /// Executes the statement, asking `DuckDB` to stream the result instead of
    /// materialising it.
    ///
    /// A materialised result holds every row in memory before the first one is
    /// readable; a streaming result produces chunks on demand, which is what an
    /// extension scanning a large table wants.
    /// [`QueryResult::next_chunk`] drives both — `duckdb_fetch_chunk` is the
    /// documented way to read either. The difference at the call site is
    /// memory, and *when errors arrive*: a runtime error part-way through the
    /// query surfaces from `next_chunk`, after the rows before it.
    ///
    /// `DuckDB` may still materialise (see
    /// [`QueryResult::is_streaming`]), and a streaming result must be consumed
    /// — or dropped — before another statement runs on the same connection.
    /// What happens otherwise depends on the engine:
    ///
    /// - up to `DuckDB` 1.5.x, the other statement runs and invalidates the
    ///   stream; the next `next_chunk` returns an error;
    /// - from 2.0.0, the other statement is refused with a "Resource In Use"
    ///   error (`DUCKDB_ERROR_RESOURCE_IN_USE`) and the stream carries on.
    ///   That covers everything that runs a statement on the connection:
    ///   `query`, `execute`, `prepare`, and an
    ///   [`Appender`][crate::appender::Appender]'s flush, whose rows are then
    ///   lost (see the appender docs).
    ///
    /// Dropping an unfinished stream is safe on both. From 2.0.0 it aborts
    /// the query at once (`QueryResult::Close`) — in autocommit mode,
    /// rolling back anything the statement wrote, as with
    /// `INSERT … RETURNING`, and inside an explicit transaction, **marking the
    /// active transaction as invalidated/aborted** (`duckdb.h:6518-6523`) — and
    /// frees its operator states; up to 1.5.x those live on until the next
    /// statement on the connection. Always drain a streaming result to EOF
    /// (`Ok(None)`) inside an explicit transaction if you intend to commit it.
    ///
    /// Requires `duckdb-1-5`: `duckdb_execute_prepared_streaming` sits in the
    /// unstable region of the C API struct.
    ///
    /// # Errors
    ///
    /// Returns [`ExtensionError`] carrying `DuckDB`'s message if execution
    /// fails.
    #[cfg(feature = "duckdb-1-5")]
    pub fn execute_streaming(&self) -> Result<QueryResult<'con>, ExtensionError> {
        // SAFETY: `duckdb_result` is a `#[repr(C)]` struct of three `idx_t`
        // integers and three raw pointers; all-zero bits are a valid value of each
        // (null pointers included). DuckDB overwrites it as an out-parameter.
        let mut result: duckdb_result = unsafe { std::mem::zeroed() };
        // SAFETY: `self.statement` is valid for this value's lifetime;
        // `result` is a fresh out-parameter DuckDB fills in.
        let state = unsafe {
            libduckdb_sys::duckdb_execute_prepared_streaming(self.statement, &raw mut result)
        };
        if state == DuckDBSuccess {
            return Ok(QueryResult::new(result));
        }
        // SAFETY: on an ordinary failure DuckDB populates the error slot and
        // the result must be destroyed; on its `catch (...)` path `result` is
        // left zeroed, which both calls handle.
        let message = unsafe { c_str_error_to_owned(duckdb_result_error(&raw mut result)) }
            .unwrap_or_else(|| no_error_message("duckdb_execute_prepared_streaming"));
        // SAFETY: destroyed exactly once, here, on the error path.
        unsafe { duckdb_destroy_result(&raw mut result) };
        Err(ExtensionError::new(message))
    }

    /// Clears every binding, so the statement can be reused with fresh values.
    ///
    /// # Errors
    ///
    /// Returns an error if `DuckDB` rejects the request.
    pub fn clear_bindings(&self) -> Result<(), ExtensionError> {
        // SAFETY: `self.statement` is valid for this value's lifetime.
        if unsafe { duckdb_clear_bindings(self.statement) } == DuckDBSuccess {
            Ok(())
        } else {
            Err(ExtensionError::new("duckdb_clear_bindings failed"))
        }
    }

    /// Executes the statement with its current bindings.
    ///
    /// # Errors
    ///
    /// Returns [`ExtensionError`] carrying `DuckDB`'s message if execution
    /// fails.
    pub fn execute(&self) -> Result<QueryResult<'con>, ExtensionError> {
        // SAFETY: `duckdb_result` is a plain C struct with no invalid bit patterns;
        // DuckDB overwrites it entirely before it is read.
        let mut result: duckdb_result = unsafe { std::mem::zeroed() };
        // SAFETY: `self.statement` is valid for this value's lifetime.
        let state = unsafe { duckdb_execute_prepared(self.statement, &raw mut result) };
        if state == DuckDBSuccess {
            return Ok(QueryResult::new(result));
        }
        // SAFETY: on an ordinary failure DuckDB populated `result`; on its
        // `catch (...)` path it left the zeroed `result` untouched, and
        // `duckdb_result_error` returns null for that.
        let message = unsafe { c_str_error_to_owned(duckdb_result_error(&raw mut result)) }
            .unwrap_or_else(|| no_error_message("duckdb_execute_prepared"));
        // SAFETY: destroyed exactly once, here, on the error path.
        unsafe { duckdb_destroy_result(&raw mut result) };
        Err(ExtensionError::new(message))
    }

    /// Returns the raw `duckdb_prepared_statement`.
    ///
    /// Do not destroy it — this value still owns it.
    #[must_use]
    pub const fn as_raw(&self) -> duckdb_prepared_statement {
        self.statement
    }

    /// Gives up ownership and returns the raw statement, which the caller
    /// must destroy (`duckdb_destroy_prepare`) or hand back to
    /// [`from_raw`][PreparedStatement::from_raw].
    #[must_use]
    pub const fn into_raw(self) -> duckdb_prepared_statement {
        let raw = self.statement;
        std::mem::forget(self);
        raw
    }
}

impl PreparedStatement<'static> {
    /// Takes ownership of a raw `duckdb_prepared_statement`, which is then
    /// destroyed (`duckdb_destroy_prepare`) on drop: the way back into this
    /// crate's RAII for a statement a raw call created —
    /// `duckdb_prepare_extracted_statement`, or `duckdb_prepare` itself.
    ///
    /// A statement whose prepare failed is accepted: every method then
    /// reports failure (`execute` returns its error, `statement_type` is
    /// [`Invalid`][super::StatementType::Invalid], the counts are 0).
    ///
    /// # Safety
    ///
    /// `statement` must be a live statement from a `duckdb_prepare*` call
    /// that nothing else destroys, and its connection must stay open for as
    /// long as the returned value is used.
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use quack_rs::query::PreparedStatement;
    ///
    /// # unsafe fn demo(con: libduckdb_sys::duckdb_connection) {
    /// let mut raw: libduckdb_sys::duckdb_prepared_statement = std::ptr::null_mut();
    /// // SAFETY: `con` is open.
    /// unsafe { libduckdb_sys::duckdb_prepare(con, c"SELECT 1".as_ptr(), &raw mut raw) };
    /// // SAFETY: `raw` came from `duckdb_prepare` and is owned by nothing else.
    /// let stmt = unsafe { PreparedStatement::from_raw(raw) };
    /// let _ = stmt.execute();
    /// # }
    /// ```
    #[must_use]
    pub const unsafe fn from_raw(statement: duckdb_prepared_statement) -> Self {
        Self {
            statement,
            param_count: core::cell::Cell::new(usize::MAX),
            _con: core::marker::PhantomData,
        }
    }
}

impl std::fmt::Debug for PreparedStatement<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedStatement")
            .field("statement", &self.statement)
            .finish()
    }
}

impl Drop for PreparedStatement<'_> {
    fn drop(&mut self) {
        // SAFETY: `self.statement` was owned by this value and is destroyed once.
        unsafe { duckdb_destroy_prepare(&raw mut self.statement) };
    }
}
