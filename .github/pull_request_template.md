<!-- SPDX-License-Identifier: MIT -->

## Summary

<!-- What does this PR change and why? One paragraph is enough. -->

## Type of change

- [ ] Bug fix (non-breaking, fixes a specific issue)
- [ ] New feature (non-breaking, adds functionality)
- [ ] Breaking change (existing API changes or removals)
- [ ] Documentation update
- [ ] CI / tooling / dependency update
- [ ] Refactoring (no behaviour change)

## Checklist

### Code quality
- [ ] `cargo test --workspace --all-targets` passes, and `cargo test --workspace --doc --features duckdb-2-0` (doctests are not in `--all-targets`)
- [ ] The end-to-end tests pass against a real libduckdb (CONTRIBUTING, gate 2c) when the change touches `unsafe`, vectors, or function registration
- [ ] `cargo test --doc --manifest-path book/doctest/Cargo.toml` passes when the change touches `book/src/` or `README.md` (every Rust block there is compiled; gate 2c)
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes
- [ ] `cargo fmt` applied (no diff)
- [ ] `cargo doc --workspace --no-deps` builds without warnings
- [ ] All `unsafe` blocks have a `// SAFETY:` comment
- [ ] SPDX header on every new file
- [ ] No file grows past 500 lines without a reason (CONTRIBUTING's guideline, not a hard limit)

### Testing
- [ ] New code has tests
- [ ] `cargo mutants --file <changed-files>` shows zero surviving mutants

### Documentation
- [ ] Public API changes are documented in rustdoc
- [ ] `CHANGELOG.md` updated under `[Unreleased]` (for user-facing changes), and `scripts/sync-book-changelog.py` run so the book's copy matches
- [ ] Book (`book/src/`) updated if the change affects extension authors
- [ ] New FFI pitfall discovered → added to `LESSONS.md` and `book/src/reference/pitfalls.md`

### Safety (for changes touching `unsafe`)
- [ ] No new panics introduced in FFI callback paths
- [ ] No new paths that could cross the FFI boundary with an unwinding panic
- [ ] `#![deny(unsafe_op_in_unsafe_fn)]` remains satisfied
