// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! SQL macro registration for `DuckDB` extensions.
//!
//! SQL macros let you package reusable SQL expressions and queries as
//! named `DuckDB` functions — no FFI callbacks required. This module
//! provides a safe Rust builder for creating both scalar and table macros
//! via `CREATE OR REPLACE MACRO` statements executed during extension
//! initialization.
//!
//! # Macro types
//!
//! | Type | SQL | Returns |
//! |------|-----|---------|
//! | **Scalar** | `AS (expression)` | one value per row |
//! | **Table** | `AS TABLE query`  | a table |
//!
//! # Example
//!
//! ```rust,no_run
//! use quack_rs::sql_macro::SqlMacro;
//! use quack_rs::error::ExtensionError;
//!
//! fn register(con: libduckdb_sys::duckdb_connection) -> Result<(), ExtensionError> {
//!     unsafe {
//!         // Scalar macro: clamp(x, lo, hi) — no C++ needed!
//!         SqlMacro::scalar("clamp", &["x", "lo", "hi"], "greatest(lo, least(hi, x))")?
//!             .register(con)?;
//!
//!         // Table macro: active_rows(tbl) — returns filtered rows. A table
//!         // parameter is read through `query_table`: a bare `FROM tbl` makes
//!         // DuckDB look for a table named `tbl` at registration, and fail.
//!         SqlMacro::table("active_rows", &["tbl"], "SELECT * FROM query_table(tbl) WHERE active = true")?
//!             .register(con)?;
//!     }
//!     Ok(())
//! }
//! ```
//!
//! # SQL injection safety
//!
//! Macro names are validated against [`validate_function_name`], and
//! parameter names against [`validate_parameter_name`]: an ASCII letter or
//! underscore followed by ASCII letters, digits or underscores
//! (`[A-Za-z_][A-Za-z0-9_]*`, at most 256 characters), and not a `DuckDB`
//! keyword that cannot be used in that position unquoted — measured, not
//! guessed: `coalesce` or `values` cannot be called as a macro, and a
//! parameter called `order` or `left` could only be referred to in the body
//! as `"order"` / `"left"`, so each is refused rather than left to fail at
//! registration or inside the body. Mixed case is accepted.
//!
//! The generated SQL always emits the names as **double-quoted identifiers**
//! (`"name"`). The validated character set cannot contain `"`, so quoting
//! needs no escaping. Quoting does not make the name case-sensitive: `DuckDB`
//! resolves identifiers case-insensitively whether or not they were quoted, so
//! a macro registered as `MyMacro` is callable as `mymacro(...)` or
//! `MYMACRO(...)`.
//!
//! The SQL body (`expression` / `query`) is your own extension code, not
//! user-supplied input. **Never build macro bodies from untrusted runtime
//! data.** There is no escaping applied to the body. [`SqlMacro::register`]
//! does refuse a body that turns the statement into several (`1); DROP TABLE
//! t; SELECT (1`), using `DuckDB`'s own parser to count them, and a statement
//! that does not parse at all, but a body can still change the meaning of the one
//! statement it is part of. Nothing is executed in either refusal.
//!
//! # Where a macro lives, and what that means
//!
//! A macro is not a function registration: [`SqlMacro::register`] runs
//! `CREATE OR REPLACE MACRO` on the connection, so the macro is an ordinary
//! catalog object in the connection's **default database and schema** — the
//! user's database. That has consequences a registered function does not:
//!
//! - **It persists.** In a database file the macro is written to disk and is
//!   still there in the next session, even if the extension is never loaded
//!   again. Loading the extension again is fine: `CREATE OR REPLACE` simply
//!   replaces it.
//! - **It needs a writable database.** On a database opened read-only the
//!   `CREATE` fails. **Never swallow a `SqlMacro::register` error inside
//!   [`Registration::Transactional`][crate::entry_point::Registration::Transactional]**
//!   (the default entry-point mode): on `DuckDB` 2.0, any failed SQL statement
//!   aborts the active transaction, which causes `LOAD` to roll back all
//!   catalog registrations and fail. If a macro is optional on read-only
//!   databases, check `duckdb_databases()` (`readonly` column) before calling
//!   `register`, run the optional macro on a separate
//!   [`OwnedConnection`][crate::query::OwnedConnection], or opt into
//!   [`Registration::Autocommit`][crate::entry_point::Registration::Autocommit].
//! - **It replaces a user's macro of the same name**, silently — that is what
//!   `OR REPLACE` means. Prefix macro names with the extension's name.
//! - **It can shadow a built-in function.** A macro named `abs` in the
//!   default schema is found before the built-in `abs` in the system catalog,
//!   so `abs(-1)` calls the macro.

use std::ffi::{CStr, CString};

use libduckdb_sys::{
    duckdb_connection, duckdb_destroy_result, duckdb_query, duckdb_result, duckdb_result_error,
    DuckDBSuccess,
};

use crate::error::ExtensionError;
use crate::sql_ident::{validate_function_name, validate_parameter_name};

/// The body of a SQL macro: a scalar expression or a table query.
///
/// Constructed implicitly by [`SqlMacro::scalar`] and [`SqlMacro::table`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MacroBody {
    /// A SQL expression — generates `AS (expression)`.
    ///
    /// Example: `"greatest(lo, least(hi, x))"`
    Scalar(String),

    /// A SQL query — generates `AS TABLE query`.
    ///
    /// Example: `"SELECT * FROM query_table(tbl) WHERE active = true"`
    Table(String),
}

/// A SQL macro definition ready to be registered with `DuckDB`.
///
/// Use [`SqlMacro::scalar`] or [`SqlMacro::table`] to construct, then call
/// [`SqlMacro::register`] to install. Use [`SqlMacro::to_sql`] to inspect
/// the generated `CREATE MACRO` statement without a live connection.
///
/// # Example
///
/// ```rust
/// use quack_rs::sql_macro::SqlMacro;
///
/// let m = SqlMacro::scalar("add", &["a", "b"], "a + b").unwrap();
/// assert_eq!(m.to_sql(), r#"CREATE OR REPLACE MACRO "add"("a", "b") AS (a + b)"#);
/// ```
#[derive(Debug, Clone)]
pub struct SqlMacro {
    name: String,
    params: Vec<String>,
    body: MacroBody,
}

impl SqlMacro {
    /// Creates a scalar SQL macro definition.
    ///
    /// Registers as:
    /// ```sql
    /// CREATE OR REPLACE MACRO name(params) AS (expression)
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`ExtensionError`] for invalid names, duplicate parameters (ignoring ASCII case), or
    /// if `expression` contains an interior NUL byte. See
    /// [`validate_function_name`] for naming rules.
    ///
    /// # Example
    ///
    /// ```rust
    /// use quack_rs::sql_macro::SqlMacro;
    ///
    /// let m = SqlMacro::scalar("clamp", &["x", "lo", "hi"], "greatest(lo, least(hi, x))")?;
    /// # Ok::<_, quack_rs::error::ExtensionError>(())
    /// ```
    pub fn scalar(
        name: &str,
        params: &[&str],
        expression: impl Into<String>,
    ) -> Result<Self, ExtensionError> {
        let (name, params) = validate_name_and_params(name, params)?;
        let expression = expression.into();
        if expression.as_bytes().contains(&0) {
            return Err(ExtensionError::new(
                "macro expression contains an interior NUL byte",
            ));
        }
        Ok(Self {
            name,
            params,
            body: MacroBody::Scalar(expression),
        })
    }

    /// Creates a table SQL macro definition.
    ///
    /// Registers as:
    /// ```sql
    /// CREATE OR REPLACE MACRO name(params) AS TABLE query
    /// ```
    ///
    /// # Errors
    ///
    /// Returns [`ExtensionError`] for invalid names, duplicate parameters (ignoring ASCII case), or
    /// if `query` contains an interior NUL byte.
    ///
    /// # Example
    ///
    /// ```rust
    /// use quack_rs::sql_macro::SqlMacro;
    ///
    /// let m = SqlMacro::table(
    ///     "active_rows",
    ///     &["tbl"],
    ///     // Read a table parameter through `query_table`; a bare `FROM tbl`
    ///     // is resolved when the macro is created, and fails.
    ///     "SELECT * FROM query_table(tbl) WHERE active = true",
    /// )?;
    /// # Ok::<_, quack_rs::error::ExtensionError>(())
    /// ```
    pub fn table(
        name: &str,
        params: &[&str],
        query: impl Into<String>,
    ) -> Result<Self, ExtensionError> {
        let (name, params) = validate_name_and_params(name, params)?;
        let query = query.into();
        if query.as_bytes().contains(&0) {
            return Err(ExtensionError::new(
                "macro query contains an interior NUL byte",
            ));
        }
        Ok(Self {
            name,
            params,
            body: MacroBody::Table(query),
        })
    }

    /// Returns the `CREATE OR REPLACE MACRO` SQL statement for this definition.
    ///
    /// The macro name and parameter names are emitted as double-quoted
    /// identifiers; see the [module docs][crate::sql_macro#sql-injection-safety].
    /// The body is emitted verbatim — except that a scalar body containing
    /// `--` is followed by a newline before the closing parenthesis, so a
    /// trailing line comment cannot swallow it.
    ///
    /// Useful for logging, testing, and inspection without a live connection.
    ///
    /// # Example
    ///
    /// ```rust
    /// use quack_rs::sql_macro::SqlMacro;
    ///
    /// let m = SqlMacro::scalar("add", &["a", "b"], "a + b").unwrap();
    /// assert_eq!(m.to_sql(), r#"CREATE OR REPLACE MACRO "add"("a", "b") AS (a + b)"#);
    ///
    /// // A table parameter is read through `query_table`: a bare `FROM tbl` would
    /// // look for a table named `tbl` when the macro is created, and fail.
    /// let t = SqlMacro::table("active_rows", &["tbl"], "SELECT * FROM query_table(tbl) WHERE active = true")
    ///     .unwrap();
    /// assert_eq!(
    ///     t.to_sql(),
    ///     r#"CREATE OR REPLACE MACRO "active_rows"("tbl") AS TABLE SELECT * FROM query_table(tbl) WHERE active = true"#
    /// );
    /// ```
    #[must_use]
    pub fn to_sql(&self) -> String {
        // Validation (`validate_function_name`) guarantees no `"` in any
        // identifier, so wrapping in quotes needs no escaping.
        let quote = |ident: &str| format!("\"{ident}\"");
        let name = quote(&self.name);
        let params = self
            .params
            .iter()
            .map(|p| quote(p))
            .collect::<Vec<_>>()
            .join(", ");
        match &self.body {
            // A `--` comment runs to the end of the line, and would comment
            // out the `)` appended here. Only bodies that could hold one get
            // the newline, so ordinary definitions keep their one-line SQL.
            MacroBody::Scalar(expr) if expr.contains("--") => {
                format!("CREATE OR REPLACE MACRO {name}({params}) AS ({expr}\n)")
            }
            MacroBody::Scalar(expr) => {
                format!("CREATE OR REPLACE MACRO {name}({params}) AS ({expr})")
            }
            MacroBody::Table(query) => {
                format!("CREATE OR REPLACE MACRO {name}({params}) AS TABLE {query}")
            }
        }
    }

    /// Registers this macro on the given connection.
    ///
    /// Executes the `CREATE OR REPLACE MACRO` statement via `duckdb_query` —
    /// after checking with `duckdb_extract_statements`, `DuckDB`'s own parser,
    /// that it is exactly one statement. Read
    /// [where a macro lives](crate::sql_macro#where-a-macro-lives-and-what-that-means)
    /// first: the macro is created in the user's database, persists there,
    /// and fails on a read-only database.
    ///
    /// # Errors
    ///
    /// Returns [`ExtensionError`] if the SQL does not parse, or the body makes it
    /// more than one statement (nothing is executed in either case; the parse
    /// error is `DuckDB`'s own), or if `DuckDB` rejects the SQL
    /// statement — for example on a read-only database. The error message is
    /// extracted from `duckdb_result_error`.
    ///
    /// # Safety
    ///
    /// `con` must be a valid, open [`duckdb_connection`].
    pub unsafe fn register(self, con: duckdb_connection) -> Result<(), ExtensionError> {
        let sql = self.to_sql();
        // SAFETY: caller guarantees con is valid and open.
        let statements = unsafe { count_statements(con, &sql) }.map_err(|e| {
            ExtensionError::new(format!("macro '{}': {e} Nothing was executed.", self.name))
        })?;
        if statements != 1 {
            return Err(ExtensionError::new(format!(
                "macro '{}': the body turns CREATE MACRO into {statements} SQL statements; a \
                 macro body must be a single expression or query, with no top-level `;`. \
                 Nothing was executed.",
                self.name
            )));
        }
        // Reject single-statement overload smuggling (`SEC-04`) for BOTH scalar
        // macros (`1), (x) AS (evil`) and table macros (`(SELECT 1), (x) AS
        // TABLE SELECT x` or `SELECT 1 WHERE true, (x) AS TABLE SELECT x`).
        match &self.body {
            MacroBody::Scalar(expr) => {
                validate_scalar_parens(expr).map_err(|e| {
                    ExtensionError::new(format!("macro '{}': {e} Nothing was executed.", self.name))
                })?;
            }
            MacroBody::Table(query) => {
                let first_semi = validate_balanced_parens(query, "table").map_err(|e| {
                    ExtensionError::new(format!("macro '{}': {e} Nothing was executed.", self.name))
                })?;
                let inner = first_semi.map_or(query.as_str(), |pos| &query[..pos]);
                let wrapped = format!("({inner}\n)");
                // Every single valid DuckDB `AS TABLE <SelectStmt>` parses as a
                // single parenthesized `(<SelectStmt>)`, whereas any comma-
                // separated extra macro overload fails to parse inside `(...)`.
                // SAFETY: caller guarantees `con` is valid and open.
                let inner_stmts = unsafe { count_statements(con, &wrapped) }.map_err(|_| {
                    ExtensionError::new(format!(
                        "macro '{}': table macro body must be a single SELECT/query without extra \
                         macro overloads. Nothing was executed.",
                        self.name
                    ))
                })?;
                if inner_stmts != 1 {
                    return Err(ExtensionError::new(format!(
                        "macro '{}': table macro body must be a single query (parsed as \
                         {inner_stmts} statements). Nothing was executed.",
                        self.name
                    )));
                }
            }
        }
        // SAFETY: caller guarantees con is valid and open.
        unsafe { execute_sql(con, &sql) }
            .map_err(|e| ExtensionError::new(format!("macro '{}': {e}", self.name)))
    }

    /// Returns the macro name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Returns the macro parameter names.
    #[must_use]
    pub fn params(&self) -> &[String] {
        &self.params
    }

    /// Returns the macro body.
    #[must_use]
    pub const fn body(&self) -> &MacroBody {
        &self.body
    }
}

/// Verifies that a scalar macro expression has balanced parentheses outside SQL
/// string literals (`'...'`, `E'...'`, `$$...$$`, `$tag$...$tag$`), quoted
/// identifiers (`"..."`), line comments (`-- ...\r|\n`), and nested block
/// comments (`/* ... */`).
///
/// Prevents single-statement overload smuggling (`1), (x) AS (evil`) from
/// escaping the `AS (...)` wrapper emitted by [`SqlMacro::to_sql`].
fn validate_scalar_parens(expr: &str) -> Result<(), ExtensionError> {
    validate_balanced_parens(expr, "scalar").map(|_| ())
}

/// Scans a macro body using `DuckDB`'s SQL lexical rules, verifying balanced
/// parentheses and properly terminated literals/comments. Returns the byte
/// offset of the first top-level `;` (if any, at paren depth 0).
fn validate_balanced_parens(body: &str, kind: &str) -> Result<Option<usize>, ExtensionError> {
    let b = body.as_bytes();
    let mut i = 0;
    let mut depth: usize = 0;
    let mut first_top_level_semi: Option<usize> = None;
    // True iff the immediately preceding token (with no separator bytes after
    // it) was the 1-byte unquoted identifier `e` or `E`, which opens a C-style
    // escape string `E'...'` in DuckDB's Flex lexer (`HIGH-03`).
    let mut prev_escape_prefix = false;

    for _ in 0..b.len() {
        let Some(&ch) = b.get(i) else {
            break;
        };
        match ch {
            b'\'' => {
                i = skip_single_quoted(b, i, prev_escape_prefix, kind)?;
                prev_escape_prefix = false;
            }
            b'"' => {
                i = skip_double_quoted(b, i, kind)?;
                prev_escape_prefix = false;
            }
            b'-' if b.get(i + 1) == Some(&b'-') => {
                let start = i + 2;
                i = b[start..]
                    .iter()
                    .position(|&c| matches!(c, b'\n' | b'\r'))
                    .map_or(b.len(), |off| start + off);
                prev_escape_prefix = false;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i = skip_block_comment(b, i, kind)?;
                prev_escape_prefix = false;
            }
            // DuckDB scans numeric literals before checking for an identifier,
            // so `0e'...'` splits into integer `0` followed by escape string
            // `e'...'`, while `1e5'...'` consumes `1e5` as a single float token.
            c if c.is_ascii_digit() => {
                i = skip_number(b, i);
                prev_escape_prefix = false;
            }
            // DuckDB consumes UTF-8 bytes and '$' as part of an unquoted
            // identifier once that token has started. Only a standalone 1-byte
            // `e`/`E` token immediately before `'` opens an escape string.
            c if identifier_start(c) => {
                let len = b[i..]
                    .iter()
                    .take_while(|&&c| identifier_start(c) || c.is_ascii_digit() || c == b'$')
                    .count();
                prev_escape_prefix = len == 1 && matches!(ch, b'e' | b'E');
                i += len;
            }
            b'$' => {
                i = skip_dollar_quoted(b, i, kind)?;
                prev_escape_prefix = false;
            }
            b'(' => {
                depth += 1;
                i += 1;
                prev_escape_prefix = false;
            }
            b')' => {
                if depth == 0 {
                    return Err(ExtensionError::new(format!(
                        "{kind} macro body has an unmatched `)` that escapes the macro wrapper."
                    )));
                }
                depth -= 1;
                i += 1;
                prev_escape_prefix = false;
            }
            b';' if depth == 0 => {
                if first_top_level_semi.is_none() {
                    first_top_level_semi = Some(i);
                }
                i += 1;
                prev_escape_prefix = false;
            }
            _ => {
                i += 1;
                prev_escape_prefix = false;
            }
        }
    }

    if depth != 0 {
        return Err(ExtensionError::new(format!(
            "{kind} macro body has an unclosed `(`."
        )));
    }
    Ok(first_top_level_semi)
}

fn advance_while(b: &[u8], i: usize, pred: impl Fn(u8) -> bool) -> usize {
    i + b[i..].iter().take_while(|&&c| pred(c)).count()
}

/// Advances past a `DuckDB` numeric literal starting at ASCII digit `b[start]`.
///
/// Mirrors `DuckDB`'s lexer so `0e'...'` stops after `0` (letting `e'...'` be
/// lexed as an escape string), whereas `0x1e` / `1e5` / `1e+5` consume their
/// suffix as part of the number.
fn skip_number(b: &[u8], start: usize) -> usize {
    let mut i = start;
    if b[i] == b'0' {
        match b.get(i + 1) {
            Some(b'x' | b'X') => {
                return advance_while(b, i + 2, |c| c.is_ascii_hexdigit() || c == b'_');
            }
            Some(b'b' | b'B') => {
                return advance_while(b, i + 2, |c| matches!(c, b'0' | b'1' | b'_'));
            }
            _ => {}
        }
    }
    i = advance_while(b, i, |c| c.is_ascii_digit() || c == b'_');
    if b.get(i) == Some(&b'.') && b.get(i + 1) != Some(&b'.') {
        i = advance_while(b, i + 1, |c| c.is_ascii_digit() || c == b'_');
    }
    if b.get(i).is_some_and(|c| matches!(*c, b'e' | b'E')) {
        let mut exp = i + 1;
        if b.get(exp).is_some_and(|c| matches!(*c, b'+' | b'-')) {
            exp += 1;
        }
        if b.get(exp).is_some_and(u8::is_ascii_digit) {
            i = advance_while(b, exp, |c| c.is_ascii_digit() || c == b'_');
        }
    }
    i
}

/// Advances past a single-quoted literal starting at `b[start] == b'\''`.
fn skip_single_quoted(
    b: &[u8],
    start: usize,
    escape_str: bool,
    kind: &str,
) -> Result<usize, ExtensionError> {
    let mut iter = b[start + 1..].iter().enumerate();
    while let Some((off, &ch)) = iter.next() {
        if escape_str && ch == b'\\' {
            let _ = iter.next();
            continue;
        }
        if ch == b'\'' {
            if b.get(start + 2 + off) == Some(&b'\'') {
                let _ = iter.next();
                continue;
            }
            return Ok(start + 2 + off);
        }
    }
    Err(ExtensionError::new(format!(
        "{kind} macro body has an unterminated single-quoted literal."
    )))
}

/// Advances past a double-quoted identifier starting at `b[start] == b'"'`.
fn skip_double_quoted(b: &[u8], start: usize, kind: &str) -> Result<usize, ExtensionError> {
    let mut iter = b[start + 1..].iter().enumerate();
    while let Some((off, &ch)) = iter.next() {
        if ch == b'"' {
            if b.get(start + 2 + off) == Some(&b'"') {
                let _ = iter.next();
                continue;
            }
            return Ok(start + 2 + off);
        }
    }
    Err(ExtensionError::new(format!(
        "{kind} macro body has an unterminated double-quoted identifier."
    )))
}

/// Advances past a nested block comment starting at `/*` at `b[start..]`.
fn skip_block_comment(b: &[u8], start: usize, kind: &str) -> Result<usize, ExtensionError> {
    let mut comment_depth: usize = 1;
    let mut iter = b[start + 2..].iter().enumerate();
    while let Some((off, &ch)) = iter.next() {
        let next = b.get(start + 3 + off).copied();
        if ch == b'/' && next == Some(b'*') {
            comment_depth += 1;
            let _ = iter.next();
        } else if ch == b'*' && next == Some(b'/') {
            comment_depth -= 1;
            let _ = iter.next();
            if comment_depth == 0 {
                return Ok(start + 4 + off);
            }
        }
    }
    Err(ExtensionError::new(format!(
        "{kind} macro body has an unterminated block comment."
    )))
}

/// Advances past a dollar-quoted literal if `b[start..]` starts with `$$` or
/// `$tag$`, or advances by 1 byte for positional parameters like `$1`.
fn skip_dollar_quoted(b: &[u8], start: usize, kind: &str) -> Result<usize, ExtensionError> {
    let Some(tag_end) = parse_dollar_tag(b, start) else {
        return Ok(start + 1);
    };
    let delim = &b[start..=tag_end];
    let body = &b[tag_end + 1..];
    body.windows(delim.len())
        .position(|w| w == delim)
        .map(|pos| tag_end + 1 + pos + delim.len())
        .ok_or_else(|| {
            ExtensionError::new(format!(
                "{kind} macro body has an unterminated dollar-quoted literal."
            ))
        })
}

// The scanner accepts UTF-8 bytes in both unquoted identifiers and tags.
const fn identifier_start(c: u8) -> bool {
    c.is_ascii_alphabetic() || c == b'_' || !c.is_ascii()
}

/// Parses a PostgreSQL/`DuckDB` dollar-quote tag starting at `b[start] == b'$'`.
///
/// Returns the index of the closing `$` if `b[start..]` begins with `$$` or
/// a tag with an identifier start and optional letters or digits. A positional
/// parameter like `$1` does not start a tag.
fn parse_dollar_tag(b: &[u8], start: usize) -> Option<usize> {
    let rest = b.get(start + 1..)?;
    let &first = rest.first()?;
    if first == b'$' {
        return Some(start + 1);
    }
    if !identifier_start(first) {
        return None;
    }
    let tail_len = rest[1..]
        .iter()
        .take_while(|&&c| identifier_start(c) || c.is_ascii_digit())
        .count();
    let close_off = 1 + tail_len;
    (rest.get(close_off) == Some(&b'$')).then_some(start + 1 + close_off)
}

/// Validates a macro name ([`validate_function_name`]) and all parameter
/// names ([`validate_parameter_name`]).
fn validate_name_and_params(
    name: &str,
    params: &[&str],
) -> Result<(String, Vec<String>), ExtensionError> {
    validate_function_name(name)?;
    let mut seen = std::collections::HashSet::new();
    for &param in params {
        validate_parameter_name(param).map_err(|e| param_error(param, e.as_str()))?;
        if !seen.insert(param.to_ascii_lowercase()) {
            return Err(ExtensionError::new(format!(
                "duplicate macro parameter '{param}'"
            )));
        }
    }
    Ok((
        name.to_owned(),
        params.iter().map(|&p| p.to_owned()).collect(),
    ))
}

/// Rewords a [`validate_function_name`] error for a parameter.
///
/// The validator speaks of a "function name"; for a parameter that is
/// misleading, and its keyword advice (`SELECT order(...)` is a parser error)
/// is about calling a function, not about referring to a parameter.
fn param_error(param: &str, detail: &str) -> ExtensionError {
    if detail.contains("reserved keyword") {
        return ExtensionError::new(format!(
            "invalid parameter name '{param}': it is a reserved keyword in DuckDB's SQL, so the \
             macro body could only refer to it as \"{param}\"; choose another name"
        ));
    }
    let detail = detail
        .strip_prefix("function name")
        .map_or_else(|| detail.to_owned(), |rest| format!("parameter name{rest}"));
    ExtensionError::new(format!("invalid parameter name '{param}': {detail}"))
}

/// Counts the statements `DuckDB`'s parser finds in `sql`.
///
/// Fails when `sql` does not parse at all (the parser reports 0 statements). That
/// must not fall through to executing the string: `DuckDB` 2.0 runs the statements of
/// a multi-statement string that come before a parse error, so a body such as
/// `1); DROP TABLE t; SELECT (1` (the third statement is not valid SQL) dropped the
/// table on 2.0.0 while 1.4.4 and 1.5.6, which parse everything first, executed
/// nothing. The error is `DuckDB`'s own parse error.
///
/// # Safety
///
/// `con` must be a valid, open [`duckdb_connection`].
unsafe fn count_statements(con: duckdb_connection, sql: &str) -> Result<u64, ExtensionError> {
    let c_sql = CString::new(sql)
        .map_err(|_| ExtensionError::new("SQL statement contains interior null bytes"))?;
    let mut extracted: libduckdb_sys::duckdb_extracted_statements = std::ptr::null_mut();
    // SAFETY: con is valid; c_sql is NUL-terminated; `extracted` is a valid
    // out-pointer, always allocated by DuckDB when `con` and `sql` are non-null.
    let count = unsafe {
        libduckdb_sys::duckdb_extract_statements(con, c_sql.as_ptr(), &raw mut extracted)
    };
    let parse_error = if count == 0 {
        // SAFETY: `extracted` came from `duckdb_extract_statements` and is not yet
        // destroyed. The returned string is owned by it (`wrapper->error.c_str()`
        // at v1.4.4 and v1.5.6) or null; it is copied here, before the destroy below.
        let message = unsafe { libduckdb_sys::duckdb_extract_statements_error(extracted) };
        if message.is_null() {
            None
        } else {
            // SAFETY: non-null, NUL-terminated, valid until the destroy below.
            Some(
                unsafe { std::ffi::CStr::from_ptr(message) }
                    .to_string_lossy()
                    .into_owned(),
            )
        }
    } else {
        None
    };
    // SAFETY: `extracted` came from `duckdb_extract_statements` (or is null,
    // which the destructor accepts) and is destroyed once.
    unsafe { libduckdb_sys::duckdb_destroy_extracted(&raw mut extracted) };
    if count == 0 {
        return Err(ExtensionError::new(parse_error.map_or_else(
            || "DuckDB could not parse the statement.".to_owned(),
            |message| {
                format!(
                    "DuckDB could not parse the statement: {}",
                    message.trim_end()
                )
            },
        )));
    }
    Ok(count)
}

/// Executes a SQL statement on `con`, surfacing any `DuckDB` error.
///
/// Always calls `duckdb_destroy_result`, even on failure.
///
/// # Safety
///
/// `con` must be a valid, open [`duckdb_connection`].
unsafe fn execute_sql(con: duckdb_connection, sql: &str) -> Result<(), ExtensionError> {
    let c_sql = CString::new(sql)
        .map_err(|_| ExtensionError::new("SQL statement contains interior null bytes"))?;

    // Zero-initialize: duckdb_result contains only integer and pointer fields,
    // all of which are valid when zero / null.
    //
    // SAFETY: duckdb_result is a C struct; zero is a valid bit pattern for every field.
    let mut result: duckdb_result = unsafe { std::mem::zeroed() };

    // SAFETY: con is valid; c_sql is a valid nul-terminated C string.
    let rc = unsafe { duckdb_query(con, c_sql.as_ptr(), &raw mut result) };

    // Extract the error message before freeing, because duckdb_result_error
    // returns a pointer into the result's internal buffer.
    let outcome = if rc == DuckDBSuccess {
        Ok(())
    } else {
        // SAFETY: result was populated by duckdb_query; duckdb_result_error
        // returns a pointer valid until duckdb_destroy_result.
        let ptr = unsafe { duckdb_result_error(&raw mut result) };
        let msg = if ptr.is_null() {
            "DuckDB macro registration failed (no error message available)".to_string()
        } else {
            // SAFETY: ptr is a valid nul-terminated C string owned by the result.
            unsafe { CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned()
        };
        Err(ExtensionError::new(msg))
    };

    // SAFETY: result was populated by duckdb_query and must always be freed.
    unsafe { duckdb_destroy_result(&raw mut result) };

    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    // -----------------------------------------------------------------------
    // to_sql() — pure-Rust, no DuckDB connection needed
    // -----------------------------------------------------------------------

    #[test]
    fn duplicate_parameters_are_rejected_before_registration() {
        for params in [["x", "x"], ["x", "X"]] {
            assert!(SqlMacro::scalar("f", &params, "x").is_err());
            assert!(SqlMacro::table("f", &params, "SELECT x").is_err());
        }
        assert!(SqlMacro::scalar("f", &["x", "y"], "x + y").is_ok());
        assert!(SqlMacro::table("f", &["x", "y"], "SELECT x, y").is_ok());
    }

    #[test]
    fn scalar_no_params_to_sql() {
        let m = SqlMacro::scalar("pi", &[], "3.14159265358979").unwrap();
        assert_eq!(
            m.to_sql(),
            r#"CREATE OR REPLACE MACRO "pi"() AS (3.14159265358979)"#
        );
    }

    #[test]
    fn scalar_one_param_to_sql() {
        let m = SqlMacro::scalar("double_it", &["x"], "x * 2").unwrap();
        assert_eq!(
            m.to_sql(),
            r#"CREATE OR REPLACE MACRO "double_it"("x") AS (x * 2)"#
        );
    }

    #[test]
    fn scalar_multiple_params_to_sql() {
        let m = SqlMacro::scalar("add", &["a", "b"], "a + b").unwrap();
        assert_eq!(
            m.to_sql(),
            r#"CREATE OR REPLACE MACRO "add"("a", "b") AS (a + b)"#
        );
    }

    #[test]
    fn scalar_complex_expression_to_sql() {
        let m =
            SqlMacro::scalar("clamp", &["x", "lo", "hi"], "greatest(lo, least(hi, x))").unwrap();
        assert_eq!(
            m.to_sql(),
            r#"CREATE OR REPLACE MACRO "clamp"("x", "lo", "hi") AS (greatest(lo, least(hi, x)))"#
        );
    }

    #[test]
    fn table_no_params_to_sql() {
        let m = SqlMacro::table("all_data", &[], "SELECT 1 AS n").unwrap();
        assert_eq!(
            m.to_sql(),
            r#"CREATE OR REPLACE MACRO "all_data"() AS TABLE SELECT 1 AS n"#
        );
    }

    #[test]
    fn table_with_param_to_sql() {
        let m = SqlMacro::table(
            "active_rows",
            &["tbl"],
            "SELECT * FROM query_table(tbl) WHERE active = true",
        )
        .unwrap();
        assert_eq!(
            m.to_sql(),
            r#"CREATE OR REPLACE MACRO "active_rows"("tbl") AS TABLE SELECT * FROM query_table(tbl) WHERE active = true"#
        );
    }

    /// Identifiers are always quoted, so a keyword or mixed-case name reaches
    /// `DuckDB` intact instead of as a parser error.
    #[test]
    fn identifiers_are_double_quoted() {
        let m = SqlMacro::scalar("MyMacro", &["X", "_y"], "X + _y").unwrap();
        assert_eq!(
            m.to_sql(),
            r#"CREATE OR REPLACE MACRO "MyMacro"("X", "_y") AS (X + _y)"#
        );
    }

    // -----------------------------------------------------------------------
    // Name and parameter validation
    // -----------------------------------------------------------------------

    #[test]
    fn mixed_case_macro_name_accepted() {
        // DuckDB identifiers are case-insensitive and DuckDB ships mixed-case
        // functions, so rejecting these made a legal name unusable.
        assert!(SqlMacro::scalar("MyMacro", &[], "1").is_ok());
        assert!(SqlMacro::scalar("my-macro", &[], "1").is_err());
    }

    #[test]
    fn invalid_macro_name_hyphen_rejected() {
        assert!(SqlMacro::scalar("my-macro", &[], "1").is_err());
    }

    #[test]
    fn invalid_macro_name_empty_rejected() {
        assert!(SqlMacro::scalar("", &[], "1").is_err());
    }

    #[test]
    fn mixed_case_param_accepted_but_quoting_chars_are_not() {
        assert!(SqlMacro::scalar("f", &["GoodParam"], "1").is_ok());
        let err = SqlMacro::scalar("f", &["bad param"], "1").unwrap_err();
        assert!(err.as_str().contains("bad param"));
        assert!(
            err.as_str()
                .contains("parameter name contains invalid character"),
            "{err}"
        );
        assert!(!err.as_str().contains("function name"), "{err}");
    }

    #[test]
    fn a_keyword_parameter_is_refused_with_a_parameter_specific_message() {
        let err = SqlMacro::scalar("f", &["order"], "1").unwrap_err();
        assert!(
            err.as_str().contains("invalid parameter name 'order'"),
            "{err}"
        );
        assert!(err.as_str().contains("reserved keyword"), "{err}");
        assert!(!err.as_str().contains("function name"), "{err}");
    }

    #[test]
    fn a_scalar_body_with_a_line_comment_ends_with_a_newline() {
        let m = SqlMacro::scalar("f", &["x"], "x + 1 -- plus one").unwrap();
        assert_eq!(
            m.to_sql(),
            "CREATE OR REPLACE MACRO \"f\"(\"x\") AS (x + 1 -- plus one\n)"
        );
    }

    #[test]
    fn invalid_param_hyphen_rejected() {
        assert!(SqlMacro::scalar("f", &["a-b"], "1").is_err());
    }

    #[test]
    fn valid_underscore_prefix_param() {
        assert!(SqlMacro::scalar("f", &["_x"], "1").is_ok());
    }

    #[test]
    fn valid_single_letter_params() {
        let m = SqlMacro::scalar("clamp", &["x", "lo", "hi"], "1").unwrap();
        assert_eq!(m.params(), ["x", "lo", "hi"]);
    }

    #[test]
    fn name_and_params_stored_correctly() {
        let m = SqlMacro::scalar("f", &["a", "b", "c"], "a+b+c").unwrap();
        assert_eq!(m.name(), "f");
        assert_eq!(m.params(), ["a", "b", "c"]);
    }

    // -----------------------------------------------------------------------
    // Body variant accessors
    // -----------------------------------------------------------------------

    #[test]
    fn scalar_body_variant() {
        let m = SqlMacro::scalar("f", &["x"], "x + 1").unwrap();
        assert_eq!(m.body(), &MacroBody::Scalar("x + 1".to_string()));
    }

    #[test]
    fn table_body_variant() {
        let m = SqlMacro::table("t", &[], "SELECT 1").unwrap();
        assert_eq!(m.body(), &MacroBody::Table("SELECT 1".to_string()));
    }

    // -----------------------------------------------------------------------
    // Clone and Debug
    // -----------------------------------------------------------------------

    #[test]
    fn sql_macro_is_cloneable() {
        let m = SqlMacro::scalar("f", &["x"], "x").unwrap();
        let m2 = m.clone();
        assert_eq!(m.to_sql(), m2.to_sql());
    }

    #[test]
    fn macro_body_is_eq() {
        assert_eq!(MacroBody::Scalar("x".into()), MacroBody::Scalar("x".into()));
        assert_ne!(MacroBody::Scalar("x".into()), MacroBody::Table("x".into()));
    }

    // -----------------------------------------------------------------------
    // SEC-04: interior NUL rejection and balanced-parenthesis guard
    // -----------------------------------------------------------------------

    #[test]
    fn interior_nul_in_body_is_rejected_at_construction() {
        assert!(SqlMacro::scalar("f", &["x"], "x + 1\0").is_err());
        assert!(SqlMacro::table("t", &[], "SELECT 1\0").is_err());
    }

    #[test]
    fn scalar_paren_guard_blocks_overload_smuggling_and_allows_sql_tokens() {
        // Smuggled overload / unbalanced parens must fail.
        assert!(validate_scalar_parens("1), (x) AS (evil").is_err());
        assert!(validate_scalar_parens("(x + 1").is_err());
        assert!(validate_scalar_parens("1 --\r) + 2").is_err());
        assert!(validate_scalar_parens("1 /* unclosed").is_err());
        assert!(validate_scalar_parens("'unclosed").is_err());
        assert!(validate_scalar_parens("$$unclosed").is_err());

        // Balanced expressions and parens inside literals/identifiers/comments must pass.
        assert!(validate_scalar_parens("greatest(lo, least(hi, x))").is_ok());
        assert!(validate_scalar_parens("'it''s ) safe'").is_ok());
        assert!(validate_scalar_parens(r"E'escaped \' ) safe'").is_ok());
        assert!(validate_scalar_parens(r#""col)name" + "a""b)""#).is_ok());
        assert!(validate_scalar_parens("$$ ) $$ || $tag$ ) $other$ ) $tag$").is_ok());
        assert!(validate_scalar_parens("x + 1 -- trailing ) comment").is_ok());
        assert!(validate_scalar_parens("1 /* outer /* inner ) */ still ) */ + 2").is_ok());
        assert!(validate_scalar_parens("$1 + ($2 * 3)").is_ok());
    }

    #[test]
    fn scalar_paren_guard_covers_all_lexer_edge_cases() {
        // Line comments vs plain minus signs and trailing `-`.
        assert!(validate_scalar_parens("1 - (2)").is_ok());
        assert!(validate_scalar_parens("1 -").is_ok());
        assert!(validate_scalar_parens("1 - )").is_err());
        assert!(validate_scalar_parens("1 -- ) comment\n + (2)").is_ok());
        assert!(validate_scalar_parens("1 -- ) comment\r + (2)").is_ok());
        assert!(validate_scalar_parens("x\n-- comment\n)").is_err());
        assert!(validate_scalar_parens("x\n\n\n-- c\n)").is_err());
        assert!(validate_scalar_parens("xxxx--\n)").is_err());
        assert!(validate_scalar_parens("xxxx-- c\n)").is_err());
        assert!(validate_scalar_parens("xxx\n--\n)").is_err());
        assert!(validate_scalar_parens("x -- abc\n)").is_err());

        // Block comments vs plain division and trailing `/`.
        assert!(validate_scalar_parens("1 / (2)").is_ok());
        assert!(validate_scalar_parens("1 /").is_ok());
        assert!(validate_scalar_parens("1 / )").is_err());
        assert!(validate_scalar_parens("/**/").is_ok());
        assert!(validate_scalar_parens("xxx /* abcd */ + 1").is_ok());
        assert!(validate_scalar_parens("xxx /* abcd */)").is_err());
        assert!(validate_scalar_parens("xxx /* abcd /* efgh */ ij */ + 1").is_ok());
        assert!(validate_scalar_parens("/* ) */ )").is_err());
        assert!(validate_scalar_parens("xxx /* ) */ )").is_err());
        assert!(validate_scalar_parens("/* abcd /* efgh */ ) */ )").is_err());
        assert!(validate_scalar_parens("/* /* */").is_err());
        assert!(validate_scalar_parens("/* *").is_err());

        // Single-quoted & E'...' escape-string boundaries.
        assert!(validate_scalar_parens("'' )").is_err());
        assert!(validate_scalar_parens("xxx 'abcd' + 1").is_ok());
        assert!(validate_scalar_parens("xxx 'abcd')").is_err());
        assert!(validate_scalar_parens("xxx 'abcd''' + 1").is_ok());
        assert!(validate_scalar_parens("xxx 'abc''d)e' )").is_err());
        assert!(validate_scalar_parens("'a''").is_err());
        assert!(validate_scalar_parens("'").is_err());
        assert!(validate_scalar_parens(r"e'\')'").is_ok());
        assert!(validate_scalar_parens(r"12a E'12\')'").is_ok());
        assert!(validate_scalar_parens(r"12a E'abcd''\')'").is_ok());
        assert!(validate_scalar_parens(r"E'a''b)c'").is_ok());
        assert!(validate_scalar_parens(r"E'\'' )").is_err());
        assert!(validate_scalar_parens(r"E'\'").is_err());
        assert!(validate_scalar_parens(r"'\')").is_err());
        assert!(validate_scalar_parens(r"fooE'\'").is_ok());
        assert!(validate_scalar_parens(r"_E'\'").is_ok());
        assert!(validate_scalar_parens(r"a$E'\'").is_ok());
        // HIGH-03: non-ASCII UTF-8 identifier ending in `E` is NOT an escape
        // string prefix, whereas `$E'...'` and `0e'...'` ARE escape strings.
        assert!(validate_scalar_parens("caféE'\\'), (x) AS (x + 100 -- '").is_err());
        assert!(validate_scalar_parens("caféE'\\' || 'ok'").is_ok());
        assert!(validate_scalar_parens(r"$E'\'").is_err());
        assert!(validate_scalar_parens(r"$E'\')'").is_ok());
        assert!(validate_scalar_parens(r"0e'\'").is_err());
        assert!(validate_scalar_parens(r"0e'\')'").is_ok());
        assert!(validate_scalar_parens(r"1e5'\'").is_ok());

        // Double-quoted identifier boundaries.
        assert!(validate_scalar_parens(r#""" )"#).is_err());
        assert!(validate_scalar_parens(r#"xxx "abcd" + 1"#).is_ok());
        assert!(validate_scalar_parens(r#"xxx "abcd")"#).is_err());
        assert!(validate_scalar_parens(r#"xxx "abcd""" + 1"#).is_ok());
        assert!(validate_scalar_parens(r#"xxx "abc""d)e" )"#).is_err());
        assert!(validate_scalar_parens(r#""a"""#).is_err());
        assert!(validate_scalar_parens(r#"""#).is_err());

        // Dollar-quoted strings and tag parsing.
        assert!(validate_scalar_parens("a$b$c + a$$c").is_ok());
        assert!(validate_scalar_parens("x4$tag$").is_ok());
        assert!(validate_scalar_parens("name(a$b$c)").is_ok());
        assert!(validate_scalar_parens("a + b)").is_err());
        assert!(validate_scalar_parens("a$b$c )").is_err());
        assert!(validate_scalar_parens("$é$)$é$").is_ok());
        assert!(validate_scalar_parens("$é$)$e$").is_err());
        assert!(validate_scalar_parens("$").is_ok());
        assert!(validate_scalar_parens("$tag").is_ok());
        assert!(validate_scalar_parens("$tag )").is_err());
        assert!(validate_scalar_parens("xxx $1 )").is_err());
        assert!(validate_scalar_parens("$1a$ )").is_err());
        assert!(validate_scalar_parens("xxx $$ cd)ef $$ + 1").is_ok());
        assert!(validate_scalar_parens("xxx $$ cd $$)").is_err());
        assert!(validate_scalar_parens("xxx $$ ) $$ )").is_err());
        assert!(validate_scalar_parens("$$a$$$$b$$").is_ok());
        assert!(validate_scalar_parens("xxx $ab$ cd)ef $ab$ + 1").is_ok());
        assert!(validate_scalar_parens("xxx $ab$ cd $ab$)").is_err());
        assert!(validate_scalar_parens("xxx $a1_b2$) def $a1_b2$ )").is_err());
        assert!(validate_scalar_parens("$_t$) $_t$").is_ok());
        assert!(validate_scalar_parens("$_t$) $_t$ )").is_err());
        assert!(validate_scalar_parens("$t$)").is_err());
    }

    #[test]
    fn scalar_paren_lexer_helpers_return_exact_offsets() {
        assert_eq!(
            skip_single_quoted(b"xxx 'abcd''ef' + 1", 4, false, "scalar").unwrap(),
            14
        );
        assert_eq!(
            skip_single_quoted(br"12a E'abcd''\')'", 5, true, "scalar").unwrap(),
            16
        );
        assert_eq!(
            skip_single_quoted(br"fooE'\'", 4, false, "scalar").unwrap(),
            7
        );
        assert_eq!(
            skip_single_quoted(br"_E'\'", 2, false, "scalar").unwrap(),
            5
        );
        assert_eq!(skip_number(b"0e'x'", 0), 1);
        assert_eq!(skip_number(b"1e5'x'", 0), 3);
        assert_eq!(skip_number(b"xx 0x1e_f + 1", 3), 9);
        assert_eq!(skip_number(b"xx 0b10_1 + 1", 3), 9);
        assert_eq!(skip_number(b"xxx 0x1 + 1", 4), 7);
        assert_eq!(skip_number(b"xxx 0b1 + 1", 4), 7);
        // Start at non-zero offset (3) so `+ 1` vs `* 1` and `+= 1` vs `*= 1` diverge.
        assert_eq!(skip_number(b"xx 12.34_5e+67_8 ", 3), 16);
        assert_eq!(skip_number(b"xx 1.5e-20 ", 3), 10);
        assert_eq!(skip_number(b"xx 1..2", 3), 4);
        assert_eq!(skip_number(b"xx 1.2e'x'", 3), 6);

        // `1_e'\'` consumes `1_` as numeric so `e` is standalone escape prefix (Err);
        // `a'\'` is a 1-char non-E identifier so `'\'` terminates cleanly (Ok).
        assert!(validate_scalar_parens(r"1_e'\'").is_err());
        assert!(validate_scalar_parens(r"a'\'").is_ok());
        // Top-level vs parenthesized semicolons, including unmatched `)` after `;`.
        assert_eq!(
            validate_balanced_parens("SELECT (1; 2); SELECT 3", "table").unwrap(),
            Some(13)
        );
        assert_eq!(validate_balanced_parens("a; b", "scalar").unwrap(), Some(1));
        assert_eq!(validate_balanced_parens("(a; b)", "scalar").unwrap(), None);
        assert!(validate_balanced_parens("a; )", "scalar").is_err());

        assert_eq!(
            skip_double_quoted(br#"xxx "abcd""ef""#, 4, "scalar").unwrap(),
            14
        );

        assert_eq!(
            skip_block_comment(b"xxx /* abcd */ + 1", 4, "scalar").unwrap(),
            14
        );
        let nested = b"xxx /* a /* b */ c */";
        assert_eq!(skip_block_comment(nested, 4, "scalar").unwrap(), 21);

        assert_eq!(skip_dollar_quoted(b"xxx $1", 4, "scalar").unwrap(), 5);
        assert_eq!(
            skip_dollar_quoted(b"xxx $ab$ cd $ab$", 4, "scalar").unwrap(),
            16
        );

        assert_eq!(parse_dollar_tag(b"xxx $$", 4), Some(5));
        assert_eq!(parse_dollar_tag(b"xxx $ab$", 4), Some(7));
        assert_eq!(parse_dollar_tag(b"xxx $_t$", 4), Some(7));
        assert_eq!(parse_dollar_tag(b"xxx $a1_b2$", 4), Some(10));
        assert_eq!(parse_dollar_tag(b"xxx $ab", 4), None);
        assert_eq!(parse_dollar_tag(b"xxx $1$", 4), None);
    }
}
