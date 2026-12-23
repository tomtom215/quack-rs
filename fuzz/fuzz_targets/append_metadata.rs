// SPDX-License-Identifier: MIT
//! Fuzzes `append_metadata`'s input handling: the footer detector, the
//! entry-point string-table scan, the stamp round trip and the command-line
//! parser.
#![no_main]

use quack_rs_tools::append_metadata::{cli, entry, footer};

use libfuzzer_sys::fuzz_target;

// Read complete NUL-terminated fields independently of the scanner's
// substring search. Only the final ASCII identifier before the suffix counts.
fn expected_names<'a>(data: &'a [u8], suffix: &[u8]) -> Vec<&'a str> {
    let mut seen = std::collections::HashSet::new();
    data.split_inclusive(|&byte| byte == 0)
        .filter_map(|field| field.strip_suffix(suffix))
        .map(|prefix| {
            let name = prefix
                .rsplit(|byte| !byte.is_ascii_alphanumeric() && *byte != b'_')
                .next()
                .unwrap();
            std::str::from_utf8(name).expect("ASCII identifier")
        })
        .filter(|name| !name.is_empty() && seen.insert(*name))
        .collect()
}

fuzz_target!(|data: &[u8]| {
    // 1. Any bytes: the detector and the scan must return, and agree with themselves.
    if let Some(n) = footer::existing_stamp_len(data) {
        assert!(
            n == footer::METADATA_SIZE
                || n == footer::METADATA_SIZE + footer::WASM_SECTION_HEADER.len()
        );
        assert!(n <= data.len());
    }
    let names = entry::entry_point_names(data);
    let names_v2 = entry::entry_point_names_v2(data);
    assert_eq!(names, expected_names(data, b"_init_c_api\0"));
    assert_eq!(names_v2, expected_names(data, b"_init_c_api_v2\0"));
    let _ = entry::entry_point_note(data, std::path::Path::new("x.duckdb_extension"));

    // 2. Stamp round trip: a stamped file is recognised, with the length stamped.
    let block =
        footer::build_metadata("C_STRUCT", "v0.1.0", "v1.2.0", "linux_amd64").expect("valid");
    let mut stamped = data.to_vec();
    stamped.extend_from_slice(&block);
    // 534, not 512, when the payload itself ends in the 22-byte WebAssembly
    // section header (the detector reads that header as part of the stamp).
    match footer::existing_stamp_len(&stamped) {
        Some(n) if n == footer::METADATA_SIZE => {}
        Some(n) if n == footer::METADATA_SIZE + footer::WASM_SECTION_HEADER.len() => {
            assert!(data.ends_with(&footer::WASM_SECTION_HEADER));
        }
        other => panic!("a stamped file is not recognised as stamped: {other:?}"),
    }
    // The footer starts with NUL, which may complete a trailing symbol.
    // Every previously complete name must survive in first-seen order.
    let after = entry::entry_point_names(&stamped);
    let after_v2 = entry::entry_point_names_v2(&stamped);
    assert!(after.starts_with(&names));
    assert!(after_v2.starts_with(&names_v2));
    assert_eq!(after, expected_names(&stamped, b"_init_c_api\0"));
    assert_eq!(after_v2, expected_names(&stamped, b"_init_c_api_v2\0"));

    // 3. Arguments: NUL-separated strings from the input.
    let args: Vec<String> = String::from_utf8_lossy(data)
        .split('\0')
        .map(str::to_owned)
        .collect();
    let _ = cli::parse(&args);
});
