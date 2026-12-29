# Summary

[Introduction](introduction.md)

---

# Getting Started

- [Quick Start](getting-started/quick-start.md)
- [Installation](getting-started/installation.md)
  - [Upgrading from 0.16 to 0.18](getting-started/upgrading-0-18.md)
  - [Upgrading from 0.18 to 0.20](getting-started/upgrading-0-20.md)
  - [Upgrading from 0.20 to 0.22](getting-started/upgrading-0-22.md)
- [Your First Extension](getting-started/first-extension.md)
- [Project Scaffold](getting-started/scaffold.md)

# Core Concepts

- [Extension Anatomy](concepts/anatomy.md)
- [The Entry Point](concepts/entry-point.md)
- [Error Handling](concepts/errors.md)
- [Type System](concepts/types.md)
- [ABI Compatibility](concepts/abi.md)

# Writing Functions

- [Panic-Safe Callbacks](functions/panic-safe-callbacks.md)
- [Scalar Functions](functions/scalar.md)
- [Aggregate Functions](functions/aggregate.md)
  - [Aggregate State](functions/aggregate-state.md)
  - [Overloading with Function Sets](functions/aggregate-sets.md)
- [Table Functions](functions/table-functions.md)
- [Replacement Scans](functions/replacement-scan.md)
- [Cast Functions](functions/cast-functions.md)
- [NULL Handling in Functions](functions/null-handling.md)
- [SQL Macros](functions/sql-macros.md)
- [Copy Functions](functions/copy-functions.md)

# Working with Data

- [Reading & Writing Vectors](data/vectors.md)
- [Values & Parameter Extraction](data/values-and-parameters.md)
- [Complex Types (STRUCT, LIST, MAP)](data/complex-types.md)
- [NULL Handling & Strings](data/nulls-and-strings.md)
- [INTERVAL Type](data/intervals.md)
- [Dates, Times and Timestamps](data/dates-and-times.md)
- [Numbers: What Is Checked](data/numbers.md)
- [Running SQL from an Extension](data/running-sql.md)
- [Bulk Appender](data/appender.md)
- [Table Metadata](data/table-description.md)

# DuckDB 1.5+ APIs

- [Config Options](duckdb-1-5/config-options.md)
- [Catalog & Client Context](duckdb-1-5/catalog.md)
- [Structured Errors](duckdb-1-5/error-data.md)
- [Bound Expressions](duckdb-1-5/expression.md)
- [Virtual File System](duckdb-1-5/file-system.md)
- [Selection Vectors](duckdb-1-5/selection-vector.md)
  - [Vector Operations](duckdb-1-5/vector-ops.md)
- [Instance Cache](duckdb-1-5/instance-cache.md)
- [Arrow Interop](duckdb-1-5/arrow.md)

# Security

- [TLS Configuration](security/tls.md)
- [Structured Warnings](security/warnings.md)
- [Secrets Management](security/secrets.md)

# Testing

- [Testing Guide](testing.md)

# Publishing

- [Community Extensions](publishing.md)

# Reference

- [Pitfall Catalog](reference/pitfalls.md)
- [TypeId Reference](reference/type-id.md)
- [Production Configuration](reference/production.md)
- [Known Limitations](reference/known-limitations.md)
- [Changelog](reference/changelog.md)

---

[FAQ](faq.md)
[Contributing](contributing.md)
