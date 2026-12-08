// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

use quack_rs::error::ExtensionError;

use super::model::DescriptionYml;
use super::parser::parse_description_yml;

/// Validates a `description.yml` string and returns `Ok(())` if it passes all checks.
///
/// This is a convenience wrapper around [`parse_description_yml`] for callers that
/// only need a pass/fail result.
///
/// # Errors
///
/// Returns [`ExtensionError`] on the first validation failure.
///
/// # Example
///
/// ```rust
/// use quack_rs_tools::validate::description_yml::validate_description_yml_str;
///
/// let valid_yml = "extension:
///   name: my_ext
///   description: My extension.
///   version: 0.1.0
///   language: Rust
///   build: cargo
///   license: MIT
///   requires_toolchains: rust;python3
///   maintainers:
///     - Jane Doe
///
/// repo:
///   github: janedoe/duckdb-my-ext
///   ref: main
/// ";
///
/// assert!(validate_description_yml_str(valid_yml).is_ok());
///
/// // Missing required field
/// assert!(validate_description_yml_str("extension:\n  name: bad!Name\n").is_err());
/// ```
pub fn validate_description_yml_str(content: &str) -> Result<(), ExtensionError> {
    parse_description_yml(content)?;
    Ok(())
}

/// Validates that a Rust extension's `description.yml` follows pure-Rust best practices.
///
/// This function checks:
/// - `language` is `"Rust"`
/// - `build` is `"cargo"`
/// - `requires_toolchains` includes `"rust"`
///
/// These are the required values for a pure-Rust extension built with `quack-rs`.
///
/// # Errors
///
/// Returns [`ExtensionError`] if any Rust-specific field is missing or wrong.
///
/// # Example
///
/// ```rust
/// use quack_rs_tools::validate::description_yml::{parse_description_yml, validate_rust_extension};
///
/// let yml = "extension:
///   name: my_ext
///   description: My extension.
///   version: 0.1.0
///   language: Rust
///   build: cargo
///   license: MIT
///   requires_toolchains: rust;python3
///   maintainers:
///     - Jane Doe
///
/// repo:
///   github: janedoe/duckdb-my-ext
///   ref: main
/// ";
///
/// let desc = parse_description_yml(yml).unwrap();
/// assert!(validate_rust_extension(&desc).is_ok());
/// ```
pub fn validate_rust_extension(desc: &DescriptionYml) -> Result<(), ExtensionError> {
    if desc.language != "Rust" {
        return Err(ExtensionError::new(format!(
            "description.yml: extension.language must be 'Rust' for a Rust extension, got '{}'",
            desc.language
        )));
    }

    if desc.build != "cargo" {
        return Err(ExtensionError::new(format!(
            "description.yml: extension.build must be 'cargo' for a Rust extension, got '{}'",
            desc.build
        )));
    }

    // extension-ci-tools tests `contains(format(';{0};', extra_toolchains),
    // ';rust;')` (`_extension_distribution.yml`), an exact token match: in
    // "python3; rust" the token is " rust", and no Rust toolchain is installed.
    let toolchains: Vec<&str> = desc.requires_toolchains.split(';').collect();
    if !toolchains.contains(&"rust") {
        let padded = toolchains.iter().any(|t| t.trim() == "rust");
        return Err(ExtensionError::new(if padded {
            format!(
                "description.yml: extension.requires_toolchains is '{}': the community build \
                 matches ';'-separated tokens exactly, so a space next to 'rust' means no Rust \
                 toolchain is installed — write the list without spaces, e.g. 'rust;python3'",
                desc.requires_toolchains
            )
        } else {
            format!(
                "description.yml: extension.requires_toolchains must include 'rust' for a Rust \
                 extension, got '{}'",
                desc.requires_toolchains
            )
        }));
    }

    Ok(())
}
