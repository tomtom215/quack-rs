// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>

//! Command-line parsing and validation (std-only, no clap).

use std::ffi::OsStr;
use std::path::PathBuf;

use super::footer::VALID_ABI_TYPES;

#[derive(Debug)]
pub struct Args {
    pub input: PathBuf,
    pub output: PathBuf,
    pub abi_type: String,
    pub extension_version: String,
    pub duckdb_version: String,
    pub platform: String,
    pub dump: bool,
    /// Replace a footer the input already carries instead of refusing.
    pub replace: bool,
    /// Precede the footer with the WebAssembly custom-section header.
    pub wasm: bool,
    /// Non-fatal notes for stderr.
    pub warnings: Vec<String>,
}

#[derive(Debug)]
pub enum Command {
    Help,
    Run(Args),
}

pub fn help(prog: &str) -> String {
    let host = host_platform().unwrap_or("(none: --platform is required on this host)");
    format!(
        "Usage: {prog} <input> <output> [OPTIONS]

Append a DuckDB extension metadata footer to a compiled shared library.
Stamping does not guarantee that DuckDB can LOAD the result. Native C export
checks cover ELF, thin Mach-O and PE. Every footer field holds up to 32 ASCII bytes.

Arguments:
  <input>   Input .so / .dylib / .dll / .wasm file
  <output>  Output .duckdb_extension file

Options (each value can also be given as --option=VALUE):
  --abi-type <TYPE>            C_STRUCT | CPP | C_STRUCT_UNSTABLE  [default: C_STRUCT]
  --extension-version <VER>    Your extension's version (e.g. v0.1.0)  [default: v0.1.0]
  --duckdb-version <VER>       C_STRUCT: the C extension API version (NOT a DuckDB
                               release -- see pitfall P2, {p2}):
                               {api} for the stable API,
                               which every DuckDB since v1.2.0 loads, or {api156} for a
                               build using quack-rs's duckdb-1-5 features, which DuckDB
                               v1.5.6 and v2.0.0 load and older releases refuse.
                               CPP / C_STRUCT_UNSTABLE: the exact DuckDB release the
                               binary is for (e.g. v1.5.5, v2.0.1, or a dev build's
                               lowercase hex commit hash of 7 to 32 characters). On DuckDB 2.x, C_STRUCT_UNSTABLE loads
                               through the C API v2 entry point (<name>_init_c_api_v2,
                               behind quack-rs's `capi-v2-unstable` feature).
                               [default: {api}]
  --platform <PLATFORM>        DuckDB platform the binary was built for, e.g. linux_amd64,
                               linux_arm64, osx_arm64, windows_amd64, wasm_eh. DuckDB
                               refuses a file whose platform differs from its own, so a
                               group name (linux, osx, wasm, windows) is an error.
                               [default: this host, {host}]
  --wasm                       Precede the footer with the 22-byte WebAssembly custom
                               section header extension-ci-tools writes, so a .wasm
                               module stays valid. Required with a wasm_* platform (it
                               is an error without it); a warning with any other.
  --replace                    The input already ends in a footer: replace it instead of
                               refusing (without this, re-stamping is an error, because
                               appending a second footer leaves the first inside the file).
  --dump                       Print metadata fields after writing
  -h, --help                   Print this help message",
        api = quack_rs::DUCKDB_API_VERSION,
        api156 = quack_rs::DUCKDB_API_VERSION_1_5_6,
        p2 = P2_URL,
    )
}

/// The book's pitfall P2: the metadata's version field holds the C API
/// version, not a `DuckDB` release.
pub const P2_URL: &str =
    "https://quack-rs.com/reference/pitfalls.html#p2-metadata-version-is-c-api-version-not-duckdb-version";

/// Parses `raw` (without the program name).
///
/// Arguments are `OsStr`s, not `str`s: a file name on Unix is any bytes but
/// NUL, and `std::env::args()` panics on one that is not UTF-8. A flag's name
/// and value must be UTF-8 (they are compared and stamped as text); the two
/// positional paths may be anything the operating system allows.
///
/// # Errors
///
/// A message for a missing, unknown, repeated or invalid argument.
pub fn parse<S: AsRef<OsStr>>(raw: &[S]) -> Result<Command, String> {
    let mut positional: Vec<&OsStr> = Vec::new();
    let mut abi_type: Option<&str> = None;
    let mut extension_version: Option<&str> = None;
    let mut duckdb_version: Option<&str> = None;
    let mut platform: Option<&str> = None;
    let (mut dump, mut replace, mut wasm) = (false, false, false);

    let mut iter = raw.iter().map(AsRef::as_ref);
    while let Some(raw_os) = iter.next() {
        // Not UTF-8, so not a flag: it can only be a path.
        let Some(raw_arg) = raw_os.to_str() else {
            positional.push(raw_os);
            continue;
        };
        if raw_arg == "--" {
            positional.extend(iter);
            break;
        }
        // `--flag=value` is the same as `--flag value`.
        let (arg, inline) = match raw_arg.split_once('=') {
            Some((flag, value)) if flag.starts_with("--") => (flag, Some(value)),
            _ => (raw_arg, None),
        };
        if inline.is_some() && matches!(arg, "--help" | "--dump" | "--replace" | "--wasm") {
            return Err(format!("{arg} takes no value"));
        }
        let slot =
            match arg {
                "-h" | "--help" => return Ok(Command::Help),
                "--dump" => {
                    dump = true;
                    continue;
                }
                "--replace" => {
                    replace = true;
                    continue;
                }
                "--wasm" => {
                    wasm = true;
                    continue;
                }
                "--version" => return Err(
                    "use --extension-version for the extension or --duckdb-version for the target"
                        .into(),
                ),
                "--abi-type" => &mut abi_type,
                "--extension-version" => &mut extension_version,
                "--duckdb-version" => &mut duckdb_version,
                "--platform" => &mut platform,
                flag if flag.starts_with('-') && flag.len() > 1 => {
                    return Err(format!("unknown flag: {flag}"))
                }
                _ => {
                    positional.push(raw_os);
                    continue;
                }
            };
        // A following flag is not a value: `--platform --dump` used to stamp
        // the platform "--dump". An inline `--flag=value` is taken as given.
        let value = take_flag_value(arg, inline, &mut iter)?;
        if slot.replace(value).is_some() {
            return Err(format!("{arg} given more than once"));
        }
    }

    let (input, output) = match positional.as_slice() {
        [input, output] => (*input, *output),
        [] | [_] => return Err("expected positional arguments: <input> <output>".to_string()),
        [_, _, extra @ ..] => {
            return Err(format!(
            "expected exactly two positional arguments (<input> <output>), got {} more: {extra:?}",
            extra.len()
        ))
        }
    };

    let abi_type = abi_type.unwrap_or("C_STRUCT");
    if !VALID_ABI_TYPES.contains(&abi_type) {
        return Err(format!(
            "--abi-type must be one of {VALID_ABI_TYPES:?}, got {abi_type:?}"
        ));
    }

    let extension_version = extension_version.unwrap_or("v0.1.0");
    check_extension_version(extension_version)?;
    let mut warnings = Vec::new();
    let duckdb_version = resolve_duckdb_version(abi_type, duckdb_version, &mut warnings)?;
    let platform = resolve_platform(platform, &mut warnings)?;
    check_wasm(platform, wasm, &mut warnings)?;

    Ok(Command::Run(Args {
        input: PathBuf::from(input),
        output: PathBuf::from(output),
        abi_type: abi_type.to_string(),
        extension_version: extension_version.to_string(),
        duckdb_version: duckdb_version.to_string(),
        platform: platform.to_string(),
        dump,
        replace,
        wasm,
        warnings,
    }))
}

fn resolve_duckdb_version<'a>(
    abi_type: &str,
    duckdb_version: Option<&'a str>,
    warnings: &mut Vec<String>,
) -> Result<&'a str, String> {
    let duckdb_version = match duckdb_version {
        Some(v) => v,
        None if abi_type == "C_STRUCT" => quack_rs::DUCKDB_API_VERSION,
        None => {
            return Err(format!(
                "--duckdb-version is required for --abi-type {abi_type}: pass the exact DuckDB \
                 release (e.g. v2.0.1) or a 7 to 32 character lowercase hex commit hash"
            ));
        }
    };
    super::footer::make_field(duckdb_version).map_err(|e| format!("--duckdb-version: {e}"))?;
    check_duckdb_version(abi_type, duckdb_version, warnings)?;
    Ok(duckdb_version)
}

fn check_extension_version(extension_version: &str) -> Result<(), String> {
    if extension_version.is_empty() || extension_version.contains(char::is_whitespace) {
        return Err(format!(
            "--extension-version must be non-empty with no whitespace, got {extension_version:?}"
        ));
    }

    super::footer::make_field(extension_version)
        .map(|_| ())
        .map_err(|e| format!("--extension-version: {e}"))
}

fn take_flag_value<'a>(
    arg: &str,
    inline: Option<&'a str>,
    iter: &mut impl Iterator<Item = &'a OsStr>,
) -> Result<&'a str, String> {
    match inline {
        Some("") => Err(format!("{arg} requires a value")),
        Some(v) => Ok(v),
        None => iter.next().map_or_else(
            || Err(format!("{arg} requires a value")),
            |v| match v.to_str() {
                Some(v) if !v.starts_with('-') => Ok(v),
                Some(v) => Err(format!("{arg} requires a value, got the flag {v:?}")),
                None => Err(format!("{arg} requires a UTF-8 value, got {}", v.display())),
            },
        ),
    }
}

/// A WebAssembly module must carry the footer inside a custom section;
/// appended bare, it is not a valid module (`WebAssembly.validate` is false)
/// and DuckDB-Wasm cannot load it. So a `wasm_*` platform needs `--wasm`, and
/// `--wasm` on any other platform is warned about.
fn check_wasm(platform: &str, wasm: bool, warnings: &mut Vec<String>) -> Result<(), String> {
    let wasm_platform = platform.starts_with("wasm");
    if wasm_platform && !wasm {
        return Err(format!(
            "--platform {platform} stamps a WebAssembly module: pass --wasm, or the output is \
             not a valid module"
        ));
    }
    if wasm && !wasm_platform {
        warnings.push(format!(
            "--wasm wraps the footer in a WebAssembly custom section, but --platform \
             {platform} is not a wasm platform"
        ));
    }
    Ok(())
}

/// The `--platform` value, or the host's when it was not given.
fn resolve_platform<'a>(
    platform: Option<&'a str>,
    warnings: &mut Vec<String>,
) -> Result<&'a str, String> {
    let platform = match platform {
        Some(p) => p,
        None => host_platform().ok_or(
            "--platform is required: this host is not a platform DuckDB publishes extensions for",
        )?,
    };
    if platform.is_empty()
        || !platform
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err(format!(
            "--platform must be lowercase letters, digits and '_' (e.g. linux_amd64), got {platform:?}"
        ));
    }
    super::footer::make_field(platform).map_err(|e| format!("--platform: {e}"))?;
    // `linux`, `osx`, `wasm` and `windows` are legal in `excluded_platforms`,
    // where they mean "the whole group", but no DuckDB reports one as its
    // platform, so a file stamped with one never loads.
    if crate::validate::DUCKDB_PLATFORM_GROUPS.contains(&platform) {
        return Err(format!(
            "--platform {platform:?} is a platform group, not a platform: DuckDB refuses a file \
             stamped with it. Name the exact platform, e.g. {platform}_amd64 or wasm_eh"
        ));
    }
    if !crate::validate::DUCKDB_CI_PLATFORMS.contains(&platform)
        && platform != "windows_arm64_mingw"
    {
        warnings.push(format!(
            "platform {platform:?} is not one DuckDB's community CI builds; DuckDB only loads the \
             file if it reports exactly this platform"
        ));
    }
    Ok(platform)
}

/// `vMAJOR.MINOR.PATCH` → its three numbers.
fn parse_release(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.strip_prefix('v')?.split('.');
    let mut next = || -> Option<u64> {
        let part = parts.next()?;
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    };
    let parsed = (next()?, next()?, next()?);
    parts.next().is_none().then_some(parsed)
}

/// Returns `true` when `DuckDB` loads the stamped binary through the C API v2
/// entry point (`<name>_init_c_api_v2`): `C_STRUCT_UNSTABLE` targeting `DuckDB`
/// 2.x or later.
#[must_use]
pub fn uses_v2_entry_point(abi_type: &str, duckdb_version: &str) -> bool {
    abi_type == "C_STRUCT_UNSTABLE" && parse_release(duckdb_version).is_some_and(|v| v.0 >= 2)
}

/// Returns `true` for `C_STRUCT_UNSTABLE` targeting a dev commit hash.
///
/// Unlike a `vMAJOR.MINOR.PATCH` release tag, a commit hash may target either
/// `DuckDB` 1.x (`_init_c_api`) or `DuckDB` 2.x (`_init_c_api_v2`) (`MED-12`).
#[must_use]
pub fn is_commit_hash_unstable(abi_type: &str, duckdb_version: &str) -> bool {
    abi_type == "C_STRUCT_UNSTABLE" && parse_release(duckdb_version).is_none()
}

/// Checks `--duckdb-version` against what `DuckDB`'s loader does with it.
///
/// For `C_STRUCT`, `DuckDB` parses it as a semver C API version and refuses the
/// file unless the major matches and minor/patch are at most its own
/// (`VersioningUtils::IsSupportedCAPIVersion`). The V1 C API versions `DuckDB`
/// has declared are [`quack_rs::DUCKDB_API_VERSION`] (v1.2.0 – v1.5.5) and
/// [`quack_rs::DUCKDB_API_VERSION_1_5_6`] (v1.5.6, v2.0.x), so anything but one
/// of those or an older C API is an error — in practice, a `DuckDB` release
/// number written where the C API version belongs (the book's pitfall P2). v1.5.6 is
/// refused by `DuckDB` before v1.5.6, which gets a warning. For `CPP` / `C_STRUCT_UNSTABLE`
/// it is compared with the engine's version string: a release tag, or a commit hash for dev
/// builds. `C_STRUCT_UNSTABLE` naming a 2.x release targets `DuckDB` 2.x's unstable C API v2
/// (`<name>_init_c_api_v2`) and emits a warning reminding the caller to use `C_STRUCT` +
/// `v1.5.6` for stable V1 extensions.
fn check_duckdb_version(
    abi_type: &str,
    version: &str,
    warnings: &mut Vec<String>,
) -> Result<(), String> {
    let api = quack_rs::DUCKDB_API_VERSION;
    let api_parsed = parse_release(api).ok_or("DUCKDB_API_VERSION is malformed")?;
    let newest = quack_rs::DUCKDB_API_VERSION_1_5_6;
    let newest_parsed = parse_release(newest).ok_or("DUCKDB_API_VERSION_1_5_6 is malformed")?;
    if abi_type == "C_STRUCT" {
        let Some(parsed) = parse_release(version) else {
            return Err(format!(
                "--duckdb-version for C_STRUCT must be a C API version like {api}, got {version:?}"
            ));
        };
        // The only V1 C API versions DuckDB has declared are v1.2.0 (v1.2.0 -
        // v1.5.5) and v1.5.6 (v1.5.6, v2.0.x). Anything strictly between them is
        // a DuckDB release pasted where the C API version belongs: v1.5.5 is
        // refused by DuckDB v1.5.5 itself.
        if parsed.0 != api_parsed.0 || (parsed > api_parsed && parsed != newest_parsed) {
            let pin = if parsed.0 == 1 {
                format!(", or --abi-type C_STRUCT_UNSTABLE to pin the binary to DuckDB {version}")
            } else {
                String::new()
            };
            return Err(format!(
                "--duckdb-version {version} is not a C API version this crate targets: for \
                 C_STRUCT the field is the C extension API version ({api} or {newest}), not a \
                 DuckDB release; DuckDB has declared only C API {api} and {newest}, and refuses \
                 a file claiming a C API newer than its own (pitfall P2: {P2_URL}). Use \
                 --duckdb-version {api} (stable API) or {newest} \
                 (duckdb-1-5 features){pin}."
            ));
        }
        if parsed > api_parsed {
            warnings.push(format!(
                "--duckdb-version {version}: DuckDB v1.2.0 - v1.5.5 declare C API {api} and will \
                 refuse this file; DuckDB v1.5.6 and v2.0.x load it. That is the point for a \
                 build using the duckdb-1-5 features; one that uses only the stable API can use \
                 {api} and load everywhere"
            ));
        }
        return Ok(());
    }
    if abi_type == "C_STRUCT_UNSTABLE" && parse_release(version).is_some_and(|v| v.0 >= 2) {
        warnings.push(format!(
            "--abi-type C_STRUCT_UNSTABLE --duckdb-version {version}: targets DuckDB {version}'s \
             unstable C API v2 (<name>_init_c_api_v2, via quack-rs's `capi-v2-unstable` feature) \
             and loads only into {version}. For a stable V1 extension, use --abi-type C_STRUCT \
             --duckdb-version {newest} instead"
        ));
        return Ok(());
    }
    let is_hash = (7..=super::footer::FIELD_SIZE).contains(&version.len())
        && version
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase());
    if parse_release(version).is_none() && !is_hash {
        return Err(format!(
            "--duckdb-version for {abi_type} must be the exact DuckDB release (e.g. v1.5.5) or a \
             dev build's 7 to 32 character lowercase hex commit hash, got {version:?}"
        ));
    }
    if version == api {
        warnings.push(format!(
            "--duckdb-version {api} with {abi_type} pins the binary to DuckDB release {api}; \
             {api} is also the C API version -- make sure a DuckDB release was meant"
        ));
    }
    Ok(())
}

/// The `DuckDB` platform name of the machine this tool was built for, when it
/// is one `DuckDB` publishes extensions for.
///
/// This is the platform the library being stamped was most likely built for
/// too; cross-compiled libraries need an explicit `--platform`.
pub fn host_platform() -> Option<&'static str> {
    let env = if cfg!(target_env = "musl") {
        "musl"
    } else if cfg!(target_env = "ohos") {
        "ohos"
    } else if cfg!(target_env = "gnu") {
        "gnu"
    } else {
        ""
    };
    platform_for(std::env::consts::ARCH, std::env::consts::OS, env)
}

/// The platform name `DuckDBPlatform()` (`platform.hpp`) gives a build for
/// Rust's `target_arch`, `target_os` and `target_env`, or `None` for one
/// `DuckDB` publishes no extensions for.
///
/// `DuckDB` appends `_musl` on Linux when the C library does not define
/// `__USE_GNU` — musl, which `OpenHarmony` (`ohos`) is built on too — and
/// `_mingw` on Windows under `MinGW`, which Rust calls `gnu` (including the
/// `gnullvm` targets).
pub fn platform_for(arch: &str, os: &str, env: &str) -> Option<&'static str> {
    let arm = match arch {
        "x86_64" => false,
        "aarch64" => true,
        _ => return None,
    };
    Some(match (os, arm) {
        ("linux", _) => match (arm, matches!(env, "musl" | "ohos")) {
            (false, false) => "linux_amd64",
            (false, true) => "linux_amd64_musl",
            (true, false) => "linux_arm64",
            (true, true) => "linux_arm64_musl",
        },
        ("macos", false) => "osx_amd64",
        ("macos", true) => "osx_arm64",
        ("windows", _) => match (arm, env == "gnu") {
            (false, false) => "windows_amd64",
            (false, true) => "windows_amd64_mingw",
            (true, false) => "windows_arm64",
            (true, true) => "windows_arm64_mingw",
        },
        _ => return None,
    })
}
