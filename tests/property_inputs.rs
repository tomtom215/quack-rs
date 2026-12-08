// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Property tests for core SDK input parsers (`abi::parse_version`).
//!
//! SPDX, `description.yml`, and scaffold property tests live in
//! `crates/quack-rs-tools/tests/property_inputs.rs`.

use proptest::prelude::*;
use quack_rs::abi::parse_version;

// ─── abi::parse_version ─────────────────────────────────────────────────────

/// What `parse_version` documents: an optional `v`, then three decimal parts.
fn version_model(s: &str) -> Option<(u64, u64, u64)> {
    let body = s.strip_prefix('v').unwrap_or(s);
    let parts: Vec<&str> = body.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let mut nums = [0_u64; 3];
    for (slot, part) in nums.iter_mut().zip(&parts) {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        *slot = part.parse().ok()?;
    }
    Some(nums.into())
}

proptest! {
    #[test]
    fn parse_version_round_trips_every_release_triple(a: u64, b: u64, c: u64, v: bool) {
        let text = format!("{}{a}.{b}.{c}", if v { "v" } else { "" });
        prop_assert_eq!(parse_version(&text), Some((a, b, c)));
    }

    /// Strings over the alphabet a version could plausibly be mangled into.
    #[test]
    fn parse_version_agrees_with_the_documented_grammar(s in "[v0-9.+\\-_ eE]{0,14}") {
        prop_assert_eq!(parse_version(&s), version_model(&s), "{:?}", s);
    }

    /// The same, aimed at the three-part shape so that near-misses are common:
    /// each part may carry a sign or be empty (`u64::from_str` accepts a
    /// leading `+`, which no `DuckDB` version string has).
    #[test]
    fn parse_version_refuses_a_part_that_is_not_plain_decimal(
        v: bool,
        a in "[+\\-]?[0-9]{0,3}",
        b in "[+\\-]?[0-9]{0,3}",
        c in "[+\\-]?[0-9]{0,3}",
    ) {
        let s = format!("{}{a}.{b}.{c}", if v { "v" } else { "" });
        prop_assert_eq!(parse_version(&s), version_model(&s), "{:?}", s);
    }

    #[test]
    fn parse_version_never_panics(s in "\\PC{0,24}") {
        let _ = parse_version(&s);
    }
}
