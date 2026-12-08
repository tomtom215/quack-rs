// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Cooperative `DuckDB` task scheduler execution (`duckdb_task_state`).
//!
//! Wraps the 8 stable task-execution C API functions: `duckdb_execute_tasks`,
//! `duckdb_create_task_state`, `duckdb_execute_tasks_state`,
//! `duckdb_execute_n_tasks_state`, `duckdb_finish_execution`,
//! `duckdb_task_state_is_finished`, `duckdb_destroy_task_state`, and
//! `duckdb_execution_is_finished`.
//!
//! This lets an embedding host drive `DuckDB` worker tasks on its own threads
//! (for example, inside an async runtime or custom thread pool) while bounding
//! task-state lifetime safely via Rust's borrow checker.

use std::marker::PhantomData;

use libduckdb_sys::{
    duckdb_connection, duckdb_create_task_state, duckdb_database, duckdb_destroy_task_state,
    duckdb_execute_n_tasks_state, duckdb_execute_tasks, duckdb_execute_tasks_state,
    duckdb_execution_is_finished, duckdb_finish_execution, duckdb_task_state,
    duckdb_task_state_is_finished, idx_t,
};

use crate::database::OwnedDatabase;
use crate::query::OwnedConnection;

/// RAII wrapper for a `duckdb_task_state` handle.
///
/// Multiple threads may share a `&TaskState` (`Send + Sync`) to drive
/// [`execute_tasks`][Self::execute_tasks] or
/// [`execute_n_tasks`][Self::execute_n_tasks] concurrently while another thread
/// signals [`finish`][Self::finish]. Because `Drop` requires exclusive
/// ownership, no worker thread borrowing `&TaskState` (e.g., via
/// [`std::thread::scope`]) can still be inside `duckdb_execute_tasks_state`
/// when `duckdb_destroy_task_state` runs — enforcing `duckdb.h`'s destruction
/// rule at compile time.
#[must_use]
pub struct TaskState<'db> {
    state: duckdb_task_state,
    _db: PhantomData<&'db OwnedDatabase>,
}

// SAFETY: `duckdb.h` explicitly documents that multiple threads may share the
// same `duckdb_task_state` concurrently across `duckdb_execute_tasks_state`,
// `duckdb_execute_n_tasks_state`, `duckdb_finish_execution`, and
// `duckdb_task_state_is_finished`; destruction happens only in `Drop` once all
// shared borrows have ended.
unsafe impl Send for TaskState<'_> {}
// SAFETY: see `Send` impl above.
unsafe impl Sync for TaskState<'_> {}

impl<'db> TaskState<'db> {
    /// Creates a new task state bound to `db`, or `None` if `DuckDB` returns a
    /// null handle.
    #[must_use]
    pub fn new(db: &'db OwnedDatabase) -> Option<Self> {
        // SAFETY: `db.as_raw()` is a live open `duckdb_database` borrowed for `'db`.
        let state = unsafe { duckdb_create_task_state(db.as_raw()) };
        if state.is_null() {
            None
        } else {
            Some(Self {
                state,
                _db: PhantomData,
            })
        }
    }

    /// Creates a new task state from a raw `duckdb_database` handle.
    ///
    /// # Safety
    ///
    /// `db` must be a valid, open `duckdb_database` that outlives the returned
    /// `TaskState`.
    #[must_use]
    pub unsafe fn from_raw_database(db: duckdb_database) -> Option<Self> {
        if db.is_null() {
            return None;
        }
        // SAFETY: `db` is valid and non-null per caller's contract.
        let state = unsafe { duckdb_create_task_state(db) };
        if state.is_null() {
            None
        } else {
            Some(Self {
                state,
                _db: PhantomData,
            })
        }
    }

    /// Executes `DuckDB` scheduler tasks on the current thread until
    /// [`finish`][Self::finish] is called on this state.
    pub fn execute_tasks(&self) {
        // SAFETY: `self.state` is a valid task state; safe to call concurrently.
        unsafe { duckdb_execute_tasks_state(self.state) };
    }

    /// Executes up to `max_tasks` `DuckDB` scheduler tasks on the current
    /// thread, returning the number of tasks actually executed.
    ///
    /// Stops early if [`finish`][Self::finish] is called or no more tasks are
    /// available.
    #[must_use]
    pub fn execute_n_tasks(&self, max_tasks: u64) -> u64 {
        // SAFETY: `self.state` is a valid task state; safe to call concurrently.
        unsafe { duckdb_execute_n_tasks_state(self.state, max_tasks as idx_t) as u64 }
    }

    /// Signals all threads running on this task state to stop executing tasks.
    pub fn finish(&self) {
        // SAFETY: `self.state` is a valid task state.
        unsafe { duckdb_finish_execution(self.state) };
    }

    /// Returns `true` if [`finish`][Self::finish] has been signalled on this
    /// task state.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        // SAFETY: `self.state` is a valid task state.
        unsafe { duckdb_task_state_is_finished(self.state) }
    }

    /// Returns the raw `duckdb_task_state` handle.
    #[inline]
    #[must_use]
    pub const fn as_raw(&self) -> duckdb_task_state {
        self.state
    }
}

impl Drop for TaskState<'_> {
    fn drop(&mut self) {
        if !self.state.is_null() {
            // SAFETY: exclusive `&mut self` guarantees no `&TaskState` worker is
            // still running `execute_tasks` on this state.
            unsafe { duckdb_destroy_task_state(self.state) };
            self.state = std::ptr::null_mut();
        }
    }
}

impl core::fmt::Debug for TaskState<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("TaskState")
            .field("state", &self.state)
            .finish()
    }
}

/// Executes up to `max_tasks` scheduled tasks for `db` on the current thread.
pub fn execute_tasks(db: &OwnedDatabase, max_tasks: u64) {
    // SAFETY: `db.as_raw()` is a valid open database.
    unsafe { execute_tasks_raw(db.as_raw(), max_tasks) };
}

/// Executes up to `max_tasks` scheduled tasks for a raw `duckdb_database` on
/// the current thread.
///
/// # Safety
///
/// `db` must be a valid, open `duckdb_database`.
pub unsafe fn execute_tasks_raw(db: duckdb_database, max_tasks: u64) {
    if !db.is_null() {
        // SAFETY: `db` is valid and non-null per caller's contract.
        unsafe { duckdb_execute_tasks(db, max_tasks as idx_t) };
    }
}

/// Returns `true` if the execution of the active query on `con` has finished.
///
/// Mirrors `DuckDB`'s `duckdb_execution_is_finished`: returns `false` when no
/// active query is attached to the connection (for example, once a prior
/// [`QueryResult`][crate::query::QueryResult] has been dropped).
#[must_use]
pub fn execution_is_finished(con: &OwnedConnection) -> bool {
    // SAFETY: `con.as_raw()` is an open connection.
    unsafe { execution_is_finished_raw(con.as_raw()) }
}

/// Returns `true` if the execution of the active query on a raw
/// `duckdb_connection` has finished.
///
/// Mirrors `DuckDB`'s `duckdb_execution_is_finished`; returns `false` on an
/// idle connection with no active query, and `true` if `con` is null.
///
/// # Safety
///
/// `con` must be a valid, open `duckdb_connection`.
#[must_use]
pub unsafe fn execution_is_finished_raw(con: duckdb_connection) -> bool {
    if con.is_null() {
        return true;
    }
    // SAFETY: `con` is valid and non-null per caller's contract.
    unsafe { duckdb_execution_is_finished(con) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_state_is_send_and_sync() {
        const fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<TaskState<'_>>();
    }

    #[test]
    fn null_handles_are_safe() {
        // SAFETY: null returns None/true/no-op before calling FFI.
        assert!(unsafe { TaskState::from_raw_database(std::ptr::null_mut()) }.is_none());
        // SAFETY: null connection returns true without calling FFI.
        assert!(unsafe { execution_is_finished_raw(std::ptr::null_mut()) });
        // SAFETY: null database is a no-op.
        unsafe { execute_tasks_raw(std::ptr::null_mut(), 10) };
    }
}
