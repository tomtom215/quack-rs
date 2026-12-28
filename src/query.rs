// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Running SQL from inside an extension.
//!
//! Extensions routinely need to talk SQL to the database that is loading them:
//! checking whether a table exists before registering a replacement scan,
//! creating a helper view or macro, reading a setting, or looking up a secret
//! through `duckdb_secrets()`. The C API exposes all of that
//! (`duckdb_query`, `duckdb_prepare`, `duckdb_bind_*`, `duckdb_fetch_chunk`),
//! but every handle involved has a matching `destroy` that must run exactly once
//! — including on the error paths, which is where hand-written FFI usually leaks.
//!
//! This module wraps those handles in RAII types:
//!
//! | Type | Owns | Released by |
//! |------|------|-------------|
//! | [`QueryResult`] | `duckdb_result` | `duckdb_destroy_result` |
//! | [`OwnedDataChunk`] | `duckdb_data_chunk` | `duckdb_destroy_data_chunk` |
//! | [`PreparedStatement`] | `duckdb_prepared_statement` | `duckdb_destroy_prepare` |
//! | [`OwnedConnection`] | `duckdb_connection` | `duckdb_disconnect` |
//!
//! The types above, and running, preparing, binding and fetching, are in the
//! **stable** prefix of the C extension API: they work on every `DuckDB` from
//! v1.2.0 onwards and need no feature flag. Streaming execution
//! (`execute_streaming`, `is_streaming`) needs `duckdb-1-5`, and a result's
//! Arrow options need `duckdb-1-5-4`. See [`crate::abi`].
//!
//! # When you can run a query
//!
//! During extension load, inside your registration closure. The
//! `duckdb_connection` `DuckDB` hands you there is a real connection, and
//! [`Connection::query`][crate::connection::Connection::query] uses it directly.
//!
//! Inside a scalar/table/aggregate **callback** you do not have a connection —
//! the C API gives you a `duckdb_client_context`, and there is no
//! `duckdb_client_context_get_connection`. If a callback needs to run SQL, open
//! an [`OwnedConnection`] during registration and keep it: a connection created
//! from the load-time `duckdb_database` holds a `shared_ptr` to the database
//! instance, so it stays valid after loading finishes.
//!
//! Do not reuse the *borrowed* registration connection after your closure
//! returns — the entry point disconnects it.
//!
//! # Example
//!
//! ```rust,no_run
//! use quack_rs::error::ExtensionError;
//! use quack_rs::query;
//!
//! # unsafe fn demo(con: libduckdb_sys::duckdb_connection) -> Result<(), ExtensionError> {
//! // SAFETY: `con` is the connection DuckDB passed to the entry point.
//! let mut result = unsafe { query::query(con, "SELECT 42 AS answer") }?;
//! while let Some(chunk) = result.next_chunk()? {
//!     let reader = unsafe { chunk.reader(0) };
//!     for row in 0..chunk.size() {
//!         assert_eq!(unsafe { reader.read_i32(row) }, 42);
//!     }
//! }
//! # Ok(())
//! # }
//! ```

mod bind;
mod chunk;
mod connection;
mod cstr;
mod metadata;
mod pending;
mod prepared;
mod result;

#[cfg(feature = "duckdb-1-5")]
pub use metadata::table_names;
pub use metadata::StatementType;
pub use pending::{PendingResult, PendingState};

use libduckdb_sys::{
    duckdb_connection, duckdb_destroy_extracted, duckdb_destroy_prepare, duckdb_destroy_result,
    duckdb_extract_statements, duckdb_extract_statements_error, duckdb_extracted_statements,
    duckdb_prepare, duckdb_prepare_error, duckdb_prepare_extracted_statement,
    duckdb_prepared_statement, duckdb_query, duckdb_result, duckdb_result_error, DuckDBSuccess,
};

use self::cstr::{c_str_error_to_owned, to_c_sql};
use crate::data_chunk::DataChunk;
use crate::error::ExtensionError;

// ─── Data chunk ──────────────────────────────────────────────────────────────

/// A `duckdb_data_chunk` owned by this crate.
///
/// [`QueryResult::next_chunk`] hands out chunks that the caller owns and must
/// destroy. This type does that on drop and derefs to the borrowing
/// [`DataChunk`] wrapper, so all the usual readers apply.
pub struct OwnedDataChunk {
    chunk: libduckdb_sys::duckdb_data_chunk,
    view: DataChunk,
    /// Rows each vector has room for: `None` for a chunk the C API creates or
    /// fetches, whose capacity is `duckdb_vector_size()` (read when asked, so
    /// `from_raw` stays `const`); the array's length for one imported from
    /// Arrow.
    capacity: Option<usize>,
    /// Whether a column may point into memory `DuckDB` does not own: set for
    /// a chunk imported from Arrow, whose fixed-width columns `DuckDB` imports
    /// without copying, and cleared by [`reset`][Self::reset], which gives
    /// every column a fresh buffer of `DuckDB`'s own. Safe methods that make
    /// `DuckDB` write into the chunk refuse while it is set.
    externally_backed: bool,
}

// ─── Query result ────────────────────────────────────────────────────────────

/// What kind of outcome a statement produced.
///
/// Mirrors `duckdb_result_type`. A `SELECT` yields [`QueryResult`][Self::Rows];
/// `INSERT` / `UPDATE` / `DELETE` yield [`ChangedRows`][Self::ChangedRows], for
/// which [`QueryResult::rows_changed`] is meaningful; `CREATE` / `SET` and
/// friends yield [`Nothing`][Self::Nothing].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ResultKind {
    /// The statement produced rows.
    Rows,
    /// The statement changed rows; see [`QueryResult::rows_changed`].
    ChangedRows,
    /// The statement produced neither rows nor row counts.
    Nothing,
    /// `DuckDB` reported `DUCKDB_RESULT_TYPE_INVALID`, or a value this build
    /// does not know.
    Invalid,
}

/// A `duckdb_result` — materialised, or streaming when it came from
/// `PreparedStatement::execute_streaming` (feature `duckdb-1-5`) — destroyed
/// on drop.
///
/// Iterate the rows with [`next_chunk`][Self::next_chunk] until it returns
/// `Ok(None)`; an `Err` means the rows stopped early.
///
/// The lifetime `'con` borrows the [`OwnedConnection`] that produced the
/// result, preventing the connection from being moved to another thread while
/// a result is still live (`ACID-I1`). Free `unsafe` functions taking a raw
/// `duckdb_connection` return `QueryResult<'static>`.
pub struct QueryResult<'con> {
    result: duckdb_result,
    fetch: FetchState,
    _con: core::marker::PhantomData<&'con OwnedConnection>,
}

/// Whether [`QueryResult::next_chunk`] may still call `duckdb_fetch_chunk`.
#[derive(Debug)]
enum FetchState {
    Open,
    /// `duckdb_fetch_chunk` returned null with no error recorded.
    Ended,
    /// It returned null and `DuckDB` recorded this error on the result.
    Failed(String),
}

impl QueryResult<'_> {
    pub(crate) const fn new(result: duckdb_result) -> Self {
        Self {
            result,
            fetch: FetchState::Open,
            _con: core::marker::PhantomData,
        }
    }
}

/// Runs `sql` as a **multi-statement script** on `con` and returns the
/// materialised result.
///
/// # Several statements in one string
///
/// `sql` may hold several `;`-separated statements, and `DuckDB` runs **every**
/// one of them, in order. The result returned is the first statement that
/// produces rows (a `SELECT`, …), or — when none does — the last statement's.
/// Results of later row-producing statements are discarded (`DuckDB` chains
/// them where the C API cannot reach them). The first statement that fails
/// fails the call, but the statements before it have already run and, outside
/// an explicit transaction, committed. A string with no statement at all
/// (`""`, `";"`) succeeds with an empty result.
///
/// On `DuckDB` 2.0 that holds even for text that does not parse as a whole:
/// the statements before the parse error run, and the call can report success
/// (measured on 2.0.0 and 2.0.1; 1.x runs nothing). So never pass text you did
/// not write yourself. To run **atomically as a single statement** — rejecting
/// multi-statement strings and parse errors before anything executes — use
/// [`query_one`] / [`execute_one`] (or [`prepare`] and
/// [`PreparedStatement::execute`]).
/// See "`duckdb_query` runs the statements before a parse error on `DuckDB` 2.0"
/// under Known Limitations in the book.
///
/// # Errors
///
/// Returns [`ExtensionError`] carrying `DuckDB`'s own message if a statement
/// fails, or if `sql` contains an interior NUL byte.
///
/// # Safety
///
/// `con` must be a valid, open `duckdb_connection`.
pub unsafe fn query(
    con: duckdb_connection,
    sql: &str,
) -> Result<QueryResult<'static>, ExtensionError> {
    // SAFETY: forwarded from this function's own contract.
    unsafe { query_borrowing(con, sql) }
}

pub(crate) unsafe fn query_borrowing<'con>(
    con: duckdb_connection,
    sql: &str,
) -> Result<QueryResult<'con>, ExtensionError> {
    let c_sql = to_c_sql(sql)?;
    // SAFETY: `duckdb_result` is a `#[repr(C)]` struct of three `idx_t`
    // integers and three raw pointers; all-zero bits are a valid value of each
    // (null pointers included). DuckDB overwrites it as an out-parameter.
    let mut result: duckdb_result = unsafe { std::mem::zeroed() };
    // SAFETY: `con` is valid per the caller's contract; `c_sql` outlives the call.
    let state = unsafe { duckdb_query(con, c_sql.as_ptr(), &raw mut result) };
    if state == DuckDBSuccess {
        return Ok(QueryResult::new(result));
    }
    // SAFETY: on an ordinary failure DuckDB populated `result`, so the error
    // message is readable and the result must be destroyed. On its
    // `catch (...)` path it returns without touching `result`, which is still
    // zeroed: `duckdb_result_error` then returns null and
    // `duckdb_destroy_result` is a no-op on a zeroed result.
    let message = unsafe { c_str_error_to_owned(duckdb_result_error(&raw mut result)) }
        .unwrap_or_else(|| no_error_message("duckdb_query"));
    // SAFETY: `result` is destroyed exactly once, here, on the error path.
    unsafe { duckdb_destroy_result(&raw mut result) };
    Err(ExtensionError::new(message))
}

/// Runs `sql` as a **multi-statement script** on `con` for its side effects
/// and returns the number of rows changed.
///
/// With several statements in `sql`, every one runs, but the count is that
/// of the statement whose result [`query`] returns — the first that produces
/// rows, or else the last: `"SELECT 1; INSERT …"` reports `0`. To enforce that
/// `sql` parses as exactly one statement before executing anything, use
/// [`execute_one`].
///
/// # Errors
///
/// See [`query`].
///
/// # Safety
///
/// `con` must be a valid, open `duckdb_connection`.
pub unsafe fn execute(con: duckdb_connection, sql: &str) -> Result<u64, ExtensionError> {
    // SAFETY: forwarded from this function's own contract.
    let result = unsafe { query(con, sql) }?;
    Ok(result.rows_changed())
}

/// Parses, prepares, and executes `sql` as **exactly one** SQL statement on
/// `con`, returning the materialised result (`ACID-A3`).
///
/// Uses `duckdb_extract_statements` followed by
/// `duckdb_prepare_extracted_statement` and `duckdb_execute_prepared`. Unlike
/// [`query`], if `sql` contains zero statements, multiple statements, or any
/// syntax error anywhere in the string, this fails **before executing
/// anything** — preventing `DuckDB` 2.0's partial-execution behaviour on
/// malformed multi-statement scripts.
///
/// The count is after parser expansion. A dynamic `PIVOT` without an
/// explicit `IN` list can expand to two statements on `DuckDB` 1.5.6.
/// Specify the columns explicitly when a single statement is required.
///
/// # Errors
///
/// Returns [`ExtensionError`] if `sql` contains an interior NUL byte, fails to
/// parse, does not contain exactly one statement, or fails to prepare or
/// execute.
///
/// # Safety
///
/// `con` must be a valid, open `duckdb_connection`.
pub unsafe fn query_one(
    con: duckdb_connection,
    sql: &str,
) -> Result<QueryResult<'static>, ExtensionError> {
    // SAFETY: forwarded from this function's own contract.
    unsafe { query_one_borrowing(con, sql) }
}

pub(crate) unsafe fn query_one_borrowing<'con>(
    con: duckdb_connection,
    sql: &str,
) -> Result<QueryResult<'con>, ExtensionError> {
    let c_sql = to_c_sql(sql)?;
    let mut extracted: duckdb_extracted_statements = std::ptr::null_mut();
    // SAFETY: `con` is valid per the caller's contract; `c_sql` is NUL-terminated.
    let count = unsafe { duckdb_extract_statements(con, c_sql.as_ptr(), &raw mut extracted) };
    if count == 0 {
        let detail = if extracted.is_null() {
            None
        } else {
            // SAFETY: `extracted` is non-null and was populated by `duckdb_extract_statements`.
            unsafe { c_str_error_to_owned(duckdb_extract_statements_error(extracted)) }
        };
        // SAFETY: `extracted` is destroyed once on this error path.
        unsafe { duckdb_destroy_extracted(&raw mut extracted) };
        let message = detail.map_or_else(
            || String::from("expected exactly 1 SQL statement, found 0"),
            |err| format!("SQL parse error (nothing was executed): {}", err.trim_end()),
        );
        return Err(ExtensionError::new(message));
    }
    if count != 1 {
        // SAFETY: `extracted` is destroyed once on this error path.
        unsafe { duckdb_destroy_extracted(&raw mut extracted) };
        return Err(ExtensionError::new(format!(
            "expected exactly 1 SQL statement, found {count}; nothing was executed"
        )));
    }
    let mut statement: duckdb_prepared_statement = std::ptr::null_mut();
    // SAFETY: `extracted` holds 1 statement at index 0; `con` is valid.
    let prep_rc =
        unsafe { duckdb_prepare_extracted_statement(con, extracted, 0, &raw mut statement) };
    // SAFETY: `extracted` is no longer needed once statement 0 is prepared.
    unsafe { duckdb_destroy_extracted(&raw mut extracted) };
    if prep_rc != DuckDBSuccess || statement.is_null() {
        let message = if statement.is_null() {
            None
        } else {
            // SAFETY: on failure DuckDB may still allocate `statement` for its error.
            unsafe { c_str_error_to_owned(duckdb_prepare_error(statement)) }
        }
        .unwrap_or_else(|| String::from("duckdb_prepare_extracted_statement failed"));
        // SAFETY: destroyed once on this error path (no-op if null).
        unsafe { duckdb_destroy_prepare(&raw mut statement) };
        return Err(ExtensionError::new(message));
    }
    let stmt: PreparedStatement<'con> =
        // SAFETY: `prep_rc == DuckDBSuccess && !statement.is_null()`.
        unsafe { PreparedStatement::from_valid_raw(statement) };
    stmt.execute()
}

/// Parses, prepares, and executes `sql` as **exactly one** SQL statement on
/// `con` for its side effects, returning the number of rows changed (`ACID-A3`).
///
/// Rejects empty strings, multi-statement strings, and syntax errors **before
/// executing anything**. See [`query_one`].
///
/// # Errors
///
/// See [`query_one`].
///
/// # Safety
///
/// `con` must be a valid, open `duckdb_connection`.
pub unsafe fn execute_one(con: duckdb_connection, sql: &str) -> Result<u64, ExtensionError> {
    // SAFETY: forwarded from this function's own contract.
    let result = unsafe { query_one(con, sql) }?;
    Ok(result.rows_changed())
}

/// The message for a failure `DuckDB` reported without one.
///
/// `duckdb_query`, `duckdb_execute_prepared` and
/// `duckdb_execute_prepared_streaming` return `DuckDBError` from a
/// `catch (...)` block without filling in the result, so there is no message
/// to read (`duckdb-c.cpp`, `prepared-c.cpp`).
fn no_error_message(api_func: &str) -> String {
    format!(
        "{api_func} reported failure without an error message: DuckDB caught an exception \
         that is not a std::exception (its `catch (...)` path), which records nothing"
    )
}

// ─── Prepared statements ─────────────────────────────────────────────────────

/// A `duckdb_prepared_statement`, destroyed on drop.
///
/// Prepared statements are how an extension runs SQL with values it did not
/// author. Interpolating a table name or a user-supplied string into SQL text is
/// an injection bug; binding it is not.
///
/// Parameters are 1-indexed, matching the C API.
///
/// The lifetime `'con` borrows the [`OwnedConnection`] that prepared this
/// statement, preventing the connection from being moved across threads while
/// statements or results borrowed from it are live (`ACID-I1`). Free `unsafe`
/// [`prepare`] returns `PreparedStatement<'static>`.
pub struct PreparedStatement<'con> {
    statement: duckdb_prepared_statement,
    /// Cached `duckdb_nparams` value; `usize::MAX` means not yet queried (only
    /// when constructed via `const unsafe fn from_raw`).
    param_count: core::cell::Cell<usize>,
    _con: core::marker::PhantomData<&'con OwnedConnection>,
}

impl PreparedStatement<'_> {
    /// Wraps a freshly prepared non-null `duckdb_prepared_statement`, caching
    /// its immutable parameter count once (`PERF-06`).
    ///
    /// # Safety
    ///
    /// `statement` must be a valid, non-null prepared statement owned by the
    /// caller.
    unsafe fn from_valid_raw(statement: duckdb_prepared_statement) -> Self {
        // SAFETY: `statement` is a valid non-null prepared statement.
        let param_count =
            usize::try_from(unsafe { libduckdb_sys::duckdb_nparams(statement) }).unwrap_or(0);
        Self {
            statement,
            param_count: core::cell::Cell::new(param_count),
            _con: core::marker::PhantomData,
        }
    }
}

/// Prepares `sql` on `con`.
///
/// `sql` must hold exactly one statement; unlike [`query`], a string with
/// several is an error. This includes parser-generated statements, such
/// as the extra statement for a dynamic `PIVOT` on `DuckDB` 1.5.6.
///
/// # Errors
///
/// Returns [`ExtensionError`] carrying `DuckDB`'s parse/bind error, or if `sql`
/// contains an interior NUL byte.
///
/// An allocation failure inside `DuckDB` while it prepares a statement with
/// parameters can leave its output pointing at a statement it has already
/// freed, which this then reads and frees again; nothing on this side can
/// tell. See `docs/upstream-duckdb-reports.md`, item 36.
///
/// # Safety
///
/// `con` must be a valid, open `duckdb_connection`.
pub unsafe fn prepare(
    con: duckdb_connection,
    sql: &str,
) -> Result<PreparedStatement<'static>, ExtensionError> {
    // SAFETY: forwarded from this function's own contract.
    unsafe { prepare_borrowing(con, sql) }
}

pub(crate) unsafe fn prepare_borrowing<'con>(
    con: duckdb_connection,
    sql: &str,
) -> Result<PreparedStatement<'con>, ExtensionError> {
    let c_sql = to_c_sql(sql)?;
    let mut statement: duckdb_prepared_statement = std::ptr::null_mut();
    // SAFETY: `con` is valid per the caller's contract; `c_sql` outlives the call.
    let state = unsafe { duckdb_prepare(con, c_sql.as_ptr(), &raw mut statement) };
    if state == DuckDBSuccess && !statement.is_null() {
        // SAFETY: `state == DuckDBSuccess && !statement.is_null()`.
        return Ok(unsafe { PreparedStatement::from_valid_raw(statement) });
    }
    let message = if statement.is_null() {
        None
    } else {
        // SAFETY: on failure DuckDB still allocates the statement so the error is
        // readable; it must be destroyed either way. (Except after an allocation
        // failure, which can leave a freed statement here: upstream item 36.)
        unsafe { c_str_error_to_owned(duckdb_prepare_error(statement)) }
    }
    .unwrap_or_else(|| String::from("prepare failed without an error message"));
    // SAFETY: destroyed exactly once, here, on the error path (no-op if null).
    unsafe { duckdb_destroy_prepare(&raw mut statement) };
    Err(ExtensionError::new(message))
}

// ─── Cancellation and progress ───────────────────────────────────────────────

/// A snapshot of a running query's progress.
///
/// `percentage` is `-1.0` when `DuckDB` cannot report progress — the progress
/// bar is disabled (`SET enable_progress_bar = true` turns it on), no query is
/// running, or the connection handle was null.
///
/// On `DuckDB` 1.x it is also `-1.0` for as long as any pipeline of the
/// running query cannot estimate its progress: `ProgressBar::Update`
/// (`progress_bar.cpp`, 1.5.6) leaves the percentage untouched while one
/// reports none, and the value is refreshed only between the executor tasks
/// the querying thread runs (`ClientContext::ExecuteTaskInternal`).
/// A `-1.0` was read throughout a query on 1.5.6 where 2.0.0 reported
/// 1.18 %, 1.34 %, 1.47 % for the same one (observed in a review, not
/// re-run for this documentation). Treat `-1.0` as "unknown", not as an error.
///
/// The three fields are read from separate atomics, so they are individually
/// current but not a consistent snapshot of one instant.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QueryProgress {
    /// Percent complete in `0.0..=100.0`, or `-1.0` when unavailable.
    pub percentage: f64,
    /// Rows processed so far.
    pub rows_processed: u64,
    /// Rows the plan expects to process in total.
    pub total_rows_to_process: u64,
}

/// Requests cancellation of whatever `con` is currently running.
///
/// The call itself is non-blocking: it sets `ClientContext::interrupted`, an
/// `atomic<bool>` the executor polls, so the running query fails with an
/// interrupt error at its next check rather than immediately. Calling it while
/// no query is running arms nothing — `DuckDB` clears the flag when a query
/// starts.
///
/// # Safety
///
/// `con` must be a valid, open `duckdb_connection` **for the duration of this
/// call**. It is sound to call this from a different thread than the one
/// running the query — that is the point of the API — but it is not sound to
/// race it against `duckdb_disconnect`. Prefer
/// [`OwnedConnection::interrupt_handle`], whose lifetime enforces that.
pub unsafe fn interrupt(con: duckdb_connection) {
    // SAFETY: `con` is valid per the caller's contract; DuckDB null-checks it
    // itself, and the flag it sets is atomic.
    unsafe { libduckdb_sys::duckdb_interrupt(con) };
}

/// Reads the progress of whatever `con` is currently running.
///
/// # Safety
///
/// Same contract as [`interrupt`].
#[must_use]
pub unsafe fn query_progress(con: duckdb_connection) -> QueryProgress {
    // SAFETY: `con` is valid per the caller's contract; every field DuckDB
    // reads is an atomic.
    let raw = unsafe { libduckdb_sys::duckdb_query_progress(con) };
    QueryProgress {
        percentage: raw.percentage,
        rows_processed: raw.rows_processed,
        total_rows_to_process: raw.total_rows_to_process,
    }
}

/// A cancellation handle for an [`OwnedConnection`], usable from another thread.
///
/// Both operations reach `DuckDB` through atomics — `ClientContext::interrupted`
/// is an `atomic<bool>`, and every field of `QueryProgress` is an atomic — so
/// this is `Send + Sync`. The borrow of the connection is what keeps it sound:
/// the handle cannot outlive the `duckdb_disconnect` in
/// [`OwnedConnection`]'s `Drop`.
///
/// # Example
///
/// ```rust,no_run
/// # use quack_rs::query::OwnedConnection;
/// # fn demo(con: &OwnedConnection) -> Result<(), quack_rs::error::ExtensionError> {
/// use std::sync::mpsc::{channel, RecvTimeoutError};
/// use std::time::Duration;
///
/// let watchdog = con.interrupt_handle();
/// let (done, finished) = channel::<()>();
/// std::thread::scope(|scope| {
///     // Cancels the query only if it is still running after 30 s; returns
///     // as soon as it finishes.
///     scope.spawn(move || {
///         if finished.recv_timeout(Duration::from_secs(30)) == Err(RecvTimeoutError::Timeout) {
///             watchdog.cancel();
///         }
///     });
///     let result = con.query("SELECT count(*) FROM huge_table");
///     drop(done);
///     result
/// })?;
/// # Ok(())
/// # }
/// ```
#[derive(Debug, Clone, Copy)]
pub struct InterruptHandle<'a> {
    con: duckdb_connection,
    _borrow: core::marker::PhantomData<&'a OwnedConnection>,
}

// SAFETY: the only operations are `duckdb_interrupt` and
// `duckdb_query_progress`. The first sets `ClientContext::interrupted`, an
// `atomic<bool>`; the second copy-constructs a `QueryProgress` whose three
// fields are `atomic<double>` / `atomic<uint64_t>`. Neither touches
// non-atomic connection state, and the `'a` borrow rules out a concurrent
// disconnect.
unsafe impl Send for InterruptHandle<'_> {}
// SAFETY: as above — both operations take `&self` and are atomic.
unsafe impl Sync for InterruptHandle<'_> {}

// ─── Owned connection ────────────────────────────────────────────────────────

/// A `duckdb_connection` this crate opened and will disconnect on drop.
///
/// Open one during registration when the extension needs to run SQL later —
/// from a background thread, or from a callback, where the C API offers no way
/// back to a connection. A connection created from the load-time
/// `duckdb_database` holds a `shared_ptr` to the database instance, so it
/// outlives extension loading.
///
/// This is *not* the connection `DuckDB` passes to your entry point; that one is
/// borrowed and is disconnected when registration returns.
///
/// # Thread isolation (`ACID-I1`)
///
/// `OwnedConnection` is `Send` (so it may be moved to another thread) and
/// `!Sync`. [`PreparedStatement<'con>`][PreparedStatement] and
/// [`QueryResult<'con>`][QueryResult] borrow
/// `&'con OwnedConnection`, so safe code cannot move the connection to another
/// thread while a statement or result derived from it is still alive:
///
/// ```rust,compile_fail,E0505
/// use quack_rs::error::ExtensionError;
/// use quack_rs::query::OwnedConnection;
///
/// fn cannot_race_connection_and_result(con: OwnedConnection) -> Result<(), ExtensionError> {
///     let stmt = con.prepare("SELECT 1")?;
///     let mut res = stmt.execute()?;
///     let handle = std::thread::spawn(move || {
///         let _ = con.execute("SELECT 2");
///     });
///     let _ = res.next_chunk();
///     let _ = handle.join();
///     Ok(())
/// }
/// ```
pub struct OwnedConnection {
    con: duckdb_connection,
}

// SAFETY: a duckdb_connection is a `duckdb::Connection *`, which holds its
// ClientContext through a shared_ptr and has no state tied to the thread that
// created it (DuckDB 1.5.5's two `thread_local`s are a per-thread allocator
// cache and a settings cache keyed by the settings' owner and version), so it
// may be used from, and disconnected on, another thread; the test
// `an_owned_connection_is_used_and_dropped_on_another_thread` does both.
// `Sync` is not implemented. DuckDB itself serialises concurrent calls on one
// connection with the ClientContext's lock, but a query on one thread would
// then end a result another thread is streaming (1.x) or be refused while it
// is open (2.0), and this type's API was not designed for that; share one
// behind a `Mutex`.
unsafe impl Send for OwnedConnection {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn owned_connection_is_send() {
        // A connection may move between threads (see the `unsafe impl Send`).
        // This module carries no `unsafe impl Sync`, so `&OwnedConnection`
        // cannot cross a thread boundary and two threads cannot reach the same
        // connection through this type.
        const fn assert_send<T: Send>() {}
        assert_send::<OwnedConnection>();
    }

    /// Reached only through `DuckDB`'s `catch (...)` paths, which no SQL can
    /// take, so the text is checked here.
    #[test]
    fn a_failure_without_a_message_names_the_call_and_the_reason() {
        let message = no_error_message("duckdb_query");
        assert!(
            message.starts_with("duckdb_query reported failure"),
            "{message}"
        );
        assert!(message.contains("catch (...)"), "{message}");
    }

    /// F-09 (`AUDIT.md` section 17): `into_raw` used to `mem::forget` the
    /// whole value, so a failed stream's message was never freed. The handle
    /// here is zeroed and never destroyed (that needs an engine); what the
    /// test checks is that nothing *Rust* owns is left behind, which Miri's
    /// leak checker reports at the end of the test (CI's `miri` job).
    #[test]
    fn into_raw_frees_a_failed_streams_message() {
        // SAFETY: an all-zero `duckdb_result` is a valid value of the C struct
        // (null pointers and zero counts); it is not handed to DuckDB.
        let raw: duckdb_result = unsafe { std::mem::zeroed() };
        let result: QueryResult<'static> = QueryResult {
            result: raw,
            fetch: FetchState::Failed(String::from("the stream failed")),
            _con: core::marker::PhantomData,
        };
        let back = result.into_raw();
        assert_eq!(back.internal_data, raw.internal_data);
    }
}
