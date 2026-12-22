// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Credential handling for extensions.
//!
//! Extensions that access external services (HTTP APIs, databases, cloud
//! storage) commonly need credentials.
//!
//! # What `DuckDB` does and does not give you
//!
//! `DuckDB` has a native secrets system (`CREATE SECRET`), but **the extension
//! C API exposes none of it** — there is not one `duckdb_secret_*` function
//! among the 546 slots of `duckdb_ext_api_v1` in `DuckDB` 1.5.5. An extension
//! cannot ask `DuckDB` for a credential through the C API at all.
//!
//! What it *can* do is query the `duckdb_secrets()` table function, and
//! [`list_duckdb_secrets`] does exactly that. `DuckDB` **redacts** there the
//! fields each secret type declares sensitive — and only those. Verified
//! against `DuckDB` 1.5.5:
//!
//! ```text
//! CREATE SECRET s (TYPE s3, KEY_ID 'AKIAEXAMPLE', SECRET 'super-secret-value');
//! SELECT secret_string FROM duckdb_secrets();
//! -- ...;key_id=AKIAEXAMPLE;secret=redacted
//! ```
//!
//! That is not a guarantee that `secret_string` holds no credential: the
//! built-in `http` type renders `extra_http_headers` — an `Authorization`
//! header included — in full up to `DuckDB` 1.5.x (2.0.0 redacts it, as
//! `default_secrets.cpp` now lists it among the type's redacted keys), a
//! secret type that declares no sensitive keys is
//! rendered whole, and what counts as sensitive changes between releases: an
//! `http` secret's `bearer_token` is redacted by `DuckDB` 1.5.3 and later but
//! shown in full by 1.4.4 and 1.5.0 (checked in CI; 1.5.1 and 1.5.2 untested). Treat
//! `secret_string` as sensitive, and do not rely on it as a credential source
//! either: an extension that needs a credential must obtain it some other way —
//! an environment variable, a config option, a file, its own key store.
//!
//! # What this module is for
//!
//! [`SecretsManager`] is the trait an extension implements over **its own**
//! credential source, and [`SecretEntry`] is what that source returns. It is
//! not a bridge to `DuckDB`'s secrets, because no such bridge is available; it
//! exists so the credential handling an extension has to write anyway comes
//! with redacting `Debug`, zeroize-on-drop and no `PartialEq` already in place.
//!
//! [`list_duckdb_secrets`] complements it by reporting which secrets the user
//! *has* configured, which is enough to pick a scope, warn about a missing
//! secret, or decide which provider to use.
//!
//! # Security considerations
//!
//! `SecretEntry` is designed to minimize accidental credential leakage:
//!
//! - **`Debug` redacts field values** — only field keys are shown, values are
//!   replaced with `"[REDACTED]"`. Use [`get_field`][SecretEntry::get_field] to
//!   access actual values in code.
//! - **`Drop` zeroizes sensitive data** — every field key and value, plus
//!   `provider` and `scope`, is overwritten with zeros using
//!   [`std::ptr::write_volatile`] before deallocation, so secrets do not linger
//!   in freed memory. This covers the buffers a [`SecretEntry`] owns; it cannot
//!   cover a `String` the caller passed in and still holds, nor a buffer a
//!   `String` abandoned when it grew.
//! - **No `PartialEq`** — prevents accidental non-constant-time comparisons of
//!   secret material. Compare individual fields explicitly if needed.
//! - **`Clone` is explicit** — cloning is supported but documented so that
//!   callers are aware they are duplicating sensitive material in memory.
//!
//! # Example
//!
//! ```rust
//! use quack_rs::secrets::{SecretEntry, SecretsManager};
//!
//! struct MySecrets {
//!     // In practice, the extension's own credential source: environment
//!     // variables, a config option, a file. The C API offers no route to
//!     // DuckDB's CREATE SECRET storage (see above).
//!     entries: Vec<SecretEntry>,
//! }
//!
//! impl SecretsManager for MySecrets {
//!     fn get_secret(&self, name: &str, secret_type: &str) -> Option<SecretEntry> {
//!         self.entries.iter()
//!             .find(|e| e.name() == name && e.secret_type() == secret_type)
//!             .cloned()
//!     }
//!
//!     fn list_secrets(&self, secret_type: Option<&str>) -> Vec<SecretEntry> {
//!         self.entries.iter()
//!             .filter(|e| secret_type.is_none() || secret_type == Some(e.secret_type()))
//!             .cloned()
//!             .collect()
//!     }
//!
//!     fn remove_secret(&self, _name: &str, _secret_type: &str) -> bool {
//!         false // read-only example
//!     }
//! }
//! ```

use std::collections::HashMap;
use std::fmt;

use libduckdb_sys::duckdb_connection;

use crate::error::ExtensionError;
use crate::vector::complex::ListVector;

/// Metadata about one secret the user has configured in `DuckDB`.
///
/// Not a [`SecretEntry`]: `DuckDB` hands out no credential as such.
/// `secret_string` is `DuckDB`'s own rendering, with the fields the secret
/// type declares sensitive replaced by `redacted` — which can still leave
/// credentials in it (see [`list_duckdb_secrets`]). `Debug` therefore prints
/// its length, not its text, [`Drop`] zeroizes `secret_string` before
/// deallocation, and `PartialEq` / `Eq` are intentionally not implemented to
/// prevent accidental non-constant-time comparisons of potentially sensitive
/// material.
///
/// Returned by [`list_duckdb_secrets`].
#[derive(Clone)]
#[non_exhaustive]
pub struct DuckDbSecretInfo {
    /// The secret's name, as given to `CREATE SECRET`.
    pub name: String,
    /// The secret type — `s3`, `http`, `azure`, and so on.
    pub secret_type: String,
    /// The provider that supplied it (`config`, `credential_chain`, …).
    pub provider: String,
    /// Whether the secret is persisted rather than session-scoped.
    pub persistent: bool,
    /// Where a persistent secret is stored.
    pub storage: String,
    /// The URI prefixes the secret applies to, e.g. `s3://bucket/`.
    pub scope: Vec<String>,
    /// `DuckDB`'s own rendering of the secret, with the fields its type
    /// declares sensitive redacted. **It can still contain credentials** (an
    /// `http` secret's `extra_http_headers` up to `DuckDB` 1.5.x, for one), so
    /// do not log it. Zeroized on [`Drop`].
    pub secret_string: String,
}

impl Drop for DuckDbSecretInfo {
    #[cfg_attr(test, mutants::skip)]
    fn drop(&mut self) {
        zeroize_string(&mut self.secret_string);
    }
}

impl fmt::Debug for DuckDbSecretInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DuckDbSecretInfo")
            .field("name", &self.name)
            .field("secret_type", &self.secret_type)
            .field("provider", &self.provider)
            .field("persistent", &self.persistent)
            .field("storage", &self.storage)
            .field("scope", &self.scope)
            .field(
                "secret_string",
                &format_args!("<{} bytes, not shown>", self.secret_string.len()),
            )
            .finish()
    }
}

/// Lists the secrets configured in the `DuckDB` instance behind `connection`.
///
/// This queries the `duckdb_secrets()` table function, which is the only route
/// an extension has: the extension C API has no secret functions at all.
///
/// # What it returns, and what it can leak
///
/// `DuckDB` redacts the fields each secret type declares sensitive. A secret
/// created as `(TYPE s3, KEY_ID 'AKIA…', SECRET 'super-secret-value')` comes
/// back as `…;key_id=AKIA…;secret=redacted`. Use this to discover *which*
/// secrets exist and what they cover — to choose a scope, or to tell the user
/// which one is missing — not to authenticate with them.
///
/// Redaction is per field, so `secret_string` can still hold a credential: an
/// `http` secret's `extra_http_headers` (an `Authorization` header, say) is
/// rendered in full up to `DuckDB` 1.5.x (2.0.0 redacts it), as is every field of a secret type that declares none
/// sensitive, and on `DuckDB` 1.4.4 and 1.5.0 even an `http` secret's
/// `bearer_token`. Do not log `secret_string`; [`DuckDbSecretInfo`]'s `Debug` omits
/// it for that reason.
///
/// # Errors
///
/// Returns [`ExtensionError`] if the query fails.
///
/// # Safety
///
/// `connection` must be a valid, open `duckdb_connection`.
///
/// # Example
///
/// ```rust,no_run
/// use quack_rs::secrets::list_duckdb_secrets;
/// # use libduckdb_sys::duckdb_connection;
/// # unsafe fn demo(con: duckdb_connection) -> Result<(), quack_rs::error::ExtensionError> {
/// // SAFETY: `con` is a valid, open connection.
/// let secrets = unsafe { list_duckdb_secrets(con) }?;
/// if !secrets.iter().any(|s| s.secret_type == "s3") {
///     eprintln!("no S3 secret configured; run CREATE SECRET (TYPE s3, ...)");
/// }
/// # Ok(())
/// # }
/// ```
pub unsafe fn list_duckdb_secrets(
    connection: duckdb_connection,
) -> Result<Vec<DuckDbSecretInfo>, ExtensionError> {
    // `scope` is read as the VARCHAR[] it is. Casting it to VARCHAR and
    // splitting the rendering lost elements: DuckDB renders
    // ['http://a/, b', 'http://it\'s/'], and a split on ", " cannot tell the
    // separator from a comma inside an element. The table function is
    // qualified so that a user macro of the same name cannot stand in for it.
    const SQL: &str = "SELECT name, type, provider, persistent, storage, scope, secret_string \
                       FROM system.main.duckdb_secrets()";

    // SAFETY: `connection` is valid per this function's contract.
    let mut result = unsafe { crate::query::query(connection, SQL) }?;

    let mut secrets = Vec::new();
    while let Some(chunk) = result.next_chunk()? {
        if chunk.column_count() != 7 {
            return Err(ExtensionError::new(
                "duckdb_secrets() returned an unexpected number of columns",
            ));
        }
        // SAFETY: the column types are fixed by the SELECT above (six VARCHAR
        // or BOOLEAN columns and one VARCHAR[]); every row index is within the
        // chunk, and every string is read only after its row is checked valid.
        unsafe {
            let text = |col: usize, row: usize| {
                let reader = chunk.reader(col);
                if reader.is_valid(row) {
                    reader.read_str(row).to_owned()
                } else {
                    String::new()
                }
            };
            let scopes = chunk.vector(5);
            let elements = ListVector::child_reader(scopes, ListVector::get_size(scopes));
            let scope_valid = chunk.reader(5);
            let persistent = chunk.reader(3);
            for row in 0..chunk.size() {
                let mut scope = Vec::new();
                if scope_valid.is_valid(row) {
                    let entry = ListVector::get_entry(scopes, row);
                    for k in 0..entry.length {
                        let Ok(at) = usize::try_from(entry.offset + k) else {
                            break;
                        };
                        if elements.is_valid(at) {
                            scope.push(elements.read_str(at).to_owned());
                        }
                    }
                }
                secrets.push(DuckDbSecretInfo {
                    name: text(0, row),
                    secret_type: text(1, row),
                    provider: text(2, row),
                    persistent: persistent.is_valid(row) && persistent.read_bool(row),
                    storage: text(4, row),
                    scope,
                    secret_string: text(6, row),
                });
            }
        }
    }
    Ok(secrets)
}

/// Redacted metadata describing a [`SecretEntry`] without exposing credential
/// values, provider strings, or scope URIs.
///
/// Safe to log and inspect in diagnostics without cloning sensitive buffers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecretMetadata {
    /// The secret's name.
    pub name: String,
    /// The secret type (e.g., `"bearer"`, `"s3"`).
    pub secret_type: String,
    /// Sorted list of field key names (values are omitted).
    pub field_keys: Vec<String>,
    /// Number of scopes attached to this secret (scope strings are omitted).
    pub scope_count: usize,
}

/// Checks a literal target against the SDK's scope policy.
///
/// This can differ from `DuckDB`'s `which_secret` lookup. Canonicalize both
/// inputs according to the consuming service before matching. This helper
/// does not decode percent escapes, follow symlinks or resolve paths.
///
/// Unlike naive `target.starts_with(scope)`:
/// - An empty `scope` matches any `target` (global scope).
/// - For URI scopes (`scheme://...`), the scheme and authority/host match ASCII
///   case-insensitively on a full authority boundary — `"https://api.example.com"`
///   matches `"https://api.example.com/v1"` and `"https://api.example.com?q=1"`,
///   but **refuses** `"https://api.example.com.evil.org/"` and
///   `"https://api.example.com:8443/"`.
/// - For URI paths and filesystem paths, matching enforces a segment boundary —
///   `"s3://bucket/prod"` and `"/data/prod"` refuse `"s3://bucket/prod_evil"`
///   and `"/data/prod_evil"`.
/// - For non-empty scopes, literal `..` path segments are rejected.
///   Encoded segments such as `%2e%2e` are ordinary text here.
#[must_use]
pub fn scope_matches(scope: &str, target: &str) -> bool {
    if scope.is_empty() {
        return true;
    }
    if let Some((s_scheme, s_rest)) = scope.split_once("://") {
        let Some((t_scheme, t_rest)) = target.split_once("://") else {
            return false;
        };
        if !s_scheme.eq_ignore_ascii_case(t_scheme) {
            return false;
        }
        // Scheme-wide scope such as `"s3://"`.
        if s_rest.is_empty() {
            return !has_dot_dot_segment(t_rest);
        }
        let (s_host, s_path) = split_authority(s_rest);
        let (t_host, t_path) = split_authority(t_rest);
        if !s_host.eq_ignore_ascii_case(t_host) {
            return false;
        }
        if has_dot_dot_segment(t_path) {
            return false;
        }
        if s_path.is_empty() {
            return true;
        }
        let Some(rem) = t_path.strip_prefix(s_path) else {
            return false;
        };
        return s_path.ends_with('/')
            || rem.is_empty()
            || rem.starts_with('/')
            || rem.starts_with('?')
            || rem.starts_with('#');
    }

    // Non-URI (local filesystem path) scope.
    if target.contains("://") || has_dot_dot_segment(target) {
        return false;
    }
    let Some(rem) = target.strip_prefix(scope) else {
        return false;
    };
    scope.ends_with('/')
        || scope.ends_with('\\')
        || rem.is_empty()
        || rem.starts_with('/')
        || rem.starts_with('\\')
}

/// Splits `<authority><path-or-query-or-frag>` at the first `/`, `?`, or `#`.
fn split_authority(rest: &str) -> (&str, &str) {
    rest.find(['/', '?', '#'])
        .map_or((rest, ""), |idx| rest.split_at(idx))
}

/// Returns `true` if a path (before any `?` or `#`) contains a `..` segment.
fn has_dot_dot_segment(path_and_more: &str) -> bool {
    let path = path_and_more
        .find(['?', '#'])
        .map_or(path_and_more, |idx| &path_and_more[..idx]);
    path.split(['/', '\\']).any(|seg| seg == "..")
}

/// A single secret entry retrieved from the secrets manager.
///
/// Contains the secret's metadata and key-value pairs. The `fields` map holds
/// the actual secret data (e.g., `"token"`, `"username"`, `"password"`,
/// `"client_cert_path"`).
///
/// # Security
///
/// - [`Debug`] and [`Display`][fmt::Display] redact every field value, the
///   provider, and all scopes; `Debug` shows the name, type, and field keys.
/// - [`Drop`] zeroizes every field value and key, the provider, and every scope
///   before deallocation, and [`with_field`][Self::with_field],
///   [`with_provider`][Self::with_provider], [`with_scope`][Self::with_scope],
///   and [`with_scopes`][Self::with_scopes] zeroize whatever they replace.
/// - [`Clone`] is supported but creates a second copy of sensitive data in
///   memory — use sparingly and drop clones promptly.
/// - `PartialEq` / `Eq` are intentionally **not** implemented to prevent
///   accidental non-constant-time comparisons of secret material.
pub struct SecretEntry {
    name: String,
    secret_type: String,
    provider: String,
    scopes: Vec<String>,
    fields: HashMap<String, String>,
}

impl SecretEntry {
    /// Creates a new `SecretEntry` with the given name and type.
    ///
    /// # Example
    ///
    /// ```rust
    /// use quack_rs::secrets::SecretEntry;
    ///
    /// let entry = SecretEntry::new("my_api_key", "bearer")
    ///     .with_provider("config")
    ///     .with_field("token", "sk-abc123");
    /// assert_eq!(entry.name(), "my_api_key");
    /// assert_eq!(entry.get_field("token"), Some("sk-abc123"));
    /// ```
    #[must_use]
    pub fn new(name: impl Into<String>, secret_type: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            secret_type: secret_type.into(),
            provider: String::new(),
            scopes: Vec::new(),
            fields: HashMap::new(),
        }
    }

    /// Returns the name of this secret.
    #[must_use]
    #[inline]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the secret type (e.g., `"bearer"`, `"s3"`, `"gcs"`).
    #[must_use]
    #[inline]
    pub fn secret_type(&self) -> &str {
        &self.secret_type
    }

    /// Returns the provider that created this secret.
    #[must_use]
    #[inline]
    pub fn provider(&self) -> &str {
        &self.provider
    }

    /// Returns the primary (first) scope this secret applies to, or `""` if no
    /// scope is set.
    ///
    /// Use [`scopes`][Self::scopes] to inspect all attached scopes.
    #[must_use]
    #[inline]
    pub fn scope(&self) -> &str {
        self.scopes.first().map_or("", String::as_str)
    }

    /// Returns all URI/path scopes this secret applies to.
    #[must_use]
    #[inline]
    pub fn scopes(&self) -> &[String] {
        &self.scopes
    }

    /// Tests the target using the SDK's [`scope_matches`] policy.
    ///
    /// An entry with no scopes attached applies globally and returns `true`.
    #[must_use]
    pub fn matches_scope(&self, target: &str) -> bool {
        self.scopes.is_empty() || self.scopes.iter().any(|s| scope_matches(s, target))
    }

    /// Returns redacted [`SecretMetadata`] for logging or diagnostics without
    /// cloning credential values, provider strings, or scope URIs.
    #[must_use]
    pub fn metadata(&self) -> SecretMetadata {
        let mut field_keys: Vec<String> = self.fields.keys().cloned().collect();
        field_keys.sort();
        SecretMetadata {
            name: self.name.clone(),
            secret_type: self.secret_type.clone(),
            field_keys,
            scope_count: self.scopes.len(),
        }
    }

    /// Returns the field key names without exposing values.
    ///
    /// Use this for logging or diagnostics without leaking sensitive data.
    #[must_use]
    pub fn field_keys(&self) -> Vec<&str> {
        self.fields.keys().map(String::as_str).collect()
    }

    /// Sets the provider for this secret entry. A provider set earlier is
    /// zeroized before its buffer is freed.
    #[must_use]
    pub fn with_provider(mut self, provider: impl Into<String>) -> Self {
        zeroize_string(&mut self.provider);
        self.provider = provider.into();
        self
    }

    /// Sets a single scope for this secret entry, replacing and zeroizing any
    /// previously attached scopes.
    #[must_use]
    pub fn with_scope(mut self, scope: impl Into<String>) -> Self {
        for s in &mut self.scopes {
            zeroize_string(s);
        }
        self.scopes.clear();
        let scope = scope.into();
        if !scope.is_empty() {
            self.scopes.push(scope);
        }
        self
    }

    /// Replaces the scopes, rejecting ambiguous global and scoped access.
    ///
    /// An empty collection or only empty strings means global access.
    /// Use this method for scope lists read from configuration.
    ///
    /// # Errors
    ///
    /// Returns an error if an empty scope occurs alongside a non-empty one.
    pub fn try_with_scopes<I, S>(self, scopes: I) -> Result<Self, ExtensionError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut global = false;
        let entry = self.with_scopes(scopes.into_iter().map(Into::into).inspect(|s: &String| {
            global |= s.is_empty();
        }));
        if global && !entry.scopes.is_empty() {
            return Err(ExtensionError::new(
                "cannot mix global (empty) and non-empty secret scopes",
            ));
        }
        Ok(entry)
    }

    /// Sets multiple scopes for this secret entry, replacing and zeroizing any
    /// previously attached scopes. For compatibility, empty strings are
    /// filtered out. Use [`Self::try_with_scopes`] to reject mixed lists.
    #[must_use]
    pub fn with_scopes<I, S>(mut self, scopes: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        for s in &mut self.scopes {
            zeroize_string(s);
        }
        self.scopes.clear();
        for scope in scopes {
            let scope = scope.into();
            if !scope.is_empty() {
                self.scopes.push(scope);
            }
        }
        self
    }

    /// Appends a scope prefix. An empty string leaves the entry unchanged.
    #[must_use]
    pub fn add_scope(mut self, scope: impl Into<String>) -> Self {
        let scope = scope.into();
        if !scope.is_empty() {
            self.scopes.push(scope);
        }
        self
    }

    /// Adds a key-value field to this secret entry.
    ///
    /// Setting a key that is already present replaces its value; the old
    /// value is zeroized before its buffer is freed, and so is the duplicate
    /// key.
    #[must_use]
    pub fn with_field(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        let mut key = key.into();
        let value = value.into();
        if let Some(existing) = self.fields.get_mut(&key) {
            // `HashMap::insert` would hand back the old value and drop it
            // unzeroized, and drop the new, unused key the same way.
            zeroize_string(existing);
            *existing = value;
            zeroize_string(&mut key);
        } else {
            self.fields.insert(key, value);
        }
        self
    }

    /// Returns the value of a field, if present.
    #[must_use]
    pub fn get_field(&self, key: &str) -> Option<&str> {
        self.fields.get(key).map(String::as_str)
    }

    /// Returns the number of fields in this secret entry.
    #[must_use]
    #[inline]
    pub fn field_count(&self) -> usize {
        self.fields.len()
    }

    /// Returns `true` if this entry has no fields.
    #[must_use]
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.fields.is_empty()
    }
}

/// Zeroize a `String`'s whole allocation using volatile writes, then clear
/// it.
///
/// Uses [`std::ptr::write_volatile`] to ensure the compiler cannot elide the
/// zeroing even if the memory is about to be freed. This is the standard
/// approach used by the `zeroize` crate, implemented inline to avoid adding
/// a dependency — and like the `zeroize` crate it covers the spare capacity
/// too, not just `len` bytes: a secret that was truncated, or a buffer reused
/// for a shorter value, keeps its old bytes past the end.
fn zeroize_string(s: &mut String) {
    // SAFETY: `as_mut_vec()` gives mutable access to the String's backing
    // buffer, whose allocation is `capacity()` bytes; every byte in
    // `0..capacity` is inside it and `u8` has no invalid bit patterns, so
    // writing through the raw pointer is sound even past `len`. Only `0u8`
    // is written, which is valid UTF-8, and the string is cleared right
    // after.
    unsafe {
        let buffer = s.as_mut_vec();
        let base = buffer.as_mut_ptr();
        for i in 0..buffer.capacity() {
            std::ptr::write_volatile(base.add(i), 0);
        }
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    s.clear();
}

impl SecretEntry {
    /// Overwrites every owned buffer, leaving the entry empty.
    ///
    /// This is [`Drop`]'s whole body, split out so it can be tested: a `Drop`
    /// impl's effect is only observable in memory that has already been freed,
    /// which no sound test can read.
    fn zeroize_in_place(&mut self) {
        // Zeroize all field values (the sensitive material).
        for value in self.fields.values_mut() {
            zeroize_string(value);
        }
        // Zeroize field keys too — key names can reveal what credentials exist.
        // HashMap doesn't expose mutable key access, so we drain and zeroize.
        for (mut key, mut val) in self.fields.drain() {
            zeroize_string(&mut key);
            zeroize_string(&mut val);
        }

        // Zeroize metadata fields that may contain sensitive context.
        zeroize_string(&mut self.provider);
        for scope in &mut self.scopes {
            zeroize_string(scope);
        }
        self.scopes.clear();
    }
}

impl Drop for SecretEntry {
    // One delegation. Replacing the body with `()` is unobservable from a test —
    // see `zeroize_in_place`, which carries the behaviour and is tested directly.
    #[cfg_attr(test, mutants::skip)]
    fn drop(&mut self) {
        self.zeroize_in_place();
    }
}

impl Clone for SecretEntry {
    /// Clones this secret entry, duplicating all sensitive material in memory.
    ///
    /// Callers should be aware that cloning creates a second copy of secret
    /// values. Drop the clone as soon as it is no longer needed to minimize
    /// the window during which sensitive data resides in memory.
    fn clone(&self) -> Self {
        Self {
            name: self.name.clone(),
            secret_type: self.secret_type.clone(),
            provider: self.provider.clone(),
            scopes: self.scopes.clone(),
            fields: self.fields.clone(),
        }
    }
}

impl fmt::Debug for SecretEntry {
    /// Formats the secret entry with field values, provider, and scopes redacted.
    ///
    /// Field keys are shown; every value, the provider, and every scope (each
    /// treated as sensitive context and zeroized on [`Drop`]) are replaced with
    /// `"[REDACTED]"`. Use [`get_field`][SecretEntry::get_field],
    /// [`provider`][SecretEntry::provider], and [`scopes`][SecretEntry::scopes]
    /// to read them in code.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let redacted_fields: HashMap<&str, &str> = self
            .fields
            .keys()
            .map(|k| (k.as_str(), "[REDACTED]"))
            .collect();

        f.debug_struct("SecretEntry")
            .field("name", &self.name)
            .field("secret_type", &self.secret_type)
            .field(
                "provider",
                &if self.provider.is_empty() {
                    ""
                } else {
                    "[REDACTED]"
                },
            )
            .field(
                "scope",
                &if self.scopes.is_empty() {
                    ""
                } else {
                    "[REDACTED]"
                },
            )
            .field("scope_count", &self.scopes.len())
            .field("fields", &redacted_fields)
            .finish()
    }
}

impl fmt::Display for SecretEntry {
    /// Formats a human-readable summary without exposing secret values,
    /// provider strings, or scope URIs.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let provider_display = if self.provider.is_empty() {
            ""
        } else {
            "[REDACTED]"
        };
        write!(
            f,
            "Secret(name={:?}, type={:?}, provider={:?}, scopes={}, fields={})",
            self.name,
            self.secret_type,
            provider_display,
            self.scopes.len(),
            self.fields.len()
        )
    }
}

/// Credential storage supplied by the extension.
///
/// The extension C API does not expose native secret storage. Use an
/// extension-owned source for credentials. [`list_duckdb_secrets`] reads
/// catalog metadata through SQL.
///
///
/// # Thread safety
///
/// Implementations must be safe to call from multiple threads. `DuckDB` may
/// invoke extension callbacks concurrently.
///
/// # Security
///
/// Implementations should:
/// - Never log secret field values (use [`SecretEntry::field_keys`] for
///   diagnostics).
/// - Ensure that `remove_secret` zeroizes the secret data, not just
///   removes the reference.
/// - Minimize the lifetime of [`SecretEntry`] clones.
pub trait SecretsManager: Send + Sync {
    /// Retrieves a secret by name and type.
    ///
    /// Returns `None` if no matching secret exists.
    fn get_secret(&self, name: &str, secret_type: &str) -> Option<SecretEntry>;

    /// Lists all secrets, optionally filtered by type.
    ///
    /// If `secret_type` is `None`, all secrets are returned.
    ///
    /// # Security note
    ///
    /// The returned entries contain full secret values. Callers should avoid
    /// storing or logging the result. For diagnostics, iterate and use
    /// [`SecretEntry::field_keys`] instead of [`SecretEntry::get_field`].
    fn list_secrets(&self, secret_type: Option<&str>) -> Vec<SecretEntry>;

    /// Lists redacted metadata for all secrets (optionally filtered by type)
    /// without returning credential values, providers, or scope URIs (`SEC-04`).
    ///
    /// Implementors holding secrets in memory should override this method to
    /// build [`SecretMetadata`] directly without cloning secret values. The
    /// default implementation delegates to [`list_secrets`][Self::list_secrets]
    /// and immediately drops (zeroizing) the cloned entries.
    fn list_secret_metadata(&self, secret_type: Option<&str>) -> Vec<SecretMetadata> {
        self.list_secrets(secret_type)
            .into_iter()
            .map(|entry| entry.metadata())
            .collect()
    }

    /// Removes a secret by name and type.
    ///
    /// Returns `true` if the secret was found and removed, `false` otherwise.
    /// Implementations should zeroize the secret data before deallocation.
    fn remove_secret(&self, name: &str, secret_type: &str) -> bool;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_entry_builder() {
        let entry = SecretEntry::new("test", "bearer")
            .with_provider("config")
            .with_scope("https://api.example.com")
            .with_field("token", "abc123")
            .with_field("refresh_token", "xyz789");

        assert_eq!(entry.name(), "test");
        assert_eq!(entry.secret_type(), "bearer");
        assert_eq!(entry.provider(), "config");
        assert_eq!(entry.scope(), "https://api.example.com");
        assert_eq!(entry.get_field("token"), Some("abc123"));
        assert_eq!(entry.get_field("refresh_token"), Some("xyz789"));
        assert_eq!(entry.get_field("nonexistent"), None);
        assert_eq!(entry.field_count(), 2);
        assert!(!entry.is_empty());
    }

    #[test]
    fn zeroizing_an_entry_clears_every_buffer_it_owns() {
        // `Drop` runs exactly this, and the crate advertises zeroize-on-drop as
        // a security property — so it is worth an assertion rather than a
        // reading of the code.
        let mut entry = SecretEntry::new("test", "bearer")
            .with_provider("config")
            .with_scope("https://api.example.com")
            .with_field("token", "abc123");

        entry.zeroize_in_place();

        assert_eq!(entry.field_count(), 0, "fields must be drained");
        assert_eq!(entry.get_field("token"), None);
        assert_eq!(entry.provider(), "", "provider must be overwritten");
        assert_eq!(entry.scope(), "", "scope must be overwritten");
    }

    #[test]
    fn secret_entry_new_defaults() {
        let entry = SecretEntry::new("s", "s3");
        assert_eq!(entry.provider(), "");
        assert_eq!(entry.scope(), "");
        assert!(entry.is_empty());
        assert_eq!(entry.field_count(), 0);
    }

    #[test]
    #[allow(
        clippy::redundant_clone,
        reason = "test explicitly exercises SecretEntry::clone"
    )]
    fn secret_entry_clone() {
        let e1 = SecretEntry::new("a", "b").with_field("k", "v");
        let e2 = e1.clone();
        assert_eq!(e2.name(), "a");
        assert_eq!(e2.get_field("k"), Some("v"));
    }

    #[test]
    fn debug_redacts_field_values() {
        let entry =
            SecretEntry::new("api_key", "bearer").with_field("token", "super-secret-value-12345");

        let debug_output = format!("{entry:?}");

        // The actual secret value must NOT appear in debug output.
        assert!(
            !debug_output.contains("super-secret-value-12345"),
            "Debug output must not contain secret values: {debug_output}"
        );
        // The field key SHOULD appear (it's metadata, not the secret).
        assert!(
            debug_output.contains("token"),
            "Debug should show field keys"
        );
        // The redaction marker should appear.
        assert!(
            debug_output.contains("[REDACTED]"),
            "Debug should show [REDACTED] for values"
        );
    }

    #[test]
    fn debug_redacts_the_scope_and_provider_that_drop_treats_as_sensitive() {
        let entry = SecretEntry::new("n", "s3")
            .with_provider("secret-provider")
            .with_scope("s3://private-bucket/");
        let debug = format!("{entry:?}");
        assert!(!debug.contains("private-bucket"), "{debug}");
        assert!(!debug.contains("secret-provider"), "{debug}");
        assert!(debug.contains("scope: \"[REDACTED]\""), "{debug}");
        assert!(debug.contains("provider: \"[REDACTED]\""), "{debug}");
        let display = format!("{entry}");
        assert!(!display.contains("secret-provider"), "{display}");
        assert!(display.contains("[REDACTED]"), "{display}");
        // An unset scope/provider is not dressed up as a redacted one.
        let bare = format!("{:?}", SecretEntry::new("n", "s3"));
        assert!(bare.contains("scope: \"\""), "{bare}");
        assert!(bare.contains("provider: \"\""), "{bare}");
    }

    #[test]
    fn replacing_a_field_provider_or_scope_keeps_only_the_new_value() {
        let entry = SecretEntry::new("n", "t")
            .with_field("token", "old")
            .with_field("token", "new")
            .with_field("other", "x")
            .with_provider("p1")
            .with_provider("p2")
            .with_scope("s1")
            .with_scope("s2");
        assert_eq!(entry.get_field("token"), Some("new"));
        assert_eq!(entry.get_field("other"), Some("x"));
        assert_eq!(entry.field_count(), 2);
        assert_eq!(entry.provider(), "p2");
        assert_eq!(entry.scope(), "s2");
    }

    #[test]
    fn display_does_not_leak_values() {
        let entry =
            SecretEntry::new("api_key", "bearer").with_field("token", "super-secret-value-12345");

        let display_output = format!("{entry}");

        assert!(
            !display_output.contains("super-secret-value-12345"),
            "Display must not contain secret values: {display_output}"
        );
        assert!(
            display_output.contains("api_key"),
            "Display should show the secret name"
        );
    }

    #[test]
    fn field_keys_returns_keys_only() {
        let entry = SecretEntry::new("x", "y")
            .with_field("token", "secret1")
            .with_field("key_id", "secret2");

        let keys = entry.field_keys();
        assert_eq!(keys.len(), 2);
        assert!(keys.contains(&"token"));
        assert!(keys.contains(&"key_id"));
    }

    #[test]
    fn drop_zeroizes_field_values() {
        // We cannot observe memory after drop, but we can verify that
        // `zeroize_string` really overwrote the buffer rather than just
        // shortening the string.
        let mut s = String::from("sensitive-data-here");
        let len = s.len();

        zeroize_string(&mut s);
        assert!(s.is_empty(), "String should be empty after zeroize");

        // Look at the buffer *through the String*, after the mutation. Taking
        // `s.as_ptr()` beforehand and reading it here would be a stale
        // borrow: `zeroize_string`'s `&mut` retag invalidates it, which Miri
        // reports as undefined behaviour under Stacked Borrows and which the
        // compiler is free to reorder around.
        //
        // `clear()` does not deallocate, so bytes `0..len` are still allocated
        // and still initialised — by zeroes, if the function did its job.
        // SAFETY: `len <= capacity` (the string only shrank), and every byte in
        // that range was initialised before `clear()` and overwritten with 0,
        // which is valid UTF-8. `set_len(0)` restores the invariant before the
        // borrow ends.
        unsafe {
            let buf = s.as_mut_vec();
            assert!(len <= buf.capacity());
            buf.set_len(len);
            assert!(
                buf.iter().all(|&b| b == 0),
                "All bytes should be zero after zeroize"
            );
            buf.set_len(0);
        }
    }

    #[test]
    fn zeroize_empty_string_is_safe() {
        let mut s = String::new();
        zeroize_string(&mut s);
        assert_eq!(s, "");
    }

    struct InMemorySecrets {
        entries: Vec<SecretEntry>,
    }

    impl SecretsManager for InMemorySecrets {
        fn get_secret(&self, name: &str, secret_type: &str) -> Option<SecretEntry> {
            self.entries
                .iter()
                .find(|e| e.name() == name && e.secret_type() == secret_type)
                .cloned()
        }

        fn list_secrets(&self, secret_type: Option<&str>) -> Vec<SecretEntry> {
            self.entries
                .iter()
                .filter(|e| secret_type.is_none() || secret_type == Some(e.secret_type()))
                .cloned()
                .collect()
        }

        fn remove_secret(&self, _name: &str, _secret_type: &str) -> bool {
            false
        }
    }

    #[test]
    fn in_memory_secrets_manager() {
        let mgr = InMemorySecrets {
            entries: vec![
                SecretEntry::new("api_key", "bearer").with_field("token", "t1"),
                SecretEntry::new("bucket", "s3").with_field("key_id", "k1"),
            ],
        };

        assert!(mgr.get_secret("api_key", "bearer").is_some());
        assert!(mgr.get_secret("api_key", "s3").is_none());
        assert!(mgr.get_secret("missing", "bearer").is_none());

        let all = mgr.list_secrets(None);
        assert_eq!(all.len(), 2);

        let s3_only = mgr.list_secrets(Some("s3"));
        assert_eq!(s3_only.len(), 1);
        assert_eq!(s3_only[0].name(), "bucket");
    }

    #[test]
    fn secrets_manager_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<InMemorySecrets>();
    }

    #[test]
    fn secret_entry_empty_name_and_type() {
        let entry = SecretEntry::new("", "");
        assert_eq!(entry.name(), "");
        assert_eq!(entry.secret_type(), "");
    }

    #[test]
    fn with_field_overwrites_existing_key() {
        let entry = SecretEntry::new("s", "t")
            .with_field("token", "old-value")
            .with_field("token", "new-value");
        assert_eq!(entry.get_field("token"), Some("new-value"));
        assert_eq!(entry.field_count(), 1);
    }

    #[test]
    fn debug_redacts_empty_field_value() {
        let entry = SecretEntry::new("s", "t").with_field("key", "");
        let debug = format!("{entry:?}");
        // Even empty field values must be redacted in debug output
        assert!(debug.contains("[REDACTED]"));
        assert!(debug.contains("key"));
    }

    #[test]
    fn display_shows_field_count_not_values() {
        let entry = SecretEntry::new("s", "t")
            .with_field("a", "secret1")
            .with_field("b", "secret2")
            .with_field("c", "secret3");
        let display = format!("{entry}");
        assert!(display.contains("fields=3"));
        assert!(!display.contains("secret1"));
        assert!(!display.contains("secret2"));
        assert!(!display.contains("secret3"));
    }

    /// Reads back the bytes `zeroize_string` wrote.
    ///
    /// Every pointer into the buffer is derived **after** `zeroize_string`
    /// returns. Taking one beforehand — from `&s` *or* from `&mut s` — and
    /// reading it afterwards is undefined behaviour under Stacked Borrows,
    /// because the `&mut` retag inside `zeroize_string` pops the earlier tag off
    /// the borrow stack. Miri catches exactly this; the CI `miri` job exists
    /// because two earlier versions of this helper did not.
    fn zeroize_and_read_back(text: &str) -> Vec<u8> {
        let mut s = String::from(text);
        let len = s.len();
        zeroize_string(&mut s);
        assert_eq!(s, "");
        assert!(s.capacity() >= len, "the buffer must not have been freed");
        // SAFETY: `clear()` sets the length to zero without deallocating, so
        // bytes `0..len` are still allocated and still initialised — with
        // zeroes, if the function did its job. NUL is valid UTF-8, and
        // `set_len(0)` restores the String's invariant before the borrow ends.
        let bytes = unsafe {
            let buf = s.as_mut_vec();
            buf.set_len(len);
            let copy = buf.clone();
            buf.set_len(0);
            copy
        };
        drop(s);
        bytes
    }

    #[test]
    fn zeroize_string_with_special_characters() {
        let bytes = zeroize_and_read_back("p@$$w0rd!#%^&*()_+-=[]{}|;':\",./<>?");
        assert_ne!(bytes, [] as [u8; 0]);
        assert!(bytes.iter().all(|&b| b == 0));
    }

    #[test]
    fn zeroize_string_with_unicode() {
        let bytes = zeroize_and_read_back("pässwörd🔑秘密");
        assert!(bytes.len() > "pässwörd🔑秘密".chars().count(), "multi-byte");
        assert!(bytes.iter().all(|&b| b == 0));
    }

    #[test]
    fn drop_zeroizes_metadata_fields() {
        // Verify that provider and scopes are zeroized on drop
        let mut entry = SecretEntry::new("name", "type")
            .with_provider("my-provider")
            .with_scopes(["https://example.com", "s3://my-bucket/"]);

        entry.zeroize_in_place();
        assert_eq!(entry.provider(), "");
        assert_eq!(entry.scope(), "");
        assert_eq!(entry.scopes(), &[] as &[String]);
    }

    #[test]
    fn strict_scope_matching_blocks_host_port_path_and_traversal_spoofing() {
        // URI host boundary
        assert!(scope_matches(
            "https://api.example.com",
            "https://api.example.com"
        ));
        assert!(scope_matches(
            "https://api.example.com",
            "HTTPS://API.EXAMPLE.COM/v1/items"
        ));
        assert!(scope_matches(
            "https://api.example.com",
            "https://api.example.com?token=1"
        ));
        assert!(!scope_matches(
            "https://api.example.com",
            "https://api.example.com.evil.org/v1"
        ));
        assert!(!scope_matches(
            "https://api.example.com",
            "https://api.example.com:8443/v1"
        ));

        // Scheme-wide scope
        assert!(scope_matches("s3://", "s3://any-bucket/file.parquet"));
        assert!(!scope_matches("s3://", "https://any-bucket/file.parquet"));

        // URI path segment boundary
        assert!(scope_matches("s3://bucket/prod", "s3://bucket/prod"));
        assert!(scope_matches(
            "s3://bucket/prod",
            "s3://bucket/prod/file.parquet"
        ));
        assert!(!scope_matches(
            "s3://bucket/prod",
            "s3://bucket/prod_evil/file.parquet"
        ));
        assert!(!scope_matches(
            "s3://bucket/prod",
            "s3://bucket/prod/../private/file.parquet"
        ));

        // URI query & fragment boundaries
        assert!(scope_matches(
            "https://api.example.com/v1",
            "https://api.example.com/v1?key=val"
        ));
        assert!(scope_matches(
            "https://api.example.com/v1",
            "https://api.example.com/v1#section"
        ));
        assert!(!scope_matches(
            "https://api.example.com/v1",
            "https://api.example.com/v1x"
        ));

        // Local filesystem path boundary
        assert!(scope_matches("/data/prod", "/data/prod"));
        assert!(scope_matches("/data/prod", "/data/prod/a.parquet"));
        assert!(scope_matches("/data/prod/", "/data/prod/a.parquet"));
        assert!(scope_matches(r"C:\data\", r"C:\data\a.parquet"));
        assert!(!scope_matches("/data/prod", "/data/prod2/a.parquet"));
        assert!(!scope_matches("/data/prod", "/data/prod/../secret"));
        assert!(!scope_matches("/data/prod", "s3://data/prod"));

        // Multi-scope SecretEntry & empty-scope filtering
        let entry =
            SecretEntry::new("multi", "s3").with_scopes(["s3://bucket-a/team", "s3://bucket-b/"]);
        assert_eq!(entry.scopes().len(), 2);
        assert!(entry.matches_scope("s3://bucket-a/team/data.parquet"));
        assert!(entry.matches_scope("s3://bucket-b/any/path"));
        assert!(!entry.matches_scope("s3://bucket-a/team2/data.parquet"));
        assert!(!entry.matches_scope("s3://bucket-c/data.parquet"));

        let added = SecretEntry::new("added", "s3")
            .add_scope("")
            .add_scope("s3://bucket-z/");
        assert_eq!(added.scopes(), &["s3://bucket-z/"]);
    }

    #[test]
    fn checked_scopes_distinguish_global_and_scoped_entries() {
        let new = || SecretEntry::new("demo", "s3");
        let path = "s3://bucket/a";
        for scopes in [["", path], [path, ""]] {
            let err = new().try_with_scopes(scopes).unwrap_err();
            assert!(err.as_str().contains("cannot mix"));
            assert!(!err.as_str().contains(path));
            assert_eq!(new().with_scopes(scopes).scopes(), &[path]);
        }
        for scopes in [vec![], vec![""], vec!["", ""]] {
            let global = new().with_scope(path).try_with_scopes(scopes).unwrap();
            assert!(global.matches_scope("s3://other"));
        }
        let scoped = new().try_with_scopes([path, "s3://second"]).unwrap();
        assert!(scoped.matches_scope("s3://second/b"));
        assert!(!scoped.matches_scope("s3://other"));
        assert!(scoped.matches_scope("s3://BUCKET/a/b"));
        assert!(scoped.matches_scope("s3://bucket/a?q"));
        assert!(!scoped.matches_scope("s3://bucket/abc"));
        assert!(scoped.matches_scope("s3://bucket/a/%2e%2e/b"));
        assert!(!scoped.matches_scope("s3://bucket/a/../b"));
    }

    #[test]
    fn redacted_metadata_omits_values_provider_and_scopes() {
        let mgr = InMemorySecrets {
            entries: vec![SecretEntry::new("api_key", "bearer")
                .with_provider("vault-secret")
                .with_scopes(["https://private.internal"])
                .with_field("token", "top-secret-token")],
        };
        let meta = mgr.list_secret_metadata(None);
        assert_eq!(meta.len(), 1);
        assert_eq!(meta[0].name, "api_key");
        assert_eq!(meta[0].secret_type, "bearer");
        assert_eq!(meta[0].field_keys, vec!["token".to_string()]);
        assert_eq!(meta[0].scope_count, 1);
        let dbg = format!("{:?}", meta[0]);
        assert!(!dbg.contains("top-secret-token"), "{dbg}");
        assert!(!dbg.contains("vault-secret"), "{dbg}");
        assert!(!dbg.contains("private.internal"), "{dbg}");
    }

    #[test]
    fn list_secrets_with_no_matching_type() {
        let mgr = InMemorySecrets {
            entries: vec![SecretEntry::new("a", "bearer").with_field("token", "t1")],
        };
        let result = mgr.list_secrets(Some("s3"));
        assert!(result.is_empty());
    }

    #[test]
    fn remove_secret_returns_false() {
        let mgr = InMemorySecrets {
            entries: vec![SecretEntry::new("a", "b")],
        };
        assert!(!mgr.remove_secret("a", "b"));
    }

    #[test]
    fn secret_entry_many_fields() {
        let mut entry = SecretEntry::new("s", "t");
        for i in 0..100 {
            entry = entry.with_field(format!("key_{i}"), format!("value_{i}"));
        }
        assert_eq!(entry.field_count(), 100);
        assert_eq!(entry.get_field("key_50"), Some("value_50"));
        assert_eq!(entry.field_keys().len(), 100);
    }
}
