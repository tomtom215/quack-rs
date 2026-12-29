// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

use std::ffi::OsString;
use std::path::PathBuf;

use super::*;
use cli::Args;

const REQUIRED: &str = "--description Demo --maintainer Jane --github-repo jane/demo";

fn argv(s: &str) -> Vec<OsString> {
    s.split_whitespace().map(OsString::from).collect()
}

fn parse_ok(s: &str) -> Args {
    match cli::parse(&argv(s)) {
        Ok(Command::Run(args)) => *args,
        other => panic!("{s}: {other:?}"),
    }
}

fn parse_err(s: &str) -> String {
    match cli::parse(&argv(s)) {
        Err(e) => e,
        other => panic!("{s} must be rejected, got {other:?}"),
    }
}

#[test]
fn defaults_are_the_library_defaults() {
    let args = parse_ok(&format!("demo {REQUIRED}"));
    let defaults = ScaffoldConfig::default();
    let config = &args.config;
    assert_eq!(config.name, "demo");
    assert_eq!(config.description, "Demo");
    assert_eq!(config.maintainer, "Jane");
    assert_eq!(config.github_repo, "jane/demo");
    assert_eq!(config.version, defaults.version);
    assert_eq!(config.license, defaults.license);
    assert_eq!(config.excluded_platforms, defaults.excluded_platforms);
    assert_eq!(config.target_duckdb_version, defaults.target_duckdb_version);
    assert!(!config.use_unstable_c_api);
    assert_eq!(config.git_ref, defaults.git_ref);
    assert_eq!(args.dir, PathBuf::from("demo"));
    assert!(!args.force);
}

#[test]
fn every_config_field_has_a_flag() {
    let args = parse_ok(&format!(
        "demo {REQUIRED} --version 1.2.3 --license=Apache-2.0 \
         --excluded-platforms wasm_mvp,windows_amd64_mingw --target-duckdb-version v1.5.5 \
         --unstable-c-api --git-ref 0123abc --dir out/x --force"
    ));
    let config = &args.config;
    assert_eq!(config.version, "1.2.3");
    assert_eq!(config.license, "Apache-2.0");
    assert_eq!(
        config.excluded_platforms,
        ["wasm_mvp", "windows_amd64_mingw"]
    );
    assert_eq!(config.target_duckdb_version, "v1.5.5");
    assert!(config.use_unstable_c_api);
    assert_eq!(config.git_ref, "0123abc");
    assert_eq!(args.dir, PathBuf::from("out/x"));
    assert!(args.force);
}

#[test]
fn excluded_platforms_take_either_separator_and_an_empty_list() {
    let args = parse_ok(&format!(
        "demo {REQUIRED} --excluded-platforms=wasm_mvp;;wasm_eh,"
    ));
    assert_eq!(args.config.excluded_platforms, ["wasm_mvp", "wasm_eh"]);
    let args = parse_ok(&format!("demo {REQUIRED} --excluded-platforms="));
    assert_eq!(args.config.excluded_platforms, Vec::<String>::new());
}

#[test]
fn values_with_spaces_and_dashes_survive() {
    let mut raw = argv("demo --maintainer Jane --github-repo jane/demo");
    raw.push("--description".into());
    raw.push("Fast analytics: sums, counts".into());
    raw.push("--license=-weird".into());
    let Ok(Command::Run(args)) = cli::parse(&raw) else {
        panic!("parse failed");
    };
    assert_eq!(args.config.description, "Fast analytics: sums, counts");
    assert_eq!(args.config.license, "-weird");
}

#[test]
fn help_wins() {
    assert!(matches!(cli::parse(&argv("--help")), Ok(Command::Help)));
    assert!(matches!(cli::parse(&argv("demo -h")), Ok(Command::Help)));
}

#[test]
fn bad_command_lines_are_refused_with_the_reason() {
    for (line, reason) in [
        ("", "<name>"),
        (
            "demo --maintainer Jane --github-repo jane/demo",
            "--description is required",
        ),
        (
            "demo --description D --github-repo jane/demo",
            "--maintainer is required",
        ),
        (
            "demo --description D --maintainer Jane",
            "--github-repo is required",
        ),
        ("demo other --description D", "expected one <name>"),
        ("demo --frobnicate", "unknown flag: --frobnicate"),
        ("demo --license", "--license requires a value"),
        ("demo --license --force", "requires a value, got the flag"),
        ("demo --version 1 --version 2", "given more than once"),
        ("demo --force=yes", "takes no value"),
        ("demo --dir", "--dir requires a value"),
        ("demo --dir a --dir b", "--dir given more than once"),
    ] {
        let err = parse_err(line);
        assert!(err.contains(reason), "{line:?}: {err}");
    }
}

/// HARDEN-4's lesson for this binary: `std::env::args` panics on a non-UTF-8
/// argument. Only `--dir PATH` can be one.
#[cfg(unix)]
#[test]
fn a_non_utf8_argument_is_an_error_and_a_non_utf8_dir_is_a_path() {
    use std::os::unix::ffi::OsStringExt;
    let bad = OsString::from_vec(vec![b'd', 0xff]);
    let err = match cli::parse(std::slice::from_ref(&bad)) {
        Err(e) => e,
        other => panic!("{other:?}"),
    };
    assert!(err.contains("not valid UTF-8"), "{err}");

    let mut raw = argv(&format!("demo {REQUIRED} --dir"));
    raw.push(bad.clone());
    let Ok(Command::Run(args)) = cli::parse(&raw) else {
        panic!("parse failed");
    };
    assert_eq!(args.dir, PathBuf::from(bad));
}

#[test]
fn shell_words_are_quoted_only_when_needed() {
    assert_eq!(shell_word("my_ext"), "my_ext");
    assert_eq!(shell_word("../out/my-ext"), "../out/my-ext");
    assert_eq!(shell_word("my ext"), "'my ext'");
    assert_eq!(shell_word("it's"), "'it'\\''s'");
    assert_eq!(shell_word(""), "''");
}

#[test]
fn next_steps_name_the_submodule_branch_and_the_stamp() {
    let args = parse_ok(&format!("demo {REQUIRED} --version 0.3.0"));
    let scaffold = generate_scaffold_with_warnings(&args.config).unwrap();
    let text = next_steps(&args.config, &args.dir, &scaffold.files);
    assert!(text.contains(
        "git submodule add -b v2.0-cyanoptera https://github.com/duckdb/extension-ci-tools.git \
         extension-ci-tools"
    ), "{text}");
    let library = format!(
        "target/release/{}demo{}",
        std::env::consts::DLL_PREFIX,
        std::env::consts::DLL_SUFFIX
    );
    assert!(
        text.contains(&format!(
            "append_metadata {library} build/release/demo.duckdb_extension --abi-type C_STRUCT \
         --extension-version v0.3.0 --duckdb-version v1.2.0"
        )),
        "{text}"
    );

    let args = parse_ok(&format!(
        "demo {REQUIRED} --unstable-c-api --target-duckdb-version v1.5.5"
    ));
    let scaffold = generate_scaffold_with_warnings(&args.config).unwrap();
    let text = next_steps(&args.config, &args.dir, &scaffold.files);
    assert!(text.contains("git submodule add -b v1.5.5 "), "{text}");
    assert!(
        text.contains(
            "--abi-type C_STRUCT_UNSTABLE --extension-version v0.1.0 --duckdb-version v1.5.5"
        ),
        "{text}"
    );
}

#[test]
fn med14_cli_supports_double_dash_and_duckdb_2_0_and_capi_v2_flags() {
    let args = parse_ok(&format!("{REQUIRED} -- demo"));
    assert_eq!(args.config.name, "demo");

    let args_2_0 = parse_ok(&format!("demo {REQUIRED} --duckdb-2-0"));
    assert!(args_2_0.config.use_duckdb_2_0);
    assert_eq!(
        args_2_0.config.target_duckdb_version,
        quack_rs::DUCKDB_API_VERSION_1_5_6
    );
    assert!(generate_scaffold_with_warnings(&args_2_0.config).is_ok());

    let args_v2 = parse_ok(&format!("demo {REQUIRED} --capi-v2-unstable"));
    assert!(args_v2.config.use_c_api_v2);
    assert_eq!(
        args_v2.config.target_duckdb_version,
        quack_rs_tools::scaffold::DISTRIBUTION_DUCKDB_VERSION
    );
    let scaffold = generate_scaffold_with_warnings(&args_v2.config).unwrap();
    let text = next_steps(&args_v2.config, &args_v2.dir, &scaffold.files);
    assert!(text.contains("--abi-type C_STRUCT_UNSTABLE"), "{text}");

    // `cli::help` includes program name and flags.
    let help = cli::help("quack_scaffold");
    assert!(
        help.contains("quack_scaffold") && help.contains("--duckdb-2-0"),
        "{help}"
    );

    // Non-`--` positional containing `=` is kept intact as `<name>`, and bare `-` is
    // treated as a positional rather than an unknown flag.
    let eq_name = parse_ok(&format!("a=b {REQUIRED}"));
    assert_eq!(eq_name.config.name, "a=b");
    let dash_name = parse_ok(&format!("- {REQUIRED}"));
    assert_eq!(dash_name.config.name, "-");

    // `--version` missing value gives the Cargo-package hint.
    let ver_err = parse_err(&format!("demo {REQUIRED} --version"));
    assert!(ver_err.contains("Cargo package"), "{ver_err}");
}

#[test]
fn write_project_and_helpers_enforce_safety_atomicity_and_overwrites() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let mk_file = |p: &str, c: &str| GeneratedFile {
        path: p.to_string(),
        content: c.to_string(),
    };

    // 1. Fresh non-existent directory succeeds (exercises NotFound on dir and files).
    let fresh = tmp.path().join("fresh_proj");
    let files = vec![
        mk_file("Cargo.toml", "v1"),
        mk_file("src/lib.rs", "fn a() {}"),
        mk_file("src/sub/mod.rs", "pub mod x;"),
    ];
    write::write_project(&fresh, &files, false).unwrap();
    assert_eq!(
        std::fs::read_to_string(fresh.join("Cargo.toml")).unwrap(),
        "v1"
    );
    assert_eq!(
        std::fs::read_to_string(fresh.join("src/sub/mod.rs")).unwrap(),
        "pub mod x;"
    );

    // 2. Target `dir` is a regular file -> refused.
    let not_a_dir = tmp.path().join("regular_file");
    std::fs::write(&not_a_dir, b"x").unwrap();
    let err = write::write_project(&not_a_dir, &files, false).unwrap_err();
    assert!(err.contains("not a directory"), "{err}");

    // 3. Target file path is an existing directory -> refused BEFORE writing any earlier file.
    let dir_collision = tmp.path().join("dir_collision");
    std::fs::create_dir_all(dir_collision.join("Cargo.toml")).unwrap();
    let two_files = vec![mk_file("first.txt", "nope"), mk_file("Cargo.toml", "v1")];
    let err = write::write_project(&dir_collision, &two_files, true).unwrap_err();
    assert!(err.contains("is a directory"), "{err}");
    assert!(
        !dir_collision.join("first.txt").exists(),
        "pre-check must refuse before writing earlier files"
    );

    // 4. Existing files without force: exact NAMED (5) omits "and N more"; 6 includes "and 1 more".
    let five_dir = tmp.path().join("five");
    let six_files: Vec<_> = (0..6)
        .map(|i| mk_file(&format!("f{i}.txt"), "old"))
        .collect();
    write::write_project(&five_dir, &six_files[..5], false).unwrap();
    let err5 = write::write_project(&five_dir, &six_files[..5], false).unwrap_err();
    assert!(
        err5.contains("already has") && !err5.contains("more"),
        "{err5}"
    );
    std::fs::write(five_dir.join("f5.txt"), "old").unwrap();
    let err6 = write::write_project(&five_dir, &six_files, false).unwrap_err();
    assert!(err6.contains("and 1 more"), "{err6}");

    // 5. Force overwrite replaces existing files and retries past a colliding temp file.
    let pid = std::process::id();
    let colliding_tmp = fresh.join(format!(".quack_scaffold_tmp_{pid}_0_0"));
    std::fs::write(&colliding_tmp, b"busy").unwrap();
    let updated = vec![mk_file("Cargo.toml", "v2"), mk_file("new.txt", "added")];
    write::write_project(&fresh, &updated, true).unwrap();
    assert_eq!(
        std::fs::read_to_string(fresh.join("Cargo.toml")).unwrap(),
        "v2"
    );
    assert_eq!(
        std::fs::read_to_string(fresh.join("new.txt")).unwrap(),
        "added"
    );
    assert!(
        colliding_tmp.exists(),
        "colliding sibling must not be clobbered"
    );
}

#[test]
fn write_helpers_refuse_dirs_symlinks_and_io_errors() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let fresh = tmp.path().join("fresh_proj");
    std::fs::create_dir(&fresh).unwrap();
    std::fs::write(fresh.join("Cargo.toml"), b"v2").unwrap();
    let not_a_dir = tmp.path().join("regular_file");
    std::fs::write(&not_a_dir, b"x").unwrap();

    // 6. Direct `write_file_safely` checks: !force refuses existing file, force refuses dir,
    //    force creates missing file cleanly, and non-NotFound error propagates.
    assert!(write::write_file_safely(&fresh.join("Cargo.toml"), b"x", false, 99).is_err());
    let sub_dir = fresh.join("a_dir");
    std::fs::create_dir(&sub_dir).unwrap();
    assert!(write::write_file_safely(&sub_dir, b"x", true, 99)
        .unwrap_err()
        .contains("is a directory"));
    let brand_new = fresh.join("brand_new.txt");
    write::write_file_safely(&brand_new, b"ok", true, 99).unwrap();
    assert_eq!(std::fs::read_to_string(&brand_new).unwrap(), "ok");

    // 7. `ensure_parent_dirs` refuses when an intermediate component is a regular file.
    let blocked = tmp.path().join("blocked");
    std::fs::create_dir(&blocked).unwrap();
    std::fs::write(blocked.join("src"), b"not a dir").unwrap();
    let err = write::ensure_parent_dirs(&blocked, "src/lib.rs").unwrap_err();
    assert!(err.contains("not a directory"), "{err}");

    // 8. Non-NotFound / non-AlreadyExists error handling in `write_project`, `check_inside`,
    //    `ensure_parent_dirs`, and `write_file_safely`.
    let enotdir_err = write::check_inside(&blocked, "src/child.rs").unwrap_err();
    assert!(enotdir_err.contains("cannot use"), "{enotdir_err}");
    // Empty file list ensures line 38's `NotFound` guard is tested directly (not via check_inside).
    let bad_dir_err = write::write_project(&not_a_dir.join("child"), &[], false).unwrap_err();
    assert!(bad_dir_err.contains("cannot use"), "{bad_dir_err}");
    // Non-existent parent directory triggers ENOENT (not AlreadyExists) in write_file_safely.
    let missing_parent_err =
        write::write_file_safely(&tmp.path().join("no_such_dir/file.txt"), b"x", true, 1)
            .unwrap_err();
    assert!(
        missing_parent_err.contains("cannot create temporary file"),
        "{missing_parent_err}"
    );
    // Nested missing intermediate dir fails `create_dir` with ENOENT (not AlreadyExists) if
    // parent is a regular file: use `blocked/src` as `dir`? `create_dir_all` fails first; use
    // read-only directory on Unix to hit `create_dir` EACCES directly.

    // 9. Symlink and read-only checks (Unix).
    #[cfg(unix)]
    {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let ro_dir = tmp.path().join("readonly");
        std::fs::create_dir(&ro_dir).unwrap();
        std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let ro_err = write::ensure_parent_dirs(&ro_dir, "sub/lib.rs").unwrap_err();
        std::fs::set_permissions(&ro_dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(ro_err.contains("cannot create"), "{ro_err}");

        let sym_root = tmp.path().join("sym_root");
        std::fs::create_dir(&sym_root).unwrap();
        let outside = tmp.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let link_dir = sym_root.join("src");
        symlink(&outside, &link_dir).unwrap();

        assert!(write::check_inside(&sym_root, "src/lib.rs")
            .unwrap_err()
            .contains("symbolic link"));
        let sym_files = [GeneratedFile {
            path: "src/lib.rs".to_string(),
            content: "fn a() {}".to_string(),
        }];
        assert!(write::write_project(&sym_root, &sym_files, true)
            .unwrap_err()
            .contains("symbolic link"));
        assert!(write::ensure_parent_dirs(&sym_root, "src/lib.rs")
            .unwrap_err()
            .contains("symbolic link"));

        let link_file = sym_root.join("Cargo.toml");
        symlink(outside.join("target.toml"), &link_file).unwrap();
        assert!(write::write_file_safely(&link_file, b"x", true, 5)
            .unwrap_err()
            .contains("symbolic link"));
    }
}

#[test]
fn run_with_handles_help_errors_warnings_and_scaffolding() {
    use std::ffi::OsString;
    let args = |xs: &[&str]| -> Vec<OsString> { xs.iter().map(OsString::from).collect() };

    let (mut out, mut err) = (Vec::new(), Vec::new());
    run_with(&args(&["quack_scaffold", "--help"]), &mut out, &mut err).unwrap();
    assert!(String::from_utf8(out).unwrap().contains("quack_scaffold"));

    let (mut out, mut err) = (Vec::new(), Vec::new());
    let parse_e = run_with(&args(&["quack_scaffold"]), &mut out, &mut err).unwrap_err();
    assert!(parse_e.contains("--help"), "{parse_e}");

    let tmp = tempfile::tempdir().expect("tempdir");
    let target = tmp.path().join("out_ext");
    let (mut out, mut err) = (Vec::new(), Vec::new());
    run_with(
        &args(&[
            "quack_scaffold",
            "demo",
            "--description",
            "Demo ext",
            "--maintainer",
            "Jane Doe",
            "--github-repo",
            "janedoe/duckdb-demo",
            "--capi-v2-unstable",
            "--dir",
            target.to_str().unwrap(),
        ]),
        &mut out,
        &mut err,
    )
    .unwrap();
    assert!(target.join("Cargo.toml").exists());
    assert!(String::from_utf8(out).unwrap().contains("Next steps:"));
    assert!(String::from_utf8(err).unwrap().contains("warning:"));
}
