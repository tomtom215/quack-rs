// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Scalar functions written as ordinary Rust closures.
//!
//! [`ScalarFunctionBuilder::function`][crate::scalar::ScalarFunctionBuilder::function]
//! takes an `unsafe extern "C" fn`, which means every scalar function — the most
//! common kind of extension function by far — starts with raw pointers, manual
//! offset arithmetic, and the NULL-propagation contract described in
//! [`NullHandling`]. The constructors here take a
//! safe closure instead:
//!
//! ```rust,no_run
//! use quack_rs::scalar::ScalarFunctionBuilder;
//!
//! # fn demo(con: libduckdb_sys::duckdb_connection)
//! # -> Result<(), quack_rs::error::ExtensionError> {
//! // SAFETY: `con` is the connection DuckDB handed the entry point.
//! unsafe {
//!     ScalarFunctionBuilder::map1("double_it", |x: i64| x * 2)?.register(con)?;
//!     ScalarFunctionBuilder::map2("add", |a: i64, b: i64| a + b)?.register(con)?;
//!     ScalarFunctionBuilder::map1_str("shout", |s: &str| s.to_uppercase())?
//!         .register(con)?;
//!     // `None` is SQL NULL.
//!     ScalarFunctionBuilder::map1_str("email_domain", |s: &str| {
//!         s.split_once('@').map(|(_, domain)| domain.to_owned())
//!     })?
//!     .register(con)?;
//!     // `Err` fails the query with its message.
//!     ScalarFunctionBuilder::try_map1_str("parse_int", |s: &str| s.trim().parse::<i64>())?
//!         .register(con)?;
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # What they take care of
//!
//! - **Types.** Parameter and return types are derived from the closure's
//!   signature, so a mismatch is a compile error rather than a registration
//!   failure or a misread vector.
//! - **NULLs.** `map1` / `map2` / `map3` / `map1_str` / `map2_str` and their
//!   `try_*` forms implement SQL's NULL-in-NULL-out: a row with any NULL
//!   argument is skipped and its result set NULL. `DuckDB` does *not* do this for you — see
//!   [`DataChunk::propagate_nulls`][crate::data_chunk::DataChunk::propagate_nulls].
//!   The `*_opt` variants hand the closure `Option`s instead and register
//!   [`SpecialNullHandling`][crate::types::NullHandling::SpecialNullHandling].
//! - **NULL results.** Every constructor accepts a closure returning
//!   `Option<R>`: `None` writes SQL NULL for that row. This is independent of
//!   NULL *arguments* — the NULL-propagating constructors still never call the
//!   closure for those.
//! - **Panics and errors.** The closure runs inside `catch_unwind`, and a panic
//!   becomes a `DuckDB` error on that query rather than a process abort. The
//!   `try_*` constructors ([`try_map1`][ScalarFunctionBuilder::try_map1],
//!   [`try_map2`][ScalarFunctionBuilder::try_map2],
//!   [`try_map3`][ScalarFunctionBuilder::try_map3],
//!   [`try_map1_str`][ScalarFunctionBuilder::try_map1_str],
//!   [`try_map2_str`][ScalarFunctionBuilder::try_map2_str]) take a closure
//!   returning `Result<R, E>`; an `Err` fails the query with `E`'s `Display`
//!   text. Return `Ok(None)` for NULL and `Err` for bad input.
//! - **A fixed signature.** They return a
//!   [`TypedScalarFunctionBuilder`], not a [`ScalarFunctionBuilder`]: it has no
//!   `returns` / `param` / `function` / `extra_info`, because redeclaring the
//!   signature after the fact would make the closure read and write vectors of
//!   the wrong width. Register it with
//!   [`TypedScalarFunctionBuilder::register`] or
//!   [`Registrar::register_typed_scalar`][crate::connection::Registrar::register_typed_scalar].
//!   To overload one name with several closures (one per argument type),
//!   add each to one set with
//!   [`ScalarFunctionSetBuilder::overload_typed`][crate::scalar::ScalarFunctionSetBuilder::overload_typed]:
//!   before `DuckDB` v1.5.0 a second registration under a taken name fails.
//!
//! # Cost
//!
//! One indirect call per *chunk*, not per row: the closure is monomorphised into
//! a per-chunk executor when the function is built, and only that executor is
//! reached through `dyn`. The inner row loop is the same code the hand-written
//! callback would have been.
//!
//! # When to drop down
//!
//! Reach for [`scalar_callback!`][crate::scalar_callback] and the raw builder
//! when the function needs `STRUCT` / `LIST` / `MAP` arguments, variable arity,
//! bind-time constant folding, or per-thread local state.

use crate::error::ExtensionError;
use crate::scalar::builder::ScalarFunctionBuilder;
use crate::scalar::typed_builder::TypedScalarFunctionBuilder;
use crate::types::{NullHandling, TypeId};
use crate::vector::{VectorReader, VectorWriter};

mod fallible;
mod ternary;

/// A Rust type that maps 1:1 onto a `DuckDB` scalar column type.
///
/// Implemented for `bool`, every signed and unsigned integer width `DuckDB` has
/// (`i8`..`i128`, `u8`..`u128`), and `f32` / `f64`. These are the types the
/// closure-based constructors accept as arguments.
///
/// # Safety
///
/// [`read`][Self::read] performs an unchecked typed read of a vector's data
/// buffer. An implementation must return the type that
/// [`type_id`][Self::type_id] names, or reads will silently reinterpret memory.
/// This is why the trait is `unsafe` to implement; using it is entirely safe.
pub unsafe trait ScalarValue: Copy + Send + Sync + 'static {
    /// The `DuckDB` column type this maps to.
    fn type_id() -> TypeId;

    /// Reads row `row` of `reader` as `Self`.
    ///
    /// # Safety
    ///
    /// `reader` must cover a vector whose type is [`type_id`][Self::type_id],
    /// and `row` must be within its row count.
    unsafe fn read(reader: &VectorReader, row: usize) -> Self;
}

/// A Rust type a scalar closure can return.
///
/// Implemented for every [`ScalarValue`], plus `String` and `Vec<u8>` for
/// `VARCHAR` and `BLOB` results, and for `Option<R>` of any of them: `None`
/// writes SQL NULL for that row, so a closure can return NULL for some
/// non-NULL inputs.
///
/// # Safety
///
/// [`write`][Self::write] performs an unchecked typed write into a vector's
/// data buffer; see [`ScalarValue`].
pub unsafe trait ScalarOut: Send + Sync + 'static {
    /// The `DuckDB` column type this maps to.
    fn type_id() -> TypeId;

    /// Writes `value` into row `row` of `writer`.
    ///
    /// # Safety
    ///
    /// `writer` must cover a vector whose type is [`type_id`][Self::type_id],
    /// and `row` must be within its capacity.
    unsafe fn write(writer: &mut VectorWriter, row: usize, value: Self);
}

macro_rules! impl_scalar_value {
    ($($rust:ty => $variant:ident, $read:ident, $write:ident;)*) => {
        $(
            // SAFETY: `type_id` names the DuckDB type whose physical layout
            // `VectorReader::$read` and `VectorWriter::$write` are documented to
            // read and write.
            unsafe impl ScalarValue for $rust {
                #[inline]
                fn type_id() -> TypeId { TypeId::$variant }
                #[inline]
                unsafe fn read(reader: &VectorReader, row: usize) -> Self {
                    // SAFETY: forwarded from this method's own contract.
                    unsafe { reader.$read(row) }
                }
            }
            // SAFETY: as above.
            unsafe impl ScalarOut for $rust {
                #[inline]
                fn type_id() -> TypeId { TypeId::$variant }
                #[inline]
                unsafe fn write(writer: &mut VectorWriter, row: usize, value: Self) {
                    // SAFETY: forwarded from this method's own contract.
                    unsafe { writer.$write(row, value) };
                }
            }
        )*
    };
}

impl_scalar_value! {
    bool => Boolean,   read_bool, write_bool;
    i8   => TinyInt,   read_i8,   write_i8;
    i16  => SmallInt,  read_i16,  write_i16;
    i32  => Integer,   read_i32,  write_i32;
    i64  => BigInt,    read_i64,  write_i64;
    i128 => HugeInt,   read_i128, write_i128;
    u8   => UTinyInt,  read_u8,   write_u8;
    u16  => USmallInt, read_u16,  write_u16;
    u32  => UInteger,  read_u32,  write_u32;
    u64  => UBigInt,   read_u64,  write_u64;
    u128 => UHugeInt,  read_u128, write_u128;
    f32  => Float,     read_f32,  write_f32;
    f64  => Double,    read_f64,  write_f64;
}

// SAFETY: `VectorWriter::write_varchar` writes a VARCHAR `duckdb_string_t`.
unsafe impl ScalarOut for String {
    #[inline]
    fn type_id() -> TypeId {
        TypeId::Varchar
    }
    #[inline]
    unsafe fn write(writer: &mut VectorWriter, row: usize, value: Self) {
        // SAFETY: forwarded from this method's own contract.
        unsafe { writer.write_varchar(row, &value) };
    }
}

// SAFETY: `VectorWriter::write_blob` writes a BLOB `duckdb_string_t`.
unsafe impl ScalarOut for Vec<u8> {
    #[inline]
    fn type_id() -> TypeId {
        TypeId::Blob
    }
    #[inline]
    unsafe fn write(writer: &mut VectorWriter, row: usize, value: Self) {
        // SAFETY: forwarded from this method's own contract.
        unsafe { writer.write_blob(row, &value) };
    }
}

/// `None` is SQL NULL.
///
/// The column type is `R`'s; `Some(v)` writes `v` exactly as `R` would, and
/// `None` marks the row NULL through [`VectorWriter::set_null`]. This lets
/// [`map1`][ScalarFunctionBuilder::map1] and its siblings return NULL for an
/// input that is not NULL — `map1_str("domain", |s: &str| s.split_once('@')
/// .map(|(_, d)| d.to_owned()))` — without dropping to
/// [`scalar_callback!`][crate::scalar_callback].
///
/// It does not change how NULL *arguments* are treated: the NULL-propagating
/// constructors still skip a row with a NULL argument and write NULL without
/// calling the closure. Use the `*_opt` constructors to see NULL arguments.
// SAFETY: both arms uphold `R::write`'s contract: `Some` forwards to it with
// the same writer and row, and `None` only touches the validity mask of a row
// the caller guarantees is in bounds. `type_id` is `R`'s, so the vector the
// caller provides is the one `R::write` expects.
unsafe impl<R: ScalarOut> ScalarOut for Option<R> {
    #[inline]
    fn type_id() -> TypeId {
        R::type_id()
    }
    #[inline]
    unsafe fn write(writer: &mut VectorWriter, row: usize, value: Self) {
        match value {
            // SAFETY: forwarded from this method's own contract; the vector's
            // type is `R::type_id()`.
            Some(value) => unsafe { R::write(writer, row, value) },
            // SAFETY: `row` is within the vector's capacity per this method's
            // contract.
            None => unsafe { writer.set_null(row) },
        }
    }
}

impl ScalarFunctionBuilder {
    /// A unary scalar function from a safe closure, with SQL NULL propagation.
    ///
    /// Parameter and return types come from the closure's signature. A row whose
    /// argument is NULL yields NULL without calling the closure.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is not a valid SQL identifier.
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use quack_rs::scalar::ScalarFunctionBuilder;
    ///
    /// # fn demo(con: libduckdb_sys::duckdb_connection)
    /// # -> Result<(), quack_rs::error::ExtensionError> {
    /// // SAFETY: `con` is the connection DuckDB handed the entry point.
    /// unsafe { ScalarFunctionBuilder::map1("double_it", |x: i64| x * 2)?.register(con) }
    /// # }
    /// ```
    pub fn map1<A, R, F>(name: &str, f: F) -> Result<TypedScalarFunctionBuilder, ExtensionError>
    where
        A: ScalarValue,
        R: ScalarOut,
        F: Fn(A) -> R + Send + Sync + 'static,
    {
        TypedScalarFunctionBuilder::from_exec(
            name,
            &[A::type_id()],
            R::type_id(),
            NullHandling::DefaultNullHandling,
            Box::new(move |chunk, writer| {
                // SAFETY: DuckDB declared one parameter, so column 0 exists and
                // has the type `A::type_id()` named at registration.
                let a = unsafe { chunk.reader(0) };
                let n = chunk.size();
                if a.all_valid() {
                    for row in 0..n {
                        // SAFETY: the column's type was declared as `A`, `row < n`,
                        // and `all_valid()` guarantees every row is non-NULL.
                        let value = f(unsafe { A::read(&a, row) });
                        // SAFETY: the result vector's type was declared as `R`.
                        unsafe { R::write(writer, row, value) };
                    }
                } else {
                    for row in 0..n {
                        // SAFETY: `row` is within the chunk.
                        if unsafe { a.is_valid(row) } {
                            // SAFETY: the column's type was declared as `A`.
                            let value = f(unsafe { A::read(&a, row) });
                            // SAFETY: the result vector's type was declared as `R`.
                            unsafe { R::write(writer, row, value) };
                        } else {
                            // SAFETY: `row` is within the output vector.
                            unsafe { writer.set_null(row) };
                        }
                    }
                }
                Ok(())
            }),
        )
    }

    /// A binary scalar function from a safe closure, with SQL NULL propagation.
    ///
    /// A row with either argument NULL yields NULL without calling the closure.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is not a valid SQL identifier.
    // The per-row NULL-propagation test `a.is_valid(row) && b.is_valid(row)`
    // lives in a closure that only ever runs inside DuckDB's expression
    // executor, so a `--lib` run cannot reach it and the `&& -> ||` mutant
    // survives there. It does not survive the end-to-end suite:
    // `typed_scalar_closures_cover_the_common_shapes` in
    // `tests/ffi_roundtrip.rs` asserts that map2 NULLs out a row where
    // *either* argument is NULL, reading from a real column rather than a
    // constant-folded literal.
    #[cfg_attr(test, mutants::skip)]
    pub fn map2<A, B, R, F>(name: &str, f: F) -> Result<TypedScalarFunctionBuilder, ExtensionError>
    where
        A: ScalarValue,
        B: ScalarValue,
        R: ScalarOut,
        F: Fn(A, B) -> R + Send + Sync + 'static,
    {
        TypedScalarFunctionBuilder::from_exec(
            name,
            &[A::type_id(), B::type_id()],
            R::type_id(),
            NullHandling::DefaultNullHandling,
            Box::new(move |chunk, writer| {
                // SAFETY: two parameters were declared, so both columns exist
                // with the types named at registration.
                let (a, b) = unsafe { (chunk.reader(0), chunk.reader(1)) };
                let n = chunk.size();
                if a.all_valid() && b.all_valid() {
                    for row in 0..n {
                        // SAFETY: both columns were declared as `A` and `B`, `row < n`,
                        // and both vectors have no NULLs.
                        let value = unsafe { f(A::read(&a, row), B::read(&b, row)) };
                        // SAFETY: the result vector's type was declared as `R`.
                        unsafe { R::write(writer, row, value) };
                    }
                } else {
                    for row in 0..n {
                        // SAFETY: `row` is within the chunk.
                        if unsafe { a.is_valid(row) && b.is_valid(row) } {
                            // SAFETY: the columns' types were declared as `A` and `B`.
                            let value = unsafe { f(A::read(&a, row), B::read(&b, row)) };
                            // SAFETY: the result vector's type was declared as `R`.
                            unsafe { R::write(writer, row, value) };
                        } else {
                            // SAFETY: `row` is within the output vector.
                            unsafe { writer.set_null(row) };
                        }
                    }
                }
                Ok(())
            }),
        )
    }

    /// A unary scalar function that **sees** NULLs.
    ///
    /// Registers
    /// [`SpecialNullHandling`][crate::types::NullHandling::SpecialNullHandling],
    /// so `DuckDB` neither expects nor asserts NULL-in-NULL-out. The closure
    /// receives `None` for a NULL argument and returning `None` writes NULL —
    /// which is what `coalesce`-like and `is_null`-like functions need.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is not a valid SQL identifier.
    pub fn map1_opt<A, R, F>(name: &str, f: F) -> Result<TypedScalarFunctionBuilder, ExtensionError>
    where
        A: ScalarValue,
        R: ScalarOut,
        F: Fn(Option<A>) -> Option<R> + Send + Sync + 'static,
    {
        TypedScalarFunctionBuilder::from_exec(
            name,
            &[A::type_id()],
            R::type_id(),
            NullHandling::SpecialNullHandling,
            Box::new(move |chunk, writer| {
                // SAFETY: one parameter was declared, so column 0 exists.
                let a = unsafe { chunk.reader(0) };
                let n = chunk.size();
                if a.all_valid() {
                    for row in 0..n {
                        // SAFETY: `row < n` and every row is valid; column type is `A`.
                        let arg = Some(unsafe { A::read(&a, row) });
                        match f(arg) {
                            // SAFETY: the result vector's type was declared as `R`.
                            Some(value) => unsafe { R::write(writer, row, value) },
                            // SAFETY: `row` is within the output vector.
                            None => unsafe { writer.set_null(row) },
                        }
                    }
                } else {
                    for row in 0..n {
                        // SAFETY: `row` is within the chunk; the column's type was
                        // declared as `A`.
                        let arg = unsafe { a.is_valid(row).then(|| A::read(&a, row)) };
                        match f(arg) {
                            // SAFETY: the result vector's type was declared as `R`.
                            Some(value) => unsafe { R::write(writer, row, value) },
                            // SAFETY: `row` is within the output vector.
                            None => unsafe { writer.set_null(row) },
                        }
                    }
                }
                Ok(())
            }),
        )
    }

    /// A binary scalar function that **sees** NULLs.
    ///
    /// See [`map1_opt`][Self::map1_opt].
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is not a valid SQL identifier.
    // The all-valid fast-path check `left.all_valid() && right.all_valid()`
    // lives in a closure that only ever runs inside DuckDB's expression
    // executor, so a `--lib` run cannot reach it and the `&& -> ||` mutant
    // survives there. It is exercised end-to-end against real chunks with NULLs
    // in either column by `typed_scalar_closures_cover_the_common_shapes` in
    // `tests/ffi_roundtrip.rs`.
    #[cfg_attr(test, mutants::skip)]
    pub fn map2_opt<A, B, R, F>(
        name: &str,
        f: F,
    ) -> Result<TypedScalarFunctionBuilder, ExtensionError>
    where
        A: ScalarValue,
        B: ScalarValue,
        R: ScalarOut,
        F: Fn(Option<A>, Option<B>) -> Option<R> + Send + Sync + 'static,
    {
        TypedScalarFunctionBuilder::from_exec(
            name,
            &[A::type_id(), B::type_id()],
            R::type_id(),
            NullHandling::SpecialNullHandling,
            Box::new(move |chunk, writer| {
                // SAFETY: two parameters were declared, so both columns exist.
                let (left, right) = unsafe { (chunk.reader(0), chunk.reader(1)) };
                let n = chunk.size();
                if left.all_valid() && right.all_valid() {
                    for row in 0..n {
                        // SAFETY: `row < n` and both columns have no NULLs.
                        let args =
                            unsafe { (Some(A::read(&left, row)), Some(B::read(&right, row))) };
                        match f(args.0, args.1) {
                            // SAFETY: the result vector's type was declared as `R`.
                            Some(value) => unsafe { R::write(writer, row, value) },
                            // SAFETY: `row` is within the output vector.
                            None => unsafe { writer.set_null(row) },
                        }
                    }
                } else {
                    for row in 0..n {
                        // SAFETY: `row` is within the chunk; the columns' types were
                        // declared as `A` and `B`.
                        let args = unsafe {
                            (
                                left.is_valid(row).then(|| A::read(&left, row)),
                                right.is_valid(row).then(|| B::read(&right, row)),
                            )
                        };
                        match f(args.0, args.1) {
                            // SAFETY: the result vector's type was declared as `R`.
                            Some(value) => unsafe { R::write(writer, row, value) },
                            // SAFETY: `row` is within the output vector.
                            None => unsafe { writer.set_null(row) },
                        }
                    }
                }
                Ok(())
            }),
        )
    }

    /// A `VARCHAR`-argument scalar function from a safe closure, with SQL NULL
    /// propagation.
    ///
    /// The closure borrows the string straight out of the vector — no allocation
    /// per row. `VARCHAR` needs its own constructor because the argument is a
    /// borrow with the chunk's lifetime, which a plain type parameter cannot
    /// express.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is not a valid SQL identifier.
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use quack_rs::scalar::ScalarFunctionBuilder;
    ///
    /// # fn demo(con: libduckdb_sys::duckdb_connection)
    /// # -> Result<(), quack_rs::error::ExtensionError> {
    /// // SAFETY: `con` is the connection DuckDB handed the entry point.
    /// unsafe {
    ///     ScalarFunctionBuilder::map1_str("word_count", |s: &str| {
    ///         s.split_whitespace().count() as i64
    ///     })?
    ///     .register(con)
    /// }
    /// # }
    /// ```
    pub fn map1_str<R, F>(name: &str, f: F) -> Result<TypedScalarFunctionBuilder, ExtensionError>
    where
        R: ScalarOut,
        F: for<'a> Fn(&'a str) -> R + Send + Sync + 'static,
    {
        TypedScalarFunctionBuilder::from_exec(
            name,
            &[TypeId::Varchar],
            R::type_id(),
            NullHandling::DefaultNullHandling,
            Box::new(move |chunk, writer| {
                // SAFETY: one VARCHAR parameter was declared, so column 0 exists
                // and holds VARCHAR.
                let a = unsafe { chunk.reader(0) };
                let n = chunk.size();
                if a.all_valid() {
                    for row in 0..n {
                        // SAFETY: the column was declared VARCHAR and every row is valid;
                        // the borrow ends before the chunk does.
                        let value = f(unsafe { a.read_str(row) });
                        // SAFETY: the result vector's type was declared as `R`.
                        unsafe { R::write(writer, row, value) };
                    }
                } else {
                    for row in 0..n {
                        // SAFETY: `row` is within the chunk.
                        if unsafe { a.is_valid(row) } {
                            // SAFETY: the column was declared VARCHAR; the borrow
                            // ends before the chunk does.
                            let value = f(unsafe { a.read_str(row) });
                            // SAFETY: the result vector's type was declared as `R`.
                            unsafe { R::write(writer, row, value) };
                        } else {
                            // SAFETY: `row` is within the output vector.
                            unsafe { writer.set_null(row) };
                        }
                    }
                }
                Ok(())
            }),
        )
    }

    /// A zero-allocation `VARCHAR -> VARCHAR` scalar function returning a
    /// borrowed slice of its input, with SQL NULL propagation (`PERF-02`).
    ///
    /// Unlike [`map1_str`][Self::map1_str] with `String`, the closure returns
    /// `&'a str` directly (for slicing, trimming, prefix/suffix stripping, or
    /// selecting a static string), performing **zero heap allocations per row**.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is not a valid SQL identifier.
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use quack_rs::scalar::ScalarFunctionBuilder;
    ///
    /// # fn demo(con: libduckdb_sys::duckdb_connection)
    /// # -> Result<(), quack_rs::error::ExtensionError> {
    /// // SAFETY: `con` is the connection DuckDB handed the entry point.
    /// unsafe {
    ///     ScalarFunctionBuilder::map1_str_ref("trim_ws", |s: &str| s.trim())?.register(con)
    /// }
    /// # }
    /// ```
    #[cfg_attr(test, mutants::skip)]
    pub fn map1_str_ref<F>(name: &str, f: F) -> Result<TypedScalarFunctionBuilder, ExtensionError>
    where
        F: for<'a> Fn(&'a str) -> &'a str + Send + Sync + 'static,
    {
        TypedScalarFunctionBuilder::from_exec(
            name,
            &[TypeId::Varchar],
            TypeId::Varchar,
            NullHandling::DefaultNullHandling,
            Box::new(move |chunk, writer| {
                // SAFETY: one VARCHAR parameter was declared, so column 0 exists.
                let a = unsafe { chunk.reader(0) };
                let n = chunk.size();
                if a.all_valid() {
                    for row in 0..n {
                        // SAFETY: column 0 is VARCHAR and every row is valid.
                        let out = f(unsafe { a.read_str(row) });
                        // SAFETY: result vector was declared VARCHAR and `row < n`.
                        unsafe { writer.write_varchar(row, out) };
                    }
                } else {
                    for row in 0..n {
                        // SAFETY: `row < n`.
                        if unsafe { a.is_valid(row) } {
                            // SAFETY: column 0 is VARCHAR and row is valid.
                            let out = f(unsafe { a.read_str(row) });
                            // SAFETY: result vector was declared VARCHAR and `row < n`.
                            unsafe { writer.write_varchar(row, out) };
                        } else {
                            // SAFETY: `row < n`.
                            unsafe { writer.set_null(row) };
                        }
                    }
                }
                Ok(())
            }),
        )
    }

    /// A `VARCHAR -> VARCHAR` scalar function returning `Cow<'_, str>`, with
    /// SQL NULL propagation (`PERF-02`).
    ///
    /// Rows that can return a slice unchanged (`Cow::Borrowed`) perform **zero
    /// heap allocations**, while rows that need transformation can return
    /// `Cow::Owned(String)`.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is not a valid SQL identifier.
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use std::borrow::Cow;
    /// use quack_rs::scalar::ScalarFunctionBuilder;
    ///
    /// # fn demo(con: libduckdb_sys::duckdb_connection)
    /// # -> Result<(), quack_rs::error::ExtensionError> {
    /// // SAFETY: `con` is the connection DuckDB handed the entry point.
    /// unsafe {
    ///     ScalarFunctionBuilder::map1_str_cow("normalize_ascii", |s: &str| {
    ///         if s.bytes().all(|b| !b.is_ascii_uppercase()) {
    ///             Cow::Borrowed(s)
    ///         } else {
    ///             Cow::Owned(s.to_ascii_lowercase())
    ///         }
    ///     })?
    ///     .register(con)
    /// }
    /// # }
    /// ```
    #[cfg_attr(test, mutants::skip)]
    pub fn map1_str_cow<F>(name: &str, f: F) -> Result<TypedScalarFunctionBuilder, ExtensionError>
    where
        F: for<'a> Fn(&'a str) -> std::borrow::Cow<'a, str> + Send + Sync + 'static,
    {
        TypedScalarFunctionBuilder::from_exec(
            name,
            &[TypeId::Varchar],
            TypeId::Varchar,
            NullHandling::DefaultNullHandling,
            Box::new(move |chunk, writer| {
                // SAFETY: one VARCHAR parameter was declared, so column 0 exists.
                let a = unsafe { chunk.reader(0) };
                let n = chunk.size();
                if a.all_valid() {
                    for row in 0..n {
                        // SAFETY: column 0 is VARCHAR and every row is valid.
                        let out = f(unsafe { a.read_str(row) });
                        // SAFETY: result vector was declared VARCHAR and `row < n`.
                        unsafe { writer.write_varchar(row, &out) };
                    }
                } else {
                    for row in 0..n {
                        // SAFETY: `row < n`.
                        if unsafe { a.is_valid(row) } {
                            // SAFETY: column 0 is VARCHAR and row is valid.
                            let out = f(unsafe { a.read_str(row) });
                            // SAFETY: result vector was declared VARCHAR and `row < n`.
                            unsafe { writer.write_varchar(row, &out) };
                        } else {
                            // SAFETY: `row < n`.
                            unsafe { writer.set_null(row) };
                        }
                    }
                }
                Ok(())
            }),
        )
    }

    /// A `VARCHAR -> VARCHAR` scalar function that writes each row's output
    /// into a chunk-reused scratch `String` buffer, with SQL NULL propagation
    /// (`PERF-02`).
    ///
    /// The scratch buffer is cleared before every row and reused across all
    /// rows of the chunk, avoiding per-row heap allocations even when every
    /// row builds a new string (e.g., uppercasing or formatting).
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is not a valid SQL identifier.
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use quack_rs::scalar::ScalarFunctionBuilder;
    ///
    /// # fn demo(con: libduckdb_sys::duckdb_connection)
    /// # -> Result<(), quack_rs::error::ExtensionError> {
    /// // SAFETY: `con` is the connection DuckDB handed the entry point.
    /// unsafe {
    ///     ScalarFunctionBuilder::map1_str_into("shout_fast", |s: &str, out: &mut String| {
    ///         out.push_str(s);
    ///         out.make_ascii_uppercase();
    ///     })?
    ///     .register(con)
    /// }
    /// # }
    /// ```
    #[cfg_attr(test, mutants::skip)]
    pub fn map1_str_into<F>(name: &str, f: F) -> Result<TypedScalarFunctionBuilder, ExtensionError>
    where
        F: Fn(&str, &mut String) + Send + Sync + 'static,
    {
        TypedScalarFunctionBuilder::from_exec(
            name,
            &[TypeId::Varchar],
            TypeId::Varchar,
            NullHandling::DefaultNullHandling,
            Box::new(move |chunk, writer| {
                // SAFETY: one VARCHAR parameter was declared, so column 0 exists.
                let a = unsafe { chunk.reader(0) };
                let n = chunk.size();
                let mut buf = String::new();
                if a.all_valid() {
                    for row in 0..n {
                        buf.clear();
                        // SAFETY: column 0 is VARCHAR and every row is valid.
                        f(unsafe { a.read_str(row) }, &mut buf);
                        // SAFETY: result vector was declared VARCHAR and `row < n`.
                        unsafe { writer.write_varchar(row, &buf) };
                    }
                } else {
                    for row in 0..n {
                        // SAFETY: `row < n`.
                        if unsafe { a.is_valid(row) } {
                            buf.clear();
                            // SAFETY: column 0 is VARCHAR and row is valid.
                            f(unsafe { a.read_str(row) }, &mut buf);
                            // SAFETY: result vector was declared VARCHAR and `row < n`.
                            unsafe { writer.write_varchar(row, &buf) };
                        } else {
                            // SAFETY: `row < n`.
                            unsafe { writer.set_null(row) };
                        }
                    }
                }
                Ok(())
            }),
        )
    }

    /// A two-`VARCHAR` scalar function from a safe closure, with SQL NULL
    /// propagation.
    ///
    /// See [`map1_str`][Self::map1_str].
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is not a valid SQL identifier.
    // The per-row NULL-propagation test `a.is_valid(row) && b.is_valid(row)`
    // lives in a closure that only ever runs inside DuckDB's expression
    // executor, so a `--lib` run cannot reach it and the `&& -> ||` mutant
    // survives there. It does not survive the end-to-end suite:
    // `typed_scalar_closures_cover_the_common_shapes` in
    // `tests/ffi_roundtrip.rs` asserts that map2_str NULLs out a row where
    // *either* argument is NULL, reading from a real column rather than a
    // constant-folded literal.
    #[cfg_attr(test, mutants::skip)]
    pub fn map2_str<R, F>(name: &str, f: F) -> Result<TypedScalarFunctionBuilder, ExtensionError>
    where
        R: ScalarOut,
        F: for<'a, 'b> Fn(&'a str, &'b str) -> R + Send + Sync + 'static,
    {
        TypedScalarFunctionBuilder::from_exec(
            name,
            &[TypeId::Varchar, TypeId::Varchar],
            R::type_id(),
            NullHandling::DefaultNullHandling,
            Box::new(move |chunk, writer| {
                // SAFETY: two VARCHAR parameters were declared.
                let (a, b) = unsafe { (chunk.reader(0), chunk.reader(1)) };
                let n = chunk.size();
                if a.all_valid() && b.all_valid() {
                    for row in 0..n {
                        // SAFETY: both columns were declared VARCHAR and have no NULLs.
                        let value = unsafe { f(a.read_str(row), b.read_str(row)) };
                        // SAFETY: the result vector's type was declared as `R`.
                        unsafe { R::write(writer, row, value) };
                    }
                } else {
                    for row in 0..n {
                        // SAFETY: `row` is within the chunk.
                        if unsafe { a.is_valid(row) && b.is_valid(row) } {
                            // SAFETY: both columns were declared VARCHAR.
                            let value = unsafe { f(a.read_str(row), b.read_str(row)) };
                            // SAFETY: the result vector's type was declared as `R`.
                            unsafe { R::write(writer, row, value) };
                        } else {
                            // SAFETY: `row` is within the output vector.
                            unsafe { writer.set_null(row) };
                        }
                    }
                }
                Ok(())
            }),
        )
    }

    /// A `BLOB -> BLOB` scalar function that reuses a single output scratch
    /// buffer across all rows of a chunk (zero per-row heap allocation, `P1`),
    /// with SQL NULL propagation.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is not a valid SQL identifier.
    pub fn map1_blob_into<F>(name: &str, f: F) -> Result<TypedScalarFunctionBuilder, ExtensionError>
    where
        F: for<'a, 'b> Fn(&'a [u8], &'b mut Vec<u8>) + Send + Sync + 'static,
    {
        TypedScalarFunctionBuilder::from_exec(
            name,
            &[TypeId::Blob],
            TypeId::Blob,
            NullHandling::DefaultNullHandling,
            Box::new(move |chunk, writer| {
                // SAFETY: one BLOB parameter was declared.
                let a = unsafe { chunk.reader(0) };
                let n = chunk.size();
                let mut buf = Vec::new();
                if a.all_valid() {
                    for row in 0..n {
                        buf.clear();
                        // SAFETY: column 0 is BLOB and every row is valid.
                        f(unsafe { a.read_blob(row) }, &mut buf);
                        // SAFETY: result column is BLOB and `row < n`.
                        unsafe { writer.write_blob(row, &buf) };
                    }
                } else {
                    for row in 0..n {
                        // SAFETY: `row < n`.
                        if unsafe { a.is_valid(row) } {
                            buf.clear();
                            // SAFETY: column 0 is BLOB and row is valid.
                            f(unsafe { a.read_blob(row) }, &mut buf);
                            // SAFETY: result column is BLOB and `row < n`.
                            unsafe { writer.write_blob(row, &buf) };
                        } else {
                            // SAFETY: `row < n`.
                            unsafe { writer.set_null(row) };
                        }
                    }
                }
                Ok(())
            }),
        )
    }
}

#[cfg(test)]
mod tests;
