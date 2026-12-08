// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Property tests for `quack-rs-tools` text parsers and generators:
//! `validate_spdx_license`, `parse_description_yml`, and `generate_scaffold`'s escaping.

use proptest::prelude::*;
use quack_rs_tools::scaffold::{generate_scaffold, ScaffoldConfig};
use quack_rs_tools::validate::description_yml::parse_description_yml;
use quack_rs_tools::validate::validate_spdx_license;

// ─── validate_spdx_license ──────────────────────────────────────────────────

const IDS: &[&str] = &[
    "MIT",
    "Apache-2.0",
    "BSD-3-Clause",
    "GPL-3.0-only",
    "LGPL-2.1-or-later",
    "MPL-2.0",
    "ISC",
    "Unlicense",
    "LicenseRef-Internal",
];
const EXCEPTIONS: &[&str] = &["LLVM-exception", "Classpath-exception-2.0"];

#[derive(Debug, Clone)]
enum Expr {
    Id(&'static str, Option<&'static str>),
    And(Box<Self>, Box<Self>),
    Or(Box<Self>, Box<Self>),
    Paren(Box<Self>),
}

fn render(e: &Expr, out: &mut String) {
    match e {
        Expr::Id(id, exc) => {
            out.push_str(id);
            if let Some(x) = exc {
                out.push_str(" WITH ");
                out.push_str(x);
            }
        }
        Expr::And(a, b) | Expr::Or(a, b) => {
            let is_and = matches!(e, Expr::And(..));
            for (i, side) in [a, b].into_iter().enumerate() {
                if i == 1 {
                    out.push_str(if is_and { " AND " } else { " OR " });
                }
                let wrap = is_and && matches!(**side, Expr::Or(..));
                if wrap {
                    out.push('(');
                }
                render(side, out);
                if wrap {
                    out.push(')');
                }
            }
        }
        Expr::Paren(inner) => {
            out.push('(');
            render(inner, out);
            out.push(')');
        }
    }
}

fn expr() -> impl Strategy<Value = Expr> {
    let leaf = (
        prop::sample::select(IDS),
        prop::option::of(prop::sample::select(EXCEPTIONS)),
    )
        .prop_map(|(id, exc)| Expr::Id(id, exc));
    leaf.prop_recursive(5, 24, 2, |inner| {
        prop_oneof![
            (inner.clone(), inner.clone()).prop_map(|(a, b)| Expr::And(Box::new(a), Box::new(b))),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| Expr::Or(Box::new(a), Box::new(b))),
            inner.prop_map(|e| Expr::Paren(Box::new(e))),
        ]
    })
}

proptest! {
    #[test]
    fn every_expression_built_from_the_grammar_is_accepted(e in expr()) {
        let mut text = String::new();
        render(&e, &mut text);
        prop_assert!(validate_spdx_license(&text).is_ok(), "{}: {:?}", text, validate_spdx_license(&text));
    }

    #[test]
    fn a_stray_byte_makes_an_accepted_expression_unacceptable(
        e in expr(),
        at in 0_usize..200,
        junk in prop::sample::select(vec!['!', '"', '$', '*', ',', ';', '<', '=', '>', '?', '@', '\\', '^', '`', '{', '|', '}', '~']),
    ) {
        let mut text = String::new();
        render(&e, &mut text);
        let at = text.char_indices().nth(at % (text.chars().count() + 1)).map_or(text.len(), |(i, _)| i);
        text.insert(at, junk);
        prop_assert!(validate_spdx_license(&text).is_err(), "{:?} was accepted", text);
    }

    #[test]
    fn a_dangling_operator_is_refused(e in expr(), op in prop::sample::select(vec!["AND", "OR", "WITH"]), lead: bool) {
        let mut body = String::new();
        render(&e, &mut body);
        let text = if lead { format!("{op} {body}") } else { format!("{body} {op}") };
        prop_assert!(validate_spdx_license(&text).is_err(), "{:?} was accepted", text);
    }

    #[test]
    fn unbalanced_parentheses_are_refused(e in expr(), extra in 1_usize..4, open: bool) {
        let mut body = String::new();
        render(&e, &mut body);
        let text = if open {
            format!("{}{body}", "(".repeat(extra))
        } else {
            format!("{body}{}", ")".repeat(extra))
        };
        prop_assert!(validate_spdx_license(&text).is_err(), "{:?} was accepted", text);
    }
}

// ─── description.yml: double-quoted scalars and the scaffold ────────────────

fn yaml_dq(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || matches!(c, '\u{85}' | '\u{2028}' | '\u{2029}') => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn awkward_text() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        8 => "[a-zA-Z0-9 ]{1,6}",
        3 => prop::sample::select(vec![
            ": ", " #", "#", "'", "\"", "\\", "- ", "[", "]", "{", "}", "&", "*", "!", "|", ">",
            "%", "@", "`", ",", "?", "~", "\t", "\n", "\u{2028}", "\u{2029}", "\u{85}", "\u{e9}",
            "\u{65e5}", "\u{1f986}", "\u{200d}", "\u{feff}", "---", "...", "null", "true", "0.1",
        ]).prop_map(str::to_owned),
    ];
    prop::collection::vec(piece, 1..8).prop_map(|v| v.concat())
}

proptest! {
    #[test]
    fn double_quoted_scalars_decode_to_what_was_encoded(text in awkward_text(), who in awkward_text()) {
        prop_assume!(!text.trim().is_empty() && !who.trim().is_empty());
        let yml = format!(
            "extension:\n  name: my_ext\n  description: {}\n  version: 0.1.0\n  language: Rust\n  \
             build: cargo\n  license: MIT\n  maintainers:\n    - {}\nrepo:\n  github: a/b\n  \
             ref: 4f1c2e9a7b3d5c8e1f0a2b4c6d8e0f1a3b5c7d9e\n",
            yaml_dq(&text),
            yaml_dq(&who),
        );
        let parsed = parse_description_yml(&yml);
        prop_assert!(parsed.is_ok(), "{:?}\n{}", parsed.err().map(|e| e.to_string()), yml);
        let parsed = parsed.unwrap();
        prop_assert_eq!(parsed.description, text);
        prop_assert_eq!(parsed.maintainers, vec![who.trim().to_string()]);
    }

    #[test]
    fn scaffold_free_text_survives_into_the_generated_files(text in awkward_text(), who in awkward_text()) {
        let config = ScaffoldConfig {
            name: "my_ext".to_string(),
            description: text.clone(),
            maintainer: who.clone(),
            github_repo: "janedoe/duckdb-my-ext".to_string(),
            ..ScaffoldConfig::default()
        };
        let Ok(files) = generate_scaffold(&config) else {
            return Ok(());
        };
        let file = |path: &str| files.iter().find(|f| f.path == path).expect(path).content.clone();
        let yml = file("description.yml");
        let parsed = parse_description_yml(&yml);
        prop_assert!(parsed.is_ok(), "{:?}\n{}", parsed.err().map(|e| e.to_string()), yml);
        let parsed = parsed.unwrap();
        prop_assert_eq!(&parsed.description, &text, "{}", yml);
        prop_assert_eq!(&parsed.maintainers, &[who], "{}", yml);

        let lib = file("src/lib.rs");
        let header: Vec<&str> = lib
            .split('\n')
            .take_while(|line| !line.starts_with("use "))
            .filter(|line| !line.is_empty())
            .collect();
        prop_assert!(header.iter().all(|l| l.starts_with("//!")), "{:?}\n{}", text, lib);
        prop_assert!(!lib.contains('\r'), "{:?}", text);
    }
}
