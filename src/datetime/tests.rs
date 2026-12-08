// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Tests for [`super`]; the input checks have their own in `checks.rs`.

mod unit {
    use super::super::*;

    #[test]
    fn date_struct_round_trips_through_ffi_types() {
        let date = Date {
            year: 2026,
            month: 8,
            day: 18,
        };
        let raw: duckdb_date_struct = date.into();
        assert_eq!(raw.year, 2026);
        assert_eq!(raw.month, 8);
        assert_eq!(raw.day, 18);
        assert_eq!(Date::from(raw), date);
    }

    #[test]
    fn time_struct_round_trips_through_ffi_types() {
        let time = Time {
            hour: 23,
            min: 59,
            sec: 58,
            micros: 123_456,
        };
        let raw: duckdb_time_struct = time.into();
        assert_eq!(Time::from(raw), time);
    }

    #[test]
    fn decimal_is_ordered_and_hashable() {
        use std::collections::HashSet;
        let a = Decimal {
            width: 18,
            scale: 3,
            value: 1_500,
        };
        let b = Decimal {
            width: 18,
            scale: 3,
            value: 2_500,
        };
        assert!(a < b);
        let set: HashSet<Decimal> = [a, b, a].into_iter().collect();
        assert_eq!(set.len(), 2);
    }

    #[test]
    fn infinity_sentinels_have_duckdbs_exact_values() {
        // `date_t::ninfinity()` / `timestamp_t::ninfinity()` are `-MAX`, one
        // above `MIN`; the live test below checks DuckDB agrees. Pinned here
        // too so the values are checked without a live engine.
        assert_eq!(DATE_INFINITY_DAYS, 2_147_483_647);
        assert_eq!(DATE_NEGATIVE_INFINITY_DAYS, -2_147_483_647);
        assert_eq!(DATE_NEGATIVE_INFINITY_DAYS, i32::MIN + 1);
        assert_eq!(TIMESTAMP_INFINITY_MICROS, 9_223_372_036_854_775_807);
        assert_eq!(
            TIMESTAMP_NEGATIVE_INFINITY_MICROS,
            -9_223_372_036_854_775_807
        );
        assert_eq!(TIMESTAMP_NEGATIVE_INFINITY_MICROS, i64::MIN + 1);
    }

    // The checked conversions refuse these inputs before calling `DuckDB`, so
    // they run without a database. (Reaching `DuckDB` here would panic: the
    // dispatch table is not initialised.) The accepted side, and agreement
    // with `DuckDB`'s own failures, are in `live_tests`.

    #[test]
    fn try_f64_to_hugeint_refuses_without_calling_duckdb() {
        // Exact literals, not `2f64.powi(127)`: Miri perturbs `powi`'s result.
        let two_127 = 170_141_183_460_469_231_731_687_303_715_884_105_728.0_f64;
        // The next double below -2^127.
        let below_min = f64::from_bits((-two_127).to_bits() + 1);
        // SAFETY: every input is answered before the `DuckDB` call.
        unsafe {
            for refused in [
                f64::NAN,
                f64::INFINITY,
                f64::NEG_INFINITY,
                two_127,
                below_min,
                1e40,
                -1e40,
            ] {
                assert_eq!(try_f64_to_hugeint(refused), None, "{refused}");
            }
            // -2^127 is `i128::MIN`, answered here too: DuckDB before 2.0.1
            // returned 0 for it.
            assert_eq!(try_f64_to_hugeint(-two_127), Some(i128::MIN));
        }
    }

    #[test]
    fn try_f64_to_uhugeint_refuses_without_calling_duckdb() {
        // Exact literals, not `2f64.powi(128)`: Miri perturbs `powi`'s result.
        let two_128 = 340_282_366_920_938_463_463_374_607_431_768_211_456.0_f64;
        // SAFETY: every input is refused before the `DuckDB` call.
        unsafe {
            for refused in [
                f64::NAN,
                f64::INFINITY,
                f64::NEG_INFINITY,
                -1.0,
                -f64::MIN_POSITIVE,
                two_128,
            ] {
                assert_eq!(try_f64_to_uhugeint(refused), None, "{refused}");
            }
        }
    }

    #[test]
    fn try_f64_to_decimal_refuses_an_invalid_width_or_scale_without_calling_duckdb() {
        // SAFETY: every input is refused before the `DuckDB` call.
        unsafe {
            for (width, scale) in [(0, 0), (39, 0), (4, 5), (38, 39)] {
                assert_eq!(
                    try_f64_to_decimal(1.0, width, scale),
                    None,
                    "{width} {scale}"
                );
            }
        }
    }
}
