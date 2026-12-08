// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Temporal constructors — `Value::date`, `time`, `timestamp_s`, …
//!
//! # Why most of them return `Result`
//!
//! `DuckDB`'s `duckdb_create_time`, `_time_tz_value`, `_time_ns`,
//! `_timestamp`, `_timestamp_tz`, `_timestamp_s`, `_timestamp_ms` and
//! `_timestamp_ns` store any 64-bit payload without a check. Everything done
//! with an out-of-range one afterwards goes wrong: rendering it
//! ([`as_str`][Value::as_str], `Debug`, `display_string`) or casting it runs
//! `DuckDB` code that throws a C++ exception through the C API (a process
//! abort from Rust), reads out of bounds (`Value::time_ns(i64::MAX)` crashed
//! `StringAsTime` with `SIGSEGV`) or prints garbage (`Value::time(-1)` rendered
//! `00:00:00.00000/`). These constructors accept exactly the range `DuckDB`'s
//! own SQL produces (see `checks::temporal_in_range`) and return an error for
//! anything else.
//!
//! `DATE` and `INTERVAL` stay infallible: `DuckDB` renders and converts every
//! `i32` day count and every interval without throwing.

#[cfg(feature = "duckdb-2-0")]
use libduckdb_sys::duckdb_create_timestamp_tz_ns;
use libduckdb_sys::{
    duckdb_create_date, duckdb_create_interval, duckdb_create_time, duckdb_create_time_tz_value,
    duckdb_create_timestamp, duckdb_create_timestamp_ms, duckdb_create_timestamp_ns,
    duckdb_create_timestamp_s, duckdb_create_timestamp_tz, duckdb_date, duckdb_interval,
    duckdb_time, duckdb_time_tz, duckdb_timestamp, duckdb_timestamp_ms, duckdb_timestamp_ns,
    duckdb_timestamp_s,
};
#[cfg(feature = "duckdb-1-5")]
use libduckdb_sys::{duckdb_create_time_ns, duckdb_time_ns};

use super::temporal_checks::{temporal_in_range, time_tz_in_range};
use super::Value;
use crate::error::ExtensionError;
use crate::types::TypeId;

/// The error for an out-of-range payload: names the constructor, the value,
/// the SQL type and its range.
fn out_of_range(method: &str, value: impl std::fmt::Display, range: &str) -> ExtensionError {
    ExtensionError::new(format!(
        "Value::{method}({value}) is outside DuckDB's range for the type: {range}. DuckDB \
         would store it unchecked and then fail, crash or print garbage rendering or casting it"
    ))
}

/// `Ok(v)` if `v` is in range for `type_id`, else the error for `method`.
fn check(type_id: TypeId, v: i64, method: &str, range: &str) -> Result<i64, ExtensionError> {
    if temporal_in_range(type_id, v) {
        Ok(v)
    } else {
        Err(out_of_range(method, v, range))
    }
}

/// The range text for the microsecond-based `TIMESTAMP` types: the finite
/// span `DuckDB` can render and convert, and the two infinities.
const TIMESTAMP_RANGE: &str = "TIMESTAMP 290309-12-22 (BC) 00:00:00 to \
                               294247-01-10 04:00:54.775806, or ±infinity (±i64::MAX)";

impl Value {
    /// Creates a `DATE` value from days since 1970-01-01.
    ///
    /// Infallible: `DuckDB` renders and converts every `i32`. `i32::MAX` and
    /// `-i32::MAX` are `infinity` and `-infinity`
    /// ([`datetime::DATE_INFINITY_DAYS`][crate::datetime::DATE_INFINITY_DAYS]).
    #[inline]
    #[must_use]
    pub fn date(days: i32) -> Self {
        Self {
            // SAFETY: a plain by-value struct DuckDB accepts unconditionally;
            // the returned handle is owned by this `Value`.
            raw: unsafe { duckdb_create_date(duckdb_date { days }) },
        }
    }

    /// Creates a `TIME` value from microseconds since midnight.
    ///
    /// # Errors
    ///
    /// `micros_since_midnight` is outside `0..=86_400_000_000`
    /// (`00:00:00`–`24:00:00`, `DuckDB`'s `TIME` range).
    pub fn time(micros_since_midnight: i64) -> Result<Self, ExtensionError> {
        let micros = check(
            TypeId::Time,
            micros_since_midnight,
            "time",
            "TIME 0..=86_400_000_000 microseconds, 00:00:00 to 24:00:00",
        )?;
        Ok(Self {
            // SAFETY: a plain by-value struct, range-checked above; the
            // returned handle is owned by this `Value`.
            raw: unsafe { duckdb_create_time(duckdb_time { micros }) },
        })
    }

    /// Creates a `TIME WITH TIME ZONE` value from its packed 64-bit encoding.
    ///
    /// `DuckDB` packs `TIME_TZ` as 40 bits of microseconds and 24 bits of UTC
    /// offset. Build the encoding with
    /// [`time_tz_bits`][crate::datetime::time_tz_bits] rather than assembling it
    /// by hand; every encoding it returns is accepted here.
    ///
    /// # Errors
    ///
    /// The time field exceeds `24:00:00` or the offset field encodes an
    /// offset beyond `±15:59:59`.
    pub fn time_tz(bits: u64) -> Result<Self, ExtensionError> {
        if !time_tz_in_range(bits) {
            return Err(out_of_range(
                "time_tz",
                format_args!("{bits:#x}"),
                "TIMETZ time 00:00:00 to 24:00:00 in the high 40 bits, offset ±15:59:59 in the low 24",
            ));
        }
        Ok(Self {
            // SAFETY: a plain by-value struct, range-checked above.
            raw: unsafe { duckdb_create_time_tz_value(duckdb_time_tz { bits }) },
        })
    }

    /// Creates a `TIME_NS` value (time of day with nanosecond precision) from a
    /// raw nanosecond count (`DuckDB` 1.5.0+).
    ///
    /// Pairs with [`as_time_ns`][Value::as_time_ns] and the
    /// [`TypeId::TimeNs`] column type.
    ///
    /// # Errors
    ///
    /// `nanos` is outside `0..=86_400_000_000_000` (`00:00:00`–`24:00:00`).
    #[cfg(feature = "duckdb-1-5")]
    pub fn time_ns(nanos: i64) -> Result<Self, ExtensionError> {
        let nanos = check(
            TypeId::TimeNs,
            nanos,
            "time_ns",
            "TIME_NS 0..=86_400_000_000_000 nanoseconds, 00:00:00 to 24:00:00",
        )?;
        // SAFETY: a plain by-value struct, range-checked above.
        let raw = unsafe { duckdb_create_time_ns(duckdb_time_ns { nanos }) };
        Ok(Self { raw })
    }

    /// Creates a `TIMESTAMP` value from microseconds since the epoch.
    ///
    /// # Errors
    ///
    /// `micros` is below `-9_223_372_022_400_000_000`
    /// (`290309-12-22 (BC) 00:00:00`) and is not `-i64::MAX` (`-infinity`).
    /// Every larger value is valid; `i64::MAX` is `infinity`.
    pub fn timestamp(micros: i64) -> Result<Self, ExtensionError> {
        let micros = check(TypeId::Timestamp, micros, "timestamp", TIMESTAMP_RANGE)?;
        Ok(Self {
            // SAFETY: a plain by-value struct, range-checked above.
            raw: unsafe { duckdb_create_timestamp(duckdb_timestamp { micros }) },
        })
    }

    /// Creates a `TIMESTAMP WITH TIME ZONE` value from microseconds since the
    /// epoch.
    ///
    /// # Errors
    ///
    /// As [`timestamp`][Self::timestamp].
    pub fn timestamp_tz(micros: i64) -> Result<Self, ExtensionError> {
        let micros = check(TypeId::TimestampTz, micros, "timestamp_tz", TIMESTAMP_RANGE)?;
        Ok(Self {
            // SAFETY: a plain by-value struct, range-checked above.
            raw: unsafe { duckdb_create_timestamp_tz(duckdb_timestamp { micros }) },
        })
    }

    /// Creates a `TIMESTAMP_S` value from seconds since the epoch.
    ///
    /// # Errors
    ///
    /// `seconds` is outside `-9_223_372_022_400..=9_223_372_036_854` and is
    /// not `±i64::MAX` (`±infinity`): `DuckDB` converts a `TIMESTAMP_S` to
    /// microseconds to render or cast it, and throws when that overflows.
    pub fn timestamp_s(seconds: i64) -> Result<Self, ExtensionError> {
        let seconds = check(TypeId::TimestampS, seconds, "timestamp_s", TIMESTAMP_RANGE)?;
        // SAFETY: a plain by-value struct, range-checked above.
        let raw = unsafe { duckdb_create_timestamp_s(duckdb_timestamp_s { seconds }) };
        Ok(Self { raw })
    }

    /// Creates a `TIMESTAMP_MS` value from milliseconds since the epoch.
    ///
    /// # Errors
    ///
    /// `millis` is outside
    /// `-9_223_372_022_400_000..=9_223_372_036_854_775` and is not
    /// `±i64::MAX` (`±infinity`), for the reason given on
    /// [`timestamp_s`][Self::timestamp_s].
    pub fn timestamp_ms(millis: i64) -> Result<Self, ExtensionError> {
        let millis = check(TypeId::TimestampMs, millis, "timestamp_ms", TIMESTAMP_RANGE)?;
        // SAFETY: a plain by-value struct, range-checked above.
        let raw = unsafe { duckdb_create_timestamp_ms(duckdb_timestamp_ms { millis }) };
        Ok(Self { raw })
    }

    /// Creates a `TIMESTAMP_NS` value from nanoseconds since the epoch.
    ///
    /// # Errors
    ///
    /// `nanos` is below `-9_223_286_400_000_000_000` (`1677-09-22 00:00:00`)
    /// and is not `-i64::MAX` (`-infinity`). Every larger value is valid;
    /// `i64::MAX` is `infinity`.
    pub fn timestamp_ns(nanos: i64) -> Result<Self, ExtensionError> {
        let nanos = check(
            TypeId::TimestampNs,
            nanos,
            "timestamp_ns",
            "TIMESTAMP_NS 1677-09-22 00:00:00 to 2262-04-11 23:47:16.854775806, or ±infinity (±i64::MAX)",
        )?;
        // SAFETY: a plain by-value struct, range-checked above.
        let raw = unsafe { duckdb_create_timestamp_ns(duckdb_timestamp_ns { nanos }) };
        Ok(Self { raw })
    }

    /// Creates a `TIMESTAMPTZ_NS` value (a timestamp with time zone at
    /// nanosecond precision) from nanoseconds since the epoch (`DuckDB`
    /// 2.0.0+).
    ///
    /// Pairs with [`as_timestamp_tz_ns`][Value::as_timestamp_tz_ns] and the
    /// [`TypeId::TimestampTzNs`] column type.
    ///
    /// With the `duckdb-2-0` feature enabled, this calls `DuckDB`'s native
    /// `duckdb_create_timestamp_tz_ns` (slot 546) directly with zero string
    /// formatting or cast overhead. Without `duckdb-2-0`, it renders the
    /// `TIMESTAMP_NS` for `nanos` as text and casts the text to
    /// `TIMESTAMPTZ_NS` so builds against 1.5.x bindings remain portable.
    ///
    /// # Errors
    ///
    /// - `nanos == i64::MIN` (not a valid finite instant or `±infinity`).
    ///   Every value in `-i64::MAX..=i64::MAX` (`-infinity`,
    ///   `1677-09-21 00:12:43.145224194`..`2262-04-11 23:47:16.854775806`,
    ///   and `+infinity`) is accepted.
    /// - Without `duckdb-2-0`, the engine is older than 2.0.0 and has no
    ///   `TIMESTAMPTZ_NS` type.
    pub fn timestamp_tz_ns(nanos: i64) -> Result<Self, ExtensionError> {
        let nanos = check(
            TypeId::TimestampTzNs,
            nanos,
            "timestamp_tz_ns",
            "TIMESTAMPTZ_NS 1677-09-21 00:12:43.145224194 to 2262-04-11 23:47:16.854775806, or ±infinity (±i64::MAX)",
        )?;
        #[cfg(feature = "duckdb-2-0")]
        {
            // SAFETY: a plain by-value struct, range-checked above (`nanos != i64::MIN`).
            let raw = unsafe { duckdb_create_timestamp_tz_ns(duckdb_timestamp_ns { nanos }) };
            Ok(Self { raw })
        }
        #[cfg(not(feature = "duckdb-2-0"))]
        {
            let text = utc_text(Self::timestamp_ns(nanos)?.as_str()?, nanos);
            Self::varchar(&text)
                .cast_copy(TypeId::TimestampTzNs)
                .ok_or_else(|| {
                    ExtensionError::new(
                        "Value::timestamp_tz_ns: this DuckDB has no TIMESTAMPTZ_NS type \
                         (it was added in DuckDB 2.0.0)",
                    )
                })
        }
    }

    /// Creates an `INTERVAL` value.
    ///
    /// `DuckDB` intervals are `{ months, days, micros }` and deliberately do not
    /// collapse into a single duration — see
    /// [`DuckInterval`][crate::interval::DuckInterval] (pitfall P8).
    /// Infallible: every combination renders.
    ///
    /// Note that the derived `PartialEq` on `DuckInterval` compares the three
    /// fields, while `DuckDB`'s SQL `=` compares normalized intervals:
    /// `INTERVAL '1 month' = INTERVAL '30 days'` and
    /// `INTERVAL '1 day' = INTERVAL '24 hours'` are both `true` in SQL, but the
    /// corresponding `DuckInterval`s are not equal.
    #[inline]
    #[must_use]
    pub fn interval(value: crate::interval::DuckInterval) -> Self {
        Self {
            // SAFETY: a plain by-value struct DuckDB accepts unconditionally.
            raw: unsafe {
                duckdb_create_interval(duckdb_interval {
                    months: value.months,
                    days: value.days,
                    micros: value.micros,
                })
            },
        }
    }
}

/// The text [`Value::timestamp_tz_ns`] casts to `TIMESTAMPTZ_NS`: `rendered`
/// (the `TIMESTAMP_NS` for `nanos`) with the UTC offset a finite instant needs.
/// A finite instant renders without an offset; say it is UTC, which is what the
/// value means. The infinities render as words and take none.
#[cfg(any(not(feature = "duckdb-2-0"), test))]
fn utc_text(rendered: String, nanos: i64) -> String {
    if nanos == i64::MAX || nanos == -i64::MAX {
        rendered
    } else {
        format!("{rendered}+00")
    }
}

#[cfg(test)]
mod tests {
    use super::{check, utc_text, Value, TIMESTAMP_RANGE};
    use crate::types::TypeId;

    /// Only a finite instant takes the `+00` offset, and each infinity is left
    /// as the word `DuckDB` rendered, which an offset would make unparseable.
    #[test]
    fn utc_text_adds_the_offset_to_finite_instants_only() {
        let text = |rendered: &str, nanos| utc_text(rendered.to_owned(), nanos);
        assert_eq!(
            text("2026-08-18 12:00:00.123456789", 1_787_054_400_123_456_789),
            "2026-08-18 12:00:00.123456789+00"
        );
        assert_eq!(text("1970-01-01 00:00:00", 0), "1970-01-01 00:00:00+00");
        assert_eq!(
            text("1969-12-31 23:59:59.999999999", -1),
            "1969-12-31 23:59:59.999999999+00"
        );
        assert_eq!(text("infinity", i64::MAX), "infinity");
        assert_eq!(text("-infinity", -i64::MAX), "-infinity");
        // The neighbours of each infinity are finite instants.
        assert_eq!(text("x", i64::MAX - 1), "x+00");
        assert_eq!(text("x", -i64::MAX + 1), "x+00");
    }

    /// An out-of-range `TIME_TZ` encoding is refused before `DuckDB` is
    /// called, so this needs no live runtime. Passed on, it would be stored
    /// unchecked and later render as garbage.
    #[test]
    fn time_tz_refuses_an_encoding_duckdb_cannot_render() {
        // Every bit set: the time field is far past 24:00:00. Then a valid
        // 00:00:00 with an offset field just past ±15:59:59.
        for bits in [u64::MAX, 2 * 57_599 + 1] {
            let err = Value::time_tz(bits).expect_err("out of range must be refused");
            let msg = err.as_str();
            assert!(msg.contains("Value::time_tz("), "{msg}");
            assert!(msg.contains(&format!("{bits:#x}")), "{msg}");
            assert!(msg.contains("TIMETZ"), "{msg}");
        }
    }

    /// Each checked 64-bit constructor refuses a payload outside its type's
    /// range before calling `DuckDB`, naming itself and the value.
    #[test]
    fn checked_constructors_refuse_out_of_range_payloads() {
        type Ctor = fn(i64) -> Result<Value, crate::error::ExtensionError>;
        let cases: Vec<(&str, Ctor, i64)> = vec![
            ("time", Value::time, -1),
            ("time", Value::time, 86_400_000_001),
            ("timestamp", Value::timestamp, i64::MIN),
            ("timestamp_tz", Value::timestamp_tz, i64::MIN),
            ("timestamp_s", Value::timestamp_s, i64::MIN),
            ("timestamp_ms", Value::timestamp_ms, i64::MIN),
            ("timestamp_ns", Value::timestamp_ns, i64::MIN),
            ("timestamp_tz_ns", Value::timestamp_tz_ns, i64::MIN),
        ];
        #[cfg(feature = "duckdb-1-5")]
        let cases = {
            let mut cases = cases;
            cases.push(("time_ns", Value::time_ns, -1));
            cases
        };
        for (name, ctor, v) in cases {
            let err = ctor(v).expect_err("out of range must be refused");
            let msg = err.as_str();
            assert!(msg.contains(&format!("Value::{name}({v})")), "{msg}");
        }
    }

    /// The range check every fallible constructor runs before calling
    /// `DuckDB`: an in-range payload is passed through unchanged, whatever
    /// its value, and one just outside the range is refused with an error
    /// naming the constructor, the value and the range.
    #[test]
    fn check_passes_in_range_payloads_through_and_names_the_rest() {
        for v in [0, 1, 12_345, 86_400_000_000] {
            assert_eq!(check(TypeId::Time, v, "time", "TIME range"), Ok(v));
        }
        for v in [-1, 86_400_000_001] {
            let err = check(TypeId::Time, v, "time", "TIME range").expect_err("out of range");
            assert!(
                err.as_str()
                    .contains(&format!("Value::time({v}) is outside DuckDB's range")),
                "{err}"
            );
            assert!(err.as_str().contains("TIME range"), "{err}");
        }
        for v in [i64::MAX, -i64::MAX, -2, 1_700_000_000_000_000] {
            assert_eq!(
                check(TypeId::Timestamp, v, "timestamp", TIMESTAMP_RANGE),
                Ok(v)
            );
        }
    }
}
