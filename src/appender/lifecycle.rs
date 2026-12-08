// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Flushing, closing and (with `duckdb-1-5`) clearing an [`Appender`].

#[cfg(feature = "duckdb-1-5")]
use libduckdb_sys::duckdb_appender_clear;
use libduckdb_sys::{duckdb_appender_close, duckdb_appender_destroy, duckdb_appender_flush};

use super::{AppendError, Appender, Lifecycle};

impl Appender {
    // ── Lifecycle ───────────────────────────────────────────────────────

    /// Flushes buffered rows to the table without closing the appender.
    ///
    /// # Errors
    ///
    /// Returns an [`AppendError`] if the flush fails — a constraint violation,
    /// typically. On failure every buffered row is invalidated: up to `DuckDB`
    /// 1.5.x they stay buffered and, with `duckdb-1-5`, can be discarded with
    /// `clear`; from 2.0.0 `DuckDB` discards them itself. Also an error when
    /// the appender is closed or poisoned, or a row is in progress. On 2.0.0
    /// the flush also fails, losing the buffered rows, while a streaming
    /// result is open on the appender's connection (see the
    /// [module docs][crate::appender]).
    pub fn flush(&self) -> Result<(), AppendError> {
        self.usable()?;
        // SAFETY: self.handle is valid.
        let state = unsafe { duckdb_appender_flush(self.handle) };
        self.flushed(state)
    }

    /// Flushes, closes, and destroys the appender, consuming `self` (`ACID-D1`).
    ///
    /// Because `close` takes `self` by value, using an appender after closing
    /// it is a compile-time error and `Drop` never retries a failed close:
    ///
    /// ```rust,compile_fail,E0382
    /// use quack_rs::appender::Appender;
    ///
    /// # fn demo(appender: Appender) -> Result<(), quack_rs::appender::AppendError> {
    /// appender.close()?;
    /// appender.append_i32(1)?; // error[E0382]: use of moved value: `appender`
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// If you want to recover from a flush error without destroying the
    /// appender (for example, by calling `clear` under `duckdb-1-5`), call
    /// [`flush`][Self::flush] before `close`.
    ///
    /// # Errors
    ///
    /// Returns an [`AppendError`] if the final flush fails, or — instead of
    /// `DuckDB`'s silent success — when a row is unfinished or the appender is
    /// poisoned. In all cases the underlying C handle is destroyed once before
    /// returning so `Drop` is a no-op.
    pub fn close(mut self) -> Result<(), AppendError> {
        let outcome = match self.lifecycle.get() {
            Lifecycle::Closed => Ok(()),
            Lifecycle::Poisoned => Err(self.lost_rows_error("close")),
            Lifecycle::Open if self.column.get() != 0 => Err(self.lost_rows_error("close")),
            Lifecycle::Open => {
                // SAFETY: self.handle is valid and non-null.
                let state = unsafe { duckdb_appender_close(self.handle) };
                self.flushed(state)
            }
        };
        self.lifecycle.set(Lifecycle::Closed);
        if !self.handle.is_null() {
            // Destroy the handle once here and null it out so `Drop` will never
            // retry a failed close (`ACID-D1`).
            // SAFETY: self.handle is a live handle owned by `self`.
            unsafe { duckdb_appender_destroy(&raw mut self.handle) };
            self.handle = std::ptr::null_mut();
        }
        outcome
    }

    /// Discards all buffered, unflushed rows, and any half-written row.
    ///
    /// Useful for recovering after a [`flush`][Self::flush] error without
    /// re-appending the rows that were already committed, and the only way
    /// to make a poisoned appender (see the [module docs][crate::appender])
    /// usable again. Returns an error if the appender is already closed.
    ///
    /// # Errors
    ///
    /// Returns an [`AppendError`] if the appender is closed or its state is
    /// invalid.
    #[cfg(feature = "duckdb-1-5")]
    pub fn clear(&self) -> Result<(), AppendError> {
        if self.lifecycle.get() == Lifecycle::Closed {
            return Err(super::append_error(
                "clear: the appender is closed; create a new one to append more rows",
            ));
        }
        // SAFETY: self.handle is valid.
        let state = unsafe { duckdb_appender_clear(self.handle) };
        self.check(state)?;
        // `BaseAppender::Clear` resets the chunk, the buffered collection and
        // the column counter.
        self.column.set(0);
        self.buffered.set(0);
        if self.lifecycle.get() == Lifecycle::Poisoned {
            self.lifecycle.set(Lifecycle::Open);
        }
        Ok(())
    }
}
