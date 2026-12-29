// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! How the entry point runs the registration closure: in one transaction on
//! the registration connection, or with every statement committing on its own.
//! See "Catalog registration is transactional" in the [`entry_point`](super) docs.

use libduckdb_sys::{duckdb_connection, duckdb_database};

use crate::abi::AbiPolicy;
use crate::error::ExtensionError;

/// How the entry point runs the registration closure.
///
/// `#[non_exhaustive]`: a `match` outside quack-rs needs a wildcard arm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Registration {
    /// Run the closure inside `BEGIN TRANSACTION` on the registration
    /// connection, `COMMIT` when it returns `Ok`, and `ROLLBACK` when it
    /// returns `Err` or panics. A failed `LOAD` then leaves no catalog entry
    /// behind (scalar, aggregate and table functions, macros, types, copy
    /// functions, tables) and can be retried; casts, replacement scans and
    /// configuration options are not catalog entries and stay registered. The
    /// default.
    #[default]
    Transactional,
    /// Let every registration and statement commit on its own, as quack-rs did
    /// before 0.20: what the closure registered before a failure stays
    /// registered, and retrying the `LOAD` in the same database fails at the
    /// first name it registers again. Use it when the closure must keep going
    /// after a failed statement, or must control transactions on the
    /// registration connection itself.
    Autocommit,
}

/// What an entry point is configured with: the [`AbiPolicy`] and the
/// [`Registration`] mode.
///
/// The middle argument of [`entry_point!`][crate::entry_point!] and
/// [`entry_point_v2!`][crate::entry_point_v2!] is either an [`AbiPolicy`],
/// which keeps the default registration mode, or `options = ` one of these;
/// [`init_extension_with_options`][super::init_extension_with_options] and
/// [`init_extension_v2_with_options`][super::init_extension_v2_with_options]
/// take one for an entry point written by hand.
///
/// ```rust,no_run
/// use quack_rs::abi::AbiPolicy;
/// use quack_rs::entry_point::{EntryPointOptions, Registration};
///
/// quack_rs::entry_point_v2!(
///     my_ext_init_c_api,
///     options = EntryPointOptions::new()
///         .abi_policy(AbiPolicy::Strict)
///         .registration(Registration::Autocommit),
///     |_con| Ok(())
/// );
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[must_use]
pub struct EntryPointOptions {
    abi_policy: AbiPolicy,
    registration: Registration,
    api_version: Option<&'static str>,
}

impl EntryPointOptions {
    /// The defaults: [`AbiPolicy::Strict`], [`Registration::Transactional`],
    /// and [`abi::default_api_version`][crate::abi::default_api_version].
    pub const fn new() -> Self {
        Self {
            abi_policy: AbiPolicy::Strict,
            registration: Registration::Transactional,
            api_version: None,
        }
    }

    /// Sets the [`AbiPolicy`].
    pub const fn abi_policy(mut self, policy: AbiPolicy) -> Self {
        self.abi_policy = policy;
        self
    }

    /// Sets the [`Registration`] mode.
    pub const fn registration(mut self, registration: Registration) -> Self {
        self.registration = registration;
        self
    }

    /// Overrides the C API version requested from `DuckDB` (e.g.
    /// [`DUCKDB_API_VERSION`][crate::DUCKDB_API_VERSION] or
    /// [`DUCKDB_API_VERSION_1_5_6`][crate::DUCKDB_API_VERSION_1_5_6]).
    ///
    /// When unset, `entry_point!` and `entry_point_v2!` use
    /// [`crate::abi::default_api_version()`].
    pub const fn api_version(mut self, version: &'static str) -> Self {
        self.api_version = Some(version);
        self
    }

    /// The configured [`AbiPolicy`].
    #[must_use]
    pub const fn get_abi_policy(&self) -> AbiPolicy {
        self.abi_policy
    }

    /// The configured [`Registration`] mode.
    #[must_use]
    pub const fn get_registration(&self) -> Registration {
        self.registration
    }

    /// The configured C API version override, if any.
    #[must_use]
    pub const fn get_api_version(&self) -> Option<&'static str> {
        self.api_version
    }
}

impl From<AbiPolicy> for EntryPointOptions {
    /// `policy`, with the default [`Registration`] mode.
    fn from(policy: AbiPolicy) -> Self {
        Self::new().abi_policy(policy)
    }
}

/// Runs `register` on the registration connection `con` of database `db` as
/// `mode` says, with a panic in it turned into an error.
///
/// # Errors
///
/// The closure's error; or, in [`Registration::Transactional`], `DuckDB`'s
/// error when the transaction cannot begin or commit.
///
/// # Safety
///
/// `con` must be an open connection to `db` that nothing else uses during the
/// call, and `db` must stay valid for it.
pub(super) unsafe fn run<F>(
    con: duckdb_connection,
    db: duckdb_database,
    mode: Registration,
    register: F,
) -> Result<(), ExtensionError>
where
    F: FnOnce() -> Result<(), ExtensionError>,
{
    if mode == Registration::Autocommit {
        return super::catch_registration_panic(register);
    }
    // SAFETY: `con` is open per this function's contract.
    unsafe { crate::query::execute(con, "BEGIN TRANSACTION") }.map_err(|e| {
        ExtensionError::new(format!(
            "could not begin the transaction the extension registers in: {e}"
        ))
    })?;
    let result = {
        let _scope = Scope::enter(con, db);
        super::catch_registration_panic(register)
    };
    match result {
        Ok(()) => {
            // Probe transaction liveness before COMMIT (`ACID-A1`): if a SQL
            // statement failed inside the closure and the error was swallowed,
            // DuckDB 2.0 marks the transaction aborted and `COMMIT` then
            // returns `DuckDBSuccess` while silently rolling everything back!
            // SAFETY: `con` is open per this function's contract.
            if let Err(probe_err) = unsafe { crate::query::execute(con, "SELECT 1") } {
                // SAFETY: `con` is open per this function's contract.
                let _ = unsafe { crate::query::execute(con, "ROLLBACK") };
                return Err(ExtensionError::new(format!(
                    "the extension's registration transaction was aborted by an earlier error \
                     and has been rolled back (catalog entries did not take effect; \
                     database-level casts, config options, replacement scans, and log storages \
                     registered outside transactions may still persist): {probe_err}"
                )));
            }
            // SAFETY: as above.
            unsafe { crate::query::execute(con, "COMMIT") }
                .map(drop)
                .map_err(|e| {
                    ExtensionError::new(format!(
                        "the extension's registration transaction could not be committed, so \
                         catalog entries were rolled back (database-level casts, config options, \
                         replacement scans, and log storages are not transactional and may still \
                         persist): {e}"
                    ))
                })
        }
        Err(error) => {
            // A failed rollback leaves the transaction open; disconnecting
            // the connection, which the caller does next, rolls it back.
            // SAFETY: as above.
            let _ = unsafe { crate::query::execute(con, "ROLLBACK") };
            Err(error)
        }
    }
}

/// `Send` wrapper preserving pointer provenance for a `duckdb_database` handle
/// stored in the registration scope map (`ACID-A2`).
#[derive(Clone, Copy)]
struct SendDb(duckdb_database);

// SAFETY: `duckdb_database` is a thread-safe `DatabaseInstance` handle; storing
// it in the mutex-protected scope map preserves pointer provenance under Miri
// without round-tripping through `usize`.
unsafe impl Send for SendDb {}

/// One active registration transaction tracked per connection pointer (`con as usize`).
///
/// Keyed in a process-wide [`std::sync::Mutex`] rather than a thread-local
/// (`ACID-A2`) so that registering a copy function or probing aggregate
/// collisions from a scoped worker thread still sees the active registration
/// transaction, and dropping a [`Scope`] during thread-local teardown never
/// panics.
struct ScopeState {
    db: SendDb,
    #[cfg(feature = "duckdb-1-5")]
    copy_formats: Vec<String>,
}

fn scopes() -> &'static std::sync::Mutex<std::collections::HashMap<usize, Vec<ScopeState>>> {
    static SCOPES: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<usize, Vec<ScopeState>>>,
    > = std::sync::OnceLock::new();
    SCOPES.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Marks a registration transaction as open for `con` until dropped, supporting
/// both concurrent connections across threads and nested `LOAD` scopes on the
/// same connection.
struct Scope {
    con_key: usize,
}

impl Scope {
    fn enter(con: duckdb_connection, db: duckdb_database) -> Self {
        let con_key = con as usize;
        let state = ScopeState {
            db: SendDb(db),
            #[cfg(feature = "duckdb-1-5")]
            copy_formats: Vec::new(),
        };
        scopes()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(con_key)
            .or_default()
            .push(state);
        Self { con_key }
    }
}

impl Drop for Scope {
    fn drop(&mut self) {
        let mut guard = scopes()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(stack) = guard.get_mut(&self.con_key) {
            stack.pop();
            if stack.is_empty() {
                guard.remove(&self.con_key);
            }
        }
    }
}

/// Returns the `duckdb_database` handle for `con` when `con` currently has an
/// active registration transaction (`MED-05`).
pub fn registration_database(con: duckdb_connection) -> Option<duckdb_database> {
    let guard = scopes()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.get(&(con as usize))?.last().map(|s| s.db.0)
}

/// When `con` has an active registration transaction: its database, and whether
/// a copy format named `name` (compared case-insensitively) was registered in
/// that transaction.
#[cfg(feature = "duckdb-1-5")]
pub fn copy_format_scope(con: duckdb_connection, name: &str) -> Option<(duckdb_database, bool)> {
    let guard = scopes()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    guard.get(&(con as usize))?.last().map(|s| {
        let taken = s.copy_formats.iter().any(|f| f.eq_ignore_ascii_case(name));
        (s.db.0, taken)
    })
}

/// Records a copy format registered on `con`, if `con` has an active
/// registration transaction.
#[cfg(feature = "duckdb-1-5")]
pub fn record_copy_format(con: duckdb_connection, name: &str) {
    let mut guard = scopes()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(s) = guard
        .get_mut(&(con as usize))
        .and_then(|stack| stack.last_mut())
    {
        s.copy_formats.push(name.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::{EntryPointOptions, Registration};
    use crate::abi::AbiPolicy;

    #[test]
    fn options_default_to_strict_and_transactional() {
        let options = EntryPointOptions::default();
        assert_eq!(options, EntryPointOptions::new());
        assert_eq!(options.get_abi_policy(), AbiPolicy::Strict);
        assert_eq!(options.get_registration(), Registration::Transactional);
        assert_eq!(Registration::default(), Registration::Transactional);
    }

    #[test]
    fn a_policy_converts_to_options_with_the_default_registration() {
        let options = EntryPointOptions::from(AbiPolicy::Trust);
        assert_eq!(options.get_abi_policy(), AbiPolicy::Trust);
        assert_eq!(options.get_registration(), Registration::Transactional);
        assert_eq!(options.get_api_version(), None);
        let options = options
            .registration(Registration::Autocommit)
            .api_version("v1.5.6");
        assert_eq!(options.get_abi_policy(), AbiPolicy::Trust);
        assert_eq!(options.get_registration(), Registration::Autocommit);
        assert_eq!(options.get_api_version(), Some("v1.5.6"));
    }

    /// The scope tracks connections across threads and supports nested scopes
    /// on the same connection.
    #[test]
    fn the_scope_tracks_one_connection_and_nests() {
        use super::{registration_database, Scope};
        let outer_con: libduckdb_sys::duckdb_connection = std::ptr::without_provenance_mut(0x10);
        let inner_con: libduckdb_sys::duckdb_connection = std::ptr::without_provenance_mut(0x20);
        let outer_db: libduckdb_sys::duckdb_database = std::ptr::without_provenance_mut(0x11);
        let inner_db: libduckdb_sys::duckdb_database = std::ptr::without_provenance_mut(0x21);
        assert_eq!(registration_database(outer_con), None);
        #[cfg(feature = "duckdb-1-5")]
        assert_eq!(super::copy_format_scope(outer_con, "fmt"), None);
        {
            let _outer = Scope::enter(outer_con, outer_db);
            assert_eq!(registration_database(outer_con), Some(outer_db));
            assert_eq!(registration_database(inner_con), None);
            #[cfg(feature = "duckdb-1-5")]
            {
                super::record_copy_format(outer_con, "MyFmt");
                super::record_copy_format(inner_con, "elsewhere");
                assert_eq!(
                    super::copy_format_scope(outer_con, "myfmt"),
                    Some((outer_db, true))
                );
                assert_eq!(
                    super::copy_format_scope(outer_con, "elsewhere"),
                    Some((outer_db, false))
                );
                assert_eq!(super::copy_format_scope(inner_con, "myfmt"), None);
            }
            // Visible from a scoped worker thread too (`ACID-A2`).
            // Emscripten / wasm32 without pthreads cannot spawn OS threads.
            #[cfg(not(target_arch = "wasm32"))]
            {
                let outer_addr = outer_con as usize;
                let outer_db_addr = outer_db as usize;
                std::thread::scope(|s| {
                    s.spawn(move || {
                        let con = std::ptr::without_provenance_mut(outer_addr);
                        let db = std::ptr::without_provenance_mut(outer_db_addr);
                        assert_eq!(registration_database(con), Some(db));
                        #[cfg(feature = "duckdb-1-5")]
                        assert_eq!(super::copy_format_scope(con, "myfmt"), Some((db, true)));
                    });
                });
            }
            {
                let _inner = Scope::enter(inner_con, inner_db);
                assert_eq!(registration_database(inner_con), Some(inner_db));
                assert_eq!(registration_database(outer_con), Some(outer_db));
                #[cfg(feature = "duckdb-1-5")]
                {
                    assert_eq!(
                        super::copy_format_scope(inner_con, "myfmt"),
                        Some((inner_db, false))
                    );
                    assert_eq!(
                        super::copy_format_scope(outer_con, "myfmt"),
                        Some((outer_db, true))
                    );
                }
                // Nested scope on the same connection shadows and restores on drop.
                {
                    let _nested_same = Scope::enter(outer_con, inner_db);
                    assert_eq!(registration_database(outer_con), Some(inner_db));
                    #[cfg(feature = "duckdb-1-5")]
                    assert_eq!(
                        super::copy_format_scope(outer_con, "myfmt"),
                        Some((inner_db, false))
                    );
                }
                assert_eq!(registration_database(outer_con), Some(outer_db));
                #[cfg(feature = "duckdb-1-5")]
                assert_eq!(
                    super::copy_format_scope(outer_con, "myfmt"),
                    Some((outer_db, true))
                );
            }
            assert_eq!(registration_database(outer_con), Some(outer_db));
            assert_eq!(registration_database(inner_con), None);
            #[cfg(feature = "duckdb-1-5")]
            {
                assert_eq!(
                    super::copy_format_scope(outer_con, "myfmt"),
                    Some((outer_db, true))
                );
                assert_eq!(super::copy_format_scope(inner_con, "myfmt"), None);
            }
        }
        assert_eq!(registration_database(outer_con), None);
        #[cfg(feature = "duckdb-1-5")]
        assert_eq!(super::copy_format_scope(outer_con, "myfmt"), None);
    }
}
