// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>

//! Append a `DuckDB` extension metadata footer to a compiled `.so` / `.dylib` /
//! `.dll` / `.wasm` binary, producing a stamped `.duckdb_extension` file.
//!
//! Exposed as a library module so both the `append_metadata` binary and fuzz
//! targets share the exact same parser, entry-point scanner, and footer writer.

#[allow(
    missing_docs,
    reason = "CLI internals exposed for binary and fuzz targets"
)]
pub mod cli;
#[allow(
    missing_docs,
    reason = "Binary scanner internals exposed for fuzz targets"
)]
pub mod entry;
#[allow(
    missing_docs,
    reason = "Footer serializer internals exposed for fuzz targets"
)]
pub mod footer;
#[allow(missing_docs, reason = "Atomic I/O helpers exposed for CLI and tests")]
pub mod output;

use cli::{Args, Command};
use footer::{build_metadata, existing_stamp_len, WASM_SECTION_HEADER};

/// Produces the stamped file bytes and 512-byte metadata footer from `data`.
///
/// # Errors
///
/// Fails when there is no input payload, a field does not fit, or when `data` already ends in a footer and
/// `args.replace` is not set.
pub fn stamp(
    mut data: Vec<u8>,
    args: &Args,
) -> Result<(Vec<u8>, [u8; footer::METADATA_SIZE]), String> {
    if let Some(len) = existing_stamp_len(&data) {
        if !args.replace {
            return Err(format!(
                "{} already ends in a DuckDB metadata footer; pass --replace to overwrite it",
                args.input.display()
            ));
        }
        data.truncate(data.len() - len);
    }
    if data.is_empty() {
        return Err(format!(
            "{}: empty input, expected a compiled library",
            args.input.display()
        ));
    }
    let metadata = build_metadata(
        &args.abi_type,
        &args.extension_version,
        &args.duckdb_version,
        &args.platform,
    )?;
    if args.wasm {
        data.extend_from_slice(&WASM_SECTION_HEADER);
    }
    data.extend_from_slice(&metadata);
    Ok((data, metadata))
}

/// Runs the `append_metadata` CLI using the current process arguments.
///
/// # Errors
///
/// Returns a human-readable error message on invalid CLI arguments or I/O
/// failure.
pub fn run() -> Result<(), String> {
    let raw: Vec<std::ffi::OsString> = std::env::args_os().collect();
    run_with(&raw, &mut std::io::stdout(), &mut std::io::stderr())
}

pub(super) fn run_with(
    raw: &[std::ffi::OsString],
    out: &mut impl std::io::Write,
    err: &mut impl std::io::Write,
) -> Result<(), String> {
    let prog = raw.first().map_or_else(
        || "append_metadata".into(),
        |p| p.to_string_lossy().into_owned(),
    );
    let prog = prog.as_str();
    let args = match cli::parse(raw.get(1..).unwrap_or_default()) {
        Ok(Command::Help) => {
            let _ = writeln!(out, "{}", cli::help(prog));
            return Ok(());
        }
        Ok(Command::Run(args)) => args,
        Err(e) => return Err(format!("{e}\n\nRun `{prog} --help` for usage.")),
    };
    let so_data = output::read_input(&args.input)?;
    let (stamped, metadata) = stamp(so_data, &args)?;

    for warning in &args.warnings {
        let _ = writeln!(err, "warning: {warning}");
    }
    if args
        .output
        .extension()
        .is_none_or(|ext| ext != "duckdb_extension")
    {
        let _ = writeln!(
            err,
            "warning: DuckDB expects a .duckdb_extension suffix for LOAD"
        );
    }
    if args.abi_type != "CPP" && !args.wasm {
        let payload = &stamped[..stamped.len() - footer::METADATA_SIZE];
        if let Some(note) = entry::entry_point_note_for_abi(
            payload,
            &args.output,
            &args.abi_type,
            &args.duckdb_version,
        ) {
            let _ = writeln!(err, "warning: {note}");
        }
    }

    output::write_atomically(&args.output, &stamped)?;

    let _ = writeln!(
        out,
        "Written {} bytes → {} ({} for {})",
        stamped.len(),
        args.output.display(),
        args.abi_type,
        args.platform
    );

    if args.dump {
        let _ = footer::dump_fields_to(&metadata, out);
    }

    Ok(())
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_output;
