// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>

//! The entry-point symbol `DuckDB` looks for.
//!
//! `DuckDB` takes the extension's name from the *file name* and, for a C API
//! extension, calls the symbol `<name>_init_c_api`. A library that exports
//! `a_init_c_api` stamped into `b.duckdb_extension` stamps without complaint
//! and then fails at `LOAD` with `did not contain function "b_init_c_api"`.
//!
//! The name is `FileSystem::ExtractBaseName` of the path, lowercased
//! (`extension_load.cpp`, 1.5.6 and 2.0.0): the file name up to its first
//! `.`. A Mach-O symbol table spells the C symbol with a leading `_`.

use std::path::Path;

/// The suffix of the C API v1 entry point symbol `DuckDB` calls, with the NUL
/// that ends it in the string table of an ELF, Mach-O or PE file.
const ENTRY_SUFFIX: &[u8] = b"_init_c_api\0";

/// The suffix of the C API v2 entry point symbol `DuckDB` 2.x calls for
/// `C_STRUCT_UNSTABLE` extensions.
const ENTRY_SUFFIX_V2: &[u8] = b"_init_c_api_v2\0";

/// The extension name `DuckDB` derives from `output`: its file name up to the
/// first `.`, lowercased, as `ExtractBaseName` and `StringUtil::Lower` make it.
pub fn extension_name(output: &Path) -> Option<String> {
    let name = output.file_name()?.to_str()?;
    let stem = name.split('.').next().unwrap_or(name);
    (!stem.is_empty()).then(|| stem.to_lowercase())
}

/// Every `X` for which `data` holds the NUL-terminated string `X<suffix>`,
/// in first-seen order and without repeats. These strings do not prove export visibility.
fn entry_point_names_with_suffix(data: &[u8], suffix: &[u8]) -> Vec<String> {
    let mut names = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut from = 0;
    while let Some(at) = find(&data[from..], suffix) {
        let end = from + at;
        let start = data[..end]
            .iter()
            .rposition(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
            .map_or(0, |p| p + 1);
        if let Ok(name) = std::str::from_utf8(&data[start..end]) {
            if !name.is_empty() && seen.insert(name) {
                names.push(name.to_owned());
            }
        }
        let Some(next) = end.checked_add(suffix.len()) else {
            break;
        };
        from = next;
    }
    names
}

/// Every `X` for which `data` holds the NUL-terminated string `X_init_c_api`,
/// in first-seen order and without repeats. These strings do not prove export visibility.
///
/// `X_init_c_api_v2` (the C API v2 entry point) does not count: its string
/// continues past `_init_c_api`, so the NUL does not follow.
pub fn entry_point_names(data: &[u8]) -> Vec<String> {
    entry_point_names_with_suffix(data, ENTRY_SUFFIX)
}

/// Every `X` for which `data` holds the NUL-terminated string `X_init_c_api_v2`,
/// in first-seen order and without repeats. These strings do not prove export visibility.
pub fn entry_point_names_v2(data: &[u8]) -> Vec<String> {
    entry_point_names_with_suffix(data, ENTRY_SUFFIX_V2)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// What to tell the user about the C API v1 entry point of `data` stamped as
/// `output`, or `None` when it is as `DuckDB` will look for it.
///
/// A note, not an error: stamping to a temporary name and renaming is ordinary,
/// and a file name is all `DuckDB` goes by.
pub fn entry_point_note(data: &[u8], output: &Path) -> Option<String> {
    entry_point_note_for_version(data, output, false)
}

/// What to tell the user about the entry point (`_init_c_api` for V1, or
/// `_init_c_api_v2` when `is_v2` is `true`) of `data` stamped as `output`, or
/// `None` when it matches what `DuckDB` will look for.
pub fn entry_point_note_for_version(data: &[u8], output: &Path, is_v2: bool) -> Option<String> {
    let expected = extension_name(output)?;
    let suffix_str = if is_v2 {
        "_init_c_api_v2"
    } else {
        "_init_c_api"
    };
    match exported_names(data, suffix_str) {
        Ok(found) => export_note(&found, &expected, suffix_str, output),
        Err(e) => Some(format!("cannot verify exports for `{expected}{suffix_str}`: {e}. Stamping only adds metadata and does not prove loadability.")),
    }
}

/// Verifies entry-point exports for the requested ABI and `DuckDB` target.
///
/// Aware of commit-hash `C_STRUCT_UNSTABLE` targets (`MED-12`): a dev commit
/// hash may target either `DuckDB` 1.x (`<name>_init_c_api`) or `DuckDB` 2.x
/// (`<name>_init_c_api_v2`), so either matching export suppresses the warning.
pub fn entry_point_note_for_abi(
    data: &[u8],
    output: &Path,
    abi_type: &str,
    duckdb_version: &str,
) -> Option<String> {
    if super::cli::is_commit_hash_unstable(abi_type, duckdb_version) {
        let expected = extension_name(output)?;
        match (
            exported_names(data, "_init_c_api_v2"),
            exported_names(data, "_init_c_api"),
        ) {
            (Ok(v2), Ok(v1)) => {
                if v2.iter().any(|n| n == &expected) || v1.iter().any(|n| n == &expected) {
                    return None;
                }
                if !v2.is_empty() {
                    return export_note(&v2, &expected, "_init_c_api_v2", output);
                }
                if !v1.is_empty() {
                    return export_note(&v1, &expected, "_init_c_api", output);
                }
                return Some(format!(
                    "the input exports neither `{expected}_init_c_api_v2` nor \
                     `{expected}_init_c_api`, so DuckDB cannot load it as `{expected}`"
                ));
            }
            (Err(e), _) | (_, Err(e)) => {
                return Some(format!(
                    "cannot verify exports for `{expected}_init_c_api[_v2]`: {e}. \
                     Stamping only adds metadata and does not prove loadability."
                ));
            }
        }
    }
    let is_v2 = super::cli::uses_v2_entry_point(abi_type, duckdb_version);
    entry_point_note_for_version(data, output, is_v2)
}

fn exported_names(data: &[u8], suffix: &str) -> Result<Vec<String>, String> {
    use object::{BinaryFormat, Object, ObjectSymbol, SymbolKind, SymbolScope};
    let file =
        object::File::parse(data).map_err(|e| format!("unsupported or malformed binary ({e})"))?;
    let mut names = Vec::new();
    let macho = file.format() == BinaryFormat::MachO;
    let mut record = |raw: &[u8]| {
        if let Ok(symbol) = std::str::from_utf8(raw) {
            let symbol = if macho {
                symbol.strip_prefix('_').unwrap_or(symbol)
            } else {
                symbol
            };
            if let Some(name) = symbol.strip_suffix(suffix).filter(|s| !s.is_empty()) {
                names.push(name.to_owned());
            }
        }
    };
    match file.format() {
        BinaryFormat::Elf => {
            for symbol in file.dynamic_symbols() {
                if symbol.scope() == SymbolScope::Dynamic
                    && symbol.kind() == SymbolKind::Text
                    && symbol.is_definition()
                {
                    record(symbol.name_bytes().map_err(|e| e.to_string())?);
                }
            }
        }
        BinaryFormat::MachO | BinaryFormat::Pe => {
            for export in file.exports().map_err(|e| e.to_string())? {
                let export = export.map_err(|e| e.to_string())?;
                if let object::read::NameOrOrdinal::Name(name) = export.name() {
                    record(name);
                }
            }
        }
        _ => return Err("unsupported binary format".into()),
    }
    names.sort_unstable();
    names.dedup();
    Ok(names)
}

pub(super) fn export_note(
    found: &[String],
    expected: &str,
    suffix_str: &str,
    output: &Path,
) -> Option<String> {
    if found.iter().any(|name| name == expected) {
        return None;
    }
    Some(if found.is_empty() {
        format!(
            "the input exports no `<name>{suffix_str}` symbol, so DuckDB cannot load it as \
             `{expected}`: check that the crate builds a cdylib and that the entry point's \
             name is `{expected}{suffix_str}`"
        )
    } else {
        let list = found
            .iter()
            .map(|n| format!("`{n}{suffix_str}`"))
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "the input exports {list}, but DuckDB takes the extension name from the file \
             name and will look for `{expected}{suffix_str}` in `{}`: LOAD fails with \
             \"did not contain function\" unless the file is named `{}.duckdb_extension`",
            output.display(),
            found[0]
        )
    })
}
