// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! One overload within an [`AggregateFunctionSetBuilder`].
//!
//! Split out of `set.rs` so both files stay inside the 500-line guideline in
//! `CONTRIBUTING.md`.
//!
//! [`AggregateFunctionSetBuilder`]: super::AggregateFunctionSetBuilder

use std::os::raw::c_void;

use libduckdb_sys::duckdb_delete_callback_t;

use crate::aggregate::callbacks::{
    CombineFn, DestroyFn, FinalizeFn, StateInitFn, StateSizeFn, UpdateFn,
};
use crate::error::ExtensionError;
use crate::types::{LogicalType, NullHandling, TypeId};

/// Specification for one overload within a function set.
///
/// This is the owned, post-build form of [`AggregateOverloadBuilder`]; the
/// builder is consumed into one of these when it is handed to
/// [`AggregateFunctionSetBuilder::overload`] or produced by
/// [`AggregateFunctionSetBuilder::overloads`].
///
/// [`AggregateFunctionSetBuilder::overload`]: super::AggregateFunctionSetBuilder::overload
/// [`AggregateFunctionSetBuilder::overloads`]: super::AggregateFunctionSetBuilder::overloads
pub(super) struct OverloadSpec {
    pub(super) params: Vec<TypeId>,
    pub(super) logical_params: Vec<(usize, LogicalType)>,
    pub(super) return_type: Option<TypeId>,
    pub(super) return_logical: Option<LogicalType>,
    pub(super) state_size: Option<StateSizeFn>,
    pub(super) init: Option<StateInitFn>,
    pub(super) update: Option<UpdateFn>,
    pub(super) combine: Option<CombineFn>,
    pub(super) finalize: Option<FinalizeFn>,
    pub(super) destructor: Option<DestroyFn>,
    pub(super) null_handling: NullHandling,
    pub(super) extra_info: Option<crate::extra_info::ExtraInfo>,
}

impl OverloadSpec {
    /// Checks that overload `index` has a return type (its own, or the set's
    /// default when `has_default_return`) and every required callback,
    /// without any `DuckDB` call.
    pub(super) fn check_complete(
        &self,
        index: usize,
        has_default_return: bool,
    ) -> Result<(), ExtensionError> {
        if self.return_type.is_none() && self.return_logical.is_none() && !has_default_return {
            return Err(ExtensionError::new(format!(
                "overload {index} has no return type and the function set has no default \
                 return type: call `returns`/`returns_logical` on the overload, or on \
                 the set to cover every overload"
            )));
        }
        let missing = [
            ("state_size", self.state_size.is_none()),
            ("init", self.init.is_none()),
            ("update", self.update.is_none()),
            ("combine", self.combine.is_none()),
            ("finalize", self.finalize.is_none()),
        ]
        .into_iter()
        .find_map(|(name, absent)| absent.then_some(name));
        if let Some(callback) = missing {
            return Err(ExtensionError::new(format!(
                "overload {index} has no {callback} callback: call `{callback}`"
            )));
        }
        // Last, as for a single function.
        if self.params.is_empty() && self.logical_params.is_empty() {
            return Err(super::zero_parameter_error(
                &format!("overload {index}"),
                &format!("<function>_{index}"),
            ));
        }
        Ok(())
    }
}

/// A builder for one overload within an [`AggregateFunctionSetBuilder`].
///
/// Obtain one either from the closure passed to
/// [`AggregateFunctionSetBuilder::overloads`] (one per arity in a range) or by
/// calling [`AggregateOverloadBuilder::new`] and handing it to
/// [`AggregateFunctionSetBuilder::overload`].
///
/// # Return types
///
/// An overload may carry its own return type via [`returns`][Self::returns] or
/// [`returns_logical`][Self::returns_logical]. `DuckDB` resolves an aggregate
/// overload from the **parameter types and arity only** — the return type takes
/// no part in resolution — so overloads in one set are free to return different
/// types, exactly as `DuckDB`'s own `arg_max` does:
///
/// ```text
/// arg_max(ANY, ANY)      -> ANY
/// arg_max(ANY, ANY, ANY) -> ANY[]
/// ```
///
/// If an overload sets no return type, the set-level default from
/// [`AggregateFunctionSetBuilder::returns`] /
/// [`AggregateFunctionSetBuilder::returns_logical`] applies. Registration fails
/// if an overload has neither.
///
/// [`AggregateFunctionSetBuilder`]: super::AggregateFunctionSetBuilder
/// [`AggregateFunctionSetBuilder::overload`]: super::AggregateFunctionSetBuilder::overload
/// [`AggregateFunctionSetBuilder::overloads`]: super::AggregateFunctionSetBuilder::overloads
/// [`AggregateFunctionSetBuilder::returns`]: super::AggregateFunctionSetBuilder::returns
/// [`AggregateFunctionSetBuilder::returns_logical`]: super::AggregateFunctionSetBuilder::returns_logical
///
/// # Example
///
/// Two overloads under one name with **different** return types:
///
/// ```rust,no_run
/// use quack_rs::aggregate::{AggregateFunctionSetBuilder, AggregateOverloadBuilder};
/// use quack_rs::types::TypeId;
///
/// // AggregateFunctionSetBuilder::new("my_agg")
/// //     .overload(
/// //         AggregateOverloadBuilder::new()
/// //             .param(TypeId::Integer)
/// //             .returns(TypeId::Integer)
/// //             .state_size(int_state_size)
/// //             .init(int_init)
/// //             .update(int_update)
/// //             .combine(int_combine)
/// //             .finalize(int_finalize),
/// //     )
/// //     .overload(
/// //         AggregateOverloadBuilder::new()
/// //             .param(TypeId::Varchar)
/// //             .returns(TypeId::Varchar)
/// //             .state_size(str_state_size)
/// //             .init(str_init)
/// //             .update(str_update)
/// //             .combine(str_combine)
/// //             .finalize(str_finalize),
/// //     )
/// //     .register(con)
/// ```
#[must_use]
pub struct AggregateOverloadBuilder {
    pub(super) params: Vec<TypeId>,
    pub(super) logical_params: Vec<(usize, LogicalType)>,
    pub(super) return_type: Option<TypeId>,
    pub(super) return_logical: Option<LogicalType>,
    pub(super) state_size: Option<StateSizeFn>,
    pub(super) init: Option<StateInitFn>,
    pub(super) update: Option<UpdateFn>,
    pub(super) combine: Option<CombineFn>,
    pub(super) finalize: Option<FinalizeFn>,
    pub(super) destructor: Option<DestroyFn>,
    pub(super) null_handling: NullHandling,
    pub(super) extra_info: Option<crate::extra_info::ExtraInfo>,
}

impl AggregateOverloadBuilder {
    /// Creates a new `AggregateOverloadBuilder` with no parameters, no return
    /// type and no callbacks set.
    pub fn new() -> Self {
        Self {
            params: Vec::new(),
            logical_params: Vec::new(),
            return_type: None,
            return_logical: None,
            state_size: None,
            init: None,
            update: None,
            combine: None,
            finalize: None,
            destructor: None,
            null_handling: NullHandling::DefaultNullHandling,
            extra_info: None,
        }
    }

    /// Adds a positional parameter to this overload.
    ///
    /// For complex types like `LIST(BIGINT)`, use
    /// [`param_logical`][Self::param_logical].
    pub fn param(mut self, type_id: TypeId) -> Self {
        self.params.push(type_id);
        self
    }

    /// Adds a positional parameter with a complex [`LogicalType`].
    ///
    /// Use this for parameterized types that [`TypeId`] cannot express, such as
    /// `LIST(BIGINT)`, `MAP(VARCHAR, INTEGER)`, or `STRUCT(...)`.
    #[cfg_attr(test, mutants::skip)] // position arithmetic tested via E2E
    pub fn param_logical(mut self, logical_type: LogicalType) -> Self {
        let position = self.params.len() + self.logical_params.len();
        self.logical_params.push((position, logical_type));
        self
    }

    /// Sets the return type for **this overload only**, overriding any
    /// set-level default.
    ///
    /// For complex return types like `LIST(BIGINT)`, use
    /// [`returns_logical`][Self::returns_logical] instead. An existing logical
    /// return type retains precedence over this setter.
    pub const fn returns(mut self, type_id: TypeId) -> Self {
        if self.return_logical.is_none() {
            self.return_type = Some(type_id);
        }
        self
    }

    /// Sets the return type for **this overload only** to a complex
    /// [`LogicalType`], overriding any set-level default.
    ///
    /// Use this for parameterized return types that [`TypeId`] cannot express,
    /// such as `LIST(BOOLEAN)`, `MAP(VARCHAR, INTEGER)`, or `STRUCT(...)`.
    ///
    /// If both `returns` and `returns_logical` are called on the same overload,
    /// the logical type takes precedence.
    // Building a `LogicalType` calls `duckdb_create_logical_type`, which panics
    // without a live dispatch table, so no `--lib` test can assert on what this
    // stores. Covered end-to-end instead, by the DECIMAL(18,2) overload in
    // `one_aggregate_set_serves_overloads_with_different_return_types`. Same
    // reasoning as `ScalarOverloadBuilder::returns_logical`.
    #[cfg_attr(test, mutants::skip)] // tested via E2E
    pub fn returns_logical(mut self, logical_type: LogicalType) -> Self {
        self.return_type = None;
        self.return_logical = Some(logical_type);
        self
    }

    /// Installs [`FfiState<T>`][crate::aggregate::FfiState]'s `state_size`,
    /// `init` and `destructor` callbacks together, so they cannot describe
    /// different states (setting them one by one, a size callback for one `T`
    /// with an init callback for another wrote past `DuckDB`'s allocation).
    /// `update`, `combine` and `finalize` still read the state through
    /// `FfiState::<T>::with_state` / `with_state_mut` with the same `T`.
    pub const fn ffi_state<T: crate::aggregate::AggregateState>(self) -> Self {
        self.state_size(crate::aggregate::FfiState::<T>::size_callback)
            .init(crate::aggregate::FfiState::<T>::init_callback)
            .destructor(crate::aggregate::FfiState::<T>::destroy_callback)
    }

    /// Sets the `state_size` callback for this overload.
    ///
    /// The `state_size`, `init` and `destructor` callbacks must describe the
    /// same state: `DuckDB` allocates what `state_size` returns and hands that
    /// allocation to `init` and, later, to `destructor` and the other
    /// callbacks. [`FfiState<A>`][crate::aggregate::FfiState]'s size callback
    /// with `FfiState<B>`'s init callback writes a `B` into space sized for an
    /// `A`, past the allocation when `B` is larger. Prefer
    /// [`ffi_state`][Self::ffi_state], which installs all three for one `T`.
    pub const fn state_size(mut self, f: StateSizeFn) -> Self {
        self.state_size = Some(f);
        self
    }

    /// Sets the `init` callback for this overload.
    ///
    /// The `state_size`, `init` and `destructor` callbacks must describe the
    /// same state: `DuckDB` allocates what `state_size` returns and hands that
    /// allocation to `init` and, later, to `destructor` and the other
    /// callbacks. [`FfiState<A>`][crate::aggregate::FfiState]'s size callback
    /// with `FfiState<B>`'s init callback writes a `B` into space sized for an
    /// `A`, past the allocation when `B` is larger. Prefer
    /// [`ffi_state`][Self::ffi_state], which installs all three for one `T`.
    pub const fn init(mut self, f: StateInitFn) -> Self {
        self.init = Some(f);
        self
    }

    /// Sets the `update` callback for this overload.
    pub const fn update(mut self, f: UpdateFn) -> Self {
        self.update = Some(f);
        self
    }

    /// Sets the `combine` callback for this overload.
    pub const fn combine(mut self, f: CombineFn) -> Self {
        self.combine = Some(f);
        self
    }

    /// Sets the `finalize` callback for this overload.
    pub const fn finalize(mut self, f: FinalizeFn) -> Self {
        self.finalize = Some(f);
        self
    }

    /// Sets the optional destructor callback for this overload.
    ///
    /// When none is set, `register` installs a no-op destructor rather than
    /// none at all. `DuckDB` evaluates an aggregate without a state destructor
    /// as a *streaming* window for running frames
    /// (`agg(x) OVER (ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW)`), and
    /// through the C API that path feeds `update` the first row of each chunk
    /// in place of every later one — a wrong answer with no error (Pitfall
    /// L13). The cost is the streaming shortcut: such windows are evaluated by
    /// `DuckDB`'s general window operator instead.
    pub const fn destructor(mut self, f: DestroyFn) -> Self {
        self.destructor = Some(f);
        self
    }

    /// Sets the NULL handling behaviour for this overload.
    ///
    /// This does **not** decide whether `update` sees NULL rows: it receives
    /// every row under either setting, so an aggregate that ignores NULLs must
    /// skip rows whose
    /// [`VectorReader::is_valid`][crate::vector::VectorReader::is_valid] is
    /// false. [`SpecialNullHandling`][NullHandling::SpecialNullHandling]
    /// declares that the aggregate may return non-NULL for NULL input; see
    /// [`NullHandling`] for the one planner decision that reads it.
    pub const fn null_handling(mut self, handling: NullHandling) -> Self {
        self.null_handling = handling;
        self
    }

    /// Attaches arbitrary data to this overload.
    ///
    /// Mirrors
    /// [`AggregateFunctionBuilder::extra_info`][super::AggregateFunctionBuilder::extra_info]:
    /// the pointer is available inside this overload's callbacks via
    /// [`AggregateFunctionInfo::get_extra_info`][crate::aggregate::AggregateFunctionInfo::get_extra_info],
    /// and `destroy` frees it exactly once — by `DuckDB` once registration has
    /// handed it over (whether or not registration then succeeds), or by the
    /// builder if it is dropped, or registration is rejected, before that.
    ///
    /// # Safety
    ///
    /// - `data` must stay valid until `destroy` frees it (with no `destroy`,
    ///   for as long as the database lives), and `destroy` must be able to
    ///   free it exactly once with no one else freeing it — so one pointer
    ///   must not be given to two builders or overloads, each of which hands
    ///   its `destroy` to `DuckDB` separately.
    /// - The pointee must be `Send + Sync`. `DuckDB` hands the same pointer to
    ///   the callbacks on every thread that executes the function, possibly at
    ///   the same moment, and `destroy` runs on whichever thread releases the
    ///   function — or, if the builder is dropped unregistered, the thread
    ///   that drops it.
    /// - `destroy` must not unwind: it is an `extern "C" fn`, so a panic
    ///   escaping it aborts the process. Wrap a body that can panic in
    ///   [`catch_ffi_panic`][crate::callback::catch_ffi_panic].
    ///
    /// The typical pattern is to box your data:
    /// `Box::into_raw(Box::new(my_data)).cast()`.
    pub unsafe fn extra_info(
        mut self,
        data: *mut c_void,
        destroy: duckdb_delete_callback_t,
    ) -> Self {
        // SAFETY: forwarded from this method's own contract.
        self.extra_info = Some(unsafe { crate::extra_info::ExtraInfo::new(data, destroy) });
        self
    }

    /// Attaches `value` as this overload's extra info: the safe, typed form
    /// of [`extra_info`][Self::extra_info], read back with
    /// [`AggregateFunctionInfo::extra_info_ref`][crate::aggregate::AggregateFunctionInfo::extra_info_ref].
    /// See
    /// [`AggregateFunctionBuilder::extra_info_typed`][crate::aggregate::AggregateFunctionBuilder::extra_info_typed]
    /// for the ownership and threading rules and an example.
    pub fn extra_info_typed<T: Send + Sync + 'static>(self, value: T) -> Self {
        let (data, destroy) = crate::extra_info::into_tagged(value);
        // SAFETY: `into_tagged` returns a fresh allocation, used by no one
        // else, and the destructor that frees it exactly once without
        // unwinding; `T: Send + Sync`.
        unsafe { self.extra_info(data, Some(destroy)) }
    }

    /// Consumes this builder into the owned spec the set stores.
    pub(super) fn into_spec(self) -> OverloadSpec {
        OverloadSpec {
            params: self.params,
            logical_params: self.logical_params,
            return_type: self.return_type,
            return_logical: self.return_logical,
            state_size: self.state_size,
            init: self.init,
            update: self.update,
            combine: self.combine,
            finalize: self.finalize,
            destructor: self.destructor,
            null_handling: self.null_handling,
            extra_info: self.extra_info,
        }
    }
}

impl Default for AggregateOverloadBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl core::fmt::Debug for AggregateOverloadBuilder {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        use crate::debug_repr::Callback;
        f.debug_struct("AggregateOverloadBuilder")
            .field("params", &self.params)
            .field("logical_params", &self.logical_params.len())
            .field("return_type", &self.return_type)
            .field("return_logical", &self.return_logical)
            .field("state_size", &Callback::of(&self.state_size))
            .field("init", &Callback::of(&self.init))
            .field("update", &Callback::of(&self.update))
            .field("combine", &Callback::of(&self.combine))
            .field("finalize", &Callback::of(&self.finalize))
            .field("destructor", &Callback::of(&self.destructor))
            .field("null_handling", &self.null_handling)
            .field("extra_info", &Callback::of(&self.extra_info))
            .finish()
    }
}
