// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Custom `DuckDB` log storage registration (`DuckDB` 1.5.0+, feature `duckdb-1-5`).
//!
//! Wraps the `duckdb_log_storage` C API family (`duckdb_create_log_storage`,
//! `duckdb_log_storage_set_name`, `duckdb_log_storage_set_write_log_entry`,
//! `duckdb_log_storage_set_extra_data`, `duckdb_register_log_storage`, and
//! `duckdb_destroy_log_storage`).
//!
//! # Upstream duplicate-name double-free protection
//!
//! In `DuckDB` 1.5.0–2.0.1, `duckdb_register_log_storage` invokes the
//! extra-data destructor when registration fails (for example, when a log
//! storage with the same name is already registered) without clearing the
//! handle's destructor pointer — so the subsequent mandatory
//! `duckdb_destroy_log_storage` calls the destructor a **second time**.
//!
//! [`LogStorageBuilder`] defeats this bug by tracking every live Rust callback
//! allocation in a process-wide live-pointer registry so the destructor frees
//! each allocation at most once, even if `DuckDB` invokes it twice.

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::{c_char, c_void};
use std::sync::{Mutex, OnceLock};

use libduckdb_sys::{
    duckdb_create_log_storage, duckdb_database, duckdb_destroy_log_storage,
    duckdb_log_storage_set_extra_data, duckdb_log_storage_set_name,
    duckdb_log_storage_set_write_log_entry, duckdb_register_log_storage, duckdb_timestamp,
    DuckDBSuccess,
};

use crate::database::OwnedDatabase;
use crate::error::ExtensionError;

/// A single structured log entry emitted by `DuckDB`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LogEntry<'a> {
    /// Entry timestamp as microseconds since the Unix epoch.
    pub timestamp_micros: i64,
    /// Log level name (e.g., `"INFO"`, `"WARNING"`, `"ERROR"`).
    pub level: &'a str,
    /// Subsystem / log type identifier (e.g., `"FileSystem"`, `"HTTP"`).
    pub log_type: &'a str,
    /// Log message text.
    pub message: &'a str,
}

type LogHandler = Box<dyn Fn(LogEntry<'_>) + Send + Sync + 'static>;

/// Heap-allocated callback container whose pointer is stored as `extra_data`.
struct CallbackState {
    handler: LogHandler,
}

/// Tracking record for a live [`CallbackState`] allocation.
///
/// While `in_register` is `true`, [`destroy_callback_state`] records
/// `destroyed = true` without freeing the `Box<CallbackState>`. Pinning the
/// allocation across `duckdb_register_log_storage` + `duckdb_destroy_log_storage`
/// eliminates the concurrent ABA race where another thread could reuse the
/// freed address before `duckdb_destroy_log_storage` fires `DuckDB`'s duplicate
/// destructor.
struct LiveEntry {
    in_register: bool,
    destroyed: bool,
}

/// Process-wide live-pointer registry guarding [`destroy_callback_state`]
/// against `DuckDB`'s duplicate-name double-free bug (1.5.0–2.0.1).
static LIVE_EXTRA_DATA: OnceLock<Mutex<HashMap<usize, LiveEntry>>> = OnceLock::new();

fn live_extra_data() -> &'static Mutex<HashMap<usize, LiveEntry>> {
    LIVE_EXTRA_DATA.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Registers a freshly allocated [`CallbackState`] pointer as pinned during
/// registration.
fn track_live(ptr: *mut CallbackState) {
    let mut map = live_extra_data()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    map.insert(
        ptr as usize,
        LiveEntry {
            in_register: true,
            destroyed: false,
        },
    );
}

/// Completes the registration window after `duckdb_destroy_log_storage` has
/// returned.
///
/// If `DuckDB` invoked the destructor (once or twice) during registration, or
/// if registration failed, removes the entry and drops the pinned
/// `Box<CallbackState>` exactly once (outside the registry lock). Otherwise
/// clears `in_register` so `DuckDB`'s eventual database-close destructor frees
/// it once.
///
/// # Safety
///
/// `ptr` must have been created with `Box::into_raw(Box::new(CallbackState { .. }))`,
/// registered with [`track_live`], and `duckdb_destroy_log_storage` must already
/// have completed on the wrapper handle.
unsafe fn finish_register(ptr: *mut CallbackState, registered_ok: bool) {
    let should_drop = {
        let mut map = live_extra_data()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match map.entry(ptr as usize) {
            std::collections::hash_map::Entry::Occupied(mut occ) => {
                let entry = occ.get_mut();
                if entry.destroyed || !registered_ok {
                    occ.remove();
                    true
                } else {
                    entry.in_register = false;
                    false
                }
            }
            std::collections::hash_map::Entry::Vacant(_) => false,
        }
    };
    if should_drop {
        // SAFETY: `ptr` remained pinned throughout registration and was just
        // removed from `LIVE_EXTRA_DATA`, so it is dropped exactly once here.
        drop(unsafe { Box::from_raw(ptr) });
    }
}

/// C destructor passed to `duckdb_log_storage_set_extra_data`.
///
/// Safe to invoke more than once on the same pointer: during registration
/// (`in_register == true`) it defers reclamation to [`finish_register`] so the
/// address cannot be reused before `duckdb_destroy_log_storage` finishes; after
/// registration it reclaims the `Box<CallbackState>` exactly once outside the
/// registry lock.
unsafe extern "C" fn destroy_callback_state(ptr: *mut c_void) {
    if ptr.is_null() {
        return;
    }
    let _ = crate::callback::catch_ffi_panic(|| {
        let should_drop = {
            let mut map = live_extra_data()
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match map.entry(ptr as usize) {
                std::collections::hash_map::Entry::Occupied(mut occ) => {
                    let entry = occ.get_mut();
                    if entry.in_register {
                        entry.destroyed = true;
                        false
                    } else {
                        occ.remove();
                        true
                    }
                }
                std::collections::hash_map::Entry::Vacant(_) => false,
            }
        };
        if should_drop {
            // SAFETY: `ptr` was registered by `track_live`, registration has
            // finished (`in_register == false`), and this call removed it from
            // `LIVE_EXTRA_DATA` so it is freed exactly once here.
            drop(unsafe { Box::from_raw(ptr.cast::<CallbackState>()) });
        }
    });
}

/// C trampoline passed to `duckdb_log_storage_set_write_log_entry`.
unsafe extern "C" fn write_log_entry_trampoline(
    extra_data: *mut c_void,
    timestamp: *mut duckdb_timestamp,
    level: *const c_char,
    log_type: *const c_char,
    log_message: *const c_char,
) {
    if extra_data.is_null() {
        return;
    }
    let _ = crate::callback::catch_ffi_panic(|| {
        // SAFETY: `extra_data` was registered via `duckdb_log_storage_set_extra_data`
        // and remains valid for every callback invocation before destruction.
        let state = unsafe { &*extra_data.cast::<CallbackState>() };
        let timestamp_micros = if timestamp.is_null() {
            0
        } else {
            // SAFETY: `timestamp` is non-null and points to a valid `duckdb_timestamp` from DuckDB.
            unsafe { (*timestamp).micros }
        };
        let decode = |ptr: *const c_char| -> std::borrow::Cow<'_, str> {
            if ptr.is_null() {
                std::borrow::Cow::Borrowed("")
            } else {
                // SAFETY: DuckDB passes NUL-terminated C strings for the callback duration.
                unsafe { CStr::from_ptr(ptr) }.to_string_lossy()
            }
        };
        let level_cow = decode(level);
        let type_cow = decode(log_type);
        let msg_cow = decode(log_message);
        (state.handler)(LogEntry {
            timestamp_micros,
            level: &level_cow,
            log_type: &type_cow,
            message: &msg_cow,
        });
    });
}

/// Builder for registering a custom `DuckDB` log storage backend.
///
/// # Example
///
/// ```rust,no_run
/// use quack_rs::database::OwnedDatabase;
/// use quack_rs::log_storage::LogStorageBuilder;
///
/// # fn demo(db: &OwnedDatabase) -> Result<(), quack_rs::error::ExtensionError> {
/// LogStorageBuilder::try_new("my_ext_logger")?
///     .write_log_entry(|entry| {
///         let _ = (entry.timestamp_micros, entry.level, entry.log_type, entry.message);
///     })
///     .register_database(db)?;
/// # Ok(())
/// # }
/// ```
#[must_use]
pub struct LogStorageBuilder {
    name: CString,
    handler: Option<LogHandler>,
}

impl std::fmt::Debug for LogStorageBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LogStorageBuilder")
            .field("name", &self.name)
            .field("has_handler", &self.handler.is_some())
            .finish()
    }
}

impl LogStorageBuilder {
    /// Creates a new log storage builder with the given name.
    ///
    /// # Errors
    ///
    /// Returns [`ExtensionError`] if `name` is empty or contains an interior
    /// NUL byte.
    pub fn try_new(name: &str) -> Result<Self, ExtensionError> {
        if name.is_empty() {
            return Err(ExtensionError::new("log storage name must not be empty"));
        }
        let c_name = CString::new(name)
            .map_err(|_| ExtensionError::new("log storage name contains a null byte"))?;
        Ok(Self {
            name: c_name,
            handler: None,
        })
    }

    /// Returns the configured log storage name.
    #[must_use]
    pub fn name(&self) -> &str {
        self.name.to_str().unwrap_or("")
    }

    /// Sets the Rust callback invoked whenever `DuckDB` writes a log entry.
    ///
    /// Do not issue SQL on this database inside the callback, even through
    /// another connection. On `DuckDB` 1.5.6 and 2.0.1 that query did not
    /// return within five seconds. The callback has no database identity
    /// with which to check arbitrary connections. Avoid waiting for consumers
    /// that might need the database. Under unwinding, handler panics are caught.
    ///
    /// Copy borrowed fields into a bounded queue. Here a full queue drops the
    /// event. Drain it after the logging statement returns, with logging off
    /// so the consumer's own SQL cannot generate more events.
    ///
    /// ```rust,no_run
    /// # use quack_rs::{database::OwnedDatabase, log_storage::LogStorageBuilder};
    /// # fn demo(db: &OwnedDatabase) -> Result<(), quack_rs::error::ExtensionError> {
    /// let (tx, rx) = std::sync::mpsc::sync_channel(64);
    /// LogStorageBuilder::try_new("events")?
    ///     .write_log_entry(move |entry| {
    ///         let _ = tx.try_send(entry.message.to_owned());
    ///     })
    ///     .register_database(db)?;
    /// let con = db.connect()?;
    /// con.execute_one("SET logging_storage='events'")?;
    /// con.execute_one("SET enable_logging=true")?;
    /// con.query_one("SELECT write_log('event')")?;
    /// con.execute_one("SET enable_logging=false")?;
    /// for message in rx.try_iter() {
    ///     if message == "event" {
    ///         con.query_one("SELECT 42")?;
    ///     }
    /// }
    /// # Ok(())
    /// # }
    /// ```
    pub fn write_log_entry<F>(mut self, handler: F) -> Self
    where
        F: Fn(LogEntry<'_>) + Send + Sync + 'static,
    {
        self.handler = Some(Box::new(handler));
        self
    }

    /// Registers this log storage with an [`OwnedDatabase`].
    ///
    /// # Errors
    ///
    /// Returns [`ExtensionError`] if no handler was configured or `DuckDB`
    /// rejects the registration (e.g., duplicate name).
    pub fn register_database(self, db: &OwnedDatabase) -> Result<(), ExtensionError> {
        // SAFETY: `db.as_raw()` is a valid open `duckdb_database`.
        unsafe { self.register(db.as_raw()) }
    }

    /// Registers this log storage on a raw `duckdb_database`.
    ///
    /// Note that log storage registration is database-wide and persists outside
    /// SQL transactions (rolling back a registration transaction does not
    /// unregister a log storage).
    ///
    /// # Errors
    ///
    /// Returns [`ExtensionError`] if no handler was configured, `db` is null,
    /// `duckdb_create_log_storage` returns null, or `duckdb_register_log_storage`
    /// fails.
    ///
    /// # Safety
    ///
    /// `db` must be a valid, open `duckdb_database`.
    pub unsafe fn register(self, db: duckdb_database) -> Result<(), ExtensionError> {
        let Some(handler) = self.handler else {
            return Err(ExtensionError::new(format!(
                "log storage '{}' has no write_log_entry callback",
                self.name.to_string_lossy()
            )));
        };
        if db.is_null() {
            return Err(ExtensionError::new(
                "log storage registration requires a non-null duckdb_database",
            ));
        }

        // SAFETY: allocates a new owned `duckdb_log_storage` handle.
        let mut storage = unsafe { duckdb_create_log_storage() };
        if storage.is_null() {
            return Err(ExtensionError::new(
                "duckdb_create_log_storage returned null",
            ));
        }

        let state_ptr = Box::into_raw(Box::new(CallbackState { handler }));
        track_live(state_ptr);

        // SAFETY: `storage` is a live non-null handle; `self.name` is NUL-terminated;
        // `state_ptr` is tracked in `LIVE_EXTRA_DATA` so `destroy_callback_state` is
        // immune to DuckDB's duplicate-name double-free bug.
        unsafe {
            duckdb_log_storage_set_name(storage, self.name.as_ptr());
            duckdb_log_storage_set_write_log_entry(storage, Some(write_log_entry_trampoline));
            duckdb_log_storage_set_extra_data(
                storage,
                state_ptr.cast::<c_void>(),
                Some(destroy_callback_state),
            );
        }

        // SAFETY: `db` is valid per caller's contract and `storage` is configured.
        let rc = unsafe { duckdb_register_log_storage(db, storage) };

        // SAFETY: `storage` was allocated by `duckdb_create_log_storage` and must
        // always be destroyed after registration; `state_ptr` stays pinned until
        // `finish_register` below, defeating both DuckDB's duplicate-name
        // double-free and any concurrent address-reuse ABA race.
        unsafe { duckdb_destroy_log_storage(&raw mut storage) };

        // SAFETY: `state_ptr` was tracked by `track_live` and `storage` has been
        // destroyed.
        unsafe { finish_register(state_ptr, rc == DuckDBSuccess) };

        if rc == DuckDBSuccess {
            Ok(())
        } else {
            Err(ExtensionError::new(format!(
                "duckdb_register_log_storage failed for '{}'",
                self.name.to_string_lossy()
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[test]
    fn try_new_rejects_empty_and_nul() {
        assert!(LogStorageBuilder::try_new("").is_err());
        assert!(LogStorageBuilder::try_new("bad\0name").is_err());
        let b = LogStorageBuilder::try_new("my_log").unwrap();
        assert_eq!(b.name(), "my_log");
    }

    #[test]
    fn register_without_handler_or_with_null_db_fails_before_ffi() {
        let b = LogStorageBuilder::try_new("no_cb").unwrap();
        // SAFETY: fails before touching `db`.
        let err = unsafe { b.register(std::ptr::null_mut()) }.expect_err("no handler");
        assert!(err.as_str().contains("no write_log_entry"), "{err}");

        let b = LogStorageBuilder::try_new("null_db")
            .unwrap()
            .write_log_entry(|_| {});
        // SAFETY: fails on null check before touching FFI.
        let err = unsafe { b.register(std::ptr::null_mut()) }.expect_err("null db");
        assert!(err.as_str().contains("non-null"), "{err}");
    }

    /// Simulates `DuckDB`'s duplicate-name double-free bug: calling
    /// `destroy_callback_state` twice during registration leaves the address
    /// pinned (preventing concurrent ABA reuse), and `finish_register` drops
    /// the callback exactly once.
    #[test]
    fn destructor_guard_defeats_duplicate_destroy_double_free() {
        struct DropCounter(Arc<AtomicUsize>);
        impl Drop for DropCounter {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        let drops = Arc::new(AtomicUsize::new(0));
        let counter = DropCounter(Arc::clone(&drops));
        let ptr = Box::into_raw(Box::new(CallbackState {
            handler: Box::new(move |_| {
                let _ = &counter;
            }),
        }));
        track_live(ptr);

        // First call during failed `duckdb_register_log_storage`: pins address.
        // SAFETY: `ptr` was allocated and tracked above.
        unsafe { destroy_callback_state(ptr.cast()) };
        assert_eq!(drops.load(Ordering::SeqCst), 0);

        // Second call during `duckdb_destroy_log_storage`: still pinned, no double-free.
        // SAFETY: guarded by `LIVE_EXTRA_DATA`.
        unsafe { destroy_callback_state(ptr.cast()) };
        assert_eq!(drops.load(Ordering::SeqCst), 0);

        // Completing registration drops the pinned Box exactly once.
        // SAFETY: `ptr` was tracked and wrapper destruction finished.
        unsafe { finish_register(ptr, false) };
        assert_eq!(drops.load(Ordering::SeqCst), 1);

        // Any subsequent stray destructor call is a harmless no-op.
        // SAFETY: guarded by `LIVE_EXTRA_DATA`.
        unsafe { destroy_callback_state(ptr.cast()) };
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }

    /// Simulates successful registration followed by database close:
    /// `finish_register` unpins without dropping, and DB close drops once.
    #[test]
    fn destructor_guard_drops_once_on_database_close() {
        struct DropCounter(Arc<AtomicUsize>);
        impl Drop for DropCounter {
            fn drop(&mut self) {
                self.0.fetch_add(1, Ordering::SeqCst);
            }
        }

        let drops = Arc::new(AtomicUsize::new(0));
        let counter = DropCounter(Arc::clone(&drops));
        let ptr = Box::into_raw(Box::new(CallbackState {
            handler: Box::new(move |_| {
                let _ = &counter;
            }),
        }));
        track_live(ptr);

        // Registration succeeded; DB owns the callback now.
        // SAFETY: `ptr` was tracked above.
        unsafe { finish_register(ptr, true) };
        assert_eq!(drops.load(Ordering::SeqCst), 0);

        // Database close invokes the destructor once.
        // SAFETY: `ptr` is live and unpinned.
        unsafe { destroy_callback_state(ptr.cast()) };
        assert_eq!(drops.load(Ordering::SeqCst), 1);

        // A duplicate invocation is a no-op.
        // SAFETY: guarded by `LIVE_EXTRA_DATA`.
        unsafe { destroy_callback_state(ptr.cast()) };
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }
}
