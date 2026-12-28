// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! The typed scalar accessors — `Value::as_i64`, `as_timestamp`, `as_decimal`, …
//!
//! # Why every getter returns `Option`
//!
//! `DuckDB`'s `duckdb_get_*` scalar getters (`CAPIGetValue` in
//! `duckdb_value-c.cpp`) have these hazards, none of which the C API guards:
//!
//! 1. **A SQL `NULL` aborts the process.** The cast of a `NULL` succeeds, then
//!    `Value::GetValue<T>` throws `InternalException`, and a C++ exception
//!    cannot unwind through Rust.
//! 2. **A null handle is dereferenced.** `UnwrapValue` has no null check.
//! 3. **The value is mutated (1.x).** Through 1.5, `CAPIGetValue` calls the
//!    non-`const` `DefaultTryCastAs`, which overwrites the value's type and
//!    payload with the cast result: `Value::double(1.5).as_i32()` changed the
//!    value itself. From 2.0.0 `DefaultTryCastAs` is `const` and returns an
//!    `optional<Value>`, so the value is left alone.
//!
//! A failed cast returns `NullValue<T>` — `T::MIN`, `NaN`, `false` — which is
//! also a legitimate value, so the result alone cannot say whether it worked.
//! On 1.x the rewritten type said so; on 2.0 nothing observable does.
//!
//! 4. **Some temporal casts throw.** `DefaultTryCastAs` reports a failed cast
//!    only for pairs `DuckDB` binds through an error-reporting `TryCast` loop.
//!    A few temporal pairs (`time_casts.cpp`) use `TemplatedCastLoop` with a
//!    throwing operator instead: `as_time()` of `'infinity'::TIMESTAMP`, or
//!    `as_timestamp_ns()` of any `TIMESTAMP` after 2262, threw straight
//!    through the C API.
//!
//! `Value::read_cast` addresses all of them on every engine: it refuses null
//! handles, SQL `NULL`s and non-scalar source types before any call, checks
//! the payload of a source whose cast could throw or overflow against the
//! exact condition `DuckDB` fails on (`checks::cast_guard`), and then does the
//! cast itself, outside the getter: `Value::cast_copy` builds a one-element
//! `LIST` of the target type, whose construction casts the value and turns a
//! failure into a null handle. The getter only ever reads a private copy that
//! already has its own type, which is a plain copy on every engine, so its
//! sentinel is never mistaken for a value.

#[cfg(feature = "duckdb-1-5")]
use libduckdb_sys::duckdb_get_time_ns;
use libduckdb_sys::{
    duckdb_get_bool, duckdb_get_date, duckdb_get_decimal, duckdb_get_double, duckdb_get_enum_value,
    duckdb_get_float, duckdb_get_hugeint, duckdb_get_int16, duckdb_get_int32, duckdb_get_int64,
    duckdb_get_int8, duckdb_get_interval, duckdb_get_time, duckdb_get_time_tz,
    duckdb_get_timestamp, duckdb_get_timestamp_ms, duckdb_get_timestamp_ns, duckdb_get_timestamp_s,
    duckdb_get_timestamp_tz, duckdb_get_uhugeint, duckdb_get_uint16, duckdb_get_uint32,
    duckdb_get_uint64, duckdb_get_uint8, duckdb_get_uuid, duckdb_value,
};

use super::checks::is_scalar_cast_source;
use super::temporal_checks::{cast_guard, temporal_in_range, time_tz_in_range};
use super::{hugeint_to_i128, uhugeint_to_u128, Value};
use crate::types::TypeId;

impl Value {
    /// The value cast to `target`, as a new owned handle of exactly that
    /// type, or `None` if the cast fails. `self` is never touched.
    ///
    /// The C API has no "try cast this value" call that reports failure on
    /// every engine (see the module docs), so this wraps the value in a
    /// one-element `LIST(target)`: `Value::LIST` casts each child to the
    /// list's child type with `DefaultCastAs` (`value.cpp`, `Value::LIST`, in
    /// 1.5.6 and 2.0.0 alike), which throws on a failed cast, and
    /// `duckdb_create_list_value` catches that and returns null. The child
    /// is then taken back out (`duckdb_get_list_child` copies it). Neither
    /// call lets an exception escape. The construction itself is
    /// `Value::cast_into` (`cast.rs`), shared with `Value::try_cast`.
    pub(super) fn cast_copy(&self, target: TypeId) -> Option<Self> {
        if self.raw.is_null() {
            return None;
        }
        let ty = crate::types::LogicalType::try_new(target).ok()?;
        let copy = self.cast_into(&ty)?;
        // A cast of a non-NULL value that came back SQL `NULL` would send the
        // getter into hazard 1 (`GetValue<T>` on a `NULL` throws): refuse it.
        // No scalar-to-scalar cast is known to do this; the check is one call.
        (!copy.is_sql_null() && copy.type_id() == Some(target)).then_some(copy)
    }

    /// Whether this value's logical type has no user-defined alias.
    ///
    /// On `DuckDB` 1.x, `CAPIGetValue` calls non-`const` `DefaultTryCastAs`,
    /// which only skips mutating `self` when `type_ == target_type` (including
    /// equal alias). Checking that the alias is null guarantees same-type reads
    /// never mutate `self` on 1.x without allocating.
    fn has_no_alias(&self) -> bool {
        // SAFETY: `self.raw` is a live non-null value; `duckdb_get_value_type`
        // returns a borrowed logical type owned by `self`.
        let ty = unsafe { libduckdb_sys::duckdb_get_value_type(self.raw) };
        if ty.is_null() {
            return false;
        }
        // SAFETY: `ty` is live; returns null when unaliased or a malloc'd C string.
        let alias = unsafe { libduckdb_sys::duckdb_logical_type_get_alias(ty) };
        if alias.is_null() {
            true
        } else {
            // SAFETY: non-null string returned by `duckdb_logical_type_get_alias`.
            unsafe { libduckdb_sys::duckdb_free(alias.cast()) };
            false
        }
    }

    /// Runs a `DuckDB` scalar getter that casts to `target`, without its
    /// hazards (see the module docs).
    ///
    /// `read` receives a live, non-null handle holding a non-NULL value of
    /// exactly type `target`. It must only pass it to the `duckdb_get_*`
    /// function whose target type is `target`, whose own cast is then a
    /// plain copy.
    fn read_cast<R>(&self, target: TypeId, read: impl FnOnce(duckdb_value) -> R) -> Option<R> {
        let source = self.type_id()?;
        if self.is_sql_null() || !is_scalar_cast_source(source) {
            return None;
        }
        // Fast path (`PERF-04`): when the value already has the target type
        // (and on 1.x carries no alias that `DefaultTryCastAs` would strip),
        // `CAPIGetValue` performs a plain copy without casting, failing, or
        // mutating `self`.
        if source == target
            && (super::temporal_checks::engine_is_2_0_or_later() || self.has_no_alias())
        {
            return Some(read(self.raw));
        }
        let copy = self.checked_cast_copy_from(source, target)?;
        let out = read(copy.raw);
        (copy.type_id() == Some(target)).then_some(out)
    }

    /// The value cast to `target` as a new owned handle of exactly that type,
    /// after every check [`read_cast`][Self::read_cast] makes, or `None` if
    /// one refuses or the cast fails. `self` is never touched.
    ///
    /// The caller reads the copy at its own type, which no engine fails or
    /// mutates. Split out of `read_cast` so a type with no `duckdb_get_*`
    /// getter in the stable API struct (`TIMESTAMPTZ_NS`) gets the same
    /// checks.
    fn checked_cast_copy(&self, target: TypeId) -> Option<Self> {
        let source = self.type_id()?;
        if self.is_sql_null() || !is_scalar_cast_source(source) {
            return None;
        }
        self.checked_cast_copy_from(source, target)
    }

    /// Implementation of [`checked_cast_copy`][Self::checked_cast_copy] once
    /// `source`, non-nullness, and scalar-source eligibility are already known.
    fn checked_cast_copy_from(&self, source: TypeId, target: TypeId) -> Option<Self> {
        if source != target {
            match source {
                TypeId::Time
                | TypeId::TimeNs
                | TypeId::Timestamp
                | TypeId::TimestampTz
                | TypeId::TimestampS
                | TypeId::TimestampMs
                | TypeId::TimestampNs
                | TypeId::TimestampTzNs => {
                    // Fetch the temporal payload once and reuse it for both the
                    // own-range check and any throwing-pair `cast_guard` (`PERF-04`).
                    let payload = self.temporal_payload(source)?;
                    if !temporal_in_range(source, payload) {
                        return None;
                    }
                    if let Some(guard) = cast_guard(source, target) {
                        if !guard.accepts(payload) {
                            return None;
                        }
                    }
                }
                _ => {
                    if !self.own_payload_in_range(source) {
                        return None;
                    }
                    if let Some(guard) = cast_guard(source, target) {
                        if !guard.accepts(self.timestamp_payload(source)?) {
                            return None;
                        }
                    }
                }
            }
        }
        // The cast happens here, reporting failure as `None`. The caller then
        // only reads a value of its own type, which no engine fails or mutates
        // (`Value::TryCastAs` copies when the types are equal), so DuckDB's
        // `NullValue<T>` failure sentinel never reaches it.
        self.cast_copy(target)
    }

    /// The raw `int64` of a `TIMESTAMP`-family value, read at its own type.
    ///
    /// Reading a value at its own type never casts: `Value::TryCastAs` copies
    /// it when the source and target types are equal. `None` for any other
    /// type.
    fn timestamp_payload(&self, source: TypeId) -> Option<i64> {
        // SAFETY (every arm): `read_cast` passes a live, non-NULL handle of
        // exactly the getter's type.
        match source {
            TypeId::Timestamp => {
                // SAFETY: `read_cast` only calls this closure with a live
                // non-null handle of type `TIMESTAMP` (non-NULL scalar), so
                // `CAPIGetValue`'s unchecked `UnwrapValue` and `GetValue<T>`
                // neither see null nor throw on NULL, and `DefaultTryCastAs`
                // is a plain copy.
                self.read_cast(source, |v| unsafe { duckdb_get_timestamp(v) }.micros)
            }
            TypeId::TimestampTz => {
                // SAFETY: same as `Timestamp` arm above.
                self.read_cast(source, |v| unsafe { duckdb_get_timestamp_tz(v) }.micros)
            }
            TypeId::TimestampS => {
                // SAFETY: same as `Timestamp` arm above.
                self.read_cast(source, |v| unsafe { duckdb_get_timestamp_s(v) }.seconds)
            }
            TypeId::TimestampMs => {
                // SAFETY: same as `Timestamp` arm above.
                self.read_cast(source, |v| unsafe { duckdb_get_timestamp_ms(v) }.millis)
            }
            TypeId::TimestampNs => {
                // SAFETY: same as `Timestamp` arm above.
                self.read_cast(source, |v| unsafe { duckdb_get_timestamp_ns(v) }.nanos)
            }
            // `duckdb_get_timestamp_tz_ns` is one of the two slots DuckDB 2.0.0
            // appended to `duckdb_ext_api_v1`, past the 546 a build against the
            // 1.5.2 - 1.5.6 bindings (and an engine before 2.0.0) has. On builds
            // without `duckdb-2-0`, the payload is taken from the `TIMESTAMP_NS`
            // cast, which is a `ReinterpretCast` (`TimestampTzNsCastSwitch`,
            // `time_casts.cpp`): the same 64 bits for every input, with no range
            // or finiteness check to throw.
            TypeId::TimestampTzNs => {
                if self.is_sql_null() {
                    return None;
                }
                #[cfg(feature = "duckdb-2-0")]
                {
                    // SAFETY: `self.raw` is a live, non-null, non-NULL `TIMESTAMPTZ_NS`
                    // value (verified by caller + `is_sql_null()` above), so
                    // `duckdb_get_timestamp_tz_ns` reads its payload directly.
                    Some(unsafe { libduckdb_sys::duckdb_get_timestamp_tz_ns(self.raw) }.nanos)
                }
                #[cfg(not(feature = "duckdb-2-0"))]
                {
                    let copy = self.cast_copy(TypeId::TimestampNs)?;
                    // SAFETY: `cast_copy` returns a live, non-null, non-NULL
                    // `TIMESTAMP_NS`, so `duckdb_get_timestamp_ns` is a plain copy.
                    Some(unsafe { duckdb_get_timestamp_ns(copy.raw) }.nanos)
                }
            }
            _ => None,
        }
    }

    /// The raw payload of a `TIME`, `TIME_NS` or timestamp-family value, read
    /// at its own type (no cast, so no conversion can fail).
    pub(super) fn temporal_payload(&self, source: TypeId) -> Option<i64> {
        match source {
            // SAFETY: `read_cast` passes a live, non-NULL handle of exactly
            // this type, so `duckdb_get_time`'s cast is a plain copy.
            TypeId::Time => self.read_cast(source, |v| unsafe { duckdb_get_time(v) }.micros),
            TypeId::TimeNs => {
                #[cfg(feature = "duckdb-1-5")]
                {
                    // SAFETY: `read_cast` passes a live, non-NULL `TIME_NS` handle.
                    self.read_cast(source, |v| unsafe { duckdb_get_time_ns(v) }.nanos)
                }
                #[cfg(not(feature = "duckdb-1-5"))]
                {
                    // Without `duckdb-1-5`, `duckdb_get_time_ns` is not linked.
                    // Casting `TIME_NS -> TIME` rounds nanoseconds to microseconds
                    // (`-499..=-1` -> `0`, `86_400_000_000_001..=499` -> `24:00:00`),
                    // letting out-of-range payloads slip past validation and abort on
                    // `duckdb_get_varchar` (`CRIT-02`). Casting to `VARCHAR` via
                    // `cast_into` runs inside DuckDB's C++ `try/catch` (returning
                    // `None` cleanly for negative values) and preserves full
                    // nanosecond precision for exact parsing.
                    if self.is_sql_null() {
                        return None;
                    }
                    let text_val =
                        self.cast_into(&crate::types::LogicalType::new(TypeId::Varchar))?;
                    let text = text_val.as_str().ok()?;
                    parse_time_ns_str(&text)
                }
            }
            _ => self.timestamp_payload(source),
        }
    }

    /// The raw 64-bit encoding of a `TIMETZ` value, read at its own type.
    pub(super) fn time_tz_payload(&self) -> Option<u64> {
        // SAFETY: `read_cast` passes a live, non-NULL handle; on a `TIMETZ`
        // value `duckdb_get_time_tz`'s cast is a plain copy.
        self.read_cast(TypeId::TimeTz, |v| unsafe { duckdb_get_time_tz(v) }.bits)
    }

    /// Whether a value's own payload is in the range `DuckDB` converts safely;
    /// `true` for every type whose payloads all cast cleanly.
    fn own_payload_in_range(&self, source: TypeId) -> bool {
        match source {
            TypeId::TimeTz => self.time_tz_payload().is_some_and(time_tz_in_range),
            TypeId::Time
            | TypeId::TimeNs
            | TypeId::Timestamp
            | TypeId::TimestampTz
            | TypeId::TimestampS
            | TypeId::TimestampMs
            | TypeId::TimestampNs
            | TypeId::TimestampTzNs => self
                .temporal_payload(source)
                .is_some_and(|v| temporal_in_range(source, v)),
            // Out-of-width `DECIMAL` payloads (e.g., `i128::MIN` in
            // `DECIMAL(38, 38)`) silently flip sign or corrupt values in
            // DuckDB's integer casts (`HIGH-01`).
            TypeId::Decimal => self.as_decimal().is_some_and(|d| {
                super::checks::validate_decimal(d.width, d.scale, d.value).is_ok()
            }),
            // Malformed 0-byte `BIGNUM` throws on cast; `renderable()` probes
            // via `cast_into(VARCHAR)` inside DuckDB's C++ `try/catch`.
            TypeId::Varint => self.renderable(),
            _ => true,
        }
    }

    /// Whether the handle is non-null, the value is not SQL `NULL`, and its
    /// type is exactly `expected`. Used by the getters that do not cast.
    fn holds(&self, expected: TypeId) -> bool {
        self.type_id() == Some(expected) && !self.is_sql_null()
    }

    /// Reads the value as an `i32`, casting it to `INTEGER` the way SQL's
    /// `TRY_CAST` would.
    ///
    /// Returns `None` if the handle is null, the value is SQL `NULL`, its type
    /// is not a scalar (`LIST`, `STRUCT`, `BLOB`, `ENUM`, …), or the cast fails
    /// (`'abc'`, or a number out of range). Casts follow `DuckDB`: a `DOUBLE`
    /// `1.5` reads as `2`, a `VARCHAR` `'42'` as `42`.
    ///
    /// The value itself is never modified. The same rules apply to every
    /// casting `as_*` accessor; see [`as_i32_or`][Self::as_i32_or] and its
    /// siblings for a defaulting form.
    #[must_use]
    pub fn as_i32(&self) -> Option<i32> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        self.read_cast(TypeId::Integer, |v| unsafe { duckdb_get_int32(v) })
    }

    /// Reads the value as an `i64` (`BIGINT`). `None` on a null handle, SQL
    /// `NULL`, non-scalar type or failed cast; see [`as_i32`][Self::as_i32].
    #[must_use]
    pub fn as_i64(&self) -> Option<i64> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        self.read_cast(TypeId::BigInt, |v| unsafe { duckdb_get_int64(v) })
    }

    /// Reads the value as an `f32` (`FLOAT`). `None` on a null handle, SQL
    /// `NULL`, non-scalar type or failed cast; see [`as_i32`][Self::as_i32].
    #[must_use]
    pub fn as_f32(&self) -> Option<f32> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        self.read_cast(TypeId::Float, |v| unsafe { duckdb_get_float(v) })
    }

    /// Reads the value as an `f64` (`DOUBLE`). `None` on a null handle, SQL
    /// `NULL`, non-scalar type or failed cast; see [`as_i32`][Self::as_i32].
    #[must_use]
    pub fn as_f64(&self) -> Option<f64> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        self.read_cast(TypeId::Double, |v| unsafe { duckdb_get_double(v) })
    }

    /// Reads the value as a `bool` (`BOOLEAN`). `None` on a null handle, SQL
    /// `NULL`, non-scalar type or failed cast; see [`as_i32`][Self::as_i32].
    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        self.read_cast(TypeId::Boolean, |v| unsafe { duckdb_get_bool(v) })
    }

    /// Reads the value as an `i8` (`TINYINT`). `None` on a null handle, SQL
    /// `NULL`, non-scalar type or failed cast; see [`as_i32`][Self::as_i32].
    #[must_use]
    pub fn as_i8(&self) -> Option<i8> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        self.read_cast(TypeId::TinyInt, |v| unsafe { duckdb_get_int8(v) })
    }

    /// Reads the value as an `i16` (`SMALLINT`). `None` on a null handle, SQL
    /// `NULL`, non-scalar type or failed cast; see [`as_i32`][Self::as_i32].
    #[must_use]
    pub fn as_i16(&self) -> Option<i16> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        self.read_cast(TypeId::SmallInt, |v| unsafe { duckdb_get_int16(v) })
    }

    /// Reads the value as a `u8` (`UTINYINT`). `None` on a null handle, SQL
    /// `NULL`, non-scalar type or failed cast; see [`as_i32`][Self::as_i32].
    #[must_use]
    pub fn as_u8(&self) -> Option<u8> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        self.read_cast(TypeId::UTinyInt, |v| unsafe { duckdb_get_uint8(v) })
    }

    /// Reads the value as a `u16` (`USMALLINT`). `None` on a null handle, SQL
    /// `NULL`, non-scalar type or failed cast; see [`as_i32`][Self::as_i32].
    #[must_use]
    pub fn as_u16(&self) -> Option<u16> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        self.read_cast(TypeId::USmallInt, |v| unsafe { duckdb_get_uint16(v) })
    }

    /// Reads the value as a `u32` (`UINTEGER`). `None` on a null handle, SQL
    /// `NULL`, non-scalar type or failed cast; see [`as_i32`][Self::as_i32].
    #[must_use]
    pub fn as_u32(&self) -> Option<u32> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        self.read_cast(TypeId::UInteger, |v| unsafe { duckdb_get_uint32(v) })
    }

    /// Reads the value as a `u64` (`UBIGINT`). `None` on a null handle, SQL
    /// `NULL`, non-scalar type or failed cast; see [`as_i32`][Self::as_i32].
    #[must_use]
    pub fn as_u64(&self) -> Option<u64> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        self.read_cast(TypeId::UBigInt, |v| unsafe { duckdb_get_uint64(v) })
    }

    /// Reads the value as an `i128` (`HUGEINT`). `None` on a null handle, SQL
    /// `NULL`, non-scalar type or failed cast; see [`as_i32`][Self::as_i32].
    #[must_use]
    pub fn as_i128(&self) -> Option<i128> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        self.read_cast(TypeId::HugeInt, |v| unsafe { duckdb_get_hugeint(v) })
            .map(hugeint_to_i128)
    }

    /// Reads the value as a `u128` (`UHUGEINT`). `None` on a null handle, SQL
    /// `NULL`, non-scalar type or failed cast; see [`as_i32`][Self::as_i32].
    #[must_use]
    pub fn as_u128(&self) -> Option<u128> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        self.read_cast(TypeId::UHugeInt, |v| unsafe { duckdb_get_uhugeint(v) })
            .map(uhugeint_to_u128)
    }

    // ── Temporal and UUID ────────────────────────────────────────────────
    //
    // A table function declared with `.named_param("since", TypeId::Timestamp)`
    // hands the bind callback a `duckdb_value`; these read it without
    // reparsing DuckDB's rendering. They cast like the numeric getters, so a
    // `VARCHAR` '2024-01-01' reads as a `DATE`.
    //
    // A temporal getter also returns `None` when the conversion is one DuckDB
    // refuses in SQL: the time of an infinite timestamp, a TIMESTAMP after
    // 2262 as TIMESTAMP_NS, or a result outside the target type's range (the
    // TIMESTAMP maximum rounds to a TIMESTAMP_S that DuckDB cannot convert
    // back). Session-dependent SQL casts can differ from the C API.

    /// Reads a `DATE` as days since 1970-01-01. Decode it with
    /// [`datetime::date_from_days`][crate::datetime::date_from_days].
    ///
    /// This getter uses the built-in C API cast without a connection.
    /// For `TIMESTAMPTZ`, SQL can use ICU and the session time zone. Use
    /// SQL on that connection for a session-local calendar date.
    ///
    /// `None` on a null handle, SQL `NULL`, non-scalar type or failed cast;
    /// see [`as_i32`][Self::as_i32].
    #[must_use]
    pub fn as_date(&self) -> Option<i32> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        self.read_cast(TypeId::Date, |v| unsafe { duckdb_get_date(v) }.days)
    }

    /// Reads a `TIME` as microseconds since midnight. `None` on a null handle,
    /// SQL `NULL`, non-scalar type or failed cast — including the time of an
    /// infinite `TIMESTAMP`, which `DuckDB` refuses (it used to abort the
    /// process here).
    #[must_use]
    pub fn as_time(&self) -> Option<i64> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        self.read_cast(TypeId::Time, |v| unsafe { duckdb_get_time(v) }.micros)
            .filter(|&v| temporal_in_range(TypeId::Time, v))
    }

    /// Reads a `TIMETZ` as `DuckDB`'s packed 64-bit representation. Decode it
    /// with [`datetime::time_tz_from_bits`][crate::datetime::time_tz_from_bits].
    ///
    /// `None` on a null handle, SQL `NULL`, non-scalar type or failed cast.
    #[must_use]
    pub fn as_time_tz(&self) -> Option<u64> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        self.read_cast(TypeId::TimeTz, |v| unsafe { duckdb_get_time_tz(v) }.bits)
            .filter(|&bits| time_tz_in_range(bits))
    }

    /// Reads a `TIME_NS` as nanoseconds since midnight (`DuckDB` 1.5.0+).
    ///
    /// `None` on a null handle, SQL `NULL`, non-scalar type or failed cast.
    #[cfg(feature = "duckdb-1-5")]
    #[must_use]
    pub fn as_time_ns(&self) -> Option<i64> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        self.read_cast(TypeId::TimeNs, |v| unsafe { duckdb_get_time_ns(v) }.nanos)
            .filter(|&v| temporal_in_range(TypeId::TimeNs, v))
    }

    /// Reads a `TIMESTAMP` as microseconds since the epoch. `None` on a null
    /// handle, SQL `NULL`, non-scalar type or failed cast.
    #[must_use]
    pub fn as_timestamp(&self) -> Option<i64> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        self.read_cast(
            TypeId::Timestamp,
            |v| unsafe { duckdb_get_timestamp(v) }.micros,
        )
        .filter(|&v| temporal_in_range(TypeId::Timestamp, v))
    }

    /// Reads a `TIMESTAMPTZ` as microseconds since the epoch, in UTC. `None`
    /// on a null handle, SQL `NULL`, non-scalar type or failed cast.
    #[must_use]
    pub fn as_timestamp_tz(&self) -> Option<i64> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        self.read_cast(TypeId::TimestampTz, |v| {
            // SAFETY: `v` is `read_cast`'s live, non-null private cast copy of a non-NULL
            // scalar (null handles, SQL NULL and non-scalar sources are refused first), so
            // `duckdb_get_timestamp_tz`'s unchecked `UnwrapValue` and `GetValue<T>` cannot
            // hit null or throw on NULL; `read_cast` has also checked `cast_guard(source,
            // TimestampTz)` against the payload, ruling out the throwing temporal casts.
            // The getter's own cast is a same-type copy.
            unsafe { duckdb_get_timestamp_tz(v) }.micros
        })
        .filter(|&v| temporal_in_range(TypeId::TimestampTz, v))
    }

    /// Reads a `TIMESTAMP_S` as seconds since the epoch. `None` on a null
    /// handle, SQL `NULL`, non-scalar type or failed cast.
    #[must_use]
    pub fn as_timestamp_s(&self) -> Option<i64> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        self.read_cast(TypeId::TimestampS, |v| {
            // SAFETY: `v` is `read_cast`'s live, non-null private cast copy of a non-NULL
            // scalar (null handles, SQL NULL and non-scalar sources are refused first), so
            // `duckdb_get_timestamp_s`'s unchecked `UnwrapValue` and `GetValue<T>` cannot
            // hit null or throw on NULL; `read_cast` has also checked `cast_guard(source,
            // TimestampS)` against the payload, ruling out the throwing temporal casts.
            // The getter's own cast is a same-type copy.
            unsafe { duckdb_get_timestamp_s(v) }.seconds
        })
        .filter(|&v| temporal_in_range(TypeId::TimestampS, v))
    }

    /// Reads a `TIMESTAMP_MS` as milliseconds since the epoch. `None` on a
    /// null handle, SQL `NULL`, non-scalar type or failed cast.
    #[must_use]
    pub fn as_timestamp_ms(&self) -> Option<i64> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        self.read_cast(TypeId::TimestampMs, |v| {
            // SAFETY: `v` is `read_cast`'s live, non-null private cast copy of a non-NULL
            // scalar (null handles, SQL NULL and non-scalar sources are refused first), so
            // `duckdb_get_timestamp_ms`'s unchecked `UnwrapValue` and `GetValue<T>` cannot
            // hit null or throw on NULL; `read_cast` has also checked `cast_guard(source,
            // TimestampMs)` against the payload, ruling out the throwing temporal casts.
            // The getter's own cast is a same-type copy.
            unsafe { duckdb_get_timestamp_ms(v) }.millis
        })
        .filter(|&v| temporal_in_range(TypeId::TimestampMs, v))
    }

    /// Reads a `TIMESTAMP_NS` as nanoseconds since the epoch. `None` on a
    /// null handle, SQL `NULL`, non-scalar type or failed cast — including a
    /// timestamp outside the host's `TIMESTAMP_NS` range, which `DuckDB` refuses (it used to abort the process here).
    #[must_use]
    pub fn as_timestamp_ns(&self) -> Option<i64> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        self.read_cast(TypeId::TimestampNs, |v| {
            // SAFETY: `v` is `read_cast`'s live, non-null private cast copy of a non-NULL
            // scalar (null handles, SQL NULL and non-scalar sources are refused first), so
            // `duckdb_get_timestamp_ns`'s unchecked `UnwrapValue` and `GetValue<T>` cannot
            // hit null or throw on NULL; `read_cast` has also checked `cast_guard(source,
            // TimestampNs)` against the payload, ruling out the throwing temporal casts.
            // The getter's own cast is a same-type copy.
            unsafe { duckdb_get_timestamp_ns(v) }.nanos
        })
        .filter(|&v| temporal_in_range(TypeId::TimestampNs, v))
    }

    /// Reads a `TIMESTAMPTZ_NS` as nanoseconds since the epoch (`DuckDB`
    /// 2.0.0+). `None` on a null handle, SQL `NULL`, non-scalar type or failed
    /// cast — including a timestamp outside the type's range. Always `None` on an engine before
    /// 2.0.0, which has no such type to cast to.
    ///
    /// Pairs with [`timestamp_tz_ns`][Value::timestamp_tz_ns] and the
    /// [`TypeId::TimestampTzNs`] column type.
    #[must_use]
    pub fn as_timestamp_tz_ns(&self) -> Option<i64> {
        if self.holds(TypeId::TimestampTzNs) {
            return self
                .timestamp_payload(TypeId::TimestampTzNs)
                .filter(|&v| temporal_in_range(TypeId::TimestampTzNs, v));
        }
        let copy = self.checked_cast_copy(TypeId::TimestampTzNs)?;
        copy.timestamp_payload(TypeId::TimestampTzNs)
            .filter(|&v| temporal_in_range(TypeId::TimestampTzNs, v))
    }

    /// Reads an `INTERVAL`. `None` on a null handle, SQL `NULL`, non-scalar
    /// type or failed cast.
    #[must_use]
    pub fn as_interval(&self) -> Option<crate::interval::DuckInterval> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        let raw = self.read_cast(TypeId::Interval, |v| unsafe { duckdb_get_interval(v) })?;
        Some(crate::interval::DuckInterval {
            months: raw.months,
            days: raw.days,
            micros: raw.micros,
        })
    }

    /// Reads a `UUID` as its **textual** 128 bits, matching
    /// [`VectorReader::read_uuid`][crate::vector::VectorReader::read_uuid]
    /// and [`uuid`][Self::uuid].
    ///
    /// `DuckDB` undoes its internal top-bit flip itself here, so this is the
    /// value the UUID renders as — not the raw `HUGEINT` a `UUID` vector holds.
    /// `None` on a null handle, SQL `NULL`, non-scalar type or failed cast.
    #[must_use]
    pub fn as_uuid(&self) -> Option<u128> {
        // SAFETY: `read_cast` passes a live, non-NULL scalar handle.
        self.read_cast(TypeId::Uuid, |v| unsafe { duckdb_get_uuid(v) })
            .map(uhugeint_to_u128)
    }

    // ── Non-casting getters ──────────────────────────────────────────────

    /// Reads a `DECIMAL` as its width, scale and unscaled value; the
    /// represented number is `value / 10^scale`.
    ///
    /// Does not cast: returns `None` unless the value is a non-NULL `DECIMAL`
    /// (and for a null handle).
    #[must_use]
    pub fn as_decimal(&self) -> Option<crate::datetime::Decimal> {
        if !self.holds(TypeId::Decimal) {
            return None;
        }
        // SAFETY: `self.raw` is a live handle holding a non-NULL DECIMAL;
        // `duckdb_get_decimal` reads it through a const reference.
        let raw = unsafe { duckdb_get_decimal(self.raw) };
        Some(crate::datetime::Decimal {
            width: raw.width,
            scale: raw.scale,
            value: hugeint_to_i128(raw.value),
        })
    }

    /// Returns the dictionary index of an `ENUM` value.
    ///
    /// Does not cast: returns `None` unless the value is a non-NULL `ENUM`
    /// (and for a null handle). The C function returns `0` in those cases,
    /// which is also a legitimate index.
    #[must_use]
    pub fn as_enum_index(&self) -> Option<u64> {
        if !self.holds(TypeId::Enum) {
            return None;
        }
        // SAFETY: `self.raw` is a live handle holding a non-NULL ENUM;
        // `duckdb_get_enum_value` reads a copy of it.
        Some(unsafe { duckdb_get_enum_value(self.raw) })
    }
}

/// Parses a `DuckDB` `TIME_NS` text rendering (`HH:MM:SS` or `HH:MM:SS.f{1..9}`)
/// into exact nanoseconds since midnight.
///
/// Used on builds without `duckdb-1-5` (where `duckdb_get_time_ns` is not
/// linked) so sub-microsecond out-of-range values like `24:00:00.000000001` are
/// never rounded down to `24:00:00` (`CRIT-02`), while valid boundary values
/// like `23:59:59.999999999` and `24:00:00` parse to their exact nanosecond
/// counts.
#[cfg(any(not(feature = "duckdb-1-5"), test))]
fn parse_time_ns_str(s: &str) -> Option<i64> {
    if s.is_empty() || s.starts_with('-') {
        return None;
    }
    let (hms, frac_str) = match s.split_once('.') {
        Some((hms, frac)) => {
            if frac.is_empty() || frac.len() > 9 || !frac.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            (hms, Some(frac))
        }
        None => (s, None),
    };
    let mut parts = hms.split(':');
    let h_str = parts.next()?;
    let m_str = parts.next()?;
    let s_str = parts.next()?;
    if parts.next().is_some()
        || h_str.is_empty()
        || m_str.is_empty()
        || s_str.is_empty()
        || !h_str.bytes().all(|b| b.is_ascii_digit())
        || !m_str.bytes().all(|b| b.is_ascii_digit())
        || !s_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let hours: i64 = h_str.parse().ok()?;
    let mins: i64 = m_str.parse().ok()?;
    let secs: i64 = s_str.parse().ok()?;
    if mins >= 60 || secs >= 60 {
        return None;
    }
    let frac_ns: i64 = match frac_str {
        Some(frac) => {
            let digits: i64 = frac.parse().ok()?;
            let exp = u32::try_from(9usize.checked_sub(frac.len())?).ok()?;
            digits.checked_mul(10_i64.checked_pow(exp)?)?
        }
        None => 0,
    };
    hours
        .checked_mul(3_600_000_000_000)?
        .checked_add(mins.checked_mul(60_000_000_000)?)?
        .checked_add(secs.checked_mul(1_000_000_000)?)?
        .checked_add(frac_ns)
}

#[cfg(test)]
mod tests {
    use super::parse_time_ns_str;
    use crate::types::TypeId;
    use crate::value::temporal_checks::temporal_in_range;

    #[test]
    fn parse_time_ns_str_handles_sub_microsecond_boundaries() {
        assert_eq!(parse_time_ns_str("00:00:00"), Some(0));
        assert_eq!(parse_time_ns_str("00:00:00.000000001"), Some(1));
        assert_eq!(
            parse_time_ns_str("23:59:59.999999999"),
            Some(86_399_999_999_999)
        );
        assert!(temporal_in_range(
            TypeId::TimeNs,
            parse_time_ns_str("23:59:59.999999999").unwrap()
        ));
        assert_eq!(parse_time_ns_str("24:00:00"), Some(86_400_000_000_000));
        assert!(temporal_in_range(
            TypeId::TimeNs,
            parse_time_ns_str("24:00:00").unwrap()
        ));
        let over = parse_time_ns_str("24:00:00.000000001").unwrap();
        assert_eq!(over, 86_400_000_000_001);
        assert!(!temporal_in_range(TypeId::TimeNs, over));
        assert_eq!(parse_time_ns_str("12:34:56.7"), Some(45_296_700_000_000));
        assert_eq!(parse_time_ns_str("-00:00:01"), None);
        assert_eq!(parse_time_ns_str(""), None);
        assert_eq!(parse_time_ns_str("00:00:00.1234567890"), None);
        assert_eq!(parse_time_ns_str("00:60:00"), None);
        assert_eq!(parse_time_ns_str("00:00:60"), None);
    }
}
