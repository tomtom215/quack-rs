// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Query profiling tree inspection (`duckdb_profiling_info`).
//!
//! Wraps the 5 stable profiling C API functions: `duckdb_get_profiling_info`,
//! `duckdb_profiling_info_get_value`, `duckdb_profiling_info_get_metrics`,
//! `duckdb_profiling_info_get_child_count`, and
//! `duckdb_profiling_info_get_child`.
//!
//! Enable profiling on a connection (for example via
//! `PRAGMA enable_profiling = 'no_output'` or `SET enable_profiling = 'query_tree'`)
//! before executing a query, then inspect the root [`ProfilingInfo`] node from
//! that connection.

use std::ffi::CStr;
use std::marker::PhantomData;

use libduckdb_sys::{
    duckdb_connection, duckdb_get_profiling_info, duckdb_profiling_info,
    duckdb_profiling_info_get_child, duckdb_profiling_info_get_child_count,
    duckdb_profiling_info_get_metrics, duckdb_profiling_info_get_value, idx_t,
};

use crate::query::OwnedConnection;
use crate::value::Value;

/// Borrowed view of a `duckdb_profiling_info` node in a query's profiling tree.
///
/// The underlying tree is owned by the connection's `ClientContext` and is
/// **destroyed and replaced** as soon as the connection runs another query or
/// closes. `ProfilingInfo` therefore exclusively borrows
/// `&'con mut OwnedConnection` (preventing any query execution on that
/// connection while the profiling tree or any child node derived from it is
/// alive) and has no destructor of its own:
///
/// ```rust,compile_fail,E0502
/// use quack_rs::profiling::ProfilingInfo;
/// use quack_rs::query::OwnedConnection;
///
/// fn cannot_invalidate_tree_while_reading(con: &mut OwnedConnection) {
///     if let Some(root) = ProfilingInfo::from_connection(con) {
///         // Running another query would free the profiling tree root:
///         let _ = con.execute("SELECT 2");
///         let _ = root.metrics();
///     }
/// }
/// ```
pub struct ProfilingInfo<'con> {
    info: duckdb_profiling_info,
    /// Cached metric key list for the `DuckDB` 1.x presence guard (`PERF-08`),
    /// populated at most once per `ProfilingInfo` node when `value()` runs on
    /// `DuckDB` 1.x (untouched on `DuckDB` 2.0+).
    keys_v1: std::cell::OnceCell<Option<Box<[Box<str>]>>>,
    _con: PhantomData<&'con mut OwnedConnection>,
}

impl<'con> ProfilingInfo<'con> {
    /// Returns the root profiling node for `con`, or `None` if profiling is not
    /// enabled on the connection or no profiled query has run yet.
    ///
    /// Takes `&'con mut OwnedConnection` so no subsequent query on `con` can
    /// replace and free the underlying profiling tree while the returned
    /// `ProfilingInfo` (or any child node borrowed from it) is still live.
    #[must_use]
    pub fn from_connection(con: &'con mut OwnedConnection) -> Option<Self> {
        // SAFETY: `con.as_raw()` is an open connection exclusively borrowed for
        // `'con`, so its profiling tree cannot be replaced while `Self` lives.
        unsafe { Self::from_raw_connection(con.as_raw()) }
    }

    /// Returns the root profiling node for a raw `duckdb_connection`, or `None`
    /// if profiling is not enabled.
    ///
    /// # Safety
    ///
    /// `con` must be a valid, open `duckdb_connection` that stays open and does
    /// not run another query (overwriting its profiling tree) for the lifetime
    /// `'con`.
    #[must_use]
    pub unsafe fn from_raw_connection(con: duckdb_connection) -> Option<Self> {
        if con.is_null() {
            return None;
        }
        // SAFETY: `con` is a valid non-null connection per caller's contract.
        let info = unsafe { duckdb_get_profiling_info(con) };
        // SAFETY: `info` is borrowed from `con` for `'con`.
        unsafe { Self::from_raw(info) }
    }

    /// Wraps a raw `duckdb_profiling_info` handle, returning `None` if null.
    ///
    /// # Safety
    ///
    /// If non-null, `info` must remain valid for all of `'con`.
    #[inline]
    #[must_use]
    pub const unsafe fn from_raw(info: duckdb_profiling_info) -> Option<Self> {
        if info.is_null() {
            None
        } else {
            Some(Self {
                info,
                keys_v1: std::cell::OnceCell::new(),
                _con: PhantomData,
            })
        }
    }

    /// Returns the raw `duckdb_profiling_info` handle.
    #[inline]
    #[must_use]
    pub const fn as_raw(&self) -> duckdb_profiling_info {
        self.info
    }

    /// Retrieves a single profiling metric by `key` (e.g., `c"OPERATOR_TYPE"`
    /// on `DuckDB` 1.x or `c"type"` on `DuckDB` 2.0+, `c"OPERATOR_TIMING"`,
    /// `c"CPU_TIME"`), or `None` if the metric is not present on this node.
    ///
    /// # Safety against `DuckDB` 1.x C++ exception aborts
    ///
    /// On `DuckDB` 1.x (`profiling_info-c.cpp`), `duckdb_profiling_info_get_value`
    /// converts `key` via `EnumUtil::FromString<MetricType>` without a `try/catch`
    /// block and throws a C++ exception across `extern "C"` (aborting the process)
    /// for any unknown key. Before `DuckDB` 2.0, this wrapper caches the metric
    /// keys from [`Self::metrics`] once per node and returns `None` without
    /// invoking the throwing lookup if `key` is absent (`PERF-08`).
    #[must_use]
    pub fn value(&self, key: &CStr) -> Option<Value> {
        if !crate::value::temporal_checks::engine_is_2_0_or_later() {
            let keys = self
                .keys_v1
                .get_or_init(|| {
                    let metrics = self.metrics()?;
                    let len = metrics.map_len();
                    let mut list = Vec::with_capacity(len);
                    for i in 0..len {
                        if let Some(k) = metrics.map_key(i).and_then(|v| v.as_str().ok()) {
                            list.push(k.into_boxed_str());
                        }
                    }
                    Some(list.into_boxed_slice())
                })
                .as_deref()?;
            let present = keys.iter().any(|k| metric_key_matches(k, key));
            if !present {
                return None;
            }
        }
        // SAFETY: `self.info` is valid for `'con`; `key` is NUL-terminated and
        // (on DuckDB 1.x) verified present in `metrics`, so
        // `duckdb_profiling_info_get_value` cannot throw on an unknown enum name.
        // DuckDB returns null or an owned `duckdb_value`.
        let raw = unsafe { duckdb_profiling_info_get_value(self.info, key.as_ptr()) };
        if raw.is_null() {
            None
        } else {
            // SAFETY: `raw` is a non-null owned `duckdb_value`.
            Some(unsafe { Value::from_raw(raw) })
        }
    }

    /// Retrieves all metrics on this profiling node as a `MAP(VARCHAR, VARCHAR)`
    /// [`Value`], or `None` if unavailable.
    #[must_use]
    pub fn metrics(&self) -> Option<Value> {
        // SAFETY: `self.info` is valid for `'con`; DuckDB returns null or an
        // owned `duckdb_value`.
        let raw = unsafe { duckdb_profiling_info_get_metrics(self.info) };
        if raw.is_null() {
            None
        } else {
            // SAFETY: `raw` is a non-null owned `duckdb_value`.
            Some(unsafe { Value::from_raw(raw) })
        }
    }

    /// Returns the number of child operator nodes under this profiling node.
    #[must_use]
    pub fn child_count(&self) -> usize {
        // SAFETY: `self.info` is valid for `'con`.
        usize::try_from(unsafe { duckdb_profiling_info_get_child_count(self.info) }).unwrap_or(0)
    }

    /// Returns child node `index`, or `None` if `index >= self.child_count()`.
    #[must_use]
    pub fn child(&self, index: usize) -> Option<ProfilingInfo<'_>> {
        if index >= self.child_count() {
            return None;
        }
        // SAFETY: `index < self.child_count()`, so `duckdb_profiling_info_get_child`
        // returns a valid borrowed child handle (or null).
        let raw = unsafe { duckdb_profiling_info_get_child(self.info, index as idx_t) };
        // SAFETY: child lifetime is tied to `&self`, which holds the exclusive
        // borrow of the connection.
        unsafe { ProfilingInfo::from_raw(raw) }
    }

    /// Collects all direct child profiling nodes in order.
    #[must_use]
    pub fn children(&self) -> Vec<ProfilingInfo<'_>> {
        let count = self.child_count();
        let mut out = Vec::with_capacity(count);
        for i in 0..count {
            if let Some(child) = self.child(i) {
                out.push(child);
            }
        }
        out
    }
}

fn metric_key_matches(candidate: &str, wanted: &CStr) -> bool {
    wanted
        .to_str()
        .is_ok_and(|key| candidate.eq_ignore_ascii_case(key))
}

impl core::fmt::Debug for ProfilingInfo<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ProfilingInfo")
            .field("info", &self.info)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_raw_rejects_null() {
        // SAFETY: passing null is always safe and returns `None`.
        assert!(unsafe { ProfilingInfo::from_raw(std::ptr::null_mut()) }.is_none());
        // SAFETY: null connection returns `None` without calling FFI.
        assert!(unsafe { ProfilingInfo::from_raw_connection(std::ptr::null_mut()) }.is_none());
    }

    #[test]
    fn metric_key_matches_is_ascii_case_insensitive_and_rejects_invalid_utf8() {
        assert!(metric_key_matches("OPERATOR_TYPE", c"OPERATOR_TYPE"));
        assert!(metric_key_matches("OPERATOR_TYPE", c"operator_type"));
        assert!(!metric_key_matches("OPERATOR_TYPE", c"type"));
        assert!(!metric_key_matches("OPERATOR_TYPE", c""));
        let non_utf8 = CStr::from_bytes_with_nul(&[0xff, 0]).expect("valid CStr");
        assert!(!metric_key_matches("OPERATOR_TYPE", non_utf8));
    }
}
