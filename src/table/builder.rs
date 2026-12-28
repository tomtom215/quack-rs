// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Builder for registering `DuckDB` table functions.
//!
//! Table functions are the backbone of "real" `DuckDB` extensions: they are
//! SELECT-able, support projection pushdown, named parameters, and can
//! produce arbitrary output schemas determined at query-parse time.
//!
//! # Table function lifecycle
//!
//! ```text
//! 1. bind       — parse args, declare output columns, optionally set cardinality hint
//! 2. init       — allocate global scan state (shared across threads)
//! 3. local_init — allocate per-thread scan state (optional; parallelism itself
//!    comes from `InitInfo::set_max_threads` in `init`)
//! 4. scan       — fill one output chunk; set chunk size to 0 when exhausted
//! ```
//!
//! # Example: A constant table function
//!
//! ```rust,no_run
//! use quack_rs::table::{TableFunctionBuilder, FfiBindData, FfiInitData};
//! use quack_rs::types::TypeId;
//! use libduckdb_sys::{
//!     duckdb_bind_info, duckdb_init_info, duckdb_function_info,
//!     duckdb_data_chunk, duckdb_data_chunk_set_size,
//! };
//!
//! struct Config { limit: u64 }
//! struct State  { emitted: u64 }
//!
//! unsafe extern "C" fn bind(info: duckdb_bind_info) {
//!     unsafe {
//!         // Declare the output schema.
//!         quack_rs::table::BindInfo::new(info)
//!             .add_result_column("n", TypeId::BigInt);
//!         // Store bind-time configuration.
//!         FfiBindData::<Config>::set(info, Config { limit: 100 });
//!     }
//! }
//!
//! unsafe extern "C" fn init(info: duckdb_init_info) {
//!     unsafe { FfiInitData::<State>::set(info, State { emitted: 0 }); }
//! }
//!
//! unsafe extern "C" fn scan(info: duckdb_function_info, output: duckdb_data_chunk) {
//!     // scan logic
//! }
//!
//! // fn register(con: libduckdb_sys::duckdb_connection) -> Result<(), quack_rs::error::ExtensionError> {
//! //     unsafe {
//! //         TableFunctionBuilder::new("my_table_fn")
//! //             .bind(bind)
//! //             .init(init)
//! //             .scan(scan)
//! //             .register(con)
//! //     }
//! // }
//! ```

use std::ffi::CString;
use std::os::raw::c_void;

use libduckdb_sys::{
    duckdb_bind_info, duckdb_connection, duckdb_create_table_function, duckdb_data_chunk,
    duckdb_destroy_table_function, duckdb_function_info, duckdb_init_info,
    duckdb_register_table_function, duckdb_table_function,
    duckdb_table_function_add_named_parameter, duckdb_table_function_add_parameter,
    duckdb_table_function_set_bind, duckdb_table_function_set_extra_info,
    duckdb_table_function_set_function, duckdb_table_function_set_init,
    duckdb_table_function_set_local_init, duckdb_table_function_set_name,
    duckdb_table_function_supports_projection_pushdown, DuckDBSuccess,
};

use crate::error::ExtensionError;
use crate::sql_ident::validate_function_name;
use crate::types::logical_type::SlotCheck;
use crate::types::{LogicalType, TypeId};

/// The bind callback: declare output columns, read parameters, store bind data.
pub type BindFn = unsafe extern "C" fn(info: duckdb_bind_info);

/// The init callback: allocate global scan state.
pub type InitFn = unsafe extern "C" fn(info: duckdb_init_info);

/// The scan callback: fill one output chunk; set chunk size to 0 when done.
pub type ScanFn = unsafe extern "C" fn(info: duckdb_function_info, output: duckdb_data_chunk);

/// The extra-info destructor callback: called by `DuckDB` to free function-level extra data.
pub type ExtraDestroyFn = unsafe extern "C" fn(data: *mut c_void);

/// A named parameter specification: (name, type).
enum NamedParam {
    Simple {
        name: CString,
        type_id: TypeId,
    },
    Logical {
        name: CString,
        logical_type: LogicalType,
    },
}

/// Builder for registering a `DuckDB` table function.
///
/// Table functions are the most powerful extension type — they can return
/// arbitrary result schemas, support named parameters, projection pushdown,
/// and parallel execution.
///
/// # Required fields
///
/// - [`bind`][TableFunctionBuilder::bind]: must be set.
/// - [`init`][TableFunctionBuilder::init]: must be set.
/// - [`scan`][TableFunctionBuilder::scan]: must be set.
///
/// # Optional features
///
/// - [`param`][TableFunctionBuilder::param]: positional parameters.
/// - [`named_param`][TableFunctionBuilder::named_param]: named parameters (`name := value`).
/// - [`local_init`][TableFunctionBuilder::local_init]: per-thread scan state. It does not by
///   itself make the scan parallel; [`InitInfo::set_max_threads`][crate::table::InitInfo::set_max_threads] does.
/// - [`projection_pushdown`][TableFunctionBuilder::projection_pushdown]: hint projection info to `DuckDB`.
/// - [`extra_info`][TableFunctionBuilder::extra_info]: function-level data available in all callbacks.
#[must_use]
pub struct TableFunctionBuilder {
    name: CString,
    params: Vec<TypeId>,
    logical_params: Vec<(usize, LogicalType)>,
    named_params: Vec<NamedParam>,
    bind: Option<BindFn>,
    init: Option<InitFn>,
    local_init: Option<InitFn>,
    scan: Option<ScanFn>,
    projection_pushdown: bool,
    /// Set by [`TypedTableFunctionBuilder::build`][crate::table::TypedTableFunctionBuilder::build]:
    /// the scan is a typed closure, which cannot follow a projection.
    typed: bool,
    /// The first of `bind`, `init`, `local_init`, `scan` or `extra_info` set
    /// after `typed`: the typed trampolines rely on each other and on their
    /// `extra_info`, so replacing one is refused at registration.
    replaced_after_typed: Option<&'static str>,
    extra_info: Option<crate::extra_info::ExtraInfo>,
}

impl TableFunctionBuilder {
    /// Creates a new builder for a table function with the given name.
    ///
    /// # Panics
    ///
    /// Panics if `name` contains an interior null byte.
    pub fn new(name: &str) -> Self {
        Self {
            name: CString::new(name).expect("function name must not contain null bytes"),
            params: Vec::new(),
            logical_params: Vec::new(),
            named_params: Vec::new(),
            bind: None,
            init: None,
            local_init: None,
            scan: None,
            projection_pushdown: false,
            typed: false,
            replaced_after_typed: None,
            extra_info: None,
        }
    }

    /// Creates a new builder with function name validation.
    ///
    /// # Errors
    ///
    /// Returns `ExtensionError` if the name is invalid.
    pub fn try_new(name: &str) -> Result<Self, ExtensionError> {
        validate_function_name(name)?;
        let c_name = CString::new(name)
            .map_err(|_| ExtensionError::new("function name contains interior null byte"))?;
        Ok(Self {
            name: c_name,
            params: Vec::new(),
            logical_params: Vec::new(),
            named_params: Vec::new(),
            bind: None,
            init: None,
            local_init: None,
            scan: None,
            projection_pushdown: false,
            typed: false,
            replaced_after_typed: None,
            extra_info: None,
        })
    }

    /// Returns the function name.
    ///
    /// Useful for introspection and for `MockRegistrar` (in `quack-rs-tools`).
    pub fn name(&self) -> &str {
        self.name.to_str().unwrap_or("")
    }

    /// Whether [`projection_pushdown`][Self::projection_pushdown] was enabled.
    ///
    /// The typed builder refuses a raw builder that has it on; see
    /// [`TypedTableFunctionBuilder::build`][crate::table::TypedTableFunctionBuilder::build].
    pub(crate) const fn projection_pushdown_enabled(&self) -> bool {
        self.projection_pushdown
    }

    /// Typed callbacks own the payload and cannot supply raw local state.
    pub(super) fn check_typed_payload(&self) -> Result<(), ExtensionError> {
        let conflict = if self.extra_info.is_some() {
            "extra_info"
        } else if self.local_init.is_some() {
            "local_init"
        } else {
            return Ok(());
        };
        Err(ExtensionError::new(format!(
            "typed table function '{}': remove {conflict} before with_state/with_bind_init or use the raw builder",
            self.name()
        )))
    }

    /// Records `what` if the builder is already wired to typed closures.
    const fn note_replacement(&mut self, what: &'static str) {
        if self.typed && self.replaced_after_typed.is_none() {
            self.replaced_after_typed = Some(what);
        }
    }

    /// Marks the builder as wired to a typed scan closure, so that
    /// [`check_parts`][Self::check_parts] refuses projection pushdown switched
    /// on after [`TypedTableFunctionBuilder::build`][crate::table::TypedTableFunctionBuilder::build].
    pub(crate) const fn mark_typed(mut self) -> Self {
        self.typed = true;
        self
    }

    /// Adds a positional parameter with the given type.
    pub fn param(mut self, type_id: TypeId) -> Self {
        self.params.push(type_id);
        self
    }

    /// Adds a positional parameter with a complex [`LogicalType`].
    ///
    /// Use this for parameterized types that [`TypeId`] cannot express, such as
    /// `LIST(BIGINT)`, `MAP(VARCHAR, INTEGER)`, or `STRUCT(...)`.
    #[cfg_attr(test, mutants::skip)] // position arithmetic tested via E2E (requires DuckDB runtime)
    pub fn param_logical(mut self, logical_type: LogicalType) -> Self {
        let position = self.params.len() + self.logical_params.len();
        self.logical_params.push((position, logical_type));
        self
    }

    /// Adds a named parameter (e.g., `my_fn(path := 'data.csv')`).
    ///
    /// Names must be unique ignoring ASCII case across both named setters.
    /// Named parameters are accessed in the bind callback via
    /// `duckdb_bind_get_named_parameter`.
    ///
    /// # Panics
    ///
    /// Panics if `name` contains an interior null byte.
    pub fn named_param(mut self, name: &str, type_id: TypeId) -> Self {
        self.named_params.push(NamedParam::Simple {
            name: CString::new(name).expect("parameter name must not contain null bytes"),
            type_id,
        });
        self
    }

    /// Adds a named parameter with a complex [`LogicalType`].
    ///
    /// Use this for parameterized types that [`TypeId`] cannot express.
    ///
    /// # Panics
    ///
    /// Panics if `name` contains an interior null byte.
    pub fn named_param_logical(mut self, name: &str, logical_type: LogicalType) -> Self {
        self.named_params.push(NamedParam::Logical {
            name: CString::new(name).expect("parameter name must not contain null bytes"),
            logical_type,
        });
        self
    }

    /// Sets the bind callback.
    ///
    /// The bind callback is called once at query-parse time. It must:
    /// - Declare all output columns via [`crate::table::BindInfo::add_result_column`].
    /// - Optionally read parameters and store bind data via [`crate::table::FfiBindData::set`].
    ///
    /// # At least one column
    ///
    /// A bind that returns without declaring a column (and without calling
    /// [`BindInfo::set_error`][crate::table::BindInfo::set_error]) makes
    /// `DuckDB` fail the query with an `INTERNAL Error` — "Table function must
    /// return at least one column", with a C++ stack trace
    /// (`src/planner/binder/tableref/bind_table_function.cpp`). A raw callback
    /// cannot be checked after it returns, so report the problem yourself with
    /// `set_error`. The [typed builder][crate::table::TypedTableFunctionBuilder]
    /// does this for you.
    pub fn bind(mut self, f: BindFn) -> Self {
        self.note_replacement("bind");
        self.bind = Some(f);
        self
    }

    /// Sets the global init callback.
    ///
    /// Called once per query. Use [`crate::table::FfiInitData::set`] to store global scan state.
    pub fn init(mut self, f: InitFn) -> Self {
        self.note_replacement("init");
        self.init = Some(f);
        self
    }

    /// Sets the per-thread local init callback (optional).
    ///
    /// When set, `DuckDB` calls this once per worker thread that runs the scan.
    /// Use [`crate::table::FfiLocalInitData::set`] to store thread-local scan state.
    ///
    /// Setting a local init does **not** make the scan parallel. `DuckDB`
    /// schedules at most `MaxThreads` scanners, and a C API table function's
    /// `MaxThreads` is exactly what the global init passed to
    /// [`InitInfo::set_max_threads`][crate::table::InitInfo::set_max_threads] —
    /// 1 when it was never called (`src/main/capi/table_function-c.cpp`,
    /// `CTableGlobalInitData::MaxThreads`). Parallelism needs `set_max_threads`
    /// above 1; `local_init` only gives each of those threads its own state.
    pub fn local_init(mut self, f: InitFn) -> Self {
        self.note_replacement("local_init");
        self.local_init = Some(f);
        self
    }

    /// Sets the scan callback.
    ///
    /// Called repeatedly until all rows are produced. Set the output chunk's size
    /// to `0` (via `duckdb_data_chunk_set_size(output, 0)`) to signal end of stream.
    pub fn scan(mut self, f: ScanFn) -> Self {
        self.note_replacement("scan");
        self.scan = Some(f);
        self
    }

    /// Enables or disables projection pushdown support (default: disabled).
    ///
    /// When enabled, `DuckDB` informs the `init` callback which columns were
    /// requested. Use `duckdb_init_get_column_count` and `duckdb_init_get_column_index`
    /// in your init callback to skip producing unrequested columns.
    ///
    /// A builder returned by
    /// [`TypedTableFunctionBuilder::build`][crate::table::TypedTableFunctionBuilder::build]
    /// is refused at registration with pushdown on: its scan closure cannot
    /// see the projection.
    pub const fn projection_pushdown(mut self, enable: bool) -> Self {
        self.projection_pushdown = enable;
        self
    }

    /// Sets function-level extra info shared across all callbacks.
    ///
    /// This data is available via `duckdb_function_get_extra_info` and
    /// `duckdb_bind_get_extra_info` in all callbacks. The `destroy` callback
    /// is called by `DuckDB` when the function is dropped.
    ///
    /// # Safety
    ///
    /// - `data` must remain valid until `DuckDB` calls `destroy`. The typical
    ///   pattern is to box your data: `Box::into_raw(Box::new(my_data)).cast()`.
    /// - The pointee must be `Send + Sync`. `DuckDB` hands the same pointer to
    ///   bind, init and scan on whichever threads run them — several at once
    ///   when queries run concurrently or the scan is parallel
    ///   ([`InitInfo::set_max_threads`][crate::table::InitInfo::set_max_threads]
    ///   above 1) — and `destroy` runs on whichever thread releases the
    ///   function. Shared mutable state behind the pointer needs a `Mutex` or
    ///   atomics.
    /// - `destroy` must not panic; wrap its body in
    ///   [`catch_ffi_panic`][crate::callback::catch_ffi_panic].
    /// - The pointee must be the type the installed callbacks read it as. A
    ///   builder from
    ///   [`TypedTableFunctionBuilder::build`][crate::table::TypedTableFunctionBuilder::build]
    ///   carries its own `extra_info`; replacing it is refused at registration.
    pub unsafe fn extra_info(mut self, data: *mut c_void, destroy: ExtraDestroyFn) -> Self {
        self.note_replacement("extra_info");
        // SAFETY: forwarded from this method's own contract.
        self.extra_info = Some(unsafe { crate::extra_info::ExtraInfo::new(data, Some(destroy)) });
        self
    }

    /// Registers the table function on the given connection.
    ///
    /// # A name can be registered once
    ///
    /// `duckdb_register_table_function` adds the function to the system
    /// catalog, which keys table functions by name, and the C API has no table
    /// function *sets*, so there is no way to add an overload to a name that
    /// exists: the existing entry keeps answering. What the call reports about
    /// the duplicate differs by release — v1.5.x asks for `ALTER_ON_CONFLICT`,
    /// which keeps the existing entry, drops the new function and returns
    /// success; v1.4.x leaves the default `ERROR_ON_CONFLICT`, so the catalog
    /// throws and the call fails with no reason to report
    /// (`DuckSchemaEntry::AddEntryInternal`,
    /// `src/catalog/catalog_entry/duck_schema_entry.cpp`). A second `register`
    /// under the same name, a name another extension registered, or a built-in's
    /// name (`range`, `read_csv`) therefore does not take effect either way:
    /// the old function keeps answering. So `register` checks
    /// `duckdb_functions()` first and refuses a name that is already a
    /// table function or table macro in the system catalog (compared
    /// case-insensitively, as `DuckDB` resolves names).
    ///
    /// Registering through the entry point's
    /// [`Connection`](crate::connection::Connection) checks against a snapshot
    /// of the catalog listed on the first registration and kept up to date with
    /// that connection's own registrations, so an extension with many table
    /// functions lists the catalog once per `LOAD` rather than once per
    /// function. Being a one-time copy, the snapshot does not see a table
    /// function registered on the raw connection after it was listed — by
    /// another extension's `LOAD`, or by a direct call to this method — so a
    /// later `register_table` under that name passes the check and is left to
    /// `DuckDB`, which drops it with a success report on v1.5.x and fails the
    /// call with no reason on v1.4.x. The scalar check has the same gap.
    ///
    /// Table functions registered through the C API live only in the
    /// in-memory system catalog and are never written to a database file, so
    /// a name found there is always a live conflict — not a leftover from an
    /// earlier session that the next `LOAD` would trip over.
    ///
    /// The check does not look in user databases. A table macro of the same
    /// name there — `CREATE MACRO f() AS TABLE …`, persisted in the database
    /// file — does not stop the registration, but it shadows the function
    /// for unqualified calls from that database: `SELECT * FROM f()` runs the
    /// macro, and only `system.main.f()` reaches the extension's function.
    /// Refusing here would make the extension fail to load into any database
    /// that happens to hold such a macro, so the name is left to the user.
    ///
    /// # Errors
    ///
    /// Returns `ExtensionError` if:
    /// - The name is already taken (see above), or the check cannot run.
    /// - A parameter or named parameter was given as a bare composite
    ///   [`TypeId`] (`DECIMAL`, `ENUM`, `LIST`, `STRUCT`, `MAP`, `ARRAY`,
    ///   `UNION`); build it as a [`LogicalType`] and use the `*_logical`
    ///   method. The error names the slot.
    /// - The bind, init, or scan callback was not set.
    /// - The builder came from
    ///   [`TypedTableFunctionBuilder::build`][crate::table::TypedTableFunctionBuilder::build]
    ///   and [`projection_pushdown`][Self::projection_pushdown] was switched on,
    ///   or `bind`, `init`, `local_init`, `scan` or `extra_info` replaced,
    ///   afterwards.
    /// - `DuckDB` reports a registration failure.
    ///
    /// # Cost
    ///
    /// Each call lists the catalog once — one scan of `duckdb_functions()`,
    /// tens of milliseconds on `DuckDB` 1.5.x, hardware-dependent.
    /// Registering through the entry point's
    /// [`Connection`](crate::connection::Connection) instead (its
    /// [`Registrar`](crate::connection::Registrar) methods) lists the catalog
    /// once per extension load, so an extension with many table functions
    /// pays for one scan rather than one per function.
    ///
    /// # Safety
    ///
    /// `con` must be a valid, open `duckdb_connection`.
    pub unsafe fn register(self, con: duckdb_connection) -> Result<(), ExtensionError> {
        // SAFETY: forwarded from this method's own contract.
        unsafe { self.register_with(con, None) }
    }

    /// [`register`][Self::register], checking the name against `snapshot`
    /// (listed on first use) instead of listing the catalog for this call.
    ///
    /// # Safety
    ///
    /// As [`register`][Self::register].
    pub(crate) unsafe fn register_with(
        self,
        con: duckdb_connection,
        snapshot: Option<&core::cell::RefCell<Option<super::collision::ExistingTableFunctions>>>,
    ) -> Result<(), ExtensionError> {
        self.validate_offline()?;
        let name = self.name().to_owned();
        // SAFETY: forwarded from this method's own contract.
        unsafe { super::collision::refuse_taken_table_function_name(con, snapshot, &name) }?;
        // SAFETY: forwarded from this method's own contract.
        let handle = unsafe { self.build_handle() }?;

        // Register. DuckDB copies the function; the handle is still ours.
        // SAFETY: `con` is valid per the caller's contract, `handle` is live.
        let result = unsafe { duckdb_register_table_function(con, handle.as_raw()) };

        if result == DuckDBSuccess {
            super::collision::record_registered(snapshot, &name);
            Ok(())
        } else {
            // The name and callbacks were checked above, which leaves two causes
            // in `duckdb_register_table_function` (`table_function-c.cpp`): a
            // parameter type containing `INVALID`, or the catalog throwing. The
            // catalog throws on a duplicate name on v1.4.x only, and the check
            // above cannot rule a duplicate out: a snapshot does not see a table
            // function registered on the raw connection after it was listed. So
            // the aggregate name-clash hint does not apply, and the message must
            // not claim the name is free.
            Err(ExtensionError::new(format!(
                "duckdb_register_table_function failed for '{name}': the C API reports no \
                 reason. The name was not taken when the catalog was last listed, so the \
                 likely cause is an invalid parameter or named-parameter type or, on DuckDB \
                 v1.4.x, a table function of the same name registered on the raw connection \
                 since then (a direct TableFunctionBuilder::register, another extension's \
                 LOAD or an autoload)"
            )))
        }
    }

    /// Returns the simple [`TypeId`] positional parameters added via [`param`][Self::param].
    #[must_use]
    pub fn params(&self) -> &[TypeId] {
        &self.params
    }

    /// Runs every completeness and type validation check that does not require
    /// a live `DuckDB` connection.
    pub fn validate_offline(&self) -> Result<(), ExtensionError> {
        self.check_parts()?;
        self.check_types(LogicalType::check_slot_offline)
    }

    /// The checks that need no `DuckDB` call: the bind, init and scan
    /// callbacks are set, and a builder from
    /// [`TypedTableFunctionBuilder::build`][crate::table::TypedTableFunctionBuilder::build]
    /// has neither projection pushdown on nor a callback or `extra_info`
    /// replaced. `MockRegistrar` (in `quack-rs-tools`) runs them too, so a
    /// builder it accepts is not refused at `LOAD`.
    pub(crate) fn check_parts(&self) -> Result<(), ExtensionError> {
        let mut names = std::collections::HashSet::new();
        for param in &self.named_params {
            let (NamedParam::Simple { name, .. } | NamedParam::Logical { name, .. }) = param;
            if !names.insert(name.as_bytes().to_ascii_lowercase()) {
                return Err(ExtensionError::new(format!(
                    "duplicate named parameter '{}' in table function '{}'",
                    name.to_string_lossy(),
                    self.name()
                )));
            }
        }
        let missing = [
            ("bind", self.bind.is_none()),
            ("init", self.init.is_none()),
            ("scan", self.scan.is_none()),
        ]
        .into_iter()
        .find_map(|(name, absent)| absent.then_some(name));
        if let Some(callback) = missing {
            return Err(ExtensionError::new(format!("{callback} callback not set")));
        }
        if let Some(what) = self.replaced_after_typed {
            return Err(ExtensionError::new(format!(
                "typed table function '{}': {what} was replaced after build(). The typed \
                 bind, init and scan callbacks share state through their extra_info and each \
                 other's data, so replacing one would read one type as another. Build the \
                 function with the raw TableFunctionBuilder instead.",
                self.name()
            )));
        }
        if self.typed && self.projection_pushdown {
            return Err(ExtensionError::new(format!(
                "typed table function '{}': projection_pushdown was enabled after build(). \
                 The typed scan closure writes columns in declaration order and cannot see \
                 the projection, so pushdown would put one column's values under another's \
                 name. Remove projection_pushdown(true), or use the raw TableFunctionBuilder \
                 with InitInfo::projected_column_index.",
                self.name()
            )));
        }
        Ok(())
    }

    /// Refuses a type [`register`][Self::register] refuses before its first
    /// `DuckDB` call; `slot` checks each `TypeId` (see [`SlotCheck`]).
    pub(crate) fn check_types(&self, slot: SlotCheck) -> Result<(), ExtensionError> {
        for (i, id) in self.params.iter().enumerate() {
            slot(*id, &format!("table function parameter {i}"))?;
        }
        for np in &self.named_params {
            if let NamedParam::Simple { name, type_id } = np {
                slot(
                    *type_id,
                    &format!("table function named parameter {}", name.to_string_lossy()),
                )?;
            }
        }
        Ok(())
    }

    /// Builds a configured, unregistered `duckdb_table_function`.
    ///
    /// [`register`][Self::register] is this plus
    /// `duckdb_register_table_function`. The handle is exposed separately
    /// because `COPY … FROM` needs a table function that is *attached to a copy
    /// function* rather than registered on its own — see
    /// `CopyFunctionBuilder::copy_from` (`duckdb-1-5`).
    ///
    /// # Errors
    ///
    /// Returns `ExtensionError` if a parameter type is invalid, if the bind,
    /// init or scan callback was not set, or if projection pushdown was
    /// switched on, or a callback or `extra_info` replaced, after a typed
    /// builder's `build` (see
    /// [`register`][Self::register]).
    ///
    /// # Safety
    ///
    /// The `DuckDB` C API dispatch table must be initialised (it always is
    /// inside an extension).
    pub unsafe fn build_handle(self) -> Result<TableFunctionHandle, ExtensionError> {
        // See `ScalarFunctionBuilder::register` -- validate before allocating.
        self.check_parts()?;
        self.check_types(LogicalType::check_slot)?;
        let bind = self
            .bind
            .ok_or_else(|| ExtensionError::new("bind callback not set"))?;
        let init = self
            .init
            .ok_or_else(|| ExtensionError::new("init callback not set"))?;
        let scan = self
            .scan
            .ok_or_else(|| ExtensionError::new("scan callback not set"))?;

        // SAFETY: creates a new table function handle.
        let func = unsafe { duckdb_create_table_function() };
        if func.is_null() {
            return Err(ExtensionError::new(format!(
                "duckdb_create_table_function returned null for '{}'",
                self.name.to_string_lossy()
            )));
        }
        let mut param_types_for_copy_from: Vec<Option<TypeId>> = Vec::new();

        // SAFETY: func is a valid newly created handle.
        unsafe {
            duckdb_table_function_set_name(func, self.name.as_ptr());
        }

        // Add positional parameters: merge simple TypeId params and complex LogicalType
        // params in the order they were added (tracked by position).
        {
            let mut simple_idx = 0;
            let mut logical_idx = 0;
            let total = self.params.len() + self.logical_params.len();
            for pos in 0..total {
                if logical_idx < self.logical_params.len()
                    && self.logical_params[logical_idx].0 == pos
                {
                    let logical = &self.logical_params[logical_idx].1;
                    // SAFETY: `logical` is a live logical type.
                    param_types_for_copy_from.push(TypeId::try_from_duckdb_type(unsafe {
                        libduckdb_sys::duckdb_get_type_id(logical.as_raw())
                    }));
                    // SAFETY: `func` is the handle `duckdb_create_table_function` returned
                    // above (a fresh `new TableFunction`, table_function-c.cpp) and not yet
                    // handed on or destroyed. `logical` is a `LogicalType` owned by
                    // `self.logical_params`, so its handle is live for this borrow;
                    // `duckdb_table_function_add_parameter` copies it
                    // (`arguments.push_back(*logical_type)`), keeping no pointer.
                    unsafe {
                        duckdb_table_function_add_parameter(func, logical.as_raw());
                    }
                    logical_idx += 1;
                } else if simple_idx < self.params.len() {
                    let lt = LogicalType::new(self.params[simple_idx]);
                    param_types_for_copy_from.push(Some(self.params[simple_idx]));
                    // SAFETY: `func` is the handle `duckdb_create_table_function` returned
                    // above (a fresh `new TableFunction`, table_function-c.cpp) and not yet
                    // handed on or destroyed. `lt` was created just above and is dropped
                    // only after this call; `duckdb_table_function_add_parameter` copies
                    // the type.
                    unsafe {
                        duckdb_table_function_add_parameter(func, lt.as_raw());
                    }
                    simple_idx += 1;
                }
            }
        }

        // Add named parameters.
        for np in &self.named_params {
            match np {
                NamedParam::Simple { name, type_id } => {
                    let lt = LogicalType::new(*type_id);
                    // SAFETY: `func` is the handle `duckdb_create_table_function` returned
                    // above (a fresh `new TableFunction`, table_function-c.cpp) and not yet
                    // handed on or destroyed. `name` is a `CString` (non-null,
                    // NUL-terminated; DuckDB does not null-check it) and `lt` was created
                    // just above; both outlive the call, and
                    // `duckdb_table_function_add_named_parameter` copies both into
                    // `named_parameters`.
                    unsafe {
                        duckdb_table_function_add_named_parameter(func, name.as_ptr(), lt.as_raw());
                    }
                }
                // SAFETY: `func` is the handle `duckdb_create_table_function` returned
                // above (a fresh `new TableFunction`, table_function-c.cpp) and not yet
                // handed on or destroyed. `name` is a `CString` (non-null, NUL-terminated;
                // DuckDB does not null-check it) and `logical_type` is a live `LogicalType`
                // owned by `self.named_params`; `duckdb_table_function_add_named_parameter`
                // copies both.
                NamedParam::Logical { name, logical_type } => unsafe {
                    duckdb_table_function_add_named_parameter(
                        func,
                        name.as_ptr(),
                        logical_type.as_raw(),
                    );
                },
            }
        }

        // Set callbacks.
        // SAFETY: func is valid; callbacks are valid extern "C" fn pointers.
        unsafe {
            duckdb_table_function_set_bind(func, Some(bind));
            duckdb_table_function_set_init(func, Some(init));
            duckdb_table_function_set_function(func, Some(scan));
        }

        // Set optional local init.
        if let Some(local_init) = self.local_init {
            // SAFETY: func is valid; local_init is a valid extern "C" fn pointer.
            unsafe {
                duckdb_table_function_set_local_init(func, Some(local_init));
            }
        }

        // Configure projection pushdown.
        // SAFETY: func is valid.
        unsafe {
            duckdb_table_function_supports_projection_pushdown(func, self.projection_pushdown);
        }

        // Set extra info if provided.
        if let Some(info) = self.extra_info {
            // SAFETY: func is valid; data and destroy are provided by caller.
            unsafe {
                duckdb_table_function_set_extra_info(func, info.data(), info.destroy());
                // DuckDB owns the allocation from here.
                info.mark_transferred();
            }
        }

        Ok(TableFunctionHandle {
            func,
            name: self.name,
            param_types: param_types_for_copy_from,
        })
    }
}

/// A configured `duckdb_table_function` that has not been registered.
///
/// Produced by
/// [`TableFunctionBuilder::build_handle`][TableFunctionBuilder::build_handle].
/// `DuckDB` copies the function when it is registered or attached to a copy
/// function, so this always owns its handle and destroys it on drop.
pub struct TableFunctionHandle {
    func: duckdb_table_function,
    name: CString,
    /// Top-level type ids of the positional parameters, in order.
    ///
    /// Kept because `COPY … FROM` requires exactly one `VARCHAR` parameter and
    /// `DuckDB` reports a violation by doing nothing at all — see
    /// `CopyFunctionBuilder::copy_from` (`duckdb-1-5`).
    param_types: Vec<Option<TypeId>>,
}

impl TableFunctionHandle {
    /// The raw handle. Do not destroy it — this value still owns it.
    #[must_use]
    pub const fn as_raw(&self) -> duckdb_table_function {
        self.func
    }

    /// The function's name.
    #[must_use]
    pub fn name(&self) -> std::borrow::Cow<'_, str> {
        self.name.to_string_lossy()
    }

    /// Top-level type ids of the positional parameters, in declaration order.
    ///
    /// `None` for a type this build of quack-rs has no [`TypeId`] for.
    #[must_use]
    #[cfg_attr(test, mutants::skip)] // covered by tests/ffi_roundtrip.rs, which `--lib` does not run
    pub fn param_types(&self) -> &[Option<TypeId>] {
        &self.param_types
    }
}

impl Drop for TableFunctionHandle {
    #[cfg_attr(test, mutants::skip)] // frees a DuckDB handle; nothing observable without a runtime
    fn drop(&mut self) {
        // SAFETY: `self.func` was created by `duckdb_create_table_function` and
        // is destroyed exactly once. DuckDB copies the function on register and
        // on `set_copy_from_function`, so destroying ours never affects it.
        unsafe { duckdb_destroy_table_function(&raw mut self.func) };
    }
}

impl core::fmt::Debug for TableFunctionHandle {
    #[cfg_attr(test, mutants::skip)] // Debug rendering is not a behavioural contract
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("TableFunctionHandle")
            .field("func", &self.func)
            .field("name", &self.name)
            .field("param_types", &self.param_types)
            .finish()
    }
}

impl core::fmt::Debug for TableFunctionBuilder {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        use crate::debug_repr::Callback;
        f.debug_struct("TableFunctionBuilder")
            .field("name", &self.name)
            .field("params", &self.params)
            .field("logical_params", &self.logical_params.len())
            .field("named_params", &self.named_params.len())
            .field("bind", &Callback::of(&self.bind))
            .field("init", &Callback::of(&self.init))
            .field("local_init", &Callback::of(&self.local_init))
            .field("scan", &Callback::of(&self.scan))
            .field("projection_pushdown", &self.projection_pushdown)
            .field("typed", &self.typed)
            .field("replaced_after_typed", &self.replaced_after_typed)
            .field("extra_info", &Callback::of(&self.extra_info))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builder_stores_name() {
        let b = TableFunctionBuilder::new("my_table_fn");
        assert_eq!(b.name.to_str().unwrap(), "my_table_fn");
    }

    #[test]
    fn builder_stores_params() {
        let b = TableFunctionBuilder::new("f")
            .param(TypeId::Varchar)
            .param(TypeId::BigInt);
        assert_eq!(b.params.len(), 2);
        assert_eq!(b.params[0], TypeId::Varchar);
        assert_eq!(b.params[1], TypeId::BigInt);
    }

    #[test]
    fn builder_stores_named_params() {
        let b = TableFunctionBuilder::new("f")
            .named_param("path", TypeId::Varchar)
            .named_param("limit", TypeId::BigInt);
        assert_eq!(b.named_params.len(), 2);
        match &b.named_params[0] {
            NamedParam::Simple { name, .. } => assert_eq!(name.to_str().unwrap(), "path"),
            NamedParam::Logical { .. } => panic!("expected Simple"),
        }
        match &b.named_params[1] {
            NamedParam::Simple { name, .. } => assert_eq!(name.to_str().unwrap(), "limit"),
            NamedParam::Logical { .. } => panic!("expected Simple"),
        }
    }

    #[test]
    fn builder_stores_callbacks() {
        unsafe extern "C" fn my_bind(_: duckdb_bind_info) {}
        unsafe extern "C" fn my_init(_: duckdb_init_info) {}
        unsafe extern "C" fn my_scan(_: duckdb_function_info, _: duckdb_data_chunk) {}

        let b = TableFunctionBuilder::new("f")
            .bind(my_bind)
            .init(my_init)
            .scan(my_scan);
        assert!(b.bind.is_some());
        assert!(b.init.is_some());
        assert!(b.scan.is_some());
    }

    #[test]
    fn builder_projection_pushdown() {
        let b = TableFunctionBuilder::new("f").projection_pushdown(true);
        assert!(b.projection_pushdown);
    }

    #[test]
    fn try_new_valid_name() {
        assert!(TableFunctionBuilder::try_new("read_csv_ext").is_ok());
    }

    #[test]
    fn try_new_invalid_name() {
        assert!(TableFunctionBuilder::try_new("").is_err());
        assert!(TableFunctionBuilder::try_new("my-func").is_err());
        assert!(TableFunctionBuilder::try_new("1func").is_err());
        // Mixed case is legal: DuckDB ships `formatReadableSize`.
        assert!(TableFunctionBuilder::try_new("MyFunc").is_ok());
    }

    #[test]
    fn try_new_null_byte_rejected() {
        assert!(TableFunctionBuilder::try_new("func\0name").is_err());
    }

    #[test]
    fn offline_params_and_type_validation() {
        unsafe extern "C" fn my_bind(_: duckdb_bind_info) {}
        unsafe extern "C" fn my_init(_: duckdb_init_info) {}
        unsafe extern "C" fn my_scan(_: duckdb_function_info, _: duckdb_data_chunk) {}

        let valid = TableFunctionBuilder::new("f")
            .param(TypeId::BigInt)
            .param(TypeId::Varchar)
            .named_param("limit", TypeId::Integer)
            .bind(my_bind)
            .init(my_init)
            .scan(my_scan);
        assert_eq!(valid.params(), &[TypeId::BigInt, TypeId::Varchar]);
        assert!(valid.validate_offline().is_ok());
        let duplicate = valid.named_param("LIMIT", TypeId::Varchar);
        let err = duplicate.validate_offline().unwrap_err();
        assert!(err.as_str().contains("duplicate named parameter"), "{err}");

        let bad_param = TableFunctionBuilder::new("f")
            .param(TypeId::List)
            .bind(my_bind)
            .init(my_init)
            .scan(my_scan);
        assert!(bad_param.validate_offline().is_err());

        let bad_named = TableFunctionBuilder::new("f")
            .named_param("xs", TypeId::List)
            .bind(my_bind)
            .init(my_init)
            .scan(my_scan);
        assert!(bad_named.validate_offline().is_err());
    }

    // Needs a real `LogicalType`, which needs a live DuckDB. The previous
    // version of this test faked one from `NonNull::dangling()` and then
    // `mem::forget`-ed the whole builder so `Drop` would not hand that address
    // to `duckdb_destroy_logical_type` — a deliberate leak, and an invalid
}
