// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>

//! CLI wrapper for `append_metadata` (implementation lives in
//! [`quack_rs_tools::append_metadata`]).

use std::process;

fn main() {
    if let Err(e) = quack_rs_tools::append_metadata::run() {
        eprintln!("error: {e}");
        process::exit(1);
    }
}
