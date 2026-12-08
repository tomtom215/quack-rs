// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Semantic versioning validation for `DuckDB` community extensions.
//!
//! [`validate_semver`] checks strict semantic versioning,
//! [`validate_extension_version`] checks the (much looser) `extension.version`
//! field of a community-extension `description.yml`, and
//! [`classify_extension_version`] maps a version onto `DuckDB`'s stability tiers.
//!
//! # `DuckDB` Extension Versioning Scheme
//!
//! `DuckDB` core extensions use a three-tier versioning scheme:
//!
//! | Level | Format | Example | Meaning |
//! |-------|--------|---------|---------|
//! | **Unstable** | Short git hash | `690bfc5` | No stability guarantees |
//! | **Pre-release** | `v0.y.z` | `v0.1.0` | Working toward stability, semver applies |
//! | **Stable** | `vx.y.z` (x>0) | `v1.0.0` | Full semver, backwards-compatible API |
//!
//! `DuckDB`'s page writes the semver tiers with a leading `v`, and the version
//! extension-ci-tools stamps into a binary is the git tag at `HEAD`
//! (conventionally `vX.Y.Z`) or else the short hash, so
//! [`classify_extension_version`] accepts the `v` as optional.
//!
//! Use [`classify_extension_version`] to determine which tier a version falls into,
//! or [`validate_extension_version`] to accept both semver and git-hash formats.
//!
//! # Reference
//!
//! - <https://semver.org/>
//! - <https://duckdb.org/docs/extensions/versioning>

use quack_rs::error::ExtensionError;

/// Validates that a version string is valid semantic versioning.
///
/// Accepts versions in the form `MAJOR.MINOR.PATCH` with optional
/// pre-release (`-alpha.1`) and build metadata (`+build.123`) suffixes.
///
/// # Rules
///
/// - Must have exactly three numeric components separated by dots
/// - Components must not have leading zeros (except `0` itself)
/// - Pre-release identifiers are alphanumeric with dots/hyphens
/// - Build metadata follows a `+` and is alphanumeric with dots/hyphens
///
/// # Errors
///
/// Returns `ExtensionError` if the version is not valid semver.
///
/// # Example
///
/// ```rust
/// use quack_rs_tools::validate::validate_semver;
///
/// assert!(validate_semver("1.0.0").is_ok());
/// assert!(validate_semver("0.1.0").is_ok());
/// assert!(validate_semver("1.2.3-alpha.1").is_ok());
/// assert!(validate_semver("1.2.3+build.456").is_ok());
/// assert!(validate_semver("1.2.3-rc.1+build.456").is_ok());
/// assert!(validate_semver("1.2").is_err());
/// assert!(validate_semver("v1.0.0").is_err());
/// assert!(validate_semver("01.0.0").is_err());
/// ```
pub fn validate_semver(version: &str) -> Result<(), ExtensionError> {
    if version.is_empty() {
        return Err(ExtensionError::new("version must not be empty"));
    }

    // Split off build metadata first (after +)
    let (version_pre, _build) = match version.split_once('+') {
        Some((v, b)) => {
            validate_identifiers(b, "build metadata")?;
            (v, Some(b))
        }
        None => (version, None),
    };

    // Split off pre-release (after -)
    let (core, _pre) = match version_pre.split_once('-') {
        Some((c, p)) => {
            validate_identifiers(p, "pre-release")?;
            (c, Some(p))
        }
        None => (version_pre, None),
    };

    // Parse core version: MAJOR.MINOR.PATCH
    let parts: Vec<&str> = core.split('.').collect();
    if parts.len() != 3 {
        return Err(ExtensionError::new(format!(
            "version '{version}' must have exactly three components (MAJOR.MINOR.PATCH), got {}",
            parts.len()
        )));
    }

    for (i, &part) in parts.iter().enumerate() {
        let label = ["major", "minor", "patch"][i];
        validate_numeric_component(part, label, version)?;
    }

    Ok(())
}

/// The stability level of a `DuckDB` extension version.
///
/// `DuckDB` core extensions use three tiers of stability, each with different
/// expectations for API stability, release cadence, and semver semantics.
///
/// # Reference
///
/// See the [`DuckDB` extension versioning docs](https://duckdb.org/docs/extensions/versioning)
/// for the full specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExtensionStability {
    /// Version is a short git hash (e.g., `690bfc5`).
    ///
    /// No stability guarantees. Functionality may change or be removed
    /// completely with every release. No structured release cycle.
    Unstable,
    /// Version is semver `0.y.z` (e.g., `0.1.0`).
    ///
    /// Working toward stability. Semver semantics apply, but the API is
    /// not yet considered stable. Breaking changes may occur in minor versions.
    PreRelease,
    /// Version is semver `x.y.z` where `x > 0` (e.g., `1.0.0`).
    ///
    /// Full semver semantics apply. The API is stable and will only change
    /// in backwards-incompatible ways when the major version is bumped.
    Stable,
}

impl std::fmt::Display for ExtensionStability {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unstable => f.write_str("unstable"),
            Self::PreRelease => f.write_str("pre-release"),
            Self::Stable => f.write_str("stable"),
        }
    }
}

/// Classifies an extension version into its stability level.
///
/// This follows the `DuckDB` core extension versioning scheme:
/// - **Unstable**: a short git hash (7+ lowercase hex characters)
/// - **Pre-release**: semver `0.y.z`
/// - **Stable**: semver `x.y.z` where `x > 0`
///
/// The semver forms may carry one leading `v` (`v0.1.0`, `v1.0.0`): `DuckDB`'s
/// [versioning page](https://duckdb.org/docs/current/extensions/versioning_of_extensions.html)
/// writes the tiers that way, and extension-ci-tools
/// (`scripts/configure_helper.py`) stamps the git tag at `HEAD` — usually
/// `vX.Y.Z` — as the extension version. `DuckDB` itself treats the version as
/// an opaque string (`extension_load.cpp` only stores and compares it). The
/// returned `&str` is the input, unchanged.
///
/// # Errors
///
/// Returns `ExtensionError` if the version string is empty or does not match
/// any recognized format.
///
/// # Example
///
/// ```rust
/// use quack_rs_tools::validate::semver::{classify_extension_version, ExtensionStability};
///
/// let (stability, _) = classify_extension_version("1.0.0").unwrap();
/// assert_eq!(stability, ExtensionStability::Stable);
///
/// let (stability, _) = classify_extension_version("0.1.0").unwrap();
/// assert_eq!(stability, ExtensionStability::PreRelease);
///
/// let (stability, _) = classify_extension_version("v1.2.0").unwrap();
/// assert_eq!(stability, ExtensionStability::Stable);
///
/// let (stability, _) = classify_extension_version("690bfc5").unwrap();
/// assert_eq!(stability, ExtensionStability::Unstable);
/// ```
pub fn classify_extension_version(
    version: &str,
) -> Result<(ExtensionStability, &str), ExtensionError> {
    if version.is_empty() {
        return Err(ExtensionError::new("extension version must not be empty"));
    }

    // Try semver first, with at most one leading `v`. A git hash is lowercase
    // hex, so it can never start with `v` and the two forms cannot collide.
    if version.contains('.') {
        let semver = version.strip_prefix('v').unwrap_or(version);
        validate_semver(semver)?;
        let major = semver.split('.').next().unwrap_or("0");
        let stability = if major == "0" {
            ExtensionStability::PreRelease
        } else {
            ExtensionStability::Stable
        };
        return Ok((stability, version));
    }

    // Try git hash: 7+ lowercase hex characters
    if version.len() >= 7
        && version.len() <= 40
        && version
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Ok((ExtensionStability::Unstable, version));
    }

    Err(ExtensionError::new(format!(
        "extension version '{version}' is not a valid semver version or git hash; \
         expected MAJOR.MINOR.PATCH or a 7-40 character lowercase hex hash"
    )))
}

/// Maximum length of an extension version string.
///
/// Not a `DuckDB` rule — a sanity bound, comfortably above the 40-character git
/// hash that is the longest form anyone actually uses.
const MAX_VERSION_LEN: usize = 64;

/// Validates an extension version string for a community-extension
/// `description.yml`.
///
/// **This is deliberately permissive.** `DuckDB`'s community-extension
/// documentation specifies no version format — it says only that the descriptor
/// carries "the version of the extension" and points at existing extensions as
/// examples. In the `duckdb/community-extensions` repository at commit
/// `5ae7df8`, 334 of the 346 `description.yml` files declare a version,
/// and 42 of those are a date-based build id — 41 `YYYYMMDDNN` like
/// `2025120401`, one `YYYYMMDD` — which is neither semver nor a git hash (one
/// more is the four-part `0.1.5.5`). Rejecting those would tell one published
/// extension in eight that its descriptor is invalid.
///
/// So this checks only what would actually break: an empty version, one longer
/// than 64 characters, or one containing anything outside
/// `[A-Za-z0-9._+-]` — whitespace, path separators and control characters, all
/// of which would corrupt the metadata the version ends up in.
///
/// Use [`classify_extension_version`] when you want `DuckDB`'s three-tier
/// stability scheme, which *is* documented and *is* strict.
///
/// # Errors
///
/// Returns `ExtensionError` if the version is empty, too long, or contains a
/// character outside the allowed set.
///
/// # Example
///
/// ```rust
/// use quack_rs_tools::validate::validate_extension_version;
///
/// assert!(validate_extension_version("1.0.0").is_ok());
/// assert!(validate_extension_version("0.1.0").is_ok());
/// assert!(validate_extension_version("690bfc5").is_ok());
/// // A date-based build id, as 42 published community extensions use.
/// assert!(validate_extension_version("2025120401").is_ok());
///
/// assert!(validate_extension_version("").is_err());
/// assert!(validate_extension_version("1.0.0 beta").is_err()); // whitespace
/// assert!(validate_extension_version("../etc/passwd").is_err()); // path separator
/// ```
pub fn validate_extension_version(version: &str) -> Result<(), ExtensionError> {
    if version.is_empty() {
        return Err(ExtensionError::new("extension version must not be empty"));
    }
    if version.len() > MAX_VERSION_LEN {
        return Err(ExtensionError::new(format!(
            "extension version is {} characters; the maximum is {MAX_VERSION_LEN}",
            version.len()
        )));
    }
    if let Some(bad) = version
        .chars()
        .find(|c| !(c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-')))
    {
        return Err(ExtensionError::new(format!(
            "extension version '{version}' contains {bad:?}; only ASCII letters, \
             digits, '.', '_', '+' and '-' are allowed"
        )));
    }
    Ok(())
}

/// Validates a single numeric version component (no leading zeros).
fn validate_numeric_component(
    s: &str,
    label: &str,
    full_version: &str,
) -> Result<(), ExtensionError> {
    if s.is_empty() {
        return Err(ExtensionError::new(format!(
            "version '{full_version}': {label} component is empty"
        )));
    }

    if !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ExtensionError::new(format!(
            "version '{full_version}': {label} component '{s}' is not a valid number"
        )));
    }

    // No leading zeros (except "0" itself)
    if s.len() > 1 && s.starts_with('0') {
        return Err(ExtensionError::new(format!(
            "version '{full_version}': {label} component '{s}' has a leading zero"
        )));
    }

    Ok(())
}

/// Validates dot-separated identifiers (pre-release or build metadata).
fn validate_identifiers(s: &str, label: &str) -> Result<(), ExtensionError> {
    if s.is_empty() {
        return Err(ExtensionError::new(format!(
            "{label} identifier must not be empty"
        )));
    }

    for ident in s.split('.') {
        if ident.is_empty() {
            return Err(ExtensionError::new(format!(
                "{label} contains an empty identifier"
            )));
        }
        if !ident
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(ExtensionError::new(format!(
                "{label} identifier '{ident}' contains invalid characters"
            )));
        }
        // SemVer 2.0.0 §9: "Numeric identifiers MUST NOT include leading
        // zeroes." §10 sets no such rule for build metadata.
        if label == "pre-release"
            && ident.len() > 1
            && ident.starts_with('0')
            && ident.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(ExtensionError::new(format!(
                "pre-release identifier '{ident}' is numeric with a leading zero, which SemVer \
                 forbids"
            )));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_simple() {
        assert!(validate_semver("1.0.0").is_ok());
        assert!(validate_semver("0.1.0").is_ok());
        assert!(validate_semver("0.0.1").is_ok());
        assert!(validate_semver("123.456.789").is_ok());
    }

    /// §9 forbids leading zeros in numeric pre-release identifiers, and the
    /// `semver` crate refuses these three, which this validator accepted.
    /// Against that crate over 232,615 unique random strings (seed 20260924)
    /// it now differs only on a component above `u64::MAX`, which `SemVer`
    /// allows. Alphanumeric identifiers, a lone `0`, and build metadata may
    /// still start with 0.
    #[test]
    fn numeric_prerelease_identifiers_with_leading_zeros_are_rejected() {
        for bad in ["1.0.0-01", "1.0.0-a.01", "8.9.209-0003"] {
            assert!(validate_semver(bad).is_err(), "{bad}");
        }
        for good in [
            "1.0.0-0",
            "1.0.0-0a",
            "1.0.0-a.0",
            "1.0.0+001",
            "1.0.0-0.3.7",
        ] {
            assert!(validate_semver(good).is_ok(), "{good}");
        }
    }

    #[test]
    fn valid_prerelease() {
        assert!(validate_semver("1.0.0-alpha").is_ok());
        assert!(validate_semver("1.0.0-alpha.1").is_ok());
        assert!(validate_semver("1.0.0-0.3.7").is_ok());
        assert!(validate_semver("1.0.0-x.7.z.92").is_ok());
        assert!(validate_semver("1.0.0-rc-1").is_ok());
    }

    #[test]
    fn valid_build_metadata() {
        assert!(validate_semver("1.0.0+build").is_ok());
        assert!(validate_semver("1.0.0+build.456").is_ok());
        assert!(validate_semver("1.0.0+20130313144700").is_ok());
    }

    #[test]
    fn valid_prerelease_and_build() {
        assert!(validate_semver("1.0.0-alpha+001").is_ok());
        assert!(validate_semver("1.0.0-rc.1+build.456").is_ok());
    }

    #[test]
    fn empty_rejected() {
        assert!(validate_semver("").is_err());
    }

    #[test]
    fn two_components_rejected() {
        let err = validate_semver("1.2").unwrap_err();
        assert!(err.as_str().contains("three components"));
    }

    #[test]
    fn four_components_rejected() {
        let err = validate_semver("1.2.3.4").unwrap_err();
        assert!(err.as_str().contains("three components"));
    }

    #[test]
    fn leading_v_rejected() {
        let err = validate_semver("v1.0.0").unwrap_err();
        assert!(err.as_str().contains("not a valid number"));
    }

    #[test]
    fn leading_zero_rejected() {
        assert!(validate_semver("01.0.0").is_err());
        assert!(validate_semver("1.01.0").is_err());
        assert!(validate_semver("1.0.01").is_err());
    }

    /// semver.org items 9 and 10: pre-release and build identifiers are
    /// non-empty runs of `[0-9A-Za-z-]` separated by dots.
    #[test]
    fn malformed_prerelease_or_build_identifiers_rejected() {
        for (version, message) in [
            ("1.0.0-", "pre-release identifier must not be empty"),
            ("1.0.0+", "build metadata identifier must not be empty"),
            ("1.0.0-alpha..1", "pre-release contains an empty identifier"),
            ("1.0.0-alpha.", "pre-release contains an empty identifier"),
            (
                "1.0.0+build..1",
                "build metadata contains an empty identifier",
            ),
            (
                "1.0.0-al_pha",
                "pre-release identifier 'al_pha' contains invalid",
            ),
            (
                "1.0.0+b!d",
                "build metadata identifier 'b!d' contains invalid",
            ),
            (
                "1.0.0-rc.1+sha.5114f85+x",
                "build metadata identifier '5114f85+x'",
            ),
        ] {
            let err = validate_semver(version).expect_err(version);
            assert!(err.as_str().contains(message), "{version}: {err}");
        }
    }

    #[test]
    fn leading_zero_on_zero_itself_accepted() {
        assert!(validate_semver("0.0.0").is_ok());
    }

    #[test]
    fn non_numeric_rejected() {
        assert!(validate_semver("a.b.c").is_err());
        assert!(validate_semver("1.0.x").is_err());
    }

    #[test]
    fn empty_component_rejected() {
        assert!(validate_semver("1..0").is_err());
        assert!(validate_semver(".1.0").is_err());
    }

    #[test]
    fn single_number_rejected() {
        assert!(validate_semver("1").is_err());
    }

    // --- Extension version classification tests ---

    #[test]
    fn classify_stable() {
        let (stability, _) = classify_extension_version("1.0.0").unwrap();
        assert_eq!(stability, ExtensionStability::Stable);
    }

    #[test]
    fn classify_stable_high_major() {
        let (stability, _) = classify_extension_version("13.11.0").unwrap();
        assert_eq!(stability, ExtensionStability::Stable);
    }

    #[test]
    fn classify_pre_release() {
        let (stability, _) = classify_extension_version("0.1.0").unwrap();
        assert_eq!(stability, ExtensionStability::PreRelease);
    }

    #[test]
    fn classify_pre_release_with_suffix() {
        let (stability, _) = classify_extension_version("0.1.0-alpha.1").unwrap();
        assert_eq!(stability, ExtensionStability::PreRelease);
    }

    #[test]
    fn classify_unstable_git_hash() {
        let (stability, _) = classify_extension_version("690bfc5").unwrap();
        assert_eq!(stability, ExtensionStability::Unstable);
    }

    #[test]
    fn classify_unstable_long_hash() {
        let (stability, _) =
            classify_extension_version("d9e5cc104c61e4a2b3f8a9c7d1e5f0a2b4c6d8e0").unwrap();
        assert_eq!(stability, ExtensionStability::Unstable);
    }

    /// `DuckDB`'s versioning page writes the tiers as `v0.y.z` / `vx.y.z` and
    /// its examples as `v0.1.0` / `v1.0.0`; extension-ci-tools and the
    /// community build stamp the git tag, which is conventionally `vX.Y.Z`.
    #[test]
    fn classify_accepts_a_leading_v() {
        for (version, expected) in [
            ("v0.1.0", ExtensionStability::PreRelease),
            ("v1.0.0", ExtensionStability::Stable),
            ("v13.11.0-rc.1", ExtensionStability::Stable),
        ] {
            let (stability, returned) = classify_extension_version(version).unwrap();
            assert_eq!(stability, expected, "{version}");
            assert_eq!(returned, version, "the input is returned unchanged");
        }
        for version in [
            "v", "v1", "v1.0", "vv1.0.0", "V1.0.0", "v01.0.0", "v690bfc5",
        ] {
            assert!(classify_extension_version(version).is_err(), "{version}");
        }
    }

    #[test]
    fn classify_empty_rejected() {
        assert!(classify_extension_version("").is_err());
    }

    #[test]
    fn classify_uppercase_hash_rejected() {
        assert!(classify_extension_version("690BFC5").is_err());
    }

    #[test]
    fn classify_too_short_hash_rejected() {
        assert!(classify_extension_version("abc12").is_err());
    }

    #[test]
    fn classify_not_hex_rejected() {
        assert!(classify_extension_version("not-valid").is_err());
    }

    #[test]
    fn validate_extension_version_semver() {
        assert!(validate_extension_version("1.0.0").is_ok());
        assert!(validate_extension_version("0.1.0").is_ok());
    }

    #[test]
    fn validate_extension_version_hash() {
        assert!(validate_extension_version("690bfc5").is_ok());
    }

    #[test]
    fn validate_extension_version_invalid() {
        assert!(validate_extension_version("").is_err());
        assert!(
            validate_extension_version("1.0.0 beta").is_err(),
            "whitespace"
        );
        assert!(
            validate_extension_version("../etc/passwd").is_err(),
            "path separator"
        );
        assert!(
            validate_extension_version("v1.0.0\n").is_err(),
            "control character"
        );
        assert!(
            validate_extension_version(&"a".repeat(65)).is_err(),
            "too long"
        );
    }

    #[test]
    fn validate_extension_version_accepts_what_duckdb_accepts() {
        // DuckDB's community-extension docs specify no version format. These
        // are all in use by published extensions, and rejecting them would make
        // the validator wrong about most of the ecosystem.
        for version in [
            "1.0.0",
            "0.1.0",
            "690bfc5",
            "2025120401", // date-based: 42 of 334 versioned corpus descriptors
            "20260707",   // the one YYYYMMDD form in the corpus
            "0.1.5.5",    // four-part, also published
            "0.1.0-alpha+build.1",
            "v2.6.1",
            &"a".repeat(64),
        ] {
            assert!(
                validate_extension_version(version).is_ok(),
                "{version} should be accepted"
            );
        }
    }

    #[test]
    fn stability_display() {
        assert_eq!(ExtensionStability::Unstable.to_string(), "unstable");
        assert_eq!(ExtensionStability::PreRelease.to_string(), "pre-release");
        assert_eq!(ExtensionStability::Stable.to_string(), "stable");
    }
}
