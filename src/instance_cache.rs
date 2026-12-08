// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Database instance cache (`DuckDB` 1.5.0+).
//!
//! An [`InstanceCache`] lets multiple connections share a single underlying
//! `DuckDB` instance for a given database path. Opening the same path twice
//! through the cache returns handles backed by the *same* instance, which avoids
//! the "database is already open in another process/instance" conflict and saves
//! the cost of re-initialising the database.
//!
//! This is primarily useful for extensions or host integrations that open
//! secondary databases on behalf of a query.
//!
//! # Example
//!
//! ```rust,no_run
//! use quack_rs::instance_cache::InstanceCache;
//!
//! # fn demo() -> Result<(), quack_rs::error::ExtensionError> {
//! let cache = InstanceCache::new();
//! // Returns an RAII OwnedDatabase that closes itself on drop.
//! let db = cache.get_or_create(c"my.db", None)?;
//! let con = db.connect()?;
//! # let _ = con;
//! # Ok(())
//! # }
//! ```

use std::ffi::CStr;
use std::os::raw::c_char;

use libduckdb_sys::{
    duckdb_config, duckdb_create_instance_cache, duckdb_database, duckdb_destroy_instance_cache,
    duckdb_free, duckdb_get_or_create_from_cache, duckdb_instance_cache, DuckDBSuccess,
};

use crate::config::DbConfig;
use crate::database::OwnedDatabase;
use crate::error::ExtensionError;

/// RAII wrapper for a `duckdb_instance_cache`.
///
/// Automatically destroyed when dropped. A database obtained from the cache
/// holds its own reference to the instance, so it stays valid after the cache
/// is dropped, until it is closed.
///
/// # Threads
///
/// `InstanceCache` is `Send + Sync`: one cache can be shared by threads that
/// open databases through it concurrently, which is what it is for.
///
/// One ordering hazard is `DuckDB`'s, not a data race: while the **last**
/// handle to a cached file database is being closed, a concurrent
/// [`get_or_create`][Self::get_or_create] for the same path can fail with
/// "Unique file handle conflict ... is already attached" — the closing
/// instance still holds the file. Keep one handle open for as long as other
/// threads may open the path, or retry.
pub struct InstanceCache {
    cache: duckdb_instance_cache,
}

// SAFETY: the handle owns a heap-allocated `DBInstanceCacheWrapper` holding a
// `duckdb::DBInstanceCache` (src/main/capi/duckdb-c.cpp). That object has no
// thread affinity, so it may be dropped on any thread (`Send`). Its only
// shared-state operation reachable through `&self` is
// `duckdb_get_or_create_from_cache` → `DBInstanceCache::GetOrCreateInstance`,
// which takes the cache's `mutex cache_lock` before it reads or writes the
// `db_instances` map, and serialises creation of one database with that
// entry's `update_database_mutex` (src/main/db_instance_cache.cpp,
// src/include/duckdb/main/db_instance_cache.hpp). Concurrent calls through
// shared references are therefore data-race free (`Sync`). The one argument it
// mutates besides its own state is the `DBConfig` passed in; `DbConfig` is
// neither `Send` nor `Sync`, so two threads cannot pass the same one.
unsafe impl Send for InstanceCache {}
// SAFETY: see the `Send` impl above.
unsafe impl Sync for InstanceCache {}

impl InstanceCache {
    /// Creates a new, empty instance cache.
    #[must_use]
    pub fn new() -> Self {
        // SAFETY: duckdb_create_instance_cache allocates an owned handle.
        let cache = unsafe { duckdb_create_instance_cache() };
        Self { cache }
    }

    /// Opens `path` through the cache, creating the instance if it does not yet
    /// exist or returning a handle to the cached one if it does.
    ///
    /// Pass `config` to control how a freshly-created instance is configured.
    /// When an instance already exists for `path`, `config` must match the one
    /// it was created with: a different configuration is an error ("Can't open
    /// a connection to same database file with a different configuration than
    /// existing connections", `DBInstanceCache::GetInstanceInternal`), not
    /// silently ignored. `None` means `DuckDB`'s defaults, so it too conflicts
    /// with an instance created with a non-default `config`.
    ///
    /// An empty `path` (or `:memory:`) is never cached: each call creates a new,
    /// separate in-memory database.
    ///
    /// Returns an RAII [`OwnedDatabase`] handle that closes itself on drop.
    ///
    /// Takes `Option<&mut DbConfig>` because `DuckDB`'s
    /// `duckdb_get_or_create_from_cache` mutates the underlying `DBConfig`
    /// (`ACID-I5`).
    ///
    /// # Errors
    ///
    /// Returns an [`ExtensionError`] carrying `DuckDB`'s message if the instance
    /// cannot be opened or created, or if `config` conflicts with the cached
    /// instance's.
    pub fn get_or_create(
        &self,
        path: &CStr,
        config: Option<&mut DbConfig>,
    ) -> Result<OwnedDatabase, ExtensionError> {
        let mut out_db: duckdb_database = std::ptr::null_mut();
        let mut out_err: *mut c_char = std::ptr::null_mut();
        let cfg: duckdb_config = config.map_or(std::ptr::null_mut(), |c| c.as_raw());
        // SAFETY: self.cache and path are valid; out_db and out_err are valid
        // out-pointers; cfg is either null or a uniquely borrowed duckdb_config.
        let state = unsafe {
            duckdb_get_or_create_from_cache(
                self.cache,
                path.as_ptr(),
                &raw mut out_db,
                cfg,
                &raw mut out_err,
            )
        };
        if state == DuckDBSuccess && !out_db.is_null() {
            if !out_err.is_null() {
                // SAFETY: out_err was allocated by DuckDB.
                unsafe { duckdb_free(out_err.cast()) };
            }
            // SAFETY: out_db is a newly obtained owned handle from the cache.
            return Ok(unsafe { OwnedDatabase::from_raw(out_db) });
        }
        if !out_db.is_null() {
            // SAFETY: clean up any partially initialized database handle on error.
            unsafe { libduckdb_sys::duckdb_close(&raw mut out_db) };
        }
        let message = if out_err.is_null() {
            "failed to open database from instance cache".to_owned()
        } else {
            // SAFETY: out_err is a valid null-terminated string allocated by DuckDB.
            let msg = unsafe { CStr::from_ptr(out_err) }
                .to_string_lossy()
                .into_owned();
            // SAFETY: out_err was allocated by DuckDB and must be freed.
            unsafe { duckdb_free(out_err.cast()) };
            msg
        };
        Err(ExtensionError::new(message))
    }

    /// Returns the raw handle.
    #[inline]
    #[must_use]
    pub const fn as_raw(&self) -> duckdb_instance_cache {
        self.cache
    }
}

impl Default for InstanceCache {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for InstanceCache {
    fn drop(&mut self) {
        if !self.cache.is_null() {
            // SAFETY: self.cache is a valid handle that we own.
            unsafe { duckdb_destroy_instance_cache(&raw mut self.cache) };
        }
    }
}

crate::debug_repr::impl_handle_debug!(InstanceCache.cache);
