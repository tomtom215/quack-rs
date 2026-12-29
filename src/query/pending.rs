// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Incremental / cooperative execution of a [`PreparedStatement`] via
//! `duckdb_pending_result`.
//!
//! Wraps all 7 stable pending-result C API functions:
//! `duckdb_pending_prepared`, `duckdb_destroy_pending`, `duckdb_pending_error`,
//! `duckdb_pending_execute_task`, `duckdb_pending_execute_check_state`,
//! `duckdb_execute_pending`, and `duckdb_pending_execution_is_finished`.

use std::marker::PhantomData;

use libduckdb_sys::{
    duckdb_destroy_pending, duckdb_destroy_result, duckdb_execute_pending, duckdb_pending_error,
    duckdb_pending_execute_check_state, duckdb_pending_execute_task,
    duckdb_pending_execution_is_finished, duckdb_pending_prepared, duckdb_pending_result,
    duckdb_pending_state, duckdb_pending_state_DUCKDB_PENDING_ERROR,
    duckdb_pending_state_DUCKDB_PENDING_NO_TASKS_AVAILABLE,
    duckdb_pending_state_DUCKDB_PENDING_RESULT_NOT_READY,
    duckdb_pending_state_DUCKDB_PENDING_RESULT_READY, duckdb_result, duckdb_result_error,
    DuckDBSuccess,
};

use super::cstr::c_str_error_to_owned;
use super::{no_error_message, PreparedStatement, QueryResult};
use crate::error::ExtensionError;

/// Execution status of a [`PendingResult`], mirroring `duckdb_pending_state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PendingState {
    /// The query has finished computing and [`PendingResult::execute`] will
    /// return the result immediately.
    Ready,
    /// More tasks remain; call [`PendingResult::execute_task`] again.
    NotReady,
    /// Execution failed; inspect [`PendingResult::error`].
    Error,
    /// No tasks are currently available to run on this thread (for example,
    /// while waiting on I/O or another worker); poll again or check state.
    NoTasksAvailable,
}

impl PendingState {
    /// Converts from a raw `duckdb_pending_state`.
    #[must_use]
    pub const fn from_raw(raw: duckdb_pending_state) -> Option<Self> {
        match raw {
            x if x == duckdb_pending_state_DUCKDB_PENDING_RESULT_READY => Some(Self::Ready),
            x if x == duckdb_pending_state_DUCKDB_PENDING_RESULT_NOT_READY => Some(Self::NotReady),
            x if x == duckdb_pending_state_DUCKDB_PENDING_ERROR => Some(Self::Error),
            x if x == duckdb_pending_state_DUCKDB_PENDING_NO_TASKS_AVAILABLE => {
                Some(Self::NoTasksAvailable)
            }
            _ => None,
        }
    }

    /// Converts to the raw `DuckDB` C API constant.
    #[must_use]
    pub const fn to_raw(self) -> duckdb_pending_state {
        match self {
            Self::Ready => duckdb_pending_state_DUCKDB_PENDING_RESULT_READY,
            Self::NotReady => duckdb_pending_state_DUCKDB_PENDING_RESULT_NOT_READY,
            Self::Error => duckdb_pending_state_DUCKDB_PENDING_ERROR,
            Self::NoTasksAvailable => duckdb_pending_state_DUCKDB_PENDING_NO_TASKS_AVAILABLE,
        }
    }

    /// Pure-Rust check for whether this state is terminal ([`Ready`][Self::Ready]
    /// or [`Error`][Self::Error]).
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Ready | Self::Error)
    }

    /// Asks `DuckDB` (`duckdb_pending_execution_is_finished`) whether this
    /// pending state indicates execution has finished (either ready or errored).
    ///
    /// Note (`duckdb.h`): returning `true` does not mean the statement's writes
    /// are committed yet — call [`PendingResult::execute`] to obtain and finish
    /// the [`QueryResult`].
    #[must_use]
    pub fn is_finished(self) -> bool {
        // SAFETY: pure enum inspection in DuckDB's C API.
        unsafe { duckdb_pending_execution_is_finished(self.to_raw()) }
    }
}

/// RAII wrapper for a `duckdb_pending_result`, enabling incremental execution
/// of a [`PreparedStatement`].
///
/// Borrows the [`PreparedStatement`] (and transitively its
/// [`OwnedConnection`][super::OwnedConnection]) for `'stmt`, so the connection
/// cannot be moved to another thread while incremental execution is in flight.
///
/// Dropping an unfinished `PendingResult` destroys it via
/// `duckdb_destroy_pending`, aborting the in-flight statement (and, on `DuckDB`
/// 2.0+, invalidating an active explicit transaction if the statement may
/// write; see `duckdb.h`). Call [`execute`][Self::execute] to complete the
/// statement and collect its [`QueryResult`].
#[must_use]
pub struct PendingResult<'con> {
    pending: duckdb_pending_result,
    _con: PhantomData<&'con ()>,
}

impl<'con> PendingResult<'con> {
    /// Executes one unit of work on the pending query and returns the updated
    /// [`PendingState`].
    #[must_use]
    pub fn execute_task(&mut self) -> PendingState {
        // SAFETY: `self.pending` is valid for the lifetime of `self`.
        let raw = unsafe { duckdb_pending_execute_task(self.pending) };
        PendingState::from_raw(raw).unwrap_or(PendingState::Error)
    }

    /// Checks the current [`PendingState`] without executing any additional
    /// task work.
    ///
    /// On `DuckDB` 1.x (`pending-c.cpp`), `duckdb_pending_execute_check_state`
    /// omitted `PendingExecutionResult::EXECUTION_FINISHED` from its `switch`,
    /// returning `DUCKDB_PENDING_ERROR` if background workers finished the
    /// query before `check_state()` ran (fixed in `DuckDB` 2.0). When
    /// `check_state()` reports `DUCKDB_PENDING_ERROR` on `DuckDB` `< 2.0`, we
    /// confirm via `duckdb_pending_execute_task` — which short-circuits with
    /// zero work on `HasError()` and maps `EXECUTION_FINISHED` accurately to
    /// [`PendingState::Ready`].
    #[must_use]
    pub fn check_state(&self) -> PendingState {
        // SAFETY: `self.pending` is valid for the lifetime of `self`.
        let raw = unsafe { duckdb_pending_execute_check_state(self.pending) };
        let state = PendingState::from_raw(raw).unwrap_or(PendingState::Error);
        if state == PendingState::Error
            && !self.pending.is_null()
            && !crate::value::temporal_checks::engine_is_2_0_or_later()
        {
            // SAFETY: `self.pending` is valid and either already errored
            // (`HasError()` short-circuits immediately) or already finished
            // (`EXECUTION_FINISHED`, zero remaining tasks to run).
            let confirmed = unsafe { duckdb_pending_execute_task(self.pending) };
            return PendingState::from_raw(confirmed).unwrap_or(PendingState::Error);
        }
        state
    }

    /// Returns the error message attached to this pending result, if any.
    ///
    /// Checks [`check_state`][Self::check_state] before calling
    /// `duckdb_pending_error`: `DuckDB`'s C wrapper calls
    /// `statement->GetError()` without checking `HasError()`, which triggers
    /// `D_ASSERT(HasError())` in debug builds and returns an empty string in
    /// release builds when no error has occurred.
    #[must_use]
    pub fn error(&self) -> Option<String> {
        if self.pending.is_null() || self.check_state() != PendingState::Error {
            return None;
        }
        // SAFETY: `self.pending` is valid, non-null, and in `PendingState::Error`
        // (`statement->HasError()` is true, or `statement` is null in which case
        // `duckdb_pending_error` returns null); DuckDB returns null or a borrowed C string.
        unsafe { c_str_error_to_owned(duckdb_pending_error(self.pending)) }
            .filter(|msg| !msg.is_empty())
    }

    /// Drives the pending result to completion (executing tasks until
    /// [`PendingState::is_finished`] returns `true`) and materialises the
    /// resulting [`QueryResult`].
    ///
    /// Consumes `self` and destroys the underlying `duckdb_pending_result`.
    ///
    /// # Errors
    ///
    /// Returns [`ExtensionError`] if execution fails.
    pub fn execute(mut self) -> Result<QueryResult<'con>, ExtensionError> {
        // SAFETY: `duckdb_result` is a `#[repr(C)]` struct of integers and pointers;
        // zeroed memory is valid and DuckDB overwrites it as an out-parameter.
        let mut result: duckdb_result = unsafe { std::mem::zeroed() };
        // SAFETY: `self.pending` is valid; `result` is a fresh out-parameter.
        let state = unsafe { duckdb_execute_pending(self.pending, &raw mut result) };
        // Destroy the pending handle immediately so Drop does not touch it again.
        // `duckdb_execute_pending` transfers any pending error into `result`
        // before returning `DuckDBError`, so we read `duckdb_result_error`
        // directly instead of touching the moved-from pending handle.
        // SAFETY: `self.pending` is owned by `self` and destroyed once here.
        unsafe { duckdb_destroy_pending(&raw mut self.pending) };
        self.pending = std::ptr::null_mut();

        if state == DuckDBSuccess {
            return Ok(QueryResult::new(result));
        }
        // SAFETY: read any result error message before destroying the failed result.
        let message = unsafe { c_str_error_to_owned(duckdb_result_error(&raw mut result)) }
            .unwrap_or_else(|| no_error_message("duckdb_execute_pending"));
        // SAFETY: `result` must be destroyed even on failure.
        unsafe { duckdb_destroy_result(&raw mut result) };
        Err(ExtensionError::new(message))
    }

    /// Returns the raw `duckdb_pending_result` handle.
    #[inline]
    #[must_use]
    pub const fn as_raw(&self) -> duckdb_pending_result {
        self.pending
    }
}

impl Drop for PendingResult<'_> {
    fn drop(&mut self) {
        if !self.pending.is_null() {
            // SAFETY: `self.pending` is an owned handle from `duckdb_pending_prepared`.
            unsafe { duckdb_destroy_pending(&raw mut self.pending) };
        }
    }
}

impl core::fmt::Debug for PendingResult<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("PendingResult")
            .field("pending", &self.pending)
            .finish()
    }
}

impl<'con> PreparedStatement<'con> {
    /// Starts incremental execution of this prepared statement, returning a
    /// [`PendingResult`] that can be stepped via
    /// [`PendingResult::execute_task`].
    ///
    /// Like [`execute`][Self::execute] and `execute_streaming` (when the
    /// `duckdb-1-5` feature is enabled), the returned
    /// `PendingResult` borrows the underlying connection (`'con`) rather than
    /// `&self`, so this `PreparedStatement` may be dropped while the pending
    /// query or its final [`QueryResult`] is still in flight.
    ///
    /// # Errors
    ///
    /// Returns [`ExtensionError`] if `DuckDB` refuses to start pending
    /// execution.
    pub fn pending(&self) -> Result<PendingResult<'con>, ExtensionError> {
        let mut raw: duckdb_pending_result = std::ptr::null_mut();
        // SAFETY: `self.statement` is valid for this value's lifetime; `raw` is
        // a valid out-pointer.
        let state = unsafe { duckdb_pending_prepared(self.statement, &raw mut raw) };
        // `duckdb.h`: the pending result must always be destroyed via
        // `duckdb_destroy_pending`, even when `duckdb_pending_prepared` returns
        // `DuckDBError`. Wrapping immediately ensures Drop always runs.
        let pending = PendingResult {
            pending: raw,
            _con: PhantomData,
        };
        if state == DuckDBSuccess && !pending.pending.is_null() {
            Ok(pending)
        } else {
            let message = pending
                .error()
                .unwrap_or_else(|| no_error_message("duckdb_pending_prepared"));
            Err(ExtensionError::new(message))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pending_state_roundtrips_and_terminal_classification() {
        for (state, terminal) in [
            (PendingState::Ready, true),
            (PendingState::NotReady, false),
            (PendingState::Error, true),
            (PendingState::NoTasksAvailable, false),
        ] {
            assert_eq!(PendingState::from_raw(state.to_raw()), Some(state));
            assert_eq!(state.is_terminal(), terminal);
        }
        assert_eq!(PendingState::from_raw(99), None);
    }
}
