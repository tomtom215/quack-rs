// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Pure-Rust range checks for the temporal types, derived from `DuckDB`'s
//! cast and rendering code.
//!
//! Kept apart from the FFI wrappers, like `checks`, so unit tests (and the
//! `--lib` mutation run, which has no engine) exercise them directly. The
//! getters use [`cast_guard`] and the range checks to refuse conversions
//! `DuckDB` would throw on; the temporal constructors use the range checks to
//! refuse payloads `DuckDB` cannot render.

use crate::types::TypeId;

/// `timestamp_t::infinity()` and `ninfinity()`: `±i64::MAX`, shared by every
/// `TIMESTAMP` precision.
const TS_INFINITY: i64 = i64::MAX;
const TS_NEGATIVE_INFINITY: i64 = -i64::MAX;

/// `Interval::NANOS_PER_DAY`.
const NANOS_PER_DAY: i64 = 86_400_000_000_000;

/// The input domain on which one of `DuckDB`'s *throwing* casts does not throw.
///
/// `DuckDB` binds a handful of temporal casts through
/// `VectorCastHelpers::TemplatedCastLoop<…, OP>` (`time_casts.cpp`, the only
/// file that uses it). Unlike every `TryCastLoop`, that loop has no error
/// channel: `OP` either succeeds or throws a C++ exception — which aborts the
/// process once it reaches Rust. The 1.x C API getters (`CAPIGetValue` →
/// `Value::DefaultTryCastAs`) run these loops unguarded, so the getter for
/// such a pair must check the source payload first. Each variant is the exact
/// condition under which the named `DuckDB` 1.4/1.5 routine returns rather
/// than throws; `v` is the source's raw `int64` payload.
///
/// `DuckDB` 2.0.0 no longer binds any temporal cast through
/// `TemplatedCastLoop` (only `numeric_casts.cpp` and `uuid_casts.cpp` still
/// use it), and `Value::cast_copy` now runs every getter cast inside
/// `duckdb_create_list_value`, which catches a throw. On 2.0 the guards are
/// therefore a conservative pre-check, kept because they also stop the
/// signed-multiply overflows (UB, which nothing catches) that 1.x hits on
/// the same inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CastGuard {
    /// `v` is finite. `TryCast<timestamp_t, dtime_t | dtime_tz_t>` returns
    /// `false` for `±infinity`, and `duckdb::Cast` turns that into a throw;
    /// `Timestamp::GetTime` throws on its own.
    Finite,
    /// `v * factor` does not overflow — infinities included, since the
    /// routine does not special-case them (`Timestamp::FromEpochMs` in
    /// `CastTimestampMsToDate` / `MsToTime`).
    Scales(i64),
    /// `v` is `±infinity` (passed through unchanged) or `v * factor` does not
    /// overflow (`FromEpochSeconds`, `FromEpochMs`, `GetEpochNanoSeconds`).
    InfiniteOrScales(i64),
    /// `v` is finite and `v * factor` does not overflow
    /// (`CastTimestampSecToTime`: `FromEpochSeconds` then `GetTime`).
    FiniteAndScales(i64),
    /// `v` is finite and its floor-divided day, times `NANOS_PER_DAY`, does not
    /// overflow (`Timestamp::GetTimeNs`).
    FiniteAndNanoDayFits,
}

impl CastGuard {
    /// Whether `DuckDB` converts `v` without throwing.
    pub(super) const fn accepts(self, v: i64) -> bool {
        let finite = v != TS_INFINITY && v != TS_NEGATIVE_INFINITY;
        match self {
            Self::Finite => finite,
            Self::Scales(factor) => v.checked_mul(factor).is_some(),
            Self::InfiniteOrScales(factor) => !finite || v.checked_mul(factor).is_some(),
            Self::FiniteAndScales(factor) => finite && v.checked_mul(factor).is_some(),
            Self::FiniteAndNanoDayFits => {
                // `GetTimeNs` (1.5): `(v + (v < 0)) / NANOS_PER_DAY - (v < 0)`.
                // 1.4 derives the day from `v / 1000` instead, which is never
                // smaller, so a value that passes here passes there too.
                let negative = (v < 0) as i64;
                let day = (v + negative) / NANOS_PER_DAY - negative;
                finite && day.checked_mul(NANOS_PER_DAY).is_some()
            }
        }
    }
}

/// Returns `true` if the running `DuckDB` engine is version `2.0.0` or newer.
#[inline]
pub fn engine_is_2_0_or_later() -> bool {
    crate::abi::cached_engine_version().is_some_and(|v| v >= (2, 0, 0))
}

/// Returns `true` if the running `DuckDB` engine is version `2.0.1` or newer.
///
/// `DuckDB` 2.0.0 fixed `Timestamp::Convert(timestamp_ns_t)` (and
/// `TIMESTAMP_MS -> DATE`), whereas `Timestamp::Convert(timestamp_t)` still
/// overflowed `out_date.days * MICROS_PER_DAY` until `DuckDB` 2.0.1.
#[inline]
pub(super) fn engine_is_2_0_1_or_later() -> bool {
    crate::abi::cached_engine_version().is_some_and(|v| v >= (2, 0, 1))
}

/// Pure version-parameterized form of [`cast_guard`].
///
/// On `DuckDB` 2.0+, `TIMESTAMP_MS -> DATE` passes `±infinity` through as
/// `±infinity` (`CastGuard::InfiniteOrScales(1_000)`), whereas 1.4/1.5 ran
/// `FromEpochMs` without special-casing infinity (`CastGuard::Scales(1_000)`).
pub(super) const fn cast_guard_for_version(
    source: TypeId,
    target: TypeId,
    engine_2_0: bool,
) -> Option<CastGuard> {
    const US_PER_MS: i64 = 1_000;
    const US_PER_S: i64 = 1_000_000;
    const NS_PER_S: i64 = 1_000_000_000;
    match (source, target) {
        // `TIMESTAMPTZ_NS` (`DuckDB` 2.0.0): `DefaultCasts::TimestampTzNsCastSwitch`
        // (`time_casts.cpp`) binds `TryCastErrorLoop` only for `TIMETZ`, and
        // `TryCast::Operation(timestamp_tz_ns_t, dtime_tz_t)` refuses a non-finite
        // input, so it shares the `TIMESTAMP_NS -> TIME` guard.
        (TypeId::Timestamp, TypeId::Time | TypeId::TimeTz)
        | (TypeId::TimestampTz | TypeId::TimestampTzNs, TypeId::TimeTz)
        | (TypeId::TimestampNs, TypeId::Time) => Some(CastGuard::Finite),
        // `TimestampCastSwitch`, `TimestampTzCastSwitch`, `TimestampMsCastSwitch`
        // and `TimestampSecCastSwitch` list `TIMESTAMP_NS` and `TIMESTAMPTZ_NS`
        // under one `case` pair with the same operator.
        (TypeId::Timestamp | TypeId::TimestampTz, TypeId::TimestampNs | TypeId::TimestampTzNs)
        | (TypeId::TimestampMs, TypeId::Timestamp | TypeId::TimestampTz) => {
            Some(CastGuard::InfiniteOrScales(US_PER_MS))
        }
        (TypeId::TimestampMs, TypeId::Date) => Some(if engine_2_0 {
            CastGuard::InfiniteOrScales(US_PER_MS)
        } else {
            CastGuard::Scales(US_PER_MS)
        }),
        (TypeId::TimestampMs, TypeId::Time) => Some(CastGuard::Scales(US_PER_MS)),
        (TypeId::TimestampMs, TypeId::TimestampNs | TypeId::TimestampTzNs)
        | (
            TypeId::TimestampS,
            TypeId::Date | TypeId::Timestamp | TypeId::TimestampTz | TypeId::TimestampMs,
        ) => Some(CastGuard::InfiniteOrScales(US_PER_S)),
        (TypeId::TimestampS, TypeId::Time) => Some(CastGuard::FiniteAndScales(US_PER_S)),
        (TypeId::TimestampS, TypeId::TimestampNs | TypeId::TimestampTzNs) => {
            Some(CastGuard::InfiniteOrScales(NS_PER_S))
        }
        (TypeId::TimestampNs, TypeId::TimeNs) => Some(if engine_2_0 {
            CastGuard::Finite
        } else {
            CastGuard::FiniteAndNanoDayFits
        }),
        _ => None,
    }
}

/// The guard for the getter cast `source → target`, or `None` when `DuckDB`
/// binds that pair through an error-reporting `TryCast` loop (or not at all)
/// and needs no guard.
pub(super) fn cast_guard(source: TypeId, target: TypeId) -> Option<CastGuard> {
    if matches!(
        (source, target),
        (TypeId::TimestampMs, TypeId::Date) | (TypeId::TimestampNs, TypeId::TimeNs)
    ) {
        cast_guard_for_version(source, target, engine_is_2_0_or_later())
    } else {
        cast_guard_for_version(source, target, false)
    }
}

/// `Interval::MICROS_PER_DAY`.
const MICROS_PER_DAY: i64 = 86_400_000_000;

/// Before 2.0.1 the earliest renderable finite `TIMESTAMP`, `290309-12-22 (BC) 00:00:00`: the smallest
/// value whose floor-divided day, times `MICROS_PER_DAY`, still fits an
/// `int64`. `Timestamp::Convert` (every rendering) throws below it.
pub(super) const TIMESTAMP_MIN_MICROS: i64 = -106_751_991 * MICROS_PER_DAY;

/// Before 2.0 the earliest renderable finite `TIMESTAMP_NS`, `1677-09-22 00:00:00`, by the same rule
/// at nanosecond precision (`Timestamp::Convert(timestamp_ns_t, …)`).
pub(super) const TIMESTAMP_NS_MIN_NANOS: i64 = -106_751 * NANOS_PER_DAY;

/// `dtime_tz_t::MAX_OFFSET`: `+15:59:59`, in seconds.
const TIME_TZ_MAX_OFFSET: u64 = 16 * 60 * 60 - 1;

/// Pure version-parameterized form of [`temporal_in_range`].
///
/// - On `DuckDB` `>= 2.0.0` (`engine_2_0 == true`), `TIMESTAMP_NS` supports
///   finite instants down to `-i64::MAX + 1` (`1677-09-21`, `PREC-02`).
/// - On `DuckDB` `>= 2.0.1` (`engine_2_0_1 == true`), `Timestamp::Convert(timestamp_t)`
///   also fixed its floor-division overflow, so `TIMESTAMP`, `TIMESTAMPTZ`,
///   `TIMESTAMP_S`, and `TIMESTAMP_MS` support finite instants down to
///   `-i64::MAX + 1` (`290309-12-21 BC`, `PREC-02`).
/// - `TIMESTAMPTZ_NS` only exists on `DuckDB` 2.0.0+, so it unconditionally
///   accepts `v != i64::MIN`.
#[must_use]
pub const fn temporal_in_range_for_version(
    type_id: TypeId,
    v: i64,
    engine_2_0: bool,
    engine_2_0_1: bool,
) -> bool {
    let infinite = v == TS_INFINITY || v == TS_NEGATIVE_INFINITY;
    match type_id {
        TypeId::Time => v >= 0 && v <= MICROS_PER_DAY,
        TypeId::TimeNs => v >= 0 && v <= NANOS_PER_DAY,
        TypeId::Timestamp | TypeId::TimestampTz => {
            if engine_2_0_1 {
                v != i64::MIN
            } else {
                infinite || v >= TIMESTAMP_MIN_MICROS
            }
        }
        TypeId::TimestampS => infinite || scaled_timestamp_in_range(v, 1_000_000, engine_2_0_1),
        TypeId::TimestampMs => infinite || scaled_timestamp_in_range(v, 1_000, engine_2_0_1),
        TypeId::TimestampNs => {
            if engine_2_0 {
                v != i64::MIN
            } else {
                infinite || v >= TIMESTAMP_NS_MIN_NANOS
            }
        }
        // `TIMESTAMPTZ_NS` was introduced in DuckDB 2.0.0, which supports
        // finite instants down to `-i64::MAX + 1` (`1677-09-21 00:12:43.145224194`).
        TypeId::TimestampTzNs => v != i64::MIN,
        _ => false,
    }
}

/// Whether `v` is a value of the 64-bit temporal type `type_id` that the
/// SDK supports for this host. The SDK excludes `i64::MIN` even on hosts
/// where SQL can render this payload below the negative infinity marker.
///
/// On `DuckDB` 2.0.0+, accepts finite `TIMESTAMP_NS` down to `-i64::MAX + 1`;
/// on `DuckDB` 2.0.1+, also accepts finite `TIMESTAMP`/`TIMESTAMPTZ`/
/// `TIMESTAMP_S`/`TIMESTAMP_MS` down to `-i64::MAX + 1` (`PREC-02`). On older
/// engines (or before an engine is loaded), enforces the day-boundary floors
/// (`TIMESTAMP_MIN_MICROS` / `TIMESTAMP_NS_MIN_NANOS`). `TIMESTAMPTZ_NS`
/// (`DuckDB` 2.0+ only) always accepts every `v != i64::MIN`.
#[must_use]
pub fn temporal_in_range(type_id: TypeId, v: i64) -> bool {
    temporal_in_range_for_version(
        type_id,
        v,
        engine_is_2_0_or_later(),
        engine_is_2_0_1_or_later(),
    )
}

/// Whether `v * factor` is a valid finite `TIMESTAMP` in microseconds.
const fn scaled_timestamp_in_range(v: i64, factor: i64, engine_2_0_1: bool) -> bool {
    match v.checked_mul(factor) {
        Some(micros) => {
            if engine_2_0_1 {
                micros > TS_NEGATIVE_INFINITY && micros < TS_INFINITY
            } else {
                micros >= TIMESTAMP_MIN_MICROS
            }
        }
        None => false,
    }
}

/// Whether `bits` is a `TIMETZ` encoding `DuckDB` produces: a time of day of
/// at most `24:00:00` in the high 40 bits and an offset of at most
/// `±15:59:59` in the low 24 (stored as `MAX_OFFSET - offset`, so
/// `0..=2 * MAX_OFFSET`). `Value::time_tz(u64::MAX)` rendered as
/// `b}:25:11.627775-4644:20:16`.
pub(super) const fn time_tz_in_range(bits: u64) -> bool {
    #[allow(clippy::cast_sign_loss, reason = "MICROS_PER_DAY is positive")]
    let max_micros = MICROS_PER_DAY as u64;
    (bits >> 24) <= max_micros && (bits & 0x00FF_FFFF) <= 2 * TIME_TZ_MAX_OFFSET
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guarded_pairs_are_exactly_the_throwing_ones() {
        use CastGuard::{Finite, FiniteAndScales, InfiniteOrScales, Scales};
        let g = cast_guard;
        assert_eq!(g(TypeId::Timestamp, TypeId::Time), Some(Finite));
        assert_eq!(g(TypeId::Timestamp, TypeId::TimeTz), Some(Finite));
        assert_eq!(g(TypeId::TimestampTz, TypeId::TimeTz), Some(Finite));
        assert_eq!(g(TypeId::TimestampNs, TypeId::Time), Some(Finite));
        assert_eq!(
            g(TypeId::Timestamp, TypeId::TimestampNs),
            Some(InfiniteOrScales(1_000))
        );
        assert_eq!(
            g(TypeId::TimestampTz, TypeId::TimestampNs),
            Some(InfiniteOrScales(1_000))
        );
        assert_eq!(g(TypeId::TimestampMs, TypeId::Date), Some(Scales(1_000)));
        assert_eq!(g(TypeId::TimestampMs, TypeId::Time), Some(Scales(1_000)));
        assert_eq!(
            g(TypeId::TimestampMs, TypeId::Timestamp),
            Some(InfiniteOrScales(1_000))
        );
        assert_eq!(
            g(TypeId::TimestampMs, TypeId::TimestampTz),
            Some(InfiniteOrScales(1_000))
        );
        assert_eq!(
            g(TypeId::TimestampMs, TypeId::TimestampNs),
            Some(InfiniteOrScales(1_000_000))
        );
        assert_eq!(
            g(TypeId::TimestampS, TypeId::Time),
            Some(FiniteAndScales(1_000_000))
        );
        for target in [
            TypeId::Date,
            TypeId::Timestamp,
            TypeId::TimestampTz,
            TypeId::TimestampMs,
        ] {
            assert_eq!(
                g(TypeId::TimestampS, target),
                Some(InfiniteOrScales(1_000_000))
            );
        }
        assert_eq!(
            g(TypeId::TimestampS, TypeId::TimestampNs),
            Some(InfiniteOrScales(1_000_000_000))
        );
        // Pairs DuckDB converts without any throwing path.
        for (source, target) in [
            (TypeId::Time, TypeId::TimeTz),
            (TypeId::TimeTz, TypeId::Time),
            (TypeId::Timestamp, TypeId::Date),
            (TypeId::Timestamp, TypeId::TimestampTz),
            (TypeId::Timestamp, TypeId::TimestampMs),
            (TypeId::Timestamp, TypeId::TimestampS),
            (TypeId::TimestampTz, TypeId::Timestamp),
            (TypeId::TimestampNs, TypeId::Date),
            (TypeId::TimestampNs, TypeId::Timestamp),
            (TypeId::Date, TypeId::Timestamp),
            (TypeId::Date, TypeId::TimestampNs),
            (TypeId::Varchar, TypeId::Time),
            (TypeId::Timestamp, TypeId::Timestamp),
            (TypeId::BigInt, TypeId::Integer),
        ] {
            assert_eq!(g(source, target), None, "{source:?} -> {target:?}");
        }
    }

    #[test]
    fn timestamp_tz_ns_guards_mirror_timestamp_ns() {
        use CastGuard::{Finite, InfiniteOrScales};
        let g = cast_guard;
        let tz_ns = TypeId::TimestampTzNs;
        assert_eq!(g(tz_ns, TypeId::TimeTz), Some(Finite));
        for target in [
            TypeId::Varchar,
            TypeId::Date,
            TypeId::Time,
            TypeId::Timestamp,
            TypeId::TimestampTz,
            TypeId::TimestampS,
            TypeId::TimestampMs,
            TypeId::TimestampNs,
            tz_ns,
        ] {
            assert_eq!(g(tz_ns, target), None, "TIMESTAMPTZ_NS -> {target:?}");
        }
        assert_eq!(g(TypeId::Timestamp, tz_ns), Some(InfiniteOrScales(1_000)));
        assert_eq!(g(TypeId::TimestampTz, tz_ns), Some(InfiniteOrScales(1_000)));
        assert_eq!(
            g(TypeId::TimestampMs, tz_ns),
            Some(InfiniteOrScales(1_000_000))
        );
        assert_eq!(
            g(TypeId::TimestampS, tz_ns),
            Some(InfiniteOrScales(1_000_000_000))
        );
        // Each into-`TIMESTAMPTZ_NS` guard equals the into-`TIMESTAMP_NS` one.
        for source in [
            TypeId::Timestamp,
            TypeId::TimestampTz,
            TypeId::TimestampMs,
            TypeId::TimestampS,
            TypeId::Date,
            TypeId::Varchar,
        ] {
            assert_eq!(
                g(source, tz_ns),
                g(source, TypeId::TimestampNs),
                "{source:?}"
            );
        }
    }

    #[test]
    fn timestamp_tz_ns_range_is_full_duckdb_2_0_range() {
        let tz_ns = TypeId::TimestampTzNs;
        // TIMESTAMPTZ_NS only exists on DuckDB 2.0+, where finite values down
        // to `-i64::MAX + 1` (including `1677-09-21`) are valid (`PREC-02`).
        let in_range = temporal_in_range_for_version;
        for v in [
            TS_INFINITY,
            TS_NEGATIVE_INFINITY,
            TS_INFINITY - 1,
            0,
            -9_223_286_400_000_000_000,
            -9_223_286_400_000_000_001,
            -9_223_329_600_000_000_000,
            TS_NEGATIVE_INFINITY + 1,
        ] {
            assert!(temporal_in_range(tz_ns, v), "should accept {v}");
            assert!(
                in_range(TypeId::TimestampNs, v, true, false),
                "DuckDB 2.0.0 TIMESTAMP_NS should accept {v}"
            );
        }
        assert!(!temporal_in_range(tz_ns, i64::MIN));
        assert!(!in_range(TypeId::TimestampNs, i64::MIN, true, false));
    }

    #[test]
    fn duckdb_2_0_guards_and_ranges_allow_extended_bounds() {
        // PREC-03: TIMESTAMP_MS infinity -> DATE succeeds on DuckDB 2.0+.
        assert_eq!(
            cast_guard_for_version(TypeId::TimestampMs, TypeId::Date, false),
            Some(CastGuard::Scales(1_000))
        );
        assert_eq!(
            cast_guard_for_version(TypeId::TimestampMs, TypeId::Date, true),
            Some(CastGuard::InfiniteOrScales(1_000))
        );
        assert!(
            cast_guard_for_version(TypeId::TimestampMs, TypeId::Date, true)
                .unwrap()
                .accepts(TS_INFINITY)
        );

        // PREC-02: 1677-09-21 (`TIMESTAMP_NS`) is accepted on 2.0.0+, whereas
        // 290309-12-21 BC (`TIMESTAMP` / `TIMESTAMP_S` / `TIMESTAMP_MS`) is
        // only accepted on 2.0.1+ (2.0.0 still threw in `Timestamp::Convert`).
        let in_range = temporal_in_range_for_version;
        let min_micros = TS_NEGATIVE_INFINITY + 1;
        let day_1677_nanos = -9_223_329_600_000_000_000;
        assert!(!in_range(TypeId::Timestamp, min_micros, false, false));
        assert!(!in_range(TypeId::Timestamp, min_micros, true, false));
        assert!(in_range(TypeId::Timestamp, min_micros, true, true));
        assert!(!in_range(TypeId::TimestampNs, day_1677_nanos, false, false));
        assert!(in_range(TypeId::TimestampNs, day_1677_nanos, true, false));
        assert!(in_range(TypeId::TimestampNs, day_1677_nanos, true, true));

        // Direct checks of `scaled_timestamp_in_range` for `engine_2_0_1 = true`
        // at both strict infinity boundaries and scaled DuckDB 2.0.1 bounds.
        let (inf, ninf) = (TS_INFINITY, TS_NEGATIVE_INFINITY);
        assert!(!scaled_timestamp_in_range(ninf, 1, true));
        assert!(scaled_timestamp_in_range(ninf + 1, 1, true));
        assert!(scaled_timestamp_in_range(0, 1, true));
        assert!(scaled_timestamp_in_range(inf - 1, 1, true));
        assert!(!scaled_timestamp_in_range(inf, 1, true));
        assert!(!scaled_timestamp_in_range(i64::MIN, 1, true));
        let min_seconds = -9_223_372_036_854;
        let min_millis = -9_223_372_036_854_775;
        assert!(!in_range(TypeId::TimestampS, min_seconds, true, false));
        assert!(in_range(TypeId::TimestampS, min_seconds, true, true));
        assert!(!in_range(TypeId::TimestampMs, min_millis, true, false));
        assert!(in_range(TypeId::TimestampMs, min_millis, true, true));
    }

    #[test]
    fn timestamp_ns_to_time_ns_is_guarded() {
        assert_eq!(
            cast_guard(TypeId::TimestampNs, TypeId::TimeNs),
            Some(CastGuard::FiniteAndNanoDayFits)
        );
        assert_eq!(
            cast_guard_for_version(TypeId::TimestampNs, TypeId::TimeNs, true),
            Some(CastGuard::Finite)
        );
        assert_eq!(cast_guard(TypeId::TimeNs, TypeId::Time), None);
    }

    #[test]
    fn temporal_ranges_match_duckdbs() {
        let inf = TS_INFINITY;
        let ninf = TS_NEGATIVE_INFINITY;
        // TIME: 00:00:00 ..= 24:00:00.
        assert!(temporal_in_range(TypeId::Time, 0));
        assert!(temporal_in_range(TypeId::Time, MICROS_PER_DAY));
        assert!(!temporal_in_range(TypeId::Time, -1));
        assert!(!temporal_in_range(TypeId::Time, MICROS_PER_DAY + 1));
        assert!(!temporal_in_range(TypeId::Time, i64::MAX));

        // TIMESTAMP: -infinity, 290309-12-22 (BC) ..= infinity.
        for ty in [TypeId::Timestamp, TypeId::TimestampTz] {
            assert!(temporal_in_range(ty, inf));
            assert!(temporal_in_range(ty, ninf));
            assert!(temporal_in_range(ty, inf - 1));
            assert!(temporal_in_range(ty, 0));
            assert!(temporal_in_range(ty, -9_223_372_022_400_000_000));
            assert!(!temporal_in_range(ty, -9_223_372_022_400_000_001));
            assert!(!temporal_in_range(ty, ninf + 1));
            assert!(!temporal_in_range(ty, i64::MIN));
        }

        // TIMESTAMP_S: the seconds that convert to a valid TIMESTAMP.
        let s = TypeId::TimestampS;
        assert!(temporal_in_range(s, inf));
        assert!(temporal_in_range(s, ninf));
        assert!(temporal_in_range(s, 9_223_372_036_854));
        assert!(
            !temporal_in_range(s, 9_223_372_036_855),
            "rounded TIMESTAMP max"
        );
        assert!(temporal_in_range(s, -9_223_372_022_400));
        assert!(!temporal_in_range(s, -9_223_372_022_401));
        assert!(!temporal_in_range(s, 100_000_000_000_000));
        assert!(!temporal_in_range(s, i64::MIN));

        let ms = TypeId::TimestampMs;
        assert!(temporal_in_range(ms, inf));
        assert!(temporal_in_range(ms, 9_223_372_036_854_775));
        assert!(!temporal_in_range(ms, 9_223_372_036_854_776));
        assert!(temporal_in_range(ms, -9_223_372_022_400_000));
        assert!(!temporal_in_range(ms, -9_223_372_022_400_001));
        assert!(!temporal_in_range(ms, inf - 1));

        // TIMESTAMP_NS: 1677-09-22 ..= infinity.
        let ns = TypeId::TimestampNs;
        assert!(temporal_in_range(ns, inf));
        assert!(temporal_in_range(ns, ninf));
        assert!(temporal_in_range(ns, inf - 1));
        assert!(temporal_in_range(ns, -9_223_286_400_000_000_000));
        assert!(!temporal_in_range(ns, -9_223_286_400_000_000_001));
        assert!(!temporal_in_range(ns, i64::MIN));

        assert!(!temporal_in_range(TypeId::BigInt, 0));
        assert!(!temporal_in_range(TypeId::Date, 0));
    }

    #[test]
    fn time_ns_range_is_a_day() {
        assert!(temporal_in_range(TypeId::TimeNs, 0));
        assert!(temporal_in_range(TypeId::TimeNs, NANOS_PER_DAY));
        assert!(!temporal_in_range(TypeId::TimeNs, NANOS_PER_DAY + 1));
        assert!(!temporal_in_range(TypeId::TimeNs, -1));
        assert!(!temporal_in_range(TypeId::TimeNs, i64::MAX));
    }

    #[test]
    fn time_tz_range_covers_both_fields() {
        let bits = |micros: u64, offset: i64| {
            (micros << 24) | u64::try_from(57_599 - offset).expect("in range")
        };
        assert!(time_tz_in_range(bits(0, 0)));
        assert!(time_tz_in_range(bits(86_400_000_000, -57_599)));
        assert!(time_tz_in_range(bits(0, 57_599)));
        assert!(!time_tz_in_range(bits(86_400_000_001, 0)));
        assert!(!time_tz_in_range(2 * 57_599 + 1));
        assert!(!time_tz_in_range(u64::MAX));
    }

    #[test]
    fn guards_accept_exactly_the_non_throwing_inputs() {
        let inf = TS_INFINITY;
        let ninf = TS_NEGATIVE_INFINITY;
        assert!(CastGuard::Finite.accepts(0));
        assert!(CastGuard::Finite.accepts(i64::MIN));
        assert!(CastGuard::Finite.accepts(inf - 1));
        assert!(!CastGuard::Finite.accepts(inf));
        assert!(!CastGuard::Finite.accepts(ninf));

        let ms = CastGuard::Scales(1_000);
        assert!(ms.accepts(i64::MAX / 1_000));
        assert!(ms.accepts(i64::MIN / 1_000));
        assert!(!ms.accepts(i64::MAX / 1_000 + 1));
        assert!(!ms.accepts(i64::MIN / 1_000 - 1));
        assert!(
            !ms.accepts(inf),
            "FromEpochMs does not special-case infinity"
        );
        assert!(!ms.accepts(ninf));

        let s = CastGuard::InfiniteOrScales(1_000_000);
        assert!(s.accepts(inf));
        assert!(s.accepts(ninf));
        assert!(s.accepts(i64::MAX / 1_000_000));
        assert!(!s.accepts(i64::MAX / 1_000_000 + 1));
        assert!(!s.accepts(i64::MIN));

        let t = CastGuard::FiniteAndScales(1_000_000);
        assert!(!t.accepts(inf));
        assert!(!t.accepts(ninf));
        assert!(t.accepts(-(i64::MAX / 1_000_000)));
        assert!(!t.accepts(-(i64::MAX / 1_000_000) - 2));
    }

    #[test]
    fn the_time_ns_guard_matches_get_time_ns() {
        let (inf, ninf) = (TS_INFINITY, TS_NEGATIVE_INFINITY);
        let day = CastGuard::FiniteAndNanoDayFits;
        assert!(day.accepts(0));
        assert!(day.accepts(-1));
        assert!(day.accepts(inf - 1));
        // TIMESTAMP_NS's smallest renderable instant, 1677-09-22: its day
        // times NANOS_PER_DAY is the last multiple that fits.
        assert!(day.accepts(-106_751 * NANOS_PER_DAY));
        assert!(!day.accepts(-106_751 * NANOS_PER_DAY - 1));
        assert!(!day.accepts(i64::MIN));
        assert!(!day.accepts(inf));
        assert!(!day.accepts(ninf));
    }
}
