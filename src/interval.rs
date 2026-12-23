// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! `DuckDB` `INTERVAL` type conversion utilities.
//!
//! A `DuckDB` `INTERVAL` is a 16-byte struct with three fields:
//! ```text
//! { months: i32, days: i32, micros: i64 }
//! ```
//!
//! Converting to a uniform unit (microseconds) requires careful arithmetic to
//! avoid integer overflow. This module provides checked and saturating conversions.
//!
//! # Pitfall P8: Undocumented INTERVAL layout
//!
//! The `duckdb_string_t` and `INTERVAL` struct layouts are not documented in the
//! Rust bindings (`libduckdb-sys`). They must be inferred from `DuckDB`'s C headers.
//! This module encodes that knowledge so extension authors never need to look it up.
//!
//! # Example
//!
//! ```rust
//! use quack_rs::interval::{interval_to_micros, DuckInterval};
//!
//! let iv = DuckInterval { months: 1, days: 0, micros: 0 };
//! // 1 month ≈ 30 days = 2_592_000_000_000 microseconds
//! assert_eq!(interval_to_micros(iv), Some(2_592_000_000_000_i64));
//! ```

/// Microseconds per day, used for interval conversion.
pub const MICROS_PER_DAY: i64 = 86_400 * 1_000_000;

/// Microseconds per month, approximated as 30 days — `DuckDB`'s
/// `Interval::MICROS_PER_MONTH`, used for comparing intervals (see
/// [`interval_to_micros`] for where `DuckDB` does and does not use it).
pub const MICROS_PER_MONTH: i64 = 30 * MICROS_PER_DAY;

/// SQL comparison rules for `DuckDB` intervals. Choose by host version.
/// Cargo features select available API slots and do not select SQL semantics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IntervalComparison {
    /// Truncate carries toward zero, as in `DuckDB` 1.4 and 1.5.
    DuckDb1,
    /// Borrow when necessary to keep both remainders nonnegative, as in `DuckDB` 2.0.
    DuckDb2,
}

/// A `DuckDB` `INTERVAL` value, matching the C struct layout exactly.
///
/// # Memory layout
///
/// ```text
/// offset 0:  months (i32)  — number of calendar months
/// offset 4:  days   (i32)  — number of calendar days
/// offset 8:  micros (i64)  — microseconds component
/// total:     16 bytes
/// ```
///
/// # Equality is field-by-field, not SQL equality
///
/// The derived `PartialEq`, `Eq` and `Hash` compare the three fields, so
/// `{ months: 1, .. }` and `{ days: 30, .. }` are different values here while
/// `DuckDB` says `interval '1 month' = interval '30 days'`. Comparing
/// [`to_micros`][Self::to_micros] matches SQL when the three fields share a
/// sign; see [`interval_to_micros`] for the mixed-sign case where it does not.
///
/// # Safety
///
/// This struct must remain `#[repr(C)]` with the exact field order above,
/// matching `DuckDB`'s `duckdb_interval` C struct.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(C)]
pub struct DuckInterval {
    /// Calendar months component.
    pub months: i32,
    /// Calendar days component.
    pub days: i32,
    /// Microseconds component. `DuckDB` does not fold it into days:
    /// `INTERVAL '48 hours'` has 0 days and 172,800,000,000 microseconds.
    pub micros: i64,
}

impl DuckInterval {
    /// Returns a zero-valued interval (0 months, 0 days, 0 microseconds).
    #[inline]
    #[must_use]
    pub const fn zero() -> Self {
        Self {
            months: 0,
            days: 0,
            micros: 0,
        }
    }

    /// Legacy `DuckDB` 1.x normalization. For 2.0 use [`Self::sql_normalize_with`].
    #[inline]
    #[must_use]
    pub const fn sql_normalize(self) -> (i128, i128, i128) {
        self.sql_normalize_with(IntervalComparison::DuckDb1)
    }

    /// Returns the SQL comparison key (months, days, microseconds).
    /// Carries use 24 hours per day and 30 days per month. The widened key
    /// also covers inputs whose normalized months overflow an `i32`.
    #[must_use]
    pub const fn sql_normalize_with(self, mode: IntervalComparison) -> (i128, i128, i128) {
        const fn split(value: i128, scale: i128, mode: IntervalComparison) -> (i128, i128) {
            match mode {
                IntervalComparison::DuckDb1 => (value / scale, value % scale),
                IntervalComparison::DuckDb2 => (value.div_euclid(scale), value.rem_euclid(scale)),
            }
        }
        let (carry, micros) = split(self.micros as i128, MICROS_PER_DAY as i128, mode);
        let (months, days) = split(self.days as i128 + carry, 30, mode);
        (self.months as i128 + months, days, micros)
    }

    /// Legacy `DuckDB` 1.x equality. For 2.0 use [`Self::sql_eq_with`].
    #[inline]
    #[must_use]
    pub const fn sql_eq(self, other: Self) -> bool {
        self.sql_eq_with(other, IntervalComparison::DuckDb1)
    }

    /// Tests SQL equality with the selected host's normalization rules.
    #[must_use]
    pub const fn sql_eq_with(self, other: Self, mode: IntervalComparison) -> bool {
        self.sql_cmp_with(other, mode).is_eq()
    }

    /// Legacy `DuckDB` 1.x ordering. For 2.0 use [`Self::sql_cmp_with`].
    #[inline]
    #[must_use]
    pub const fn sql_cmp(self, other: Self) -> core::cmp::Ordering {
        self.sql_cmp_with(other, IntervalComparison::DuckDb1)
    }

    /// Compares normalized months, days and microseconds in that order.
    #[must_use]
    pub const fn sql_cmp_with(self, other: Self, mode: IntervalComparison) -> core::cmp::Ordering {
        const fn cmp_i128(a: i128, b: i128) -> core::cmp::Ordering {
            match (a < b, a > b) {
                (true, _) => core::cmp::Ordering::Less,
                (_, true) => core::cmp::Ordering::Greater,
                (false, false) => core::cmp::Ordering::Equal,
            }
        }
        let (lm, ld, lu) = self.sql_normalize_with(mode);
        let (rm, rd, ru) = other.sql_normalize_with(mode);
        match cmp_i128(lm, rm) {
            core::cmp::Ordering::Equal => match cmp_i128(ld, rd) {
                core::cmp::Ordering::Equal => cmp_i128(lu, ru),
                ord => ord,
            },
            ord => ord,
        }
    }

    /// Converts this interval to total microseconds with overflow checking.
    ///
    /// Returns `None` if the result would overflow `i64`.
    ///
    /// Month conversion uses 30 days/month; see [`interval_to_micros`] for
    /// where that matches `DuckDB` and where it does not.
    ///
    /// # Example
    ///
    /// ```rust
    /// use quack_rs::interval::DuckInterval;
    ///
    /// let iv = DuckInterval { months: 0, days: 1, micros: 500_000 };
    /// assert_eq!(iv.to_micros(), Some(86_400_500_000_i64));
    /// ```
    #[inline]
    #[must_use]
    pub fn to_micros(self) -> Option<i64> {
        interval_to_micros(self)
    }

    /// Converts this interval to total microseconds, saturating on overflow.
    ///
    /// # Example
    ///
    /// ```rust
    /// use quack_rs::interval::DuckInterval;
    ///
    /// let iv = DuckInterval { months: i32::MAX, days: i32::MAX, micros: i64::MAX };
    /// assert_eq!(iv.to_micros_saturating(), i64::MAX);
    /// ```
    #[inline]
    #[must_use]
    pub fn to_micros_saturating(self) -> i64 {
        interval_to_micros_saturating(self)
    }
}

impl Default for DuckInterval {
    #[inline]
    fn default() -> Self {
        Self::zero()
    }
}

/// Converts a [`DuckInterval`] to total microseconds with overflow checking.
///
/// Uses the approximation: **1 month = 30 days**. `DuckDB` uses the same
/// approximation in exactly two places (checked on `DuckDB` 1.4.4 and 1.5.5):
///
/// - **Comparing intervals** — `interval '1 month' = interval '30 days'` is
///   `true` (`Interval::DAYS_PER_MONTH = 30` in `interval.hpp`). `DuckDB`
///   normalises the fields (`interval_t::Normalize`: micros carry into days,
///   days into months, with truncating division) and compares them in order, so
///   this agrees with comparing total microseconds only when the fields do
///   not mix signs: `interval '1 month' - interval '1 day'` equals
///   `interval '29 days'` in microseconds but compares **greater** on 1.x.
///   In 2.0 the remainders are nonnegative and these compare equal.
/// - **`epoch_us(interval)`** — returns exactly what this function returns
///   whenever it returns a value; `epoch_us(interval '1 year')` is 360 days.
///   `DuckDB` adds the fields one at a time in `i64` (`Interval::GetMicro`)
///   and fails with "Could not convert Day to Microseconds" when one of them
///   overflows on its own, as `106751992 days -86400000000 microseconds`
///   does; this function computes the exact total and returns it whenever
///   the total fits.
///
/// It is **not** what `DuckDB` does elsewhere: `interval + interval` keeps
/// months, days and micros separate (`1 month 30 days`), adding an interval to
/// a date uses calendar months (`2024-01-31 + 1 month` is `2024-02-29`), and
/// `epoch(interval '1 year')` counts 365.25 days. Use this conversion for
/// ordering or bucketing intervals, not for date arithmetic.
///
/// # Returns
///
/// `None` if the total does not fit in an `i64`. Intermediate results never
/// overflow: the sum is computed exactly, so `{months: 2770036, days:
/// 31299404, micros: -2032753245989188716}`, whose months and days alone
/// exceed `i64::MAX`, converts to `7851448571610811284`.
///
/// # Example
///
/// ```rust
/// use quack_rs::interval::{interval_to_micros, DuckInterval};
///
/// // 2 hours 30 minutes = 9_000_000_000 microseconds
/// let iv = DuckInterval { months: 0, days: 0, micros: 9_000_000_000 };
/// assert_eq!(interval_to_micros(iv), Some(9_000_000_000_i64));
///
/// // 1 day
/// let iv = DuckInterval { months: 0, days: 1, micros: 0 };
/// assert_eq!(interval_to_micros(iv), Some(86_400_000_000_i64));
///
/// // Overflow returns None
/// let iv = DuckInterval { months: i32::MAX, days: i32::MAX, micros: i64::MAX };
/// assert_eq!(interval_to_micros(iv), None);
/// ```
#[inline]
pub fn interval_to_micros(iv: DuckInterval) -> Option<i64> {
    i64::try_from(total_micros_i128(iv)).ok()
}

/// The exact total in microseconds (1 month = 30 days). It cannot overflow
/// `i128`: each product is below 2^32 · 2^42 in magnitude, and the sum of
/// three terms below 2^75 stays far inside 2^127.
fn total_micros_i128(iv: DuckInterval) -> i128 {
    i128::from(iv.months) * i128::from(MICROS_PER_MONTH)
        + i128::from(iv.days) * i128::from(MICROS_PER_DAY)
        + i128::from(iv.micros)
}

/// Converts a [`DuckInterval`] to total microseconds, saturating on overflow.
///
/// Uses the approximation: **1 month = 30 days**.
///
/// # Example
///
/// ```rust
/// use quack_rs::interval::{interval_to_micros_saturating, DuckInterval};
///
/// let iv = DuckInterval { months: 0, days: 0, micros: 1_000_000 };
/// assert_eq!(interval_to_micros_saturating(iv), 1_000_000_i64);
/// ```
#[inline]
pub fn interval_to_micros_saturating(iv: DuckInterval) -> i64 {
    let total = total_micros_i128(iv);
    i64::try_from(total).unwrap_or(if total >= 0 { i64::MAX } else { i64::MIN })
}

/// Reads a [`DuckInterval`] from a raw `DuckDB` vector data pointer at a given row index.
///
/// # Safety
///
/// - `data` must be a valid pointer to a `DuckDB` vector's data buffer containing
///   `INTERVAL` values (16 bytes each).
/// - `idx` must be within bounds of the vector.
///
/// # Pitfall P8
///
/// The `INTERVAL` struct is 16 bytes: `{ months: i32, days: i32, micros: i64 }`.
/// This layout matches `duckdb_interval` in `DuckDB`'s C headers.
///
/// # Example
///
/// ```rust
/// use quack_rs::interval::{read_interval_at, DuckInterval};
///
/// let ivs = [DuckInterval { months: 2, days: 15, micros: 1_000 }];
/// let data = ivs.as_ptr() as *const u8;
/// let read = unsafe { read_interval_at(data, 0) };
/// assert_eq!(read.months, 2);
/// assert_eq!(read.days, 15);
/// assert_eq!(read.micros, 1_000);
/// ```
#[inline]
pub const unsafe fn read_interval_at(data: *const u8, idx: usize) -> DuckInterval {
    // SAFETY: Each INTERVAL is exactly 16 bytes (repr(C) struct with i32, i32, i64).
    // The caller guarantees `data` points to valid INTERVAL data and `idx` is in bounds.
    let ptr = unsafe { data.add(idx * 16) };
    // SAFETY: `ptr` is the start of the 16-byte INTERVAL at row `idx` inside the buffer
    // `data` points to (both `# Safety` clauses), so `ptr + 0` through `+ 4` are
    // initialised bytes of that element (`months: i32`); `read_unaligned` needs no
    // alignment, only readable memory.
    let months = unsafe { core::ptr::read_unaligned(ptr.cast::<i32>()) };
    // SAFETY: `ptr` is the start of the 16-byte INTERVAL at row `idx` inside the buffer
    // `data` points to (both `# Safety` clauses), so `ptr + 4` through `+ 8` are
    // initialised bytes of that element (`days: i32`); `read_unaligned` needs no alignment,
    // only readable memory.
    let days = unsafe { core::ptr::read_unaligned(ptr.add(4).cast::<i32>()) };
    // SAFETY: `ptr` is the start of the 16-byte INTERVAL at row `idx` inside the buffer
    // `data` points to (both `# Safety` clauses), so `ptr + 8` through `+ 16` are
    // initialised bytes of that element (`micros: i64`); `read_unaligned` needs no
    // alignment, only readable memory.
    let micros = unsafe { core::ptr::read_unaligned(ptr.add(8).cast::<i64>()) };
    DuckInterval {
        months,
        days,
        micros,
    }
}

/// Asserts the size and alignment of [`DuckInterval`] match `DuckDB`'s C struct.
const _: () = {
    assert!(
        core::mem::size_of::<DuckInterval>() == 16,
        "DuckInterval must be exactly 16 bytes"
    );
    assert!(
        core::mem::align_of::<DuckInterval>() >= 4,
        "DuckInterval must have at least 4-byte alignment"
    );
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_of_duck_interval() {
        assert_eq!(core::mem::size_of::<DuckInterval>(), 16);
    }

    #[test]
    fn zero_interval() {
        let iv = DuckInterval::zero();
        assert_eq!(interval_to_micros(iv), Some(0));
    }

    #[test]
    fn default_interval() {
        let iv = DuckInterval::default();
        assert_eq!(iv, DuckInterval::zero());
    }

    #[test]
    fn one_day() {
        let iv = DuckInterval {
            months: 0,
            days: 1,
            micros: 0,
        };
        assert_eq!(interval_to_micros(iv), Some(MICROS_PER_DAY));
    }

    #[test]
    fn one_month() {
        let iv = DuckInterval {
            months: 1,
            days: 0,
            micros: 0,
        };
        assert_eq!(interval_to_micros(iv), Some(MICROS_PER_MONTH));
    }

    #[test]
    fn combined_interval() {
        let iv = DuckInterval {
            months: 0,
            days: 1,
            micros: 500_000,
        };
        let expected = MICROS_PER_DAY + 500_000;
        assert_eq!(interval_to_micros(iv), Some(expected));
    }

    #[test]
    fn negative_interval() {
        let iv = DuckInterval {
            months: -1,
            days: 0,
            micros: 0,
        };
        assert_eq!(interval_to_micros(iv), Some(-MICROS_PER_MONTH));
    }

    #[test]
    fn overflow_returns_none() {
        let iv = DuckInterval {
            months: i32::MAX,
            days: i32::MAX,
            micros: i64::MAX,
        };
        assert_eq!(interval_to_micros(iv), None);
    }

    #[test]
    fn versioned_interval_keys_handle_negative_remainders_and_extremes() {
        use super::IntervalComparison::{DuckDb1, DuckDb2};
        const MIXED: DuckInterval = DuckInterval {
            months: 1,
            days: -1,
            micros: 0,
        };
        const DAYS: DuckInterval = DuckInterval {
            months: 0,
            days: 29,
            micros: 0,
        };
        const LEGACY: (bool, core::cmp::Ordering, (i128, i128, i128)) = (
            MIXED.sql_eq(DAYS),
            MIXED.sql_cmp(DAYS),
            MIXED.sql_normalize(),
        );
        assert_eq!(LEGACY, (false, core::cmp::Ordering::Greater, (1, -1, 0)));
        assert!(MIXED.sql_eq_with(DAYS, DuckDb2));
        assert!(!MIXED.sql_eq_with(DAYS, DuckDb1));
        let before = DuckInterval {
            months: 0,
            days: 0,
            micros: -1,
        };
        assert_eq!(before.sql_normalize(), (0, 0, -1));
        assert_eq!(before.sql_normalize_with(DuckDb2), (-1, 29, 86_399_999_999));
        let zero = DuckInterval {
            micros: 0,
            ..before
        };
        for mode in [DuckDb1, DuckDb2] {
            for (a, b) in [(before, zero), (zero, DAYS), (before, DAYS)] {
                assert!(!a.sql_eq_with(b, mode));
                assert!(a.sql_cmp_with(b, mode).is_lt());
                assert!(b.sql_cmp_with(a, mode).is_gt());
            }
        }
        for iv in [
            DuckInterval {
                months: i32::MIN,
                days: i32::MIN,
                micros: i64::MIN,
            },
            DuckInterval {
                months: i32::MAX,
                days: i32::MAX,
                micros: i64::MAX,
            },
            DuckInterval {
                months: 0,
                days: 0,
                micros: -1,
            },
        ] {
            let (m, d, u) = iv.sql_normalize_with(DuckDb2);
            assert!((0..30).contains(&d));
            assert!((0..i128::from(super::MICROS_PER_DAY)).contains(&u));
            assert_eq!(
                (m * 30 + d) * i128::from(super::MICROS_PER_DAY) + u,
                super::total_micros_i128(iv)
            );
            assert_eq!(iv.sql_normalize(), iv.sql_normalize_with(DuckDb1));
        }
    }

    #[test]
    fn sql_eq_and_sql_cmp_match_duckdb_normalization() {
        let one_month = DuckInterval {
            months: 1,
            days: 0,
            micros: 0,
        };
        let thirty_days = DuckInterval {
            months: 0,
            days: 30,
            micros: 0,
        };
        assert_ne!(one_month, thirty_days);
        assert!(one_month.sql_eq(thirty_days));
        assert_eq!(one_month.sql_cmp(thirty_days), core::cmp::Ordering::Equal);

        let one_day = DuckInterval {
            months: 0,
            days: 1,
            micros: 0,
        };
        let twenty_four_hours = DuckInterval {
            months: 0,
            days: 0,
            micros: MICROS_PER_DAY,
        };
        assert!(one_day.sql_eq(twenty_four_hours));

        // Mixed-sign: `1 month - 1 day` normalizes to `(1, -1, 0)` > `(0, 29, 0)`.
        let mixed = DuckInterval {
            months: 1,
            days: -1,
            micros: 0,
        };
        let twenty_nine_days = DuckInterval {
            months: 0,
            days: 29,
            micros: 0,
        };
        assert!(!mixed.sql_eq(twenty_nine_days));
        assert_eq!(
            mixed.sql_cmp(twenty_nine_days),
            core::cmp::Ordering::Greater
        );
    }

    #[test]
    fn saturating_on_overflow() {
        let iv = DuckInterval {
            months: i32::MAX,
            days: i32::MAX,
            micros: i64::MAX,
        };
        assert_eq!(interval_to_micros_saturating(iv), i64::MAX);
    }

    #[test]
    fn saturating_no_overflow() {
        let iv = DuckInterval {
            months: 0,
            days: 0,
            micros: 42,
        };
        assert_eq!(interval_to_micros_saturating(iv), 42);
    }

    /// The total fits even though an intermediate sum or product does not:
    /// adding the fields left to right in `i64` reported overflow (and the
    /// saturating form returned `i64::MAX`) for both. `DuckDB`'s
    /// `epoch_us` returns the first value and errors on the second.
    #[test]
    fn a_total_that_fits_converts_even_when_an_intermediate_does_not() {
        let months_and_days_overflow = DuckInterval {
            months: 2_770_036,
            days: 31_299_404,
            micros: -2_032_753_245_989_188_716,
        };
        assert_eq!(
            interval_to_micros(months_and_days_overflow),
            Some(7_851_448_571_610_811_284)
        );
        assert_eq!(
            interval_to_micros_saturating(months_and_days_overflow),
            7_851_448_571_610_811_284
        );
        let days_alone_overflow = DuckInterval {
            months: 0,
            days: 106_751_992,
            micros: -86_400_000_000,
        };
        assert_eq!(
            days_alone_overflow.to_micros(),
            Some(9_223_372_022_400_000_000)
        );
        assert_eq!(
            days_alone_overflow.to_micros_saturating(),
            9_223_372_022_400_000_000
        );
    }

    #[test]
    fn to_micros_method() {
        let iv = DuckInterval {
            months: 0,
            days: 0,
            micros: 12345,
        };
        assert_eq!(iv.to_micros(), Some(12345));
    }

    #[test]
    fn to_micros_saturating_method() {
        let iv = DuckInterval {
            months: 0,
            days: 0,
            micros: 12345,
        };
        assert_eq!(iv.to_micros_saturating(), 12345);
    }

    #[test]
    fn read_interval_at_basic() {
        let data = [
            DuckInterval {
                months: 2,
                days: 15,
                micros: 999_000,
            },
            DuckInterval {
                months: -1,
                days: 3,
                micros: 0,
            },
        ];
        // SAFETY: data is a valid array of DuckInterval, idx 0 and 1 are in bounds.
        let iv0 = unsafe { read_interval_at(data.as_ptr().cast::<u8>(), 0) };
        assert_eq!(iv0.months, 2);
        assert_eq!(iv0.days, 15);
        assert_eq!(iv0.micros, 999_000);

        let iv1 = unsafe { read_interval_at(data.as_ptr().cast::<u8>(), 1) };
        assert_eq!(iv1.months, -1);
        assert_eq!(iv1.days, 3);
        assert_eq!(iv1.micros, 0);
    }

    #[test]
    fn exactly_max_i64_micros_no_overflow() {
        // If all overflow is in micros only (months=0, days=0), no overflow
        let iv = DuckInterval {
            months: 0,
            days: 0,
            micros: i64::MAX,
        };
        assert_eq!(interval_to_micros(iv), Some(i64::MAX));
    }

    #[test]
    fn months_calculation() {
        // 12 months = 12 * 30 days * 86400 * 1_000_000 us
        let iv = DuckInterval {
            months: 12,
            days: 0,
            micros: 0,
        };
        let expected = 12_i64 * MICROS_PER_MONTH;
        assert_eq!(interval_to_micros(iv), Some(expected));
    }

    /// `DuckDB`'s `Interval::MICROS_PER_MONTH` is 30 days: `epoch_us(interval
    /// '1 month')` is `2_592_000_000_000`. Spelled out as a literal so the
    /// constant is checked, not reused.
    #[test]
    fn one_month_is_thirty_days_of_micros() {
        assert_eq!(MICROS_PER_MONTH, 2_592_000_000_000);
        let iv = DuckInterval {
            months: 1,
            days: 0,
            micros: 0,
        };
        assert_eq!(interval_to_micros(iv), Some(2_592_000_000_000));
        assert_eq!(
            interval_to_micros(iv),
            interval_to_micros(DuckInterval {
                months: 0,
                days: 30,
                micros: 0,
            })
        );
    }

    // Mixed-sign overflow saturation tests (CRIT-5 regression tests)

    /// When only the final micros addition overflows, the true total has the
    /// sign of the micros, even though the days component is far smaller in
    /// magnitude: one day plus `i64::MAX` micros saturates up, minus one day
    /// plus `i64::MIN` micros saturates down.
    #[test]
    fn saturation_direction_follows_micros_when_micros_overflow() {
        let up = DuckInterval {
            months: 0,
            days: 1,
            micros: i64::MAX,
        };
        assert_eq!(interval_to_micros(up), None);
        assert_eq!(interval_to_micros_saturating(up), i64::MAX);

        let down = DuckInterval {
            months: 0,
            days: -1,
            micros: i64::MIN,
        };
        assert_eq!(interval_to_micros(down), None);
        assert_eq!(interval_to_micros_saturating(down), i64::MIN);
    }

    #[test]
    fn saturating_positive_overflow_with_negative_days() {
        // months = i32::MAX overflows to massive positive; days = -1 is tiny negative.
        // True result is still massively positive → should saturate to i64::MAX.
        let iv = DuckInterval {
            months: i32::MAX,
            days: -1,
            micros: 0,
        };
        assert_eq!(interval_to_micros(iv), None); // confirm it overflows
        assert_eq!(interval_to_micros_saturating(iv), i64::MAX);
    }

    #[test]
    fn saturating_negative_overflow_with_positive_days() {
        // months = i32::MIN overflows to massive negative; days = 1 is tiny positive.
        // True result is still massively negative → should saturate to i64::MIN.
        let iv = DuckInterval {
            months: i32::MIN,
            days: 1,
            micros: 0,
        };
        assert_eq!(interval_to_micros(iv), None);
        assert_eq!(interval_to_micros_saturating(iv), i64::MIN);
    }

    #[test]
    fn saturating_positive_overflow_negative_micros() {
        // Months alone overflow positive; negative micros doesn't change sign.
        let iv = DuckInterval {
            months: i32::MAX,
            days: 0,
            micros: -1_000_000,
        };
        assert_eq!(interval_to_micros(iv), None);
        assert_eq!(interval_to_micros_saturating(iv), i64::MAX);
    }

    /// The days term alone decides the direction: it overflows, outweighs
    /// months and micros of the other sign, and is itself far past `i64`.
    /// Only the randomized `saturating_direction_matches_i128` reached this
    /// case before, so CI's mutation job caught `days * MICROS_PER_DAY` ->
    /// `days + MICROS_PER_DAY` on some runs and not others.
    #[test]
    fn saturation_direction_follows_days_when_days_dominate() {
        let down = DuckInterval {
            months: 1_000_000,
            days: i32::MIN,
            micros: i64::MAX,
        };
        assert_eq!(interval_to_micros(down), None);
        assert_eq!(interval_to_micros_saturating(down), i64::MIN);

        let up = DuckInterval {
            months: -1_000_000,
            days: i32::MAX,
            micros: i64::MIN,
        };
        assert_eq!(interval_to_micros(up), None);
        assert_eq!(interval_to_micros_saturating(up), i64::MAX);
    }

    #[test]
    fn saturating_negative_overflow_all_negative() {
        let iv = DuckInterval {
            months: i32::MIN,
            days: i32::MIN,
            micros: i64::MIN,
        };
        assert_eq!(interval_to_micros(iv), None);
        assert_eq!(interval_to_micros_saturating(iv), i64::MIN);
    }

    #[test]
    fn sql_eq_requires_all_three_normalized_components_to_match() {
        let base = DuckInterval {
            months: 1,
            days: 2,
            micros: 3,
        };
        assert!(base.sql_eq(DuckInterval {
            months: 0,
            days: 32,
            micros: 3,
        }));
        assert!(!base.sql_eq(DuckInterval {
            months: 2,
            days: 2,
            micros: 3,
        }));
        assert!(!base.sql_eq(DuckInterval {
            months: 1,
            days: 3,
            micros: 3,
        }));
        assert!(!base.sql_eq(DuckInterval {
            months: 1,
            days: 2,
            micros: 4,
        }));
    }

    mod proptest_interval {
        use super::*;
        use proptest::prelude::*;

        proptest! {
            #[test]
            fn micros_only_never_overflows_within_i64(micros: i64) {
                let iv = DuckInterval { months: 0, days: 0, micros };
                // micros-only interval always succeeds (no multiplication needed)
                assert_eq!(interval_to_micros(iv), Some(micros));
            }

            #[test]
            fn saturating_never_panics(months: i32, days: i32, micros: i64) {
                let iv = DuckInterval { months, days, micros };
                // Must not panic for any input
                let _ = interval_to_micros_saturating(iv);
            }

            #[test]
            fn saturating_direction_matches_i128(months: i32, days: i32, micros: i64) {
                let iv = DuckInterval { months, days, micros };
                let sat = interval_to_micros_saturating(iv);
                if interval_to_micros(iv).is_none() {
                    // Verify saturation direction using i128 ground truth
                    let total = i128::from(months) * i128::from(MICROS_PER_MONTH)
                        + i128::from(days) * i128::from(MICROS_PER_DAY)
                        + i128::from(micros);
                    if total >= 0 {
                        prop_assert_eq!(sat, i64::MAX);
                    } else {
                        prop_assert_eq!(sat, i64::MIN);
                    }
                }
            }

            /// Both conversions against the exact total over the whole input
            /// space: the checked one is `Some` exactly when the total fits,
            /// and the saturating one is the total clamped to `i64`.
            #[test]
            fn both_conversions_match_the_exact_total(months: i32, days: i32, micros: i64) {
                let iv = DuckInterval { months, days, micros };
                let total = i128::from(months) * 2_592_000_000_000
                    + i128::from(days) * 86_400_000_000
                    + i128::from(micros);
                prop_assert_eq!(interval_to_micros(iv), i64::try_from(total).ok());
                let clamped = total.clamp(i128::from(i64::MIN), i128::from(i64::MAX));
                prop_assert_eq!(i128::from(interval_to_micros_saturating(iv)), clamped);
            }

            #[test]
            fn checked_and_saturating_agree_when_no_overflow(months in -100_i32..=100_i32, days in -100_i32..=100_i32, micros in -1_000_000_i64..=1_000_000_i64) {
                let iv = DuckInterval { months, days, micros };
                if let Some(checked) = interval_to_micros(iv) {
                    assert_eq!(interval_to_micros_saturating(iv), checked);
                }
            }
        }
    }
}
