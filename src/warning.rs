// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Structured security warning API for extensions.
//!
//! Extensions that access external resources (network, files, credentials) should
//! emit structured warnings when potentially unsafe operations occur. This module
//! provides [`ExtensionWarning`], [`WarningSeverity`], and a thread-safe
//! [`WarningCollector`] that extensions can use to accumulate warnings during
//! execution and surface them through a consistent interface (e.g., a `DuckDB`
//! table function like `__extension_warnings()`).
//!
//! # Example
//!
//! ```rust
//! use quack_rs::warning::{ExtensionWarning, WarningSeverity, WarningCollector};
//!
//! let collector = WarningCollector::new();
//!
//! collector.emit(ExtensionWarning {
//!     code: "TLS_NO_VERIFY",
//!     severity: WarningSeverity::High,
//!     message: "TLS certificate verification is disabled".into(),
//!     cwe: Some(295),
//! });
//!
//! let warnings = collector.drain();
//! assert_eq!(warnings.len(), 1);
//! assert_eq!(warnings[0].code, "TLS_NO_VERIFY");
//! ```

use std::collections::VecDeque;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// Severity level for extension warnings.
///
/// Mirrors common security advisory severity levels, and orders by them:
/// `Info < Low < Medium < High < Critical`, so `severity >= High` selects the
/// warnings that need attention.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum WarningSeverity {
    /// Informational — no security impact, but worth noting.
    Info,
    /// Low severity — minimal security impact.
    Low,
    /// Medium severity — potential security concern.
    Medium,
    /// High severity — significant security risk.
    High,
    /// Critical severity — immediate action recommended.
    Critical,
}

impl fmt::Display for WarningSeverity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Info => f.write_str("INFO"),
            Self::Low => f.write_str("LOW"),
            Self::Medium => f.write_str("MEDIUM"),
            Self::High => f.write_str("HIGH"),
            Self::Critical => f.write_str("CRITICAL"),
        }
    }
}

/// A structured warning emitted by an extension.
///
/// Warnings carry a machine-readable `code`, a human-readable `message`, a
/// [`WarningSeverity`] level, and an optional [CWE](https://cwe.mitre.org/)
/// identifier for security-related warnings.
#[derive(Debug, Clone)]
pub struct ExtensionWarning {
    /// Machine-readable warning code (e.g., `"TLS_NO_VERIFY"`, `"PLAINTEXT_SECRET"`).
    pub code: &'static str,

    /// Severity level of this warning.
    pub severity: WarningSeverity,

    /// Human-readable description of the warning.
    pub message: String,

    /// Optional [CWE](https://cwe.mitre.org/) identifier (e.g., `295` for
    /// "Improper Certificate Validation").
    pub cwe: Option<u32>,
}

impl fmt::Display for ExtensionWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "[{}] {}: {}", self.severity, self.code, self.message)?;
        if let Some(cwe) = self.cwe {
            write!(f, " (CWE-{cwe})")?;
        }
        Ok(())
    }
}

// Keep FIFO order within each priority. Arrival numbers let the uncommon
// snapshot and drain operations reconstruct global order after evictions.
#[derive(Clone, Debug, Default)]
struct Pending {
    levels: [VecDeque<(u128, ExtensionWarning)>; 5],
    next: u128,
}

impl Pending {
    fn len(&self) -> usize {
        self.levels.iter().map(VecDeque::len).sum()
    }

    fn ordered(self) -> Vec<ExtensionWarning> {
        let mut items: Vec<_> = self.levels.into_iter().flatten().collect();
        items.sort_unstable_by_key(|(arrival, _)| *arrival);
        items.into_iter().map(|(_, warning)| warning).collect()
    }
}

/// A thread-safe collector for [`ExtensionWarning`]s.
///
/// Extensions create a single `WarningCollector` (typically stored in their
/// global or bind-data state) and call [`emit`][Self::emit] whenever a warning
/// condition is detected. Warnings can later be surfaced through a table
/// function (e.g., `SELECT * FROM __extension_warnings()`).
///
/// # Thread safety
///
/// `WarningCollector` uses a [`Mutex`] internally and is safe to share across
/// threads via `Arc<WarningCollector>`. A panic on another thread while it held
/// the lock does not lose warnings: the collector recovers the protected queues.
///
/// # Bounded
///
/// A collector keeps at most a limit of warnings between drains
/// ([`DEFAULT_MAX_WARNINGS`], 10,000, from [`new`][Self::new]; any other with
/// [`with_limit`][Self::with_limit]). At capacity, [`emit`][Self::emit] keeps the
/// highest priorities and counts every discarded warning in [`dropped`][Self::dropped], so a
/// condition reported once per request or row cannot grow the list without
/// bound in a long-lived process (2,000,000 warnings were 381 MB).
///
/// **Behaviour change** in 0.20.0: before it, every warning was stored, and
/// a collector never drained grew for as long as the process lived.
pub struct WarningCollector {
    warnings: Mutex<Pending>,
    /// Maximum number of pending warnings.
    limit: usize,
    /// How many warnings were discarded because the collector was full.
    dropped: AtomicU64,
}

/// How many warnings a [`WarningCollector::new`] collector keeps before it
/// starts counting instead of storing.
///
/// A warning is emitted by the code that notices the condition, and that code
/// runs once per request or per row: an extension that warns about every
/// request made without certificate verification grew the list by about 190
/// bytes each (380 MB for two million), without bound, for as long as nobody
/// drained it.
pub const DEFAULT_MAX_WARNINGS: usize = 10_000;

impl WarningCollector {
    /// Creates a new, empty `WarningCollector` that keeps at most
    /// [`DEFAULT_MAX_WARNINGS`] warnings between drains.
    ///
    /// See [`emit`][Self::emit] for the full-collector policy.
    #[must_use]
    pub const fn new() -> Self {
        Self::with_limit(DEFAULT_MAX_WARNINGS)
    }

    /// Creates a collector that keeps at most `limit` warnings between drains.
    #[must_use]
    pub const fn with_limit(limit: usize) -> Self {
        Self {
            warnings: Mutex::new(Pending {
                levels: [const { VecDeque::new() }; 5],
                next: 0,
            }),
            limit,
            dropped: AtomicU64::new(0),
        }
    }

    /// How many warnings were discarded because the collector already held
    /// its limit. [`drain`][Self::drain] and [`clear`][Self::clear] reset it.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }

    /// Recover the queues even after an unrelated panic while holding the lock.
    fn lock(&self) -> MutexGuard<'_, Pending> {
        self.warnings.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// At capacity, evict the oldest warning at the lowest severity strictly
    /// below the incoming severity. If none qualifies, keep the earlier
    /// warnings. Either case adds one to [`dropped`][Self::dropped]. A zero
    /// limit discards every arrival. Selection visits at most four queues.
    /// Snapshots and drains return survivors in original arrival order.
    pub fn emit(&self, warning: ExtensionWarning) {
        let mut pending = self.lock();
        let level = warning.severity as usize;
        if pending.len() == self.limit {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            let Some(queue) = pending.levels[..level].iter_mut().find(|q| !q.is_empty()) else {
                return;
            };
            queue.pop_front();
        }
        let arrival = pending.next;
        pending.levels[level].push_back((arrival, warning));
        pending.next += 1;
    }

    /// Returns the number of warnings currently collected.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// Returns `true` if no warnings have been collected.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Returns a snapshot of all collected warnings without clearing them.
    #[must_use]
    pub fn snapshot(&self) -> Vec<ExtensionWarning> {
        let snapshot = self.lock().clone();
        snapshot.ordered()
    }

    /// Atomically drains all collected warnings and returns them together with
    /// the number of warnings discarded since the last drain (`ACID-I4`).
    ///
    /// Prefer this over calling [`dropped`][Self::dropped] followed by
    /// [`drain`][Self::drain], which has a TOCTOU race where concurrent
    /// [`emit`][Self::emit] calls between the two reads are silently lost from
    /// the reported drop count.
    #[must_use]
    pub fn drain_with_dropped(&self) -> (Vec<ExtensionWarning>, u64) {
        let mut list = self.lock();
        let dropped = self.dropped.swap(0, Ordering::Relaxed);
        let warnings = std::mem::take(&mut *list);
        drop(list);
        (warnings.ordered(), dropped)
    }

    /// Drains all collected warnings, returning them and leaving the collector empty.
    ///
    /// Resets [`dropped`][Self::dropped]. Prefer
    /// [`drain_with_dropped`][Self::drain_with_dropped] if you need an atomic
    /// count of warnings discarded before the drain.
    pub fn drain(&self) -> Vec<ExtensionWarning> {
        self.drain_with_dropped().0
    }

    /// Clears all collected warnings and resets [`dropped`][Self::dropped].
    pub fn clear(&self) {
        let mut list = self.lock();
        self.dropped.store(0, Ordering::Relaxed);
        *list = Pending::default();
    }
}

impl Default for WarningCollector {
    fn default() -> Self {
        Self::new()
    }
}

// `WarningCollector` is `Send + Sync` automatically: `Mutex<T>` is both when
// `T: Send`, and `ExtensionWarning` holds only `String`, `&'static str` and
// `Copy` fields. No `unsafe impl` is involved; this pins the property.
const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<WarningCollector>();
};

impl core::fmt::Debug for WarningCollector {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // `try_lock`, not `lock`: printing a value must never block, and must
        // not deadlock when the caller is already inside `emit`.
        // A poisoned lock still guards an intact list (see `lock`).
        let guard = match self.warnings.try_lock() {
            Ok(guard) => Ok(guard),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => Ok(poisoned.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => Err(()),
        };
        match guard {
            Ok(warnings) => f
                .debug_struct("WarningCollector")
                .field("warnings", &*warnings)
                .field("limit", &self.limit)
                .field("dropped", &self.dropped())
                .finish(),
            Err(()) => f
                .debug_struct("WarningCollector")
                .field("warnings", &"<locked>")
                .field("limit", &self.limit)
                .field("dropped", &self.dropped())
                .finish(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn warning(code: &'static str, severity: WarningSeverity) -> ExtensionWarning {
        ExtensionWarning {
            code,
            severity,
            message: String::new(),
            cwe: None,
        }
    }

    /// A panic while the lock is held poisons it. The queues are intact, so
    /// the collector must keep working rather than drop warnings.
    #[test]
    fn a_poisoned_lock_does_not_lose_warnings() {
        let c = WarningCollector::new();
        c.emit(warning("BEFORE", WarningSeverity::Low));
        let poisoner = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = c.warnings.lock();
            panic!("poison the collector's lock");
        }));
        assert!(poisoner.is_err());
        assert!(c.warnings.is_poisoned());

        c.emit(warning("AFTER", WarningSeverity::High));
        assert!(format!("{c:?}").contains("AFTER"), "Debug reads through it");
        assert_eq!(c.len(), 2);
        assert!(!c.is_empty());
        let codes: Vec<_> = c.snapshot().iter().map(|w| w.code).collect();
        assert_eq!(codes, ["BEFORE", "AFTER"]);
        assert_eq!(c.drain().len(), 2);
        c.emit(warning("AGAIN", WarningSeverity::Info));
        c.clear();
        assert!(c.is_empty());
    }

    #[test]
    fn severities_order_from_info_to_critical() {
        use WarningSeverity::{Critical, High, Info, Low, Medium};
        assert!(Info < Low && Low < Medium && Medium < High && High < Critical);
        let mut shuffled = [High, Info, Critical, Low, Medium];
        shuffled.sort();
        assert_eq!(shuffled, [Info, Low, Medium, High, Critical]);
        assert_eq!([Low, Critical, Medium].iter().max(), Some(&Critical));
    }

    #[test]
    fn severity_display() {
        assert_eq!(WarningSeverity::Info.to_string(), "INFO");
        assert_eq!(WarningSeverity::Low.to_string(), "LOW");
        assert_eq!(WarningSeverity::Medium.to_string(), "MEDIUM");
        assert_eq!(WarningSeverity::High.to_string(), "HIGH");
        assert_eq!(WarningSeverity::Critical.to_string(), "CRITICAL");
    }

    #[test]
    fn warning_display_without_cwe() {
        let w = ExtensionWarning {
            code: "TEST_WARN",
            severity: WarningSeverity::Medium,
            message: "something happened".into(),
            cwe: None,
        };
        assert_eq!(w.to_string(), "[MEDIUM] TEST_WARN: something happened");
    }

    #[test]
    fn warning_display_with_cwe() {
        let w = ExtensionWarning {
            code: "TLS_NO_VERIFY",
            severity: WarningSeverity::High,
            message: "TLS verification disabled".into(),
            cwe: Some(295),
        };
        assert_eq!(
            w.to_string(),
            "[HIGH] TLS_NO_VERIFY: TLS verification disabled (CWE-295)"
        );
    }

    #[test]
    fn collector_emit_and_drain() {
        let c = WarningCollector::new();
        assert!(c.is_empty());
        assert_eq!(c.len(), 0);

        c.emit(ExtensionWarning {
            code: "A",
            severity: WarningSeverity::Low,
            message: "first".into(),
            cwe: None,
        });
        c.emit(ExtensionWarning {
            code: "B",
            severity: WarningSeverity::High,
            message: "second".into(),
            cwe: Some(200),
        });

        assert_eq!(c.len(), 2);
        assert!(!c.is_empty());

        let warnings = c.drain();
        assert_eq!(warnings.len(), 2);
        assert_eq!(warnings[0].code, "A");
        assert_eq!(warnings[1].code, "B");

        // After drain, collector should be empty.
        assert!(c.is_empty());
    }

    #[test]
    fn collector_snapshot_does_not_clear() {
        let c = WarningCollector::new();
        c.emit(ExtensionWarning {
            code: "X",
            severity: WarningSeverity::Info,
            message: "test".into(),
            cwe: None,
        });

        let snap = c.snapshot();
        assert_eq!(snap.len(), 1);
        // Snapshot should not clear.
        assert_eq!(c.len(), 1);
    }

    #[test]
    fn collector_clear() {
        let c = WarningCollector::new();
        c.emit(ExtensionWarning {
            code: "Y",
            severity: WarningSeverity::Critical,
            message: "urgent".into(),
            cwe: Some(798),
        });
        assert_eq!(c.len(), 1);

        c.clear();
        assert!(c.is_empty());
    }

    #[test]
    fn collector_default() {
        let c = WarningCollector::default();
        assert!(c.is_empty());
    }

    #[test]
    fn collector_is_send_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<WarningCollector>();
    }

    #[test]
    fn severity_clone_eq_hash() {
        use std::collections::HashSet;

        let s1 = WarningSeverity::High;
        let s2 = s1;
        assert_eq!(s1, s2);
        let mut set = HashSet::new();
        set.insert(WarningSeverity::Low);
        set.insert(WarningSeverity::High);
        assert_eq!(set.len(), 2);
    }

    #[test]
    fn collector_drain_returns_in_order() {
        let c = WarningCollector::new();
        for i in 0..10 {
            c.emit(ExtensionWarning {
                code: "SEQ",
                severity: WarningSeverity::Info,
                message: format!("msg-{i}"),
                cwe: None,
            });
        }
        let warnings = c.drain();
        assert_eq!(warnings.len(), 10);
        for (i, w) in warnings.iter().enumerate() {
            assert_eq!(w.message, format!("msg-{i}"));
        }
    }

    #[test]
    fn collector_clear_then_emit() {
        let c = WarningCollector::new();
        c.emit(ExtensionWarning {
            code: "A",
            severity: WarningSeverity::Low,
            message: "first".into(),
            cwe: None,
        });
        c.clear();
        c.emit(ExtensionWarning {
            code: "B",
            severity: WarningSeverity::High,
            message: "second".into(),
            cwe: None,
        });
        let warnings = c.drain();
        assert_eq!(warnings.len(), 1);
        assert_eq!(warnings[0].code, "B");
    }

    #[test]
    fn warning_clone() {
        let w = ExtensionWarning {
            code: "TEST",
            severity: WarningSeverity::Critical,
            message: "important".into(),
            cwe: Some(798),
        };
        let w2 = w.clone();
        assert_eq!(w.code, w2.code);
        assert_eq!(w.severity, w2.severity);
        assert_eq!(w.message, w2.message);
        assert_eq!(w.cwe, w2.cwe);
    }

    #[test]
    fn warning_debug_contains_fields() {
        let w = ExtensionWarning {
            code: "DBG",
            severity: WarningSeverity::Medium,
            message: "test debug".into(),
            cwe: Some(100),
        };
        let debug = format!("{w:?}");
        assert!(debug.contains("DBG"));
        assert!(debug.contains("Medium"));
        assert!(debug.contains("test debug"));
        assert!(debug.contains("100"));
    }

    #[test]
    fn snapshot_after_drain_is_empty() {
        let c = WarningCollector::new();
        c.emit(ExtensionWarning {
            code: "X",
            severity: WarningSeverity::Info,
            message: "test".into(),
            cwe: None,
        });
        let _ = c.drain();
        let snap = c.snapshot();
        assert!(snap.is_empty());
    }

    #[test]
    fn multiple_drains_second_is_empty() {
        let c = WarningCollector::new();
        c.emit(ExtensionWarning {
            code: "X",
            severity: WarningSeverity::Info,
            message: "test".into(),
            cwe: None,
        });
        let first = c.drain();
        assert_eq!(first.len(), 1);
        let second = c.drain();
        assert!(second.is_empty());
    }
    /// A collector nobody drains must not grow without bound: past its limit
    /// a warning is counted, not stored (2,000,000 stored ones were 380 MB).
    #[test]
    fn a_full_collector_counts_instead_of_growing() {
        let c = WarningCollector::with_limit(3);
        for i in 0..10 {
            c.emit(warning(
                if i < 3 { "KEPT" } else { "LOST" },
                WarningSeverity::Low,
            ));
        }
        assert_eq!(c.len(), 3);
        assert_eq!(c.dropped(), 7);
        assert!(c.snapshot().iter().all(|w| w.code == "KEPT"));
        assert!(format!("{c:?}").contains("dropped: 7"));
        assert_eq!(c.drain().len(), 3);
        assert_eq!(c.dropped(), 0, "draining resets the count");
        c.emit(warning("AGAIN", WarningSeverity::Low));
        assert_eq!((c.len(), c.dropped()), (1, 0));
        let full = WarningCollector::with_limit(0);
        full.emit(warning("X", WarningSeverity::Info));
        full.emit(warning("H", WarningSeverity::High));
        assert_eq!((full.len(), full.dropped()), (0, 2));
        full.clear();
        assert_eq!(full.dropped(), 0);
    }

    #[test]
    fn the_default_collector_keeps_the_documented_number() {
        let c = WarningCollector::new();
        for _ in 0..DEFAULT_MAX_WARNINGS + 5 {
            c.emit(warning("W", WarningSeverity::Info));
        }
        assert_eq!(c.len(), DEFAULT_MAX_WARNINGS);
        assert_eq!(c.dropped(), 5);
    }

    #[test]
    fn high_and_critical_warnings_evict_info_and_low_when_full() {
        let c = WarningCollector::with_limit(3);
        c.emit(warning("LOW_1", WarningSeverity::Low));
        c.emit(warning("INFO_1", WarningSeverity::Info));
        c.emit(warning("MED_1", WarningSeverity::Medium));

        // High evicts Info first (lowest severity).
        c.emit(warning("HIGH_1", WarningSeverity::High));
        let codes: Vec<_> = c.snapshot().iter().map(|w| w.code).collect();
        assert_eq!(codes, ["LOW_1", "MED_1", "HIGH_1"]);
        assert_eq!(c.dropped(), 1);

        // Critical evicts Low when no Info remains.
        c.emit(warning("CRIT_1", WarningSeverity::Critical));
        let codes: Vec<_> = c.snapshot().iter().map(|w| w.code).collect();
        assert_eq!(codes, ["MED_1", "HIGH_1", "CRIT_1"]);
        assert_eq!(c.dropped(), 2);

        // Critical also displaces Medium.
        c.emit(warning("CRIT_2", WarningSeverity::Critical));
        let codes: Vec<_> = c.snapshot().iter().map(|w| w.code).collect();
        assert_eq!(codes, ["HIGH_1", "CRIT_1", "CRIT_2"]);
        assert_eq!(c.dropped(), 3);
    }

    #[test]
    fn drain_with_dropped_returns_warnings_and_count_atomically() {
        let c = WarningCollector::with_limit(2);
        c.emit(warning("A", WarningSeverity::Medium));
        c.emit(warning("B", WarningSeverity::Medium));
        c.emit(warning("C", WarningSeverity::Info));
        c.emit(warning("D", WarningSeverity::Low));

        let (warnings, dropped) = c.drain_with_dropped();
        assert_eq!(warnings.len(), 2);
        assert_eq!(dropped, 2);
        assert!(c.is_empty());
        assert_eq!(c.dropped(), 0);
    }

    #[test]
    fn every_priority_pair_preserves_the_oldest_ties() {
        use WarningSeverity::{Critical, High, Info, Low, Medium};
        let levels = [Info, Low, Medium, High, Critical];
        for resident in levels {
            for incoming in levels {
                let c = WarningCollector::with_limit(4);
                for code in ["a", "b", "c", "d"] {
                    c.emit(warning(code, resident));
                }
                c.emit(warning("e", incoming));
                let expected = if incoming > resident {
                    ["b", "c", "d", "e"]
                } else {
                    ["a", "b", "c", "d"]
                };
                let snapshot = c.snapshot();
                assert_eq!(
                    snapshot.iter().map(|w| w.code).collect::<Vec<_>>(),
                    expected
                );
                let (items, count) = c.drain_with_dropped();
                assert_eq!(items.iter().map(|w| w.code).collect::<Vec<_>>(), expected);
                assert_eq!(count, 1);
                assert_eq!(c.dropped(), 0);
                assert!(c.is_empty());
            }
        }
    }

    #[test]
    fn indexed_retention_matches_a_linear_scan_after_every_arrival() {
        use WarningSeverity::{Critical, High, Info, Low, Medium};
        let levels = [Info, Low, Medium, High, Critical];
        for capacity in [0, 1, 4, 17] {
            let collector = WarningCollector::with_limit(capacity);
            let mut model: Vec<(WarningSeverity, String)> = Vec::new();
            for i in 0..256_usize {
                let severity = levels[(i * 37 + i / 7) % levels.len()];
                let mut entry = warning("model", severity);
                entry.message = i.to_string();
                collector.emit(entry);
                if model.len() == capacity {
                    if let Some((victim, _)) = model
                        .iter()
                        .enumerate()
                        .filter(|(_, (level, _))| *level < severity)
                        .min_by_key(|(_, (level, _))| *level)
                    {
                        model.remove(victim);
                    }
                }
                if model.len() < capacity {
                    model.push((severity, i.to_string()));
                }
                let actual: Vec<_> = collector
                    .snapshot()
                    .into_iter()
                    .map(|w| (w.severity, w.message))
                    .collect();
                assert_eq!(actual, model);
                assert_eq!(collector.dropped() + collector.len() as u64, (i + 1) as u64);
            }
        }
    }

    #[test]
    fn mixed_evictions_preserve_global_order_and_accounting() {
        use WarningSeverity::{Critical, High, Info, Low, Medium};
        let c = WarningCollector::with_limit(4);
        for (code, level) in [
            ("a", High),
            ("b", Medium),
            ("c", Low),
            ("d", Medium),
            ("e", Critical),
            ("f", High),
            ("g", Info),
        ] {
            c.emit(warning(code, level));
        }
        let (items, dropped) = c.drain_with_dropped();
        assert_eq!(
            items.iter().map(|w| w.code).collect::<Vec<_>>(),
            ["a", "d", "e", "f"]
        );
        assert_eq!(dropped, 3);
        let disabled = WarningCollector::with_limit(0);
        disabled.emit(warning("x", Critical));
        assert_eq!(disabled.drain_with_dropped().1, 1);
        assert!(disabled.is_empty());
    }
}
