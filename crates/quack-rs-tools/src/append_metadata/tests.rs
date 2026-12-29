// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>

use super::footer::{dump_fields, field_text, make_field, METADATA_SIZE, VALID_ABI_TYPES};
use super::*;
use std::fs;
use std::io::Write as _;

fn argv(s: &str) -> Vec<String> {
    s.split_whitespace().map(String::from).collect()
}

fn parse_ok(s: &str) -> Args {
    match cli::parse(&argv(s)) {
        Ok(Command::Run(args)) => args,
        other => panic!("{s}: {other:?}"),
    }
}

fn parse_err(s: &str) -> String {
    match cli::parse(&argv(s)) {
        Err(e) => e,
        other => panic!("{s} must be rejected, got {other:?}"),
    }
}

// ── make_field ────────────────────────────────────────────────────────────

#[test]
fn make_field_empty_is_all_zeros() {
    let f = make_field("").unwrap();
    assert_eq!(f, [0u8; footer::FIELD_SIZE]);
}

#[test]
fn make_field_null_terminates_and_pads() {
    let f = make_field("hi").unwrap();
    assert_eq!(&f[..2], b"hi");
    assert_eq!(f[2], 0); // null terminator
    assert!(f[3..].iter().all(|&b| b == 0)); // zero padding
    assert_eq!(f.len(), footer::FIELD_SIZE);
}

#[test]
fn make_field_max_length_is_31_chars() {
    let s = "a".repeat(31);
    let f = make_field(&s).unwrap();
    assert_eq!(&f[..31], s.as_bytes());
    assert_eq!(f[31], 0);
}

/// `DuckDB` reads each field as 32 bytes and strips trailing NULs
/// (`FilterZeroAtEnd`, `extension_load.cpp`), and extension-ci-tools pads to
/// exactly 32 — so a 32-byte value needs no terminator and is accepted there.
#[test]
fn make_field_accepts_exactly_32_chars_without_a_terminator() {
    let s = "a".repeat(32);
    let f = make_field(&s).unwrap();
    assert_eq!(&f[..], s.as_bytes());
    assert_eq!(field_text(&f, 0), s);
}

#[test]
fn make_field_rejects_33_chars() {
    let s = "a".repeat(33);
    assert!(make_field(&s).is_err());
}

#[test]
fn make_field_rejects_non_ascii() {
    assert!(make_field("café").is_err());
}

#[test]
fn make_field_magic_is_ascii_four() {
    let f = make_field("4").unwrap();
    assert_eq!(f[0], b'4');
    assert_eq!(f[1], 0);
}

// ── build_metadata ────────────────────────────────────────────────────────

#[test]
fn build_metadata_is_exactly_512_bytes() {
    let m = build_metadata("C_STRUCT", "v0.1.0", "v1.2.0", "linux_amd64").unwrap();
    assert_eq!(m.len(), METADATA_SIZE);
}

#[test]
fn build_metadata_fields_0_2_reserved() {
    let m = build_metadata("C_STRUCT", "v0.1.0", "v1.2.0", "linux_amd64").unwrap();
    assert!(m[..96].iter().all(|&b| b == 0));
}

#[test]
fn build_metadata_field3_abi_type() {
    let m = build_metadata("C_STRUCT", "v0.1.0", "v1.2.0", "linux_amd64").unwrap();
    assert_eq!(&m[96..96 + 8], b"C_STRUCT");
    assert_eq!(m[96 + 8], 0);
}

#[test]
fn build_metadata_field4_extension_version() {
    let m = build_metadata("C_STRUCT", "v0.1.0", "v1.2.0", "linux_amd64").unwrap();
    assert_eq!(&m[128..128 + 6], b"v0.1.0");
    assert_eq!(m[128 + 6], 0);
}

#[test]
fn build_metadata_field5_duckdb_version() {
    let m = build_metadata("C_STRUCT", "v0.1.0", "v1.2.0", "linux_amd64").unwrap();
    assert_eq!(&m[160..160 + 6], b"v1.2.0");
    assert_eq!(m[160 + 6], 0);
}

#[test]
fn build_metadata_field6_platform() {
    let m = build_metadata("C_STRUCT", "v0.1.0", "v1.2.0", "linux_amd64").unwrap();
    assert_eq!(&m[192..192 + 11], b"linux_amd64");
    assert_eq!(m[192 + 11], 0);
}

#[test]
fn build_metadata_field7_magic() {
    let m = build_metadata("C_STRUCT", "v0.1.0", "v1.2.0", "linux_amd64").unwrap();
    assert_eq!(m[224], b'4');
    assert_eq!(m[225], 0);
}

#[test]
fn build_metadata_signature_area_is_zero() {
    let m = build_metadata("C_STRUCT", "v0.1.0", "v1.2.0", "linux_amd64").unwrap();
    assert!(m[256..].iter().all(|&b| b == 0));
}

#[test]
fn build_metadata_cpp_abi_type() {
    let m = build_metadata("CPP", "v1.0.0", "v1.4.0", "osx_arm64").unwrap();
    assert_eq!(&m[96..99], b"CPP");
    assert_eq!(m[99], 0);
    assert_eq!(&m[128..134], b"v1.0.0");
    assert_eq!(&m[160..166], b"v1.4.0");
    assert_eq!(&m[192..201], b"osx_arm64");
    assert_eq!(m[224], b'4');
}

#[test]
fn build_metadata_rejects_long_platform() {
    // 33 bytes do not fit in a 32-byte field
    let long = "a".repeat(33);
    assert!(build_metadata("C_STRUCT", "v0.1.0", "v1.2.0", &long).is_err());
}

#[test]
fn build_metadata_keeps_a_32_byte_field_intact() {
    let version = "v1.2.3-".to_string() + &"x".repeat(25);
    assert_eq!(version.len(), 32);
    let m = build_metadata("C_STRUCT", &version, "v1.2.0", "linux_amd64").unwrap();
    assert_eq!(field_text(&m, 4), version);
    // The neighbouring fields are untouched.
    assert_eq!(field_text(&m, 3), "C_STRUCT");
    assert_eq!(field_text(&m, 5), "v1.2.0");
}

/// `--flag=value` is the other spelling every std-style CLI accepts; it used
/// to be "unknown flag".
#[test]
fn flags_accept_the_equals_form() {
    let a = parse_ok(
        "in.so out.ext --abi-type=C_STRUCT_UNSTABLE --extension-version=v2.0.0 \
         --duckdb-version=v1.5.5 --platform=linux_arm64",
    );
    assert_eq!(a.abi_type, "C_STRUCT_UNSTABLE");
    assert_eq!(a.extension_version, "v2.0.0");
    assert_eq!(a.duckdb_version, "v1.5.5");
    assert_eq!(a.platform, "linux_arm64");
    // Mixed forms work, and repetition is still caught across them.
    let a = parse_ok("in.so out.ext --platform linux_amd64 --extension-version=v1.0.0");
    assert_eq!(a.platform, "linux_amd64");
    assert!(
        parse_err("in.so out.ext --platform=linux_amd64 --platform linux_arm64")
            .contains("more than once")
    );
    // An empty value is an error, not a default.
    assert!(parse_err("in.so out.ext --platform=").contains("requires a value"));
    // Switches take no value.
    assert!(parse_err("in.so out.ext --dump=yes").contains("takes no value"));
    assert!(parse_err("in.so out.ext --bogus=1").contains("unknown flag"));
}

// ── round-trip: write file then read back ─────────────────────────────────

#[test]
fn roundtrip_file_has_correct_footer() {
    let dir = std::env::temp_dir();
    let input = dir.join("quack_test_input.bin");
    let output = dir.join("quack_test_output.duckdb_extension");

    // Write a tiny fake .so
    let fake_so: Vec<u8> = (0u8..=15).collect();
    fs::write(&input, &fake_so).unwrap();

    let metadata = build_metadata("C_STRUCT", "v0.2.0", "v1.2.0", "linux_arm64").unwrap();

    let mut combined = fake_so.clone();
    combined.extend_from_slice(&metadata);
    fs::write(&output, &combined).unwrap();

    let written = fs::read(&output).unwrap();
    assert_eq!(&written[..fake_so.len()], fake_so.as_slice());
    assert_eq!(&written[fake_so.len()..], &metadata as &[u8]);

    // Verify the footer fields at the correct byte offsets
    let footer_start = written.len() - METADATA_SIZE;
    let footer = &written[footer_start..];

    assert_eq!(&footer[96..104], b"C_STRUCT");
    assert_eq!(&footer[128..134], b"v0.2.0");
    assert_eq!(&footer[160..166], b"v1.2.0");
    assert_eq!(&footer[192..203], b"linux_arm64");
    assert_eq!(footer[224], b'4');
    assert!(footer[256..].iter().all(|&b| b == 0));

    // Cleanup
    let _ = fs::remove_file(&input);
    let _ = fs::remove_file(&output);
}

// ── dump_fields smoke test ────────────────────────────────────────────────

#[test]
fn dump_fields_does_not_panic() {
    let m = build_metadata("C_STRUCT", "v0.1.0", "v1.2.0", "linux_amd64").unwrap();
    drop(std::io::stdout().write_all(b"")); // ensure stdout is accessible
    dump_fields(&m); // must not panic
}

#[test]
fn make_field_all_valid_abi_types() {
    for &t in VALID_ABI_TYPES {
        assert!(make_field(t).is_ok(), "should accept {t:?}");
    }
}

// ── argument parsing ─────────────────────────────────────────────────────

#[test]
fn parse_args_defaults() {
    let args = parse_ok("in.so out.duckdb_extension");
    assert_eq!(args.input, std::path::PathBuf::from("in.so"));
    assert_eq!(
        args.output,
        std::path::PathBuf::from("out.duckdb_extension")
    );
    assert_eq!(args.abi_type, "C_STRUCT");
    assert_eq!(args.extension_version, "v0.1.0");
    assert_eq!(args.duckdb_version, quack_rs::DUCKDB_API_VERSION);
    // The platform defaults to the host's rather than to a hard-coded
    // linux_amd64, which stamped every macOS/Windows/arm64 build wrong.
    assert_eq!(Some(args.platform.as_str()), cli::host_platform());
    assert!(!args.dump && !args.replace && !args.wasm);
    assert!(args.warnings.is_empty(), "{:?}", args.warnings);
}

#[test]
fn a_flag_is_not_taken_as_the_previous_flags_value() {
    // `--platform --dump` used to stamp the platform "--dump".
    let err = parse_err("in out --platform --dump");
    assert!(err.contains("--platform requires a value"), "{err}");
    let err = parse_err("in out --duckdb-version");
    assert!(err.contains("requires a value"), "{err}");
}

#[test]
fn extra_positional_arguments_are_rejected() {
    // A third path used to be ignored, so a mistyped command stamped the
    // wrong file without a word.
    let err = parse_err("in out stray");
    assert!(err.contains("exactly two positional"), "{err}");
    assert!(parse_err("in").contains("<input> <output>"));
}

#[test]
fn repeated_and_unknown_flags_are_rejected() {
    assert!(
        parse_err("in out --platform linux_amd64 --platform osx_arm64").contains("more than once")
    );
    assert!(parse_err("in out --plattform linux_amd64").contains("unknown flag"));
}

#[test]
fn empty_versions_are_rejected() {
    assert!(cli::parse(&[
        "in".into(),
        "out".into(),
        "--extension-version".into(),
        String::new()
    ])
    .is_err());
    assert!(cli::parse(&[
        "in".into(),
        "out".into(),
        "--duckdb-version".into(),
        String::new()
    ])
    .is_err());
}

/// Pitfall P2: for `C_STRUCT` the field is the C API version. `DuckDB` 1.5.5
/// refuses a file claiming C API v1.5.5 ("requires a newer C API"), so the
/// stamp was useless — and the tool used to write it without complaint.
#[test]
fn a_duckdb_release_as_the_c_struct_version_is_rejected() {
    let err = parse_err("in out --abi-type C_STRUCT --duckdb-version v1.5.5");
    assert!(err.contains("P2"), "{err}");
    assert!(err.contains("C_STRUCT_UNSTABLE"), "{err}");
    for bad in [
        "1.2.0", "v1.2", "v2.0.0", "v1.3.0", "v1.5.0", "v1.5.7", "v1.6.0", "latest",
    ] {
        parse_err(&format!("in out --duckdb-version {bad}"));
    }
    for good in ["v1.2.0", "v1.1.0", "v1.0.0"] {
        let args = parse_ok(&format!("in out --duckdb-version {good}"));
        assert!(args.warnings.is_empty(), "{good}: {:?}", args.warnings);
    }
}

/// C API v1.5.6 is the stamping for a `duckdb-1-5` build: `DuckDB` v1.5.6 and
/// v2.0.0 declare it (and v2.0.0 refuses that build stamped
/// `C_STRUCT_UNSTABLE`), while v1.2.0 - v1.5.5 refuse it, hence the warning.
#[test]
fn c_api_v1_5_6_is_accepted_for_c_struct_with_a_warning() {
    let args = parse_ok("in out --abi-type C_STRUCT --duckdb-version v1.5.6");
    assert_eq!(args.duckdb_version, quack_rs::DUCKDB_API_VERSION_1_5_6);
    assert_eq!(args.warnings.len(), 1, "{:?}", args.warnings);
    assert!(args.warnings[0].contains("v1.5.5"), "{:?}", args.warnings);
}

/// A `DuckDB` 2.x release with `C_STRUCT_UNSTABLE` targets `DuckDB` 2.x's
/// unstable C API v2 (`<name>_init_c_api_v2`), so it is accepted with a clear
/// warning reminding V1 authors to use `C_STRUCT` + `v1.5.6`.
#[test]
fn c_struct_unstable_for_duckdb_2_targets_c_api_v2_with_a_warning() {
    for v in ["v2.0.0", "v2.0.1", "v2.1.3", "v3.0.0"] {
        let args = parse_ok(&format!(
            "in out --abi-type C_STRUCT_UNSTABLE --duckdb-version {v}"
        ));
        assert_eq!(args.duckdb_version, v);
        assert!(cli::uses_v2_entry_point(
            &args.abi_type,
            &args.duckdb_version
        ));
        assert!(
            args.warnings
                .iter()
                .any(|w| w.contains("_init_c_api_v2") && w.contains("capi-v2-unstable")),
            "{v}: {:?}",
            args.warnings
        );
    }
    // A 2.x C_STRUCT version is still a DuckDB release pasted in by mistake.
    let err = parse_err("in out --abi-type C_STRUCT --duckdb-version v2.0.1");
    assert!(!err.contains("C_STRUCT_UNSTABLE"), "{err}");
    // 1.x pins and dev-build hashes stay on V1.
    let v1 = parse_ok("in out --abi-type C_STRUCT_UNSTABLE --duckdb-version v1.5.6");
    assert!(!cli::uses_v2_entry_point(&v1.abi_type, &v1.duckdb_version));
    parse_ok("in out --abi-type C_STRUCT_UNSTABLE --duckdb-version d54cbbe3df");
}

#[test]
fn double_dash_separator_accepts_leading_dash_paths() {
    let args = parse_ok("--platform linux_amd64 -- -in.so -out.duckdb_extension");
    assert_eq!(args.input, std::path::Path::new("-in.so"));
    assert_eq!(args.output, std::path::Path::new("-out.duckdb_extension"));
}

#[test]
fn windows_arm64_mingw_is_accepted_without_warning() {
    let args = parse_ok("in out --platform windows_arm64_mingw");
    assert!(args.warnings.is_empty(), "{:?}", args.warnings);
}

#[test]
fn unstable_and_cpp_take_a_release_or_a_commit_hash() {
    let args = parse_ok("in out --abi-type C_STRUCT_UNSTABLE --duckdb-version v1.5.5");
    assert_eq!(args.duckdb_version, "v1.5.5");
    parse_ok("in out --abi-type CPP --duckdb-version 1f0067f1a5");
    parse_err("in out --abi-type C_STRUCT_UNSTABLE --duckdb-version 1.5.5");
    // Legal, but almost certainly the C API version pasted by mistake.
    let args = parse_ok("in out --abi-type C_STRUCT_UNSTABLE --duckdb-version v1.2.0");
    assert_eq!(args.warnings.len(), 1, "{:?}", args.warnings);
}

#[test]
fn platform_is_validated() {
    parse_ok("in out --platform osx_arm64");
    parse_ok("in out --platform wasm_eh --wasm");
    assert!(parse_err("in out --platform Linux_AMD64").contains("--platform"));
    // Syntactically fine but not a community platform: accepted, with a warning.
    let args = parse_ok("in out --platform freebsd_amd64");
    assert_eq!(args.warnings.len(), 1, "{:?}", args.warnings);
    // A name only older DuckDB reported: legal, but not built any more.
    let args = parse_ok("in out --platform windows_amd64_rtools");
    assert_eq!(args.warnings.len(), 1, "{:?}", args.warnings);
}

/// `--platform linux` stamped silently, and `DuckDB` 1.5.5 then refused the
/// file ("built for the platform 'linux', but we can only load extensions
/// built for platform `linux_amd64`"): group names are refused now.
#[test]
fn a_platform_group_is_refused() {
    for group in ["linux", "osx", "wasm", "windows"] {
        let err = parse_err(&format!("in out --platform {group} --wasm"));
        assert!(err.contains("platform group"), "{group}: {err}");
    }
}

/// `--platform wasm_eh` without `--wasm` produced a module that
/// `WebAssembly.validate` rejects; it is refused now. `--wasm` on another
/// platform is legal but warned about.
#[test]
fn a_wasm_platform_needs_the_wasm_section_header() {
    for platform in ["wasm_eh", "wasm_mvp", "wasm_threads"] {
        let err = parse_err(&format!("in out --platform {platform}"));
        assert!(err.contains("pass --wasm"), "{platform}: {err}");
        assert_eq!(
            parse_ok(&format!("in out --platform {platform} --wasm")).warnings,
            Vec::<String>::new(),
            "{platform}"
        );
    }
    let args = parse_ok("in out --platform linux_amd64 --wasm");
    assert_eq!(args.warnings.len(), 1, "{:?}", args.warnings);
    assert!(
        args.warnings[0].contains("not a wasm platform"),
        "{:?}",
        args.warnings
    );
}

#[test]
fn help_is_a_command_not_an_exit() {
    assert!(matches!(cli::parse(&argv("--help")), Ok(Command::Help)));
    assert!(cli::help("append_metadata").contains("--wasm"));
}

// ── stamping ─────────────────────────────────────────────────────────────

#[test]
fn stamping_appends_exactly_one_footer() {
    let args = parse_ok("in out --platform linux_amd64");
    let (out, footer) = stamp(vec![1, 2, 3], &args).unwrap();
    assert_eq!(out.len(), 3 + METADATA_SIZE);
    assert_eq!(&out[3..], &footer[..]);
    assert_eq!(field_text(&footer, 6), "linux_amd64");
}

/// Re-stamping used to append a second footer after the first, silently.
#[test]
fn restamping_is_refused_unless_replace_is_given() {
    let first = parse_ok("in out --platform linux_amd64 --extension-version v1");
    let (once, _) = stamp(vec![7; 100], &first).unwrap();

    let err = stamp(once.clone(), &first).unwrap_err();
    assert!(err.contains("--replace"), "{err}");

    let second = parse_ok("in out --platform linux_arm64 --extension-version v2 --replace");
    let (twice, footer) = stamp(once, &second).unwrap();
    assert_eq!(
        twice.len(),
        100 + METADATA_SIZE,
        "the old footer must be removed"
    );
    assert_eq!(&twice[..100], &[7; 100][..]);
    assert_eq!(field_text(&footer, 4), "v2");
    assert_eq!(field_text(&footer, 6), "linux_arm64");
}

/// A footer whose ABI field is empty — which `DuckDB` reads as `CPP`, and
/// which `append_extension_metadata.py --abi-type ""` writes — was not
/// recognised, so re-stamping it appended a second footer. It is now refused
/// without `--replace`, and replaced with it.
#[test]
fn a_footer_with_an_empty_abi_field_is_recognised() {
    let mut data = vec![7; 100];
    data.extend_from_slice(&build_metadata("", "v1", "v1.4.0", "linux_amd64").unwrap());
    let args = parse_ok("in out --platform linux_amd64");
    let err = stamp(data.clone(), &args).unwrap_err();
    assert!(err.contains("--replace"), "{err}");
    let replace = parse_ok("in out --platform linux_amd64 --replace");
    let (out, _) = stamp(data, &replace).unwrap();
    assert_eq!(out.len(), 100 + METADATA_SIZE);
}

/// `--wasm` writes the header `append_extension_metadata.py` writes, and
/// `--replace` removes it along with the footer.
#[test]
fn wasm_header_matches_extension_ci_tools() {
    let mut expected = vec![0x00, 0x93, 0x04, 0x10];
    expected.extend_from_slice(b"duckdb_signature");
    expected.extend_from_slice(&[0x80, 0x04]);
    assert_eq!(WASM_SECTION_HEADER.to_vec(), expected);
    // LEB128 0x93 0x04 = 531 = 1 + 16 + 2 + 512; 0x80 0x04 = 512.
    assert_eq!((0x93 & 0x7f) + (0x04 << 7), 1 + 16 + 2 + METADATA_SIZE);
    assert_eq!(0x04 << 7, METADATA_SIZE); // 0x80 carries no payload bits

    let wasm = parse_ok("in out --platform wasm_eh --wasm");
    let (out, _) = stamp(vec![0; 8], &wasm).unwrap();
    assert_eq!(out.len(), 8 + 22 + METADATA_SIZE);
    assert_eq!(&out[8..30], &WASM_SECTION_HEADER);

    let again = parse_ok("in out --platform wasm_eh --wasm --replace");
    let (out, _) = stamp(out, &again).unwrap();
    assert_eq!(
        out.len(),
        8 + 22 + METADATA_SIZE,
        "header and footer replaced, not stacked"
    );
}

/// Every combination `DuckDBPlatform()` (`platform.hpp`) names, from the
/// `target_arch` / `target_os` / `target_env` triples `rustc --print cfg`
/// reports for each target.
#[test]
fn the_platform_matches_duckdbs_name_for_each_target() {
    for (arch, os, env, want) in [
        ("x86_64", "linux", "gnu", Some("linux_amd64")),
        ("aarch64", "linux", "gnu", Some("linux_arm64")),
        ("x86_64", "linux", "musl", Some("linux_amd64_musl")),
        ("aarch64", "linux", "musl", Some("linux_arm64_musl")),
        // OpenHarmony is built on musl, so `DuckDB` sees no `__USE_GNU`.
        ("x86_64", "linux", "ohos", Some("linux_amd64_musl")),
        ("aarch64", "linux", "ohos", Some("linux_arm64_musl")),
        ("x86_64", "macos", "", Some("osx_amd64")),
        ("aarch64", "macos", "", Some("osx_arm64")),
        ("x86_64", "windows", "msvc", Some("windows_amd64")),
        ("aarch64", "windows", "msvc", Some("windows_arm64")),
        // `*-pc-windows-gnu` and `*-pc-windows-gnullvm` both report `gnu`.
        ("x86_64", "windows", "gnu", Some("windows_amd64_mingw")),
        ("aarch64", "windows", "gnu", Some("windows_arm64_mingw")),
        ("x86", "linux", "gnu", None),
        ("riscv64", "linux", "gnu", None),
        ("x86_64", "freebsd", "", None),
        ("aarch64", "android", "", None),
    ] {
        assert_eq!(cli::platform_for(arch, os, env), want, "{arch} {os} {env}");
    }
}

/// Only a `--flag=value` argument is split at `=`; a positional path that
/// contains one, and a lone `-`, are paths.
#[test]
fn positional_paths_keep_an_equals_sign_and_a_lone_dash() {
    let args = parse_ok("in=1.so out");
    assert_eq!(args.input, std::path::PathBuf::from("in=1.so"));
    let args = parse_ok("- out");
    assert_eq!(args.input, std::path::PathBuf::from("-"));
}

/// A version component is ASCII digits only: `u64::from_str` would accept
/// `+1`, which `DuckDB`'s loader does not.
#[test]
fn a_signed_version_component_is_rejected() {
    parse_err("in out --duckdb-version v+1.2.0");
    parse_err("in out --abi-type C_STRUCT_UNSTABLE --duckdb-version v1.+5.5");
}

/// A commit hash is 7 to 32 lowercase hex digits.
#[test]
fn a_commit_hash_is_seven_to_thirty_two_lowercase_hex_digits() {
    parse_ok("in out --abi-type CPP --duckdb-version 1f0067f");
    parse_ok(&format!(
        "in out --abi-type CPP --duckdb-version {}",
        "a".repeat(32)
    ));
    for bad in [
        "a".repeat(33),
        "a".repeat(40),
        "1f0067".to_owned(),
        "a".repeat(41),
        "zzzzzzz".to_owned(),
        "1F0067F".to_owned(),
    ] {
        parse_err(&format!("in out --abi-type CPP --duckdb-version {bad}"));
    }
}

/// A trailing 512 bytes is a footer only if its magic field is exactly `"4"`
/// followed by NULs; a valid ABI type in field 3 is not enough.
#[test]
fn a_footer_with_the_wrong_magic_is_not_recognised() {
    let args = parse_ok("in out --platform linux_amd64");
    for (offset, byte) in [(0, b'5'), (1, b'x')] {
        let mut data = vec![7; 100];
        let mut footer = build_metadata("C_STRUCT", "v1", "v1.2.0", "linux_amd64").unwrap();
        footer[7 * 32 + offset] = byte;
        data.extend_from_slice(&footer);
        let (out, _) = stamp(data, &args).unwrap_or_else(|e| panic!("magic byte {offset}: {e}"));
        assert_eq!(out.len(), 100 + 2 * METADATA_SIZE, "magic byte {offset}");
    }
}

// ── entry-point symbol ────────────────────────────────────────────────────

/// A fake string table: the symbols as the NUL-terminated strings an ELF,
/// Mach-O or PE file holds them as, among other bytes.
fn symbols(names: &[&str]) -> Vec<u8> {
    let mut data = b"\x7fELF\0not a symbol\0".to_vec();
    for name in names {
        data.extend_from_slice(name.as_bytes());
        data.push(0);
    }
    data.extend_from_slice(b"duckdb_library_version\0");
    data
}

#[test]
fn the_entry_point_names_are_read_from_the_string_table() {
    assert_eq!(
        entry::entry_point_names(&symbols(&["my_ext_init_c_api"])),
        ["my_ext"]
    );
    // Mach-O prefixes a C symbol with an underscore.
    assert_eq!(
        entry::entry_point_names(&symbols(&["_my_ext_init_c_api"])),
        ["_my_ext"]
    );
    // The C API v2 entry point is not the one a C API v1 stamp needs, and a
    // longer name that merely ends the same way is its own name.
    assert_eq!(
        entry::entry_point_names(&symbols(&["my_ext_init_c_api_v2"])),
        Vec::<String>::new()
    );
    assert_eq!(
        entry::entry_point_names(&symbols(&["a_init_c_api", "b_init_c_api", "a_init_c_api"])),
        ["a", "b"]
    );
    assert_eq!(entry::entry_point_names(b""), Vec::<String>::new());
    assert!(
        entry::entry_point_names(b"_init_c_api\0").is_empty(),
        "no name"
    );
}

#[test]
fn both_scanners_keep_all_distinct_names_in_first_seen_order() {
    let expected = ["z", "a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k"];
    let mut data = Vec::new();
    for name in expected.into_iter().chain(["a", "k"]) {
        data.extend_from_slice(format!("{name}_init_c_api\0{name}_init_c_api_v2\0").as_bytes());
    }
    data.extend_from_slice(b"last_init_c_api");
    assert_eq!(entry::entry_point_names(&data), expected);
    assert_eq!(entry::entry_point_names_v2(&data), expected);
    data.push(0);
    assert_eq!(
        entry::entry_point_names(&data),
        [&expected[..], &["last"]].concat()
    );
    assert_eq!(entry::entry_point_names_v2(&data), expected);
}

#[test]
fn the_extension_name_is_the_output_file_name_without_its_suffix() {
    use std::path::Path;
    let name = |p: &str| entry::extension_name(Path::new(p));
    assert_eq!(
        name("/tmp/out/my_ext.duckdb_extension").as_deref(),
        Some("my_ext")
    );
    assert_eq!(name("my_ext.duckdb_extension").as_deref(), Some("my_ext"));
    // DuckDB goes by the file name alone.
    assert_eq!(
        name("v1.2.0/linux_amd64/x.duckdb_extension").as_deref(),
        Some("x")
    );
    assert_eq!(name("libmy_ext.so").as_deref(), Some("libmy_ext"));
    assert_eq!(name("/").as_deref(), None);
}

#[test]
fn a_mismatched_entry_point_is_explained_and_a_matching_one_is_silent() {
    use std::path::Path;
    let out = Path::new("my_ext.duckdb_extension");
    let check = |names: &[String]| entry::export_note(names, "my_ext", "_init_c_api", out);
    assert_eq!(check(&["my_ext".into()]), None);
    let note = check(&["other".into()]).expect("a note");
    assert!(note.contains("`other_init_c_api`"), "{note}");
    assert!(note.contains("`my_ext_init_c_api`"), "{note}");
    assert!(
        note.contains("other.duckdb_extension"),
        "names the file to use: {note}"
    );

    let note = check(&[]).expect("a note");
    assert!(note.contains("exports no"), "{note}");
    assert!(note.contains("cdylib"), "{note}");
}

#[test]
fn writing_replaces_the_file_instead_of_rewriting_it() {
    let dir = std::env::temp_dir().join(format!("quack_atomic_{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ext.duckdb_extension");
    fs::write(&path, b"old build").unwrap();

    // Holding the old file open stands in for a host that has it mapped.
    let mut held = fs::File::open(&path).unwrap();
    output::write_atomically(&path, b"new build, longer").unwrap();

    assert_eq!(fs::read(&path).unwrap(), b"new build, longer");
    let mut seen = Vec::new();
    std::io::Read::read_to_end(&mut held, &mut seen).unwrap();
    assert_eq!(
        seen, b"old build",
        "the file the host has open must not change under it"
    );
    let leftovers: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| {
            std::path::Path::new(n)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("tmp"))
        })
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    let _ = fs::remove_dir_all(&dir);
}

/// `DuckDB` looks for `<lower(file name up to its first '.')>_init_c_api`, and a
/// Mach-O symbol table spells a C symbol with a leading `_`. Each case below
/// was checked against `LOAD` in the 1.5.6 and 2.0.0 CLIs.
#[test]
fn the_name_is_duckdbs_lowercased_base_name_and_a_mach_o_underscore_is_not_part_of_it() {
    use std::path::Path;
    let name = |p: &str| entry::extension_name(Path::new(p));
    assert_eq!(name("My_Ext.duckdb_extension").as_deref(), Some("my_ext"));
    assert_eq!(
        name("my_ext.v1.duckdb_extension").as_deref(),
        Some("my_ext")
    );
    let out = Path::new("my_ext.duckdb_extension");
    // Neither magic bytes nor a matching string prove a dynamic export.
    for magic in [
        [0xcf, 0xfa, 0xed, 0xfe],
        [0xbe, 0xba, 0xfe, 0xca],
        [0xca, 0xfe, 0xba, 0xbf],
        [0xbf, 0xba, 0xfe, 0xca],
    ] {
        let mut image = magic.to_vec();
        image.extend_from_slice(b"\0\x01_my_ext_init_c_api\0");
        assert!(entry::entry_point_note(&image, out)
            .unwrap()
            .contains("cannot verify"));
    }
    for other in ["_my_ext", "My_Ext"] {
        assert!(entry::export_note(&[other.into()], "my_ext", "_init_c_api", out).is_some());
    }
    let note = entry::entry_point_note_for_version(&symbols(&["my_ext_init_c_api_v2"]), out, true)
        .unwrap();
    assert!(note.contains("cannot verify") && note.contains("my_ext_init_c_api_v2"));
}

/// Regression tests for `MED-12`: NUL/control-byte rejection in `make_field`,
/// trailing-NUL-only `field_text` / `existing_stamp_len` matching `DuckDB`'s
/// `FilterZeroAtEnd`, required `--duckdb-version` for `C_STRUCT_UNSTABLE`/`CPP`,
/// `--platform` length validation in `cli::parse`, and commit-hash ABI detection.
#[test]
fn med12_footer_control_bytes_and_cli_validation() {
    // Interior NUL and control characters rejected by make_field.
    assert!(make_field("v1.0\0evil").is_err());
    assert!(make_field("v1.0\x1b[31m").is_err());
    assert!(make_field("v1.0\x7f").is_err());
    assert!(make_field("v1.0\n").is_err());

    // field_text strips only trailing NULs (FilterZeroAtEnd), so a corrupted
    // field 3 starting with b"\0JUNK" is NOT misidentified as an empty CPP ABI.
    let mut bad = vec![0u8; METADATA_SIZE];
    bad[96..101].copy_from_slice(b"\0JUNK");
    bad[224] = b'4';
    assert_eq!(field_text(&bad, 3), "\0JUNK");
    assert_eq!(footer::existing_stamp_len(&bad), None);

    // Omitting --duckdb-version is rejected for C_STRUCT_UNSTABLE and CPP.
    assert!(parse_err("in.so out.ext --abi-type C_STRUCT_UNSTABLE").contains("--duckdb-version"));
    assert!(parse_err("in.so out.ext --abi-type CPP").contains("--duckdb-version"));

    // >32-byte --platform is rejected at CLI parse time.
    let long_plat = format!("in.so out.ext --platform {}", "a".repeat(33));
    assert!(parse_err(&long_plat).contains("--platform"));

    // Commit-hash C_STRUCT_UNSTABLE is detected so export checks accept either v1 or v2.
    assert!(cli::is_commit_hash_unstable(
        "C_STRUCT_UNSTABLE",
        "abcdef1234"
    ));
    assert!(!cli::is_commit_hash_unstable("C_STRUCT_UNSTABLE", "v2.0.1"));
    assert!(!cli::is_commit_hash_unstable("C_STRUCT", "v1.5.6"));

    // Positional containing `=` is not split as a `--flag=value`, and single-dash `-h=1`
    // is NOT split into `-h` (Help) because only `--flag=value` splits on `=`.
    let eq_args = parse_ok("a=b.so out.duckdb_extension --platform linux_amd64 --dump");
    assert_eq!(eq_args.input, std::path::PathBuf::from("a=b.so"));
    assert!(eq_args.dump);
    let short_eq_err = parse_err("in.so out.ext -h=1");
    assert!(
        short_eq_err.contains("unknown flag: -h=1"),
        "{short_eq_err}"
    );

    // `--version` produces the dedicated hint instead of "unknown flag".
    let ver_err = parse_err("in.so out.ext --version v1.0.0");
    assert!(ver_err.contains("--extension-version"), "{ver_err}");
}

/// Builds a minimal valid 64-bit little-endian ELF shared object containing the
/// given `(name, st_info, st_shndx)` dynamic symbol entries.
fn minimal_elf64(syms: &[(&str, u8, u16)]) -> Vec<u8> {
    let mut dynstr = vec![0u8];
    let mut name_offsets = Vec::with_capacity(syms.len());
    for &(name, _, _) in syms {
        name_offsets.push(u32::try_from(dynstr.len()).unwrap());
        dynstr.extend_from_slice(name.as_bytes());
        dynstr.push(0);
    }

    let mut dynsym = vec![0u8; 24]; // STN_UNDEF
    for (&(_, info, shndx), &name_off) in syms.iter().zip(&name_offsets) {
        dynsym.extend_from_slice(&name_off.to_le_bytes());
        dynsym.push(info);
        dynsym.push(0); // STV_DEFAULT
        dynsym.extend_from_slice(&shndx.to_le_bytes());
        dynsym.extend_from_slice(&0u64.to_le_bytes()); // st_value
        dynsym.extend_from_slice(&0u64.to_le_bytes()); // st_size
    }

    let shoff: u64 = 64;
    let text_off: u64 = 64 + 4 * 64;
    let dynstr_off: u64 = text_off + 16;
    let dynsym_off: u64 = (dynstr_off + dynstr.len() as u64 + 7) & !7;

    let mut buf = Vec::new();
    // ELF64 header (64 bytes)
    buf.extend_from_slice(b"\x7fELF");
    buf.extend_from_slice(&[2, 1, 1, 0]); // 64-bit, LE, v1, SysV
    buf.extend_from_slice(&[0; 8]);
    buf.extend_from_slice(&3u16.to_le_bytes()); // ET_DYN
    buf.extend_from_slice(&62u16.to_le_bytes()); // EM_X86_64
    buf.extend_from_slice(&1u32.to_le_bytes()); // e_version
    buf.extend_from_slice(&0u64.to_le_bytes()); // e_entry
    buf.extend_from_slice(&0u64.to_le_bytes()); // e_phoff
    buf.extend_from_slice(&shoff.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes()); // e_flags
    buf.extend_from_slice(&64u16.to_le_bytes()); // e_ehsize
    buf.extend_from_slice(&0u16.to_le_bytes()); // e_phentsize
    buf.extend_from_slice(&0u16.to_le_bytes()); // e_phnum
    buf.extend_from_slice(&64u16.to_le_bytes()); // e_shentsize
    buf.extend_from_slice(&4u16.to_le_bytes()); // e_shnum
    buf.extend_from_slice(&2u16.to_le_bytes()); // e_shstrndx (points to SHT_STRTAB)

    let push_shdr = |buf: &mut Vec<u8>,
                     sh_type: u32,
                     sh_flags: u64,
                     sh_offset: u64,
                     sh_size: u64,
                     sh_link: u32,
                     sh_entsize: u64| {
        buf.extend_from_slice(&0u32.to_le_bytes()); // sh_name
        buf.extend_from_slice(&sh_type.to_le_bytes());
        buf.extend_from_slice(&sh_flags.to_le_bytes());
        buf.extend_from_slice(&0u64.to_le_bytes()); // sh_addr
        buf.extend_from_slice(&sh_offset.to_le_bytes());
        buf.extend_from_slice(&sh_size.to_le_bytes());
        buf.extend_from_slice(&sh_link.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes()); // sh_info
        buf.extend_from_slice(&8u64.to_le_bytes()); // sh_addralign
        buf.extend_from_slice(&sh_entsize.to_le_bytes());
    };
    push_shdr(&mut buf, 0, 0, 0, 0, 0, 0); // NULL
    push_shdr(&mut buf, 1, 6, text_off, 16, 0, 0); // .text (SHT_PROGBITS, ALLOC|EXECINSTR)
    push_shdr(&mut buf, 3, 2, dynstr_off, dynstr.len() as u64, 0, 0); // .dynstr
    push_shdr(&mut buf, 11, 2, dynsym_off, dynsym.len() as u64, 2, 24); // .dynsym

    buf.resize(usize::try_from(dynstr_off).unwrap(), 0);
    buf.extend_from_slice(&dynstr);
    buf.resize(usize::try_from(dynsym_off).unwrap(), 0);
    buf.extend_from_slice(&dynsym);
    buf
}

/// Builds a minimal valid 64-bit little-endian Mach-O dylib with a single
/// export-trie symbol.
fn minimal_macho64(export_name: &str) -> Vec<u8> {
    let mut trie = Vec::new();
    let edge = format!("{export_name}\0");
    // Root node: terminal_size=0, child_count=1, edge cstr, child_offset (1-byte ULEB128)
    let child_off = u8::try_from(2 + edge.len() + 1).unwrap();
    trie.push(0); // terminal_size
    trie.push(1); // child_count
    trie.extend_from_slice(edge.as_bytes());
    trie.push(child_off);
    // Leaf node: terminal_size=2, flags=0, addr=0, child_count=0
    trie.push(2);
    trie.push(0);
    trie.push(0);
    trie.push(0);

    let mut buf = Vec::new();
    // mach_header_64 (32 bytes)
    buf.extend_from_slice(&0xfeed_facfu32.to_le_bytes()); // MH_MAGIC_64
    buf.extend_from_slice(&0x0100_0007u32.to_le_bytes()); // CPU_TYPE_X86_64
    buf.extend_from_slice(&3u32.to_le_bytes()); // CPU_SUBTYPE_X86_64_ALL
    buf.extend_from_slice(&6u32.to_le_bytes()); // MH_DYLIB
    buf.extend_from_slice(&1u32.to_le_bytes()); // ncmds
    buf.extend_from_slice(&16u32.to_le_bytes()); // sizeofcmds
    buf.extend_from_slice(&0u32.to_le_bytes()); // flags
    buf.extend_from_slice(&0u32.to_le_bytes()); // reserved
                                                // LC_DYLD_EXPORTS_TRIE (0x80000033, 16 bytes)
    buf.extend_from_slice(&0x8000_0033u32.to_le_bytes());
    buf.extend_from_slice(&16u32.to_le_bytes());
    buf.extend_from_slice(&48u32.to_le_bytes()); // dataoff
    buf.extend_from_slice(&u32::try_from(trie.len()).unwrap().to_le_bytes());
    buf.extend_from_slice(&trie);
    buf
}

#[test]
fn entry_point_note_for_abi_verifies_elf_macho_and_commit_hash_exports() {
    use std::path::Path;
    const GLOBAL_FUNC: u8 = (1 << 4) | 2;
    const GLOBAL_OBJ: u8 = (1 << 4) | 1;
    const LOCAL_FUNC: u8 = 2;

    let out = Path::new("my_ext.duckdb_extension");
    // ELF with one valid export plus symbols that must be filtered out:
    // undefined (shndx=0), non-text (GLOBAL_OBJ), local scope (LOCAL_FUNC),
    // and empty stem ("_init_c_api").
    let elf_v1 = minimal_elf64(&[
        ("my_ext_init_c_api", GLOBAL_FUNC, 1),
        ("undef_init_c_api", GLOBAL_FUNC, 0),
        ("obj_init_c_api", GLOBAL_OBJ, 1),
        ("local_init_c_api", LOCAL_FUNC, 1),
        ("_init_c_api", GLOBAL_FUNC, 1),
    ]);
    assert_eq!(
        entry::entry_point_note_for_abi(&elf_v1, out, "C_STRUCT", "v1.2.0"),
        None
    );
    // Filtered symbols must NOT appear as valid exports for any extension name.
    let wrong_name = entry::entry_point_note_for_abi(
        &elf_v1,
        Path::new("other.duckdb_extension"),
        "C_STRUCT",
        "v1.2.0",
    )
    .expect("other is not exported");
    assert!(
        wrong_name.starts_with("the input exports `my_ext_init_c_api`,"),
        "{wrong_name}"
    );
    assert!(!wrong_name.contains("`undef_init_c_api`"), "{wrong_name}");
    assert!(!wrong_name.contains("`obj_init_c_api`"), "{wrong_name}");
    assert!(!wrong_name.contains("`local_init_c_api`"), "{wrong_name}");
    assert!(!wrong_name.contains("`_init_c_api`"), "{wrong_name}");
    for ignored in ["undef", "obj", "local"] {
        assert!(
            entry::entry_point_note_for_abi(
                &elf_v1,
                Path::new(&format!("{ignored}.duckdb_extension")),
                "C_STRUCT",
                "v1.2.0",
            )
            .is_some(),
            "{ignored} must not count as a valid export"
        );
    }

    // Commit-hash C_STRUCT_UNSTABLE accepts either v1 or v2 matching export.
    assert_eq!(
        entry::entry_point_note_for_abi(&elf_v1, out, "C_STRUCT_UNSTABLE", "abcdef1234"),
        None
    );
    let elf_v2 = minimal_elf64(&[("my_ext_init_c_api_v2", GLOBAL_FUNC, 1)]);
    assert_eq!(
        entry::entry_point_note_for_abi(&elf_v2, out, "C_STRUCT_UNSTABLE", "abcdef1234"),
        None
    );
    // Mixed binary: v1 matches `my_ext` while v2 exports a different name; must still pass (`||`).
    let elf_mixed = minimal_elf64(&[
        ("my_ext_init_c_api", GLOBAL_FUNC, 1),
        ("other_init_c_api_v2", GLOBAL_FUNC, 1),
    ]);
    assert_eq!(
        entry::entry_point_note_for_abi(&elf_mixed, out, "C_STRUCT_UNSTABLE", "abcdef1234"),
        None
    );
    // Commit-hash mismatch reports the mismatched v2 or v1 symbol, or neither.
    let other_out = Path::new("other.duckdb_extension");
    let note_v2 =
        entry::entry_point_note_for_abi(&elf_v2, other_out, "C_STRUCT_UNSTABLE", "abcdef1234")
            .unwrap();
    assert!(note_v2.contains("`my_ext_init_c_api_v2`"), "{note_v2}");
    let note_v1 =
        entry::entry_point_note_for_abi(&elf_v1, other_out, "C_STRUCT_UNSTABLE", "abcdef1234")
            .unwrap();
    assert!(note_v1.contains("`my_ext_init_c_api`"), "{note_v1}");
    let elf_none = minimal_elf64(&[("unrelated", GLOBAL_FUNC, 1)]);
    let note_none =
        entry::entry_point_note_for_abi(&elf_none, out, "C_STRUCT_UNSTABLE", "abcdef1234").unwrap();
    assert!(note_none.contains("neither"), "{note_none}");
    let note_bad =
        entry::entry_point_note_for_abi(b"not-a-binary", out, "C_STRUCT_UNSTABLE", "abcdef1234")
            .unwrap();
    assert!(note_bad.contains("cannot verify exports"), "{note_bad}");

    // Mach-O strips leading `_` from export names.
    let macho = minimal_macho64("_my_ext_init_c_api");
    assert_eq!(
        entry::entry_point_note_for_abi(&macho, out, "C_STRUCT", "v1.2.0"),
        None
    );
}

#[test]
fn run_with_exercises_help_warnings_export_check_wasm_cpp_and_dump() {
    use std::ffi::OsString;
    let dir = tempfile::tempdir().expect("tempdir");
    let elf_ok = minimal_elf64(&[("demo_init_c_api", (1 << 4) | 2, 1)]);
    let elf_wrong = minimal_elf64(&[("other_init_c_api", (1 << 4) | 2, 1)]);
    let in_ok = dir.path().join("libdemo.so");
    let in_wrong = dir.path().join("libother.so");
    std::fs::write(&in_ok, &elf_ok).unwrap();
    std::fs::write(&in_wrong, &elf_wrong).unwrap();

    let args = |xs: &[&str]| -> Vec<OsString> { xs.iter().map(OsString::from).collect() };

    // --help prints usage.
    let (mut out, mut err) = (Vec::new(), Vec::new());
    super::run_with(&args(&["append_metadata", "--help"]), &mut out, &mut err).unwrap();
    assert!(String::from_utf8(out).unwrap().contains("--abi-type"));

    // Matching ELF + .duckdb_extension + --dump: no warnings, dumps fields.
    let out_ext = dir.path().join("demo.duckdb_extension");
    let (mut out, mut err) = (Vec::new(), Vec::new());
    super::run_with(
        &args(&[
            "append_metadata",
            in_ok.to_str().unwrap(),
            out_ext.to_str().unwrap(),
            "--platform",
            "linux_amd64",
            "--dump",
        ]),
        &mut out,
        &mut err,
    )
    .unwrap();
    let stdout = String::from_utf8(out).unwrap();
    let stderr = String::from_utf8(err).unwrap();
    assert!(stdout.contains("Metadata fields"), "{stdout}");
    assert!(stdout.contains("C_STRUCT"), "{stdout}");
    assert!(stderr.is_empty(), "expected no warnings, got: {stderr}");

    // Mismatched ELF + non-.duckdb_extension suffix: emits BOTH warnings.
    let out_bad_ext = dir.path().join("demo.bin");
    let (mut out, mut err) = (Vec::new(), Vec::new());
    super::run_with(
        &args(&[
            "append_metadata",
            in_wrong.to_str().unwrap(),
            out_bad_ext.to_str().unwrap(),
            "--platform",
            "linux_amd64",
        ]),
        &mut out,
        &mut err,
    )
    .unwrap();
    let stderr = String::from_utf8(err).unwrap();
    assert!(stderr.contains(".duckdb_extension suffix"), "{stderr}");
    assert!(stderr.contains("`other_init_c_api`"), "{stderr}");

    // CPP and --wasm skip entry-point export checks.
    let out_cpp = dir.path().join("cpp.duckdb_extension");
    let (mut out, mut err) = (Vec::new(), Vec::new());
    super::run_with(
        &args(&[
            "append_metadata",
            in_wrong.to_str().unwrap(),
            out_cpp.to_str().unwrap(),
            "--abi-type",
            "CPP",
            "--duckdb-version",
            "v1.5.6",
            "--platform",
            "linux_amd64",
        ]),
        &mut out,
        &mut err,
    )
    .unwrap();
    assert_eq!(String::from_utf8(err).unwrap(), "");

    let out_wasm = dir.path().join("w.duckdb_extension");
    let (mut out, mut err) = (Vec::new(), Vec::new());
    super::run_with(
        &args(&[
            "append_metadata",
            in_wrong.to_str().unwrap(),
            out_wasm.to_str().unwrap(),
            "--wasm",
            "--platform",
            "wasm_mvp",
        ]),
        &mut out,
        &mut err,
    )
    .unwrap();
    assert_eq!(String::from_utf8(err).unwrap(), "");
}
