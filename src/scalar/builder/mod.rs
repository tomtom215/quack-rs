// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Builder for registering `DuckDB` scalar functions.
//!
//! Scalar functions take a data chunk of input rows and produce one output value
//! per row. This is the most common function type in `DuckDB` extensions.

pub(crate) mod collision;
mod overload;
mod set;
pub(crate) mod signature;
mod single;

#[cfg(test)]
mod tests;

pub use overload::ScalarOverloadBuilder;
pub use set::ScalarFunctionSetBuilder;
#[cfg(feature = "duckdb-1-5")]
pub use single::{ScalarBindFn, ScalarInitFn};
pub use single::{ScalarFn, ScalarFunctionBuilder};

/// Tracks scalar overloads for offline registrars using the catalog collision
/// rules of `DuckDB` 1.5 and later.
///
/// Starts empty, without built-ins.
/// Types the live catalog check cannot render are skipped here too.
#[derive(Debug, Default)]
pub struct OfflineScalarRegistry(collision::ExistingScalars);

impl OfflineScalarRegistry {
    /// Validate and remember one scalar. Errors leave the registry unchanged.
    pub fn register(
        &mut self,
        builder: &ScalarFunctionBuilder,
    ) -> Result<(), crate::error::ExtensionError> {
        builder.validate_offline()?;
        self.record(builder.name(), builder.rendered_signature())
    }

    /// Validate and remember a whole set atomically.
    pub fn register_set(
        &mut self,
        builder: &ScalarFunctionSetBuilder,
    ) -> Result<(), crate::error::ExtensionError> {
        builder.check_parts()?;
        builder.check_types(crate::types::LogicalType::check_slot_offline)?;
        let signatures = builder.checked_signatures()?;
        self.record(
            builder.name(),
            ScalarFunctionSetBuilder::rendered_signatures(&signatures),
        )
    }

    fn record(
        &mut self,
        name: &str,
        entries: Vec<(String, Option<collision::Rendered>)>,
    ) -> Result<(), crate::error::ExtensionError> {
        for (label, signature) in &entries {
            if let Some(signature) = signature {
                self.0.check(name, label, signature)?;
            }
        }
        for (_, signature) in entries {
            if let Some(signature) = signature {
                self.0.record(name, signature);
            }
        }
        Ok(())
    }
}
