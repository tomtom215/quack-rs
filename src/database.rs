// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! RAII wrapper for a `DuckDB` database handle (`duckdb_database`).
//!
//! [`OwnedDatabase`] manages the lifetime of a `duckdb_database` opened via
//! [`OwnedDatabase::open`], [`OwnedDatabase::open_with_config`],
//! [`OwnedDatabase::open_in_memory`], or `InstanceCache::get_or_create`
//! (with the `duckdb-1-5` feature). Dropping the handle closes it via
//! `duckdb_close`.
//!
//! # Example
//!
//! ```rust,no_run
//! use quack_rs::config::DbConfig;
//! use quack_rs::database::OwnedDatabase;
//!
//! # fn demo() -> Result<(), quack_rs::error::ExtensionError> {
//! let mut cfg = DbConfig::new()?.set("threads", "2")?;
//! let db = OwnedDatabase::open_with_config(None, Some(&mut cfg))?;
//! let con = db.connect()?;
//! con.execute_one("CREATE TABLE t(x INT)")?;
//! # Ok(())
//! # }
//! ```

use std::ffi::CStr;
use std::os::raw::c_char;

use libduckdb_sys::{
    duckdb_close, duckdb_config, duckdb_database, duckdb_free, duckdb_open, duckdb_open_ext,
    DuckDBSuccess,
};

use crate::config::DbConfig;
use crate::error::ExtensionError;
use crate::query::OwnedConnection;

/// RAII wrapper for a `duckdb_database` handle.
///
/// Calls `duckdb_close` automatically when dropped.
#[must_use]
pub struct OwnedDatabase {
    db: duckdb_database,
}

// SAFETY: `duckdb_database` owns a heap `DatabaseWrapper { shared_ptr<DuckDB> }`
// with no thread affinity (`duckdb-c.cpp`). Moving the handle to another thread
// and closing it there is sound. `Sync` is intentionally not implemented so
// callers do not share one handle without explicit synchronization.
unsafe impl Send for OwnedDatabase {}

impl OwnedDatabase {
    /// Opens a fresh in-memory `DuckDB` database with default configuration.
    ///
    /// # Errors
    ///
    /// Returns [`ExtensionError`] if `duckdb_open` fails.
    pub fn open_in_memory() -> Result<Self, ExtensionError> {
        let mut db: duckdb_database = std::ptr::null_mut();
        // SAFETY: passing null path opens an in-memory database; out-pointer is valid.
        let state = unsafe { duckdb_open(std::ptr::null(), &raw mut db) };
        if state == DuckDBSuccess && !db.is_null() {
            Ok(Self { db })
        } else {
            if !db.is_null() {
                // SAFETY: `db` was initialized by DuckDB even though open failed.
                unsafe { duckdb_close(&raw mut db) };
            }
            Err(ExtensionError::new("duckdb_open failed"))
        }
    }

    /// Opens a `DuckDB` database at `path` (or an in-memory database when
    /// `path` is `None`) with default configuration.
    ///
    /// # Errors
    ///
    /// Returns [`ExtensionError`] carrying `DuckDB`'s diagnostic message if
    /// the database cannot be opened.
    pub fn open(path: Option<&CStr>) -> Result<Self, ExtensionError> {
        Self::open_with_config(path, None)
    }

    /// Opens a `DuckDB` database at `path` (or in-memory when `path` is `None`)
    /// with an optional [`DbConfig`].
    ///
    /// Takes `Option<&mut DbConfig>` because `DuckDB`'s `duckdb_open_ext`
    /// mutates the `DBConfig` while initialising the database (`ACID-I5`).
    ///
    /// # Errors
    ///
    /// Returns [`ExtensionError`] carrying `DuckDB`'s diagnostic message if
    /// the database cannot be opened or the configuration is rejected.
    pub fn open_with_config(
        path: Option<&CStr>,
        config: Option<&mut DbConfig>,
    ) -> Result<Self, ExtensionError> {
        let mut db: duckdb_database = std::ptr::null_mut();
        let mut out_err: *mut c_char = std::ptr::null_mut();
        let path_ptr = path.map_or(std::ptr::null(), CStr::as_ptr);
        let cfg_ptr: duckdb_config = config.map_or(std::ptr::null_mut(), |c| c.as_raw());
        // SAFETY: path_ptr is null or a valid C string; db and out_err are valid
        // out-pointers; cfg_ptr is null or a uniquely borrowed duckdb_config.
        let state = unsafe { duckdb_open_ext(path_ptr, &raw mut db, cfg_ptr, &raw mut out_err) };
        if state == DuckDBSuccess && !db.is_null() {
            if !out_err.is_null() {
                // SAFETY: out_err was allocated by DuckDB.
                unsafe { duckdb_free(out_err.cast()) };
            }
            return Ok(Self { db });
        }
        if !db.is_null() {
            // SAFETY: clean up any partially initialized handle.
            unsafe { duckdb_close(&raw mut db) };
        }
        let message = if out_err.is_null() {
            "duckdb_open_ext failed".to_owned()
        } else {
            // SAFETY: out_err is a valid NUL-terminated string allocated by DuckDB.
            let msg = unsafe { CStr::from_ptr(out_err) }
                .to_string_lossy()
                .into_owned();
            // SAFETY: out_err was allocated by DuckDB and must be freed.
            unsafe { duckdb_free(out_err.cast()) };
            msg
        };
        Err(ExtensionError::new(message))
    }

    /// Opens a new [`OwnedConnection`] against this database.
    ///
    /// # Errors
    ///
    /// Returns [`ExtensionError`] if `duckdb_connect` fails.
    pub fn connect(&self) -> Result<OwnedConnection, ExtensionError> {
        // SAFETY: `self.db` is a valid, open `duckdb_database`.
        unsafe { OwnedConnection::open(self.db) }
    }

    /// Wraps a raw `duckdb_database` handle, taking ownership of closing it on
    /// drop.
    ///
    /// # Safety
    ///
    /// `db` must be a valid, non-null `duckdb_database` handle that nothing
    /// else will close.
    #[inline]
    pub const unsafe fn from_raw(db: duckdb_database) -> Self {
        Self { db }
    }

    /// Returns the raw `duckdb_database` handle without transferring ownership.
    #[inline]
    #[must_use]
    pub const fn as_raw(&self) -> duckdb_database {
        self.db
    }

    /// Consumes the wrapper and returns the raw `duckdb_database` without
    /// calling `duckdb_close`. The caller becomes responsible for closing it.
    #[inline]
    #[must_use]
    pub const fn into_raw(self) -> duckdb_database {
        let raw = self.db;
        std::mem::forget(self);
        raw
    }
}

impl Drop for OwnedDatabase {
    fn drop(&mut self) {
        if !self.db.is_null() {
            // SAFETY: `self.db` is an owned `duckdb_database` handle.
            unsafe { duckdb_close(&raw mut self.db) };
        }
    }
}

crate::debug_repr::impl_handle_debug!(OwnedDatabase.db);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owned_database_is_send() {
        const fn assert_send<T: Send>() {}
        assert_send::<OwnedDatabase>();
    }

    #[test]
    fn from_raw_into_raw_roundtrip_null() {
        // SAFETY: immediately converted back via `into_raw` without dropping or calling FFI.
        let db = unsafe { OwnedDatabase::from_raw(std::ptr::null_mut()) };
        assert!(db.as_raw().is_null());
        let raw = db.into_raw();
        assert!(raw.is_null());
    }
}
