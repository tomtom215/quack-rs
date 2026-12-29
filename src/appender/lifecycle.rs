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
    /// `clear`. Query appenders created by `for_query` discard a failed
    /// batch at a row boundary to avoid replay on drop. From 2.0.0 `DuckDB`
    /// discards it itself. Also an error when
    /// the appender is closed or poisoned, or a row is in progress. On 2.0.0
    /// the flush also fails, losing the buffered rows, while a streaming
    /// result is open on the appender's connection (see the
    /// [module docs][crate::appender]).
    pub fn flush(&self) -> Result<(), AppendError> {
        self.usable()?;
        self.not_in_row("flush")?;
        // SAFETY: self.handle is valid.
        let state = unsafe { duckdb_appender_flush(self.handle) };
        let result = self.flushed(state);
        #[cfg(feature = "duckdb-1-5")]
        if result.is_err() && self.query_batch && self.column.get() == 0 {
            self.discard_failed_batch();
        }
        result
    }

    // Native destroy calls Close again. On 1.5.x a failed flush leaves the
    // batch queued. Only clear after copying the original error, and leave
    // the wrapper's error tracking intact. Clear itself is best effort.
    #[cfg(feature = "duckdb-1-5")]
    pub(super) fn discard_failed_batch(&self) {
        // SAFETY: the handle is live until destroy.
        if unsafe { duckdb_appender_clear(self.handle) } == libduckdb_sys::DuckDBSuccess {
            self.buffered.set(0);
        }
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
    /// returning so `Drop` is a no-op. With `duckdb-1-5`, a failed native
    /// close clears the batch before destruction to prevent an implicit
    /// second flush. This cannot undo earlier flushes. If clearing fails or
    /// is unavailable, check the destination before retrying.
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
        #[cfg(feature = "duckdb-1-5")]
        if outcome.is_err() && !self.handle.is_null() {
            self.discard_failed_batch();
        }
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
    /// usable again. Returns an error if the appender is already closed or
    /// called from inside an [`Appender::row`] closure.
    ///
    /// # Errors
    ///
    /// Returns an [`AppendError`] if the appender is closed, called inside
    /// [`Appender::row`], or its state is invalid.
    #[cfg(feature = "duckdb-1-5")]
    pub fn clear(&self) -> Result<(), AppendError> {
        if self.lifecycle.get() == Lifecycle::Closed {
            return Err(super::append_error(
                "clear: the appender is closed; create a new one to append more rows",
            ));
        }
        self.not_in_row("clear")?;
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
