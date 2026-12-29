// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! `DuckDB` C Extension API ABI compatibility checking.
//!
//! # Why this module exists
//!
//! A loadable extension does not link against `DuckDB`'s symbols. Instead,
//! `DuckDB` hands the extension a pointer to a `duckdb_ext_api_v1` struct — an
//! array of function pointers — and the extension calls through it. The
//! extension's *compiled-in* idea of that struct's layout comes from the
//! `duckdb_extension.h` shipped with the `libduckdb-sys` version Cargo resolved
//! at build time. `DuckDB`'s idea of the layout comes from whatever `DuckDB`
//! binary is doing the loading. **If those two layouts disagree, every call
//! lands on the wrong function pointer.**
//!
//! `duckdb_ext_api_v1` is split into two regions:
//!
//! | Region | Slots | Guarantee |
//! |--------|-------|-----------|
//! | Stable | <code>0 .. [STABLE_API_SLOT_COUNT]</code> | Frozen since `DuckDB` v1.2.0: ABI-identical in every release from v1.2.0 through v2.0.0 (two slots were renamed `varint` → `bignum` in v1.4.0; the struct layout is unchanged). |
//! | Unstable | <code>[STABLE_API_SLOT_COUNT] ..</code> | Before v1.5.6, `DuckDB` twice **inserted new entries in the middle**, shifting every later slot. |
//!
//! The unstable region is where `duckdb-1-5` lives: scalar bind/init, copy
//! functions, catalog access, `ErrorData`, `FileSystem`, `Expression`,
//! `SelectionVector`, config options, table descriptions, `TIME_NS` values, and
//! the client context all sit past the stable boundary.
//!
//! The unstable region grew at every minor version in the table below, and
//! twice `DuckDB` **inserted** entries into its middle, shifting every later
//! slot. The releases from v1.4.4 on were checked by hashing
//! `extension_api.hpp` at each tag (v1.4.4 and v1.4.5 are identical, as are
//! v1.5.0 and v1.5.1, and v1.5.2 to v1.5.5); the rest of the table comes from
//! the original survey. `scripts/check-abi-table.py` re-derives the whole table
//! from every release's `duckdb_extension.h`, fingerprinting each layout by its
//! full declarations, and found v1.5.6 identical to v1.5.2 – v1.5.5, and
//! v2.0.0's layout to be v1.5.6's with two slots appended.
//!
//! | `DuckDB` | Total slots | What changed |
//! |----------|-------------|--------------|
//! | v1.2.0 – v1.2.2 | 408 | baseline |
//! | v1.3.0 – v1.3.2 | 428 | appended |
//! | v1.4.0 – v1.4.5 | 459 | `duckdb_create_varint` → `duckdb_create_bignum`, appended |
//! | v1.5.0 – v1.5.1 | 545 | `duckdb_appender_clear` **inserted** at slot 410 |
//! | v1.5.2 – v1.5.6 | 546 | `duckdb_geometry_type_get_crs` **inserted** at slot 493 |
//! | v2.0.0 – v2.0.1 | 548 | `duckdb_create_timestamp_tz_ns`, `duckdb_get_timestamp_tz_ns` appended in v2.0.0 |
//!
//! `DuckDB` v1.5.6 **stabilised** the whole struct: its header declares all 546
//! slots stable for an extension that targets C API v1.5.6, where earlier
//! releases declared only the first 357 stable. The layout is unchanged, and
//! so is what this module checks: quack-rs targets C API v1.2.0, and every
//! release before v1.5.6 still hands out the 546-slot struct with nothing past
//! slot 357 guaranteed. v2.0.0 keeps the V1 C API at version v1.5.6 and only
//! appends to it, so a build against the v1.5.2 – v1.5.6 layout runs on
//! v2.0.0 unchanged; [`check`] accepts it there (`PREFIX_LAYOUTS`).
//!
//! # Why `DuckDB` does not catch this for you
//!
//! `DuckDB`'s loader validates the extension footer's ABI metadata:
//!
//! - `C_STRUCT` + a C API version (`v1.2.0`) — accepted by *any* `DuckDB` whose
//!   C API version is greater than or equal to it, then handed the **whole**
//!   struct including the unstable region. No engine-version check at all.
//!   `DuckDB` v1.2.0 – v1.5.5 declare C API v1.2.0; v1.5.6 and v2.0.0 declare
//!   v1.5.6.
//! - `C_STRUCT_UNSTABLE` + a `DuckDB` release version — accepted only by that
//!   exact `DuckDB` 1.x release. `DuckDB` 2.0 sends every such binary to the
//!   C API v2 entry point instead (see below).
//!
//! An extension that touches the unstable region but is stamped `C_STRUCT`
//! therefore loads happily into a `DuckDB` with a different layout and then
//! mis-dispatches. For example, an extension built against `DuckDB` v1.5.0 and
//! loaded into v1.5.2+ would call `duckdb_scalar_function_set_bind_data(info,
//! data, destroy)` and actually invoke
//! `duckdb_scalar_function_get_client_context(info)`.
//!
//! # What this module does
//!
//! [`check`] compares the slot count of the layout this extension was *compiled*
//! against with the slot count of the layout the *running* `DuckDB` uses (looked
//! up from `duckdb_library_version()`, which lives at stable slot 7 and is
//! therefore always safe to call). A mismatch is reported as
//! [`AbiCheck::LayoutMismatch`] instead of being allowed to corrupt memory.
//!
//! [`init_extension`][crate::entry_point::init_extension] and
//! [`init_extension_v2`][crate::entry_point::init_extension_v2] run this check
//! automatically under [`AbiPolicy::Strict`], which is the default whenever the
//! `duckdb-1-5` feature is enabled. Extensions that only use the stable region
//! are unaffected and stay portable across every `DuckDB` release.
//!
//! # The bindings read the whole struct, so quack-rs bounds what they can reach
//!
//! `libduckdb-sys` generates its `duckdb_ext_api_v1` with
//! `DUCKDB_EXTENSION_API_VERSION_UNSTABLE` defined, so the Rust struct always
//! has every slot of the release it was generated from (546 for the v1.5.x
//! bindings, 548 for v2.0), whatever quack-rs features are on. Its
//! `duckdb_rs_extension_api_init` asks `DuckDB` for the struct (`get_api`) and
//! then reads **every one of those slots** through the returned pointer,
//! storing each non-null one in a process-wide table. The entry point must call
//! it before [`check`], because [`check`] reaches `duckdb_library_version`
//! through that table.
//!
//! `DuckDB`'s `get_api` returns the address of the `duckdb_ext_api_v1` member
//! of the loader's per-load state (`DuckDBExtensionLoadState::api_struct` in
//! `src/main/extension/extension_load.cpp`, a local of the loading call), sized
//! by the engine's own header. So the pointer, handed to the bindings as it is,
//! makes a build against the 546-slot bindings loaded into `DuckDB` v1.4.x (459
//! slots) read 87 pointers, 696 bytes on a 64-bit target, past the end of that
//! member, and into v1.5.0 – v1.5.1 (545 slots) one pointer. That is a read
//! outside the object `get_api` returned, which is undefined behaviour whether
//! or not the memory after it is mapped; quack-rs up to 0.20.0 did exactly this
//! on every such `LOAD`, before any check, and relied on the memory being mapped
//! (no crash was ever observed). Miri reports the read on any exactly sized table.
//!
//! [`init_extension`][crate::entry_point::init_extension] and
//! [`init_extension_v2`][crate::entry_point::init_extension_v2] no longer hand it
//! over. They wrap `access` so that the bindings' `get_api` returns a
//! **zero-padded copy** of the engine's table, as long as the bindings' struct
//! and holding only the slots the engine has. The count comes from slot 7
//! (`duckdb_library_version`, in the stable prefix every engine provides, so
//! safe to read first) and the layout table above; for a release the table does
//! not list, [`AbiPolicy::Strict`] takes what `DuckDB` guarantees for the C API
//! version the extension asked for (the 546 slots of C API v1.5.6 for v1.5.6 or
//! later, the 357-slot stable prefix before it), whether or not the build's
//! `QUACK_RS_BUILT_AGAINST_DUCKDB` declaration names that release, while
//! every other policy takes the whole compiled struct, as the
//! bindings always did, because those policies exist to run on releases the
//! table lacks. A slot the engine does not have is NULL: the bindings skip it,
//! and a wrapper that needs it panics (a caught panic, an ordinary SQL error)
//! instead of calling whatever followed the engine's table.
//!
//! This bounds the *read*. It does not make [`AbiPolicy::Warn`] or
//! [`AbiPolicy::Trust`] safe on a mismatched layout: a layout that **inserts** a
//! slot (v1.5.0 – v1.5.1 against v1.5.2 and later) still dispatches to the wrong
//! function, padded or not, which is what the layout check refuses.
//!
//! # A `DuckDB` release the table has not seen
//!
//! [`check`] does not extrapolate: a `duckdb-1-5` build under
//! [`AbiPolicy::Strict`] refuses `DuckDB` v2.0.2 (or any release missing from the
//! table) as [`AbiCheck::UnknownEngineVersion`] until quack-rs lists it, or until
//! the build declares the engine with `QUACK_RS_TARGET_DUCKDB_VERSION`. A
//! default-feature build is [`AbiCheck::StableOnly`] and loads there. The layout
//! is not assumed to carry over to a 2.0.x patch release (v2.0.1 kept it, which
//! `scripts/check-abi-table.py` verified from its header before it was listed): `DuckDB` v2.0.0's
//! `duckdb_extension.h` opens with
//! `// WARNING: this API is not yet stable, meaning it is only guaranteed to work for this specific DuckDB version.`,
//! v2.0.0 itself added two slots to the band v1.5.6 had declared stable, and a
//! 1.5.x patch release (v1.5.2) once inserted a slot mid-struct.
//!
//! # Shipping an extension that uses the unstable API
//!
//! Build against `DuckDB` v1.5.2 or newer bindings and stamp the binary
//! `--abi-type C_STRUCT --duckdb-version v1.5.6` with
//! `append_metadata` (in `quack-rs-tools`, or with `extension-ci-tools`:
//! `TARGET_DUCKDB_VERSION=v1.5.6` and no `USE_UNSTABLE_C_API`). `DuckDB`
//! v1.5.0 – v1.5.5 then refuse it at `LOAD` (their C API is v1.2.0), and
//! v1.5.6 and v2.0.0 load it: v1.5.6 declared that whole layout stable, and
//! v2.0.0 only appended to it. The runtime guard in this module is the
//! belt-and-braces for builds where that metadata is missing or wrong — which
//! includes every `LOAD '/path/to/ext.duckdb_extension'` during development.
//!
//! Do **not** stamp a V1 build `C_STRUCT_UNSTABLE` any more.
//! `DuckDB` 2.0 sends every `C_STRUCT_UNSTABLE` binary to a
//! `<name>_init_c_api_v2` entry point (the C API v2 in `duckdb_extension_v2.h`),
//! which a V1 entry point (`entry_point!` / `entry_point_v2!`) does not export,
//! so it fails to `LOAD` there with "did not contain function
//! `<name>_init_c_api_v2`". (To target the unstable C API v2 on `DuckDB` 2.0+,
//! opt into the `capi-v2-unstable` feature and use `v2_entry_point!`.) On
//! `DuckDB` 1.x it still pins the binary to one release.

use core::ffi::c_void;
use core::mem::size_of;

use libduckdb_sys::duckdb_ext_api_v1;

/// Number of function-pointer slots in the **stable** prefix of
/// `duckdb_ext_api_v1`.
///
/// These slots have been ABI-identical — same slots, same order, same
/// signatures — in every `DuckDB` release from v1.2.0 through v1.5.6. (Slots
/// 114 and 138 were renamed from `duckdb_*_varint` to `duckdb_*_bignum` in
/// v1.4.0; `duckdb_varint` and `duckdb_bignum` have the same layout.) An extension that only
/// calls into this prefix is portable across all of them.
pub const STABLE_API_SLOT_COUNT: usize = 357;

/// A `DuckDB` release family and the `duckdb_ext_api_v1` slot count it uses.
///
/// `(major, minor, patch_min, patch_max, slots)` — `patch_min..=patch_max` is
/// the inclusive range of patch releases verified to share `slots`.
type LayoutEntry = (u64, u64, u64, u64, usize);

/// Verified `DuckDB` release → `duckdb_ext_api_v1` slot-count table.
///
/// Derived directly from `src/include/duckdb_extension.h` at each release tag,
/// with `DUCKDB_EXTENSION_API_VERSION_UNSTABLE` defined (which is what
/// `libduckdb-sys` does when generating the `loadable-extension` bindings, and
/// what `DuckDB` itself does when building the struct it hands out).
///
/// Regenerate with `scripts/check-abi-table.py`, which re-downloads every
/// release header and fails if this table drifts.
///
/// Within this range the slot count uniquely identifies the layout: no two
/// releases share a slot count while ordering their entries differently.
const KNOWN_LAYOUTS: &[LayoutEntry] = &[
    (1, 2, 0, 2, 408),
    (1, 3, 0, 2, 428),
    (1, 4, 0, 5, 459),
    (1, 5, 0, 1, 545),
    (1, 5, 2, 6, 546),
    (2, 0, 0, 1, 548),
];

/// Pairs of layouts, by slot count, where the first is an exact prefix of the
/// second: the same declarations, in the same order, then more slots appended.
///
/// An extension compiled against the smaller layout reads only that prefix of
/// the struct `DuckDB` hands it, so it dispatches correctly on an engine using
/// the larger one. The converse does not hold: a build against the larger
/// layout would read past the end of the smaller struct.
///
/// Derived by `scripts/check-abi-table.py`, which compares full declarations
/// (not just names) and fails if this table drifts. `(546, 548)` is the one
/// that matters to the `duckdb-1-5` features: `DuckDB` v2.0.0 appended
/// `duckdb_create_timestamp_tz_ns` and `duckdb_get_timestamp_tz_ns` to the
/// v1.5.2 – v1.5.6 layout and changed nothing else.
const PREFIX_LAYOUTS: &[(usize, usize)] = &[(408, 428), (546, 548)];

/// Returns the minimum number of `duckdb_ext_api_v1` slots that this build of
/// `quack-rs` requires from the running `DuckDB` engine.
///
/// - Without `duckdb-1-5` (stable-only): [`STABLE_API_SLOT_COUNT`] (`357`).
/// - With `duckdb-2-0`: `compiled` (requires the 2.0-appended slots, e.g. `548`).
/// - With `duckdb-1-5` (without `duckdb-2-0`): `546` when compiled against the
///   548-slot `DuckDB` 2.0 header (slots 546–547 are only used under
///   `duckdb-2-0`, and slots `0..546` are ABI-identical to `v1.5.2–v1.5.6`),
///   otherwise `compiled`.
#[must_use]
#[inline]
pub const fn min_required_slots(compiled: usize) -> usize {
    let unstable = uses_unstable_api();
    min_required_slots_for(unstable, cfg!(feature = "duckdb-2-0"), compiled)
}

/// Pure feature-parameterized form of [`min_required_slots`].
const fn min_required_slots_for(unstable: bool, duckdb_2_0: bool, compiled: usize) -> usize {
    if !unstable {
        STABLE_API_SLOT_COUNT
    } else if duckdb_2_0 {
        compiled
    } else if compiled == 548 {
        546
    } else {
        compiled
    }
}

/// Returns the default C API version string for `entry_point!` /
/// `entry_point_v2!` when no explicit version is configured via
/// [`EntryPointOptions::api_version`][crate::entry_point::EntryPointOptions::api_version].
///
/// Returns `"v1.5.6"` ([`DUCKDB_API_VERSION_1_5_6`][crate::DUCKDB_API_VERSION_1_5_6])
/// when the `duckdb-2-0` feature is enabled or `QUACK_RS_TARGET_DUCKDB_VERSION`
/// is `>= v1.5.6`, and `"v1.2.0"` ([`DUCKDB_API_VERSION`][crate::DUCKDB_API_VERSION])
/// otherwise.
#[must_use]
pub fn default_api_version() -> &'static str {
    default_api_version_for(cfg!(feature = "duckdb-2-0"), built_against_version())
}

fn default_api_version_for(duckdb_2_0: bool, declared: Option<&str>) -> &'static str {
    if duckdb_2_0
        || declared
            .and_then(parse_version)
            .is_some_and(|v| v >= (1, 5, 6))
    {
        crate::DUCKDB_API_VERSION_1_5_6
    } else {
        crate::DUCKDB_API_VERSION
    }
}

/// Returns `true` if a build against `compiled` slots dispatches correctly on
/// an engine using `engine` slots: the layouts are the same, `compiled` is a
/// verified prefix of `engine`, or `engine` is a verified prefix of `compiled`
/// that still provides at least `min_required` slots.
const fn layout_runs_on_with_min(compiled: usize, engine: usize, min_required: usize) -> bool {
    if compiled == engine {
        return true;
    }
    let mut rest = PREFIX_LAYOUTS;
    while let Some((&(small, large), tail)) = rest.split_first() {
        if small == compiled && large == engine {
            return true;
        }
        if small == engine && large == compiled && engine >= min_required {
            return true;
        }
        rest = tail;
    }
    false
}

/// The result of an ABI layout check.
///
/// `#[non_exhaustive]`: a future release may report a new outcome, so a
/// `match` outside quack-rs needs a wildcard arm. [`AbiCheck::is_compatible`]
/// and [`AbiCheck::error_message`] cover every outcome.
///
/// ```rust,compile_fail,E0004
/// use quack_rs::abi::AbiCheck;
///
/// fn passed(check: &AbiCheck) -> bool {
///     match check {
///         AbiCheck::Compatible { .. } | AbiCheck::StableOnly => true,
///         AbiCheck::LayoutMismatch { .. }
///         | AbiCheck::UnknownEngineVersion { .. }
///         | AbiCheck::EngineVersionUnavailable { .. }
///         | AbiCheck::DeclaredVersionMismatch { .. } => false,
///         // error[E0004]: a wildcard arm is required
///     }
/// }
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AbiCheck {
    /// The running `DuckDB` uses the `duckdb_ext_api_v1` layout this extension
    /// was compiled against, or one that only appends to it. All calls
    /// dispatch correctly.
    Compatible {
        /// The `duckdb_library_version()` string reported by the engine.
        engine_version: String,
        /// The slot count this extension was compiled against, all of which
        /// the engine lays out identically.
        slots: usize,
    },
    /// The extension only reaches into the stable prefix, so the layout of the
    /// unstable region is irrelevant. Always portable.
    StableOnly,
    /// The running `DuckDB` uses a **different** layout. Calling into the
    /// unstable region would invoke the wrong function pointers.
    LayoutMismatch {
        /// The `duckdb_library_version()` string reported by the engine.
        engine_version: String,
        /// Slot count the running engine uses.
        engine_slots: usize,
        /// Slot count this extension was compiled against.
        compiled_slots: usize,
    },
    /// The running `DuckDB` reports a version this build of `quack-rs` has no
    /// verified layout for — a newer release, or a `-dev` build.
    ///
    /// This is *not* evidence that the layout matches. `DuckDB` has changed the
    /// unstable region in every minor and in some patch releases, so an unknown
    /// version must be treated as potentially incompatible.
    UnknownEngineVersion {
        /// The `duckdb_library_version()` string reported by the engine.
        engine_version: String,
        /// Slot count this extension was compiled against.
        compiled_slots: usize,
    },
    /// `duckdb_library_version()` returned a null or non-UTF-8 pointer.
    EngineVersionUnavailable {
        /// Slot count this extension was compiled against.
        compiled_slots: usize,
    },
    /// `QUACK_RS_TARGET_DUCKDB_VERSION` names a `DuckDB` release whose verified
    /// slot count does not match the bindings actually compiled in.
    ///
    /// The declaration is wrong, so nothing derived from it can be trusted —
    /// most likely Cargo resolved a different `libduckdb-sys` than the build
    /// intended.
    DeclaredVersionMismatch {
        /// The declared `QUACK_RS_TARGET_DUCKDB_VERSION`.
        declared_version: String,
        /// Slot count that release is known to use.
        declared_slots: usize,
        /// Slot count this extension was actually compiled against.
        compiled_slots: usize,
    },
}

impl AbiCheck {
    /// Returns `true` if it is safe to call into the unstable API region.
    #[must_use]
    pub const fn is_compatible(&self) -> bool {
        matches!(self, Self::Compatible { .. } | Self::StableOnly)
    }

    /// Returns a diagnostic message suitable for `access.set_error`, or `None`
    /// when the check passed.
    #[must_use]
    pub fn error_message(&self) -> Option<String> {
        match self {
            Self::Compatible { .. } | Self::StableOnly => None,
            Self::LayoutMismatch {
                engine_version: engine,
                engine_slots,
                compiled_slots,
            } => Some(mismatch_msg(engine, *engine_slots, *compiled_slots)),
            Self::UnknownEngineVersion {
                engine_version,
                compiled_slots,
            } if parse_version(engine_version).is_none() => Some(format!(
                "DuckDB C extension API layout cannot be verified: DuckDB reports version \
                 '{engine_version}', which is not a release version (vX.Y.Z) — a development \
                 build, most likely. quack-rs verifies only released layouts, and \
                 QUACK_RS_TARGET_DUCKDB_VERSION accepts only a release version, so neither \
                 can vouch for this engine (this extension was built against a \
                 {compiled_slots}-slot layout). The extension uses the unstable region of the \
                 C API (quack-rs feature `duckdb-1-5`), so loading is refused rather than \
                 risking mis-dispatch. To load it anyway, build the extension from the same \
                 DuckDB commit and register it with `AbiPolicy::AllowUnknownEngine`, at your \
                 own risk; or, if it does not need the unstable region, build it without the \
                 `duckdb-1-5` features."
            )),
            Self::UnknownEngineVersion {
                engine_version,
                compiled_slots,
            } => Some(format!(
                "DuckDB C extension API layout cannot be verified: DuckDB reports version \
                 '{engine_version}', which this build of quack-rs has no verified \
                 duckdb_ext_api_v1 layout for (this extension was built against a \
                 {compiled_slots}-slot layout). The extension uses the unstable region of the \
                 C API (quack-rs feature `duckdb-1-5`), and DuckDB has changed that region's \
                 layout between releases, so loading is refused rather than risking \
                 mis-dispatch. Fix it in one of these ways, best first: rebuild against DuckDB \
                 {engine_version} and set QUACK_RS_TARGET_DUCKDB_VERSION={engine_version} so \
                 this check passes without waiting for a quack-rs release; upgrade quack-rs to \
                 a version whose layout table lists {engine_version} (which either verifies \
                 the layout or names the mismatch); or, if the extension does not need the \
                 unstable region, build it without the `duckdb-1-5` features so it only uses \
                 the stable prefix, which every DuckDB since v1.2.0 lays out identically."
            )),
            Self::DeclaredVersionMismatch {
                declared_version,
                declared_slots,
                compiled_slots,
            } => Some(format!(
                "QUACK_RS_TARGET_DUCKDB_VERSION says this extension was built against DuckDB \
                 {declared_version}, whose duckdb_ext_api_v1 has {declared_slots} slots, but the \
                 libduckdb-sys bindings compiled in have {compiled_slots}. The declaration and \
                 the resolved dependency disagree, so neither can be trusted. Check which \
                 libduckdb-sys version Cargo resolved (`cargo tree -p libduckdb-sys`) and make \
                 QUACK_RS_TARGET_DUCKDB_VERSION match it."
            )),
            Self::EngineVersionUnavailable { compiled_slots } => Some(format!(
                "DuckDB C extension API layout cannot be verified: duckdb_library_version() \
                 returned no usable version string (this extension was built against a \
                 {compiled_slots}-slot layout). Refusing to call into the unstable region of \
                 the C API."
            )),
        }
    }
}

fn mismatch_msg(engine_version: &str, engine_slots: usize, compiled_slots: usize) -> String {
    // `compiled_slots == 548 && engine_slots == 546` is not a mid-struct
    // slot shift: DuckDB v2.0.0 appended slots 546–547 (used by `duckdb-2-0`)
    // onto v1.5.2–v1.5.6's 546-slot prefix.
    let needs_duckdb_2_0 = compiled_slots == 548 && engine_slots == 546;
    // The `duckdb-1-5` wrappers do not exist in a 1.4-or-older
    // header, so "rebuild against it" is only half the answer there.
    let pre_1_5 = parse_version(engine_version).is_some_and(|v| v < (1, 5, 0));
    let detail = if needs_duckdb_2_0 {
        format!(
            "The extension requires DuckDB 2.0-appended C API slots (quack-rs feature \
             `duckdb-2-0`), which DuckDB {engine_version} does not provide (slots \
             0..546 are ABI-identical, but slots 546..548 were appended in DuckDB \
             v2.0.0). Have users upgrade to DuckDB v2.0.0 or later, or rebuild the \
             extension without the `duckdb-2-0` feature (leaving `duckdb-1-5` / \
             `duckdb-1-5-3` / `duckdb-1-5-4`, which run on both v1.5.6 and v2.0.x)."
        )
    } else if pre_1_5 {
        format!(
            "The extension uses the unstable region of the C API (quack-rs feature \
             `duckdb-1-5`), whose slot indices differ between these releases, so \
             loading it would dispatch to the wrong functions. DuckDB {engine_version} \
             is older than v1.5.0, so it cannot run an extension that needs the \
             `duckdb-1-5` features at all: build a variant without them against DuckDB \
             {engine_version}, or have users upgrade DuckDB."
        )
    } else {
        format!(
            "The extension uses the unstable region of the C API (quack-rs feature \
             `duckdb-1-5`), whose slot indices differ between these releases, so \
             loading it would dispatch to the wrong functions. Rebuild the extension \
             against DuckDB {engine_version}."
        )
    };
    format!(
        "DuckDB C extension API layout mismatch: this extension was built against a \
         duckdb_ext_api_v1 with {compiled_slots} slots, but DuckDB {engine_version} \
         provides {engine_slots}. {detail} Stamp a V1 build that uses the unstable \
         region with `--abi-type C_STRUCT --duckdb-version v1.5.6` (with \
         extension-ci-tools: `TARGET_DUCKDB_VERSION=v1.5.6` and no \
         `USE_UNSTABLE_C_API`) so DuckDB itself refuses it before v1.5.6, from which \
         the 546-slot layout is stable. Not `C_STRUCT_UNSTABLE`: DuckDB 2.0 loads \
         such a binary only through the C API v2 entry point (`<name>_init_c_api_v2`, \
         exported only via `v2_entry_point!` under the opt-in `capi-v2-unstable` \
         feature)."
    )
}

/// Number of `duckdb_ext_api_v1` slots this extension was **compiled** against.
///
/// Determined from the size of the `duckdb_ext_api_v1` struct in the resolved
/// `libduckdb-sys` bindings. Every field is a nullable function pointer, so the
/// struct is exactly `slots * size_of::<*const c_void>()` bytes.
#[must_use]
#[inline]
pub const fn compiled_slot_count() -> usize {
    size_of::<duckdb_ext_api_v1>() / size_of::<*const c_void>()
}

/// Returns `true` if this build of `quack-rs` can reach past the stable prefix.
///
/// Only the `duckdb-1-5` / `duckdb-1-5-3` feature set wraps functions in the
/// unstable region. Without those features the extension is portable across
/// every `DuckDB` release that accepts C API `v1.2.0`.
#[must_use]
#[inline]
pub const fn uses_unstable_api() -> bool {
    cfg!(feature = "duckdb-1-5")
}

/// Parses a `DuckDB` version string into `(major, minor, patch)`.
///
/// Accepts `"v1.5.4"` and `"1.5.4"`. Returns `None` for anything carrying a
/// pre-release or build suffix (`"v1.6.0-dev1234"`), because the layout of a
/// development build is not knowable from the version string alone.
#[must_use]
pub fn parse_version(version: &str) -> Option<(u64, u64, u64)> {
    /// A part of plain decimal digits: `u64::from_str` alone would also take
    /// a leading `+` (`"1.5.+4"`), which no `DuckDB` version string has.
    fn decimal(part: &str) -> Option<u64> {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        part.parse().ok()
    }
    let trimmed = version.strip_prefix('v').unwrap_or(version);
    let mut parts = trimmed.split('.');
    let major = decimal(parts.next()?)?;
    let minor = decimal(parts.next()?)?;
    let patch = decimal(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Returns the verified `duckdb_ext_api_v1` slot count for a `DuckDB` release,
/// or `None` if this build has no verified entry for it.
///
/// # Example
///
/// ```rust
/// use quack_rs::abi::expected_slot_count;
///
/// assert_eq!(expected_slot_count("v1.5.4"), Some(546));
/// assert_eq!(expected_slot_count("v1.5.0"), Some(545));
/// assert_eq!(expected_slot_count("v1.4.4"), Some(459));
/// // Unreleased / unknown versions are explicitly not guessed at.
/// assert_eq!(expected_slot_count("v9.9.9"), None);
/// assert_eq!(expected_slot_count("v1.6.0-dev42"), None);
/// ```
#[must_use]
pub fn expected_slot_count(version: &str) -> Option<usize> {
    let (major, minor, patch) = parse_version(version)?;
    KNOWN_LAYOUTS
        .iter()
        .find(|&&(ma, mi, lo, hi, _)| ma == major && mi == minor && patch >= lo && patch <= hi)
        .map(|&(_, _, _, _, slots)| slots)
}

/// Returns the version string reported by the running `DuckDB`.
///
/// Calls `duckdb_library_version()`, which occupies stable slot 7 and is
/// therefore dispatched correctly no matter how the unstable region is laid
/// out.
///
/// # Safety
///
/// The `DuckDB` C API dispatch table must already have been initialised — that
/// is, `duckdb_rs_extension_api_init` must have returned successfully. Calling
/// this before initialisation panics inside `libduckdb-sys`.
#[must_use]
pub unsafe fn engine_version() -> Option<String> {
    // SAFETY: the caller guarantees the dispatch table is initialised.
    let ptr = unsafe { libduckdb_sys::duckdb_library_version() };
    if ptr.is_null() {
        return None;
    }
    // SAFETY: DuckDB returns a static NUL-terminated string owned by the engine.
    let cstr = unsafe { core::ffi::CStr::from_ptr(ptr) };
    cstr.to_str().ok().map(str::to_owned)
}

/// Cached parsed engine version `(major, minor, patch)` packed into a single
/// `AtomicU64`:
/// - `0` = not yet probed
/// - tag byte `1` = parsed `(major, minor, patch)`
/// - tag byte `2` = probed an engine version string that could not be parsed
#[cfg(not(test))]
static CACHED_ENGINE_VERSION: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Sentinel word stored in `CACHED_ENGINE_VERSION` when `engine_version()`
/// succeeded but returned a string without a parseable `vX.Y.Z` prefix,
/// preventing repeated `catch_unwind` + FFI probes on every temporal check
/// (`MED-10`).
const UNPARSEABLE_VERSION_SENTINEL: u64 = u64::from_be_bytes([2, 0, 0, 0, 0, 0, 0, 0]);

/// Parses a `vX.Y.Z` prefix, stripping optional `-dev...` / `+build...`
/// suffixes (used only for runtime capability detection in
/// [`cached_engine_version`], never for exact ABI layout table lookup).
pub(crate) fn parse_engine_version_prefix(version: &str) -> Option<(u64, u64, u64)> {
    let prefix = version.split(['-', '+']).next()?;
    parse_version(prefix)
}

/// Packs `(major, minor, patch)` into a non-zero `u64` tag word for
/// `CACHED_ENGINE_VERSION` (`0` means unknown).
fn pack_engine_version(major: u64, minor: u64, patch: u64) -> u64 {
    let ma = u16::try_from(major).unwrap_or(u16::MAX).to_be_bytes();
    let mi = u16::try_from(minor).unwrap_or(u16::MAX).to_be_bytes();
    let pa = u16::try_from(patch).unwrap_or(u16::MAX).to_be_bytes();
    u64::from_be_bytes([1, 0, ma[0], ma[1], mi[0], mi[1], pa[0], pa[1]])
}

/// Unpacks a previously stored engine-version word from [`pack_engine_version`].
fn unpack_engine_version(bits: u64) -> Option<(u64, u64, u64)> {
    let [tag, _, ma0, ma1, mi0, mi1, pa0, pa1] = bits.to_be_bytes();
    if tag != 1 {
        return None;
    }
    Some((
        u64::from(u16::from_be_bytes([ma0, ma1])),
        u64::from(u16::from_be_bytes([mi0, mi1])),
        u64::from(u16::from_be_bytes([pa0, pa1])),
    ))
}

/// Records the running `DuckDB` engine's version once the dispatch table is
/// accepted in `init_dispatch_table`.
#[cfg(not(test))]
pub(crate) fn record_cached_engine_version(version: Option<&str>) {
    if let Some((ma, mi, pa)) = version.and_then(parse_engine_version_prefix) {
        CACHED_ENGINE_VERSION.store(
            pack_engine_version(ma, mi, pa),
            core::sync::atomic::Ordering::Relaxed,
        );
    } else if version.is_some() {
        CACHED_ENGINE_VERSION.store(
            UNPARSEABLE_VERSION_SENTINEL,
            core::sync::atomic::Ordering::Relaxed,
        );
    }
}

/// No-op in unit tests so mock entry-point tests never leak state across
/// parallel `--lib` tests.
#[cfg(test)]
pub(crate) const fn record_cached_engine_version(_version: Option<&str>) {}

/// Returns the cached parsed `(major, minor, patch)` version of the running
/// `DuckDB` engine, probing `duckdb_library_version()` at most once if the
/// dispatch table was initialised outside `init_dispatch_table` (e.g.
/// `InMemoryDb::open()`).
///
/// Returns `None` in `--lib` unit tests or if the dispatch table is not yet
/// initialised.
#[must_use]
#[allow(
    clippy::missing_const_for_fn,
    reason = "only trivial under cfg(test); non-test build probes AtomicU64 and FFI"
)]
pub(crate) fn cached_engine_version() -> Option<(u64, u64, u64)> {
    #[cfg(test)]
    {
        None
    }
    #[cfg(not(test))]
    {
        let cached = CACHED_ENGINE_VERSION.load(core::sync::atomic::Ordering::Relaxed);
        if cached != 0 {
            return unpack_engine_version(cached);
        }
        // Probe once via `catch_unwind` so calling before `duckdb_rs_extension_api_init`
        // never panics, and cache both parsed versions (including `-dev` prefixes)
        // and an explicit unparseable sentinel so probes never repeat on hot paths.
        let probed = std::panic::catch_unwind(|| {
            // SAFETY: guarded by `catch_unwind`; if initialised, slot 7 is safe to read.
            unsafe { engine_version() }
        })
        .ok()
        .flatten();
        if let Some((ma, mi, pa)) = probed.as_deref().and_then(parse_engine_version_prefix) {
            CACHED_ENGINE_VERSION.store(
                pack_engine_version(ma, mi, pa),
                core::sync::atomic::Ordering::Relaxed,
            );
            Some((ma, mi, pa))
        } else {
            if probed.is_some() {
                CACHED_ENGINE_VERSION.store(
                    UNPARSEABLE_VERSION_SENTINEL,
                    core::sync::atomic::Ordering::Relaxed,
                );
            }
            None
        }
    }
}

/// The `DuckDB` release this extension declares it was built against, if any.
///
/// Set `QUACK_RS_TARGET_DUCKDB_VERSION` when building — to the exact release
/// whose headers `libduckdb-sys` resolved to, e.g. `v1.5.5` or `v2.0.2`.
/// [`check`] then short-circuits to [`AbiCheck::Compatible`] whenever it
/// equals the running engine's version, without needing that release in
/// [`expected_slot_count`]'s table.
///
/// **This is what keeps an extension working across a `DuckDB` release.** When
/// `DuckDB` ships a new version, the community-extensions repository rebuilds
/// every extension from its current source and publishes a per-release artifact,
/// so users get a binary compiled against the new headers. That binary is
/// correct — but without a declaration, [`check`] can only see an engine version
/// this build of quack-rs has no verified layout for, and refuses it. The
/// declaration closes that gap without waiting for a quack-rs release.
///
/// The value is an assertion by the build, not a proof. [`check`] cross-checks it
/// against [`expected_slot_count`] when the declared release is a known one and
/// reports [`AbiCheck::DeclaredVersionMismatch`] if they disagree. For an
/// unlisted 1.x release it lets [`AbiPolicy::Strict`] load while bounding table
/// reads to what `DuckDB` guarantees for the requested C API version (546 slots
/// for C API v1.5.6+, `QRS-007`). For a matching unlisted `DuckDB` 2.x release
/// (`>= v2.0.0`) with C API `>= v1.5.6`, `DuckDB` 2.0.0+ guarantees at least
/// 548 slots, allowing `duckdb-2-0` builds to load cleanly under
/// [`AbiPolicy::Strict`].
#[must_use]
pub fn built_against_version() -> Option<&'static str> {
    parse_declared_version(option_env!("QUACK_RS_BUILT_AGAINST_DUCKDB"))
}

/// The declared build target, kept only if it is a well-formed `vX.Y.Z`: a
/// malformed declaration must not short-circuit [`check`].
fn parse_declared_version(declared: Option<&'static str>) -> Option<&'static str> {
    let declared = declared?;
    parse_version(declared).map(|_| declared)
}

/// Checks whether the running `DuckDB` uses the same `duckdb_ext_api_v1` layout
/// this extension was compiled against.
///
/// Returns [`AbiCheck::StableOnly`] immediately when the crate was built without
/// the `duckdb-1-5` feature, since the stable prefix is frozen and no check is
/// needed.
///
/// Otherwise, in order:
///
/// 1. If [`built_against_version`] is set and names a release whose verified slot
///    count contradicts the compiled bindings, that is
///    [`AbiCheck::DeclaredVersionMismatch`] — the build is misconfigured.
/// 2. If it is set and equals the engine's version, the layouts match by
///    construction: [`AbiCheck::Compatible`].
/// 3. Otherwise the engine's version is looked up in the verified table and its
///    slot count compared with the compiled one.
///
/// # Safety
///
/// The `DuckDB` C API dispatch table must already have been initialised — see
/// [`engine_version`].
#[must_use]
pub unsafe fn check() -> AbiCheck {
    if !uses_unstable_api() {
        return AbiCheck::StableOnly;
    }
    // SAFETY: forwarded from this function's own contract.
    let engine = unsafe { engine_version() };
    check_engine_version(engine.as_deref())
}

/// [`check`] for an engine version already in hand, without the dispatch
/// table: what the entry point runs on the version it reads from the engine's
/// own table, *before* the bindings publish any of that table's pointers.
pub(crate) fn check_engine_version(engine: Option<&str>) -> AbiCheck {
    if !uses_unstable_api() {
        return AbiCheck::StableOnly;
    }
    decide(compiled_slot_count(), built_against_version(), engine)
}

/// The decision the ABI check makes, separated from the two things it reads
/// from the environment: the compiled slot count and the engine's version.
///
/// Pure, so every branch — including engine versions that do not exist yet — is
/// unit-testable without a live `DuckDB`.
fn decide(compiled_slots: usize, declared: Option<&str>, engine: Option<&str>) -> AbiCheck {
    decide_with_min(
        compiled_slots,
        min_required_slots(compiled_slots),
        declared,
        engine,
    )
}

fn decide_with_min(
    compiled_slots: usize,
    min_required: usize,
    declared: Option<&str>,
    engine: Option<&str>,
) -> AbiCheck {
    // A declaration that contradicts the compiled bindings is a build bug, and
    // must be reported before anything is derived from it.
    if let Some(declared_version) = declared {
        if let Some(declared_slots) = expected_slot_count(declared_version) {
            if declared_slots != compiled_slots {
                return AbiCheck::DeclaredVersionMismatch {
                    declared_version: declared_version.to_owned(),
                    declared_slots,
                    compiled_slots,
                };
            }
        }
    }

    let Some(engine_version) = engine else {
        return AbiCheck::EngineVersionUnavailable { compiled_slots };
    };

    // Built against exactly this engine: the extension's struct and the engine's
    // struct were generated from the same release's header, so they agree even
    // if this build of quack-rs has never heard of the release.
    if declared.is_some_and(|d| parse_version(d) == parse_version(engine_version)) {
        return AbiCheck::Compatible {
            engine_version: engine_version.to_owned(),
            slots: compiled_slots,
        };
    }

    match expected_slot_count(engine_version) {
        Some(engine_slots)
            if layout_runs_on_with_min(compiled_slots, engine_slots, min_required) =>
        {
            AbiCheck::Compatible {
                engine_version: engine_version.to_owned(),
                slots: compiled_slots.min(engine_slots),
            }
        }
        Some(engine_slots) => AbiCheck::LayoutMismatch {
            engine_version: engine_version.to_owned(),
            engine_slots,
            compiled_slots,
        },
        None => AbiCheck::UnknownEngineVersion {
            engine_version: engine_version.to_owned(),
            compiled_slots,
        },
    }
}

/// How [`init_extension`][crate::entry_point::init_extension] should react to
/// the ABI layout check.
///
/// `#[non_exhaustive]`: a future release may add a policy, so a `match`
/// outside quack-rs needs a wildcard arm.
///
/// ```rust,compile_fail,E0004
/// use quack_rs::abi::AbiPolicy;
///
/// fn checks(policy: AbiPolicy) -> bool {
///     match policy {
///         AbiPolicy::Strict | AbiPolicy::Warn | AbiPolicy::AllowUnknownEngine => true,
///         AbiPolicy::Trust => false,
///         // error[E0004]: a wildcard arm is required
///     }
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum AbiPolicy {
    /// Refuse to load unless the layout is verified compatible.
    ///
    /// This is the default. It converts what would otherwise be silent
    /// mis-dispatch into a clear `LOAD` error naming the exact remedy.
    #[default]
    Strict,
    /// Perform the check and, on failure, print the diagnostic to stderr but
    /// continue loading.
    ///
    /// Note the channel: this cannot use `access.set_error`, because `DuckDB`'s
    /// loader throws whenever an extension called `set_error` — regardless of
    /// what the entry point returned — which would make `Warn` behave exactly
    /// like [`Strict`][Self::Strict]. The C extension API has no non-fatal
    /// diagnostic channel, so the message goes to stderr.
    ///
    /// Use this when the crate is built with `duckdb-1-5` but the extension
    /// provably calls only stable-region wrappers, and you want the mismatch
    /// visible without failing the load. **Calling into the unstable region
    /// after a failed check is undefined behaviour** — `Warn` does not make it
    /// safe, it only makes it loud.
    Warn,
    /// Refuse a layout the table says is *different*, but allow a `DuckDB`
    /// release the table has no entry for.
    ///
    /// This is the forward-compatibility knob. It still catches the dangerous,
    /// verifiable case — an extension built against v1.5.0 meeting v1.5.5 — while
    /// letting the extension load on a release newer than this build of quack-rs
    /// knows about.
    ///
    /// **Prefer setting `QUACK_RS_TARGET_DUCKDB_VERSION` instead**, which turns
    /// the same situation into a positive match rather than a suspended
    /// judgement. Reach for this only when the build cannot set that variable.
    ///
    /// The risk is real and asymmetric: `DuckDB` changed the unstable region in
    /// every minor release from v1.3.0 on, and in the v1.5.2 patch release, so
    /// an unknown version is *more* likely to differ than to match. Under this policy, an extension that calls into the
    /// unstable region on a release it was not built for is undefined behaviour.
    /// This is not hypothetical: before `DuckDB` v1.4.5 was added to the table, a
    /// v1.5.5 build loaded into v1.4.5 under this policy and segfaulted on its
    /// first unstable-region call. The refusal message for an unknown engine
    /// therefore never suggests this policy.
    AllowUnknownEngine,
    /// Skip the check entirely.
    ///
    /// Appropriate when the binary is stamped `C_STRUCT_UNSTABLE`, because
    /// `DuckDB` then refuses to load it into any release other than the one it
    /// was built for — making the runtime check redundant. Also appropriate when
    /// the `duckdb-1-5` feature is enabled but the extension provably calls only
    /// stable-region wrappers.
    Trust,
}

/// Whether this build of quack-rs was made with `QUACK_RS_REQUIRE_STRICT_ABI=1`
/// in the environment, so that every entry point applies [`AbiPolicy::Strict`]
/// whatever policy it names.
///
/// For a deployment that must not ship [`AbiPolicy::Warn`],
/// [`AbiPolicy::AllowUnknownEngine`] or [`AbiPolicy::Trust`]: set the variable
/// in the build that produces the extension, and a permissive policy in the
/// source has no effect (`AUDIT.md` section 17, F-06). A value other than `0`
/// or empty also turns it on, with a build warning. It is read when quack-rs is
/// compiled; Cargo rebuilds the crate when it changes.
#[must_use]
pub const fn strict_abi_required() -> bool {
    option_env!("QUACK_RS_STRICT_ABI_ONLY").is_some()
}

impl AbiPolicy {
    /// The policy an entry point applies when its options name `self`:
    /// [`Strict`][Self::Strict] in a build where [`strict_abi_required`] is
    /// true, `self` otherwise.
    #[must_use]
    pub const fn effective(self) -> Self {
        effective_policy(self, strict_abi_required())
    }
}

/// [`AbiPolicy::effective`] with the build's setting as an argument, so both
/// settings are testable in one build.
const fn effective_policy(policy: AbiPolicy, strict_required: bool) -> AbiPolicy {
    if strict_required {
        AbiPolicy::Strict
    } else {
        policy
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_strict_only_build_applies_strict_whatever_the_entry_point_names() {
        for policy in [
            AbiPolicy::Strict,
            AbiPolicy::Warn,
            AbiPolicy::AllowUnknownEngine,
            AbiPolicy::Trust,
        ] {
            assert_eq!(effective_policy(policy, true), AbiPolicy::Strict);
            assert_eq!(effective_policy(policy, false), policy);
        }
    }

    /// `u64::from_str` takes a leading `+`; a `DuckDB` version string never has
    /// one, in any of the three parts.
    #[test]
    fn parse_version_refuses_a_plus_sign_in_any_part() {
        assert_eq!(parse_version("v1.5.4"), Some((1, 5, 4)));
        for bad in ["v+1.5.4", "1.+5.4", "v1.5.+4", "v1..4", "v1.5.", "v-1.5.4"] {
            assert_eq!(parse_version(bad), None, "{bad}");
        }
    }

    /// A development engine version cannot be declared or looked up, so the
    /// refusal must not offer either as the fix: before, it told the user to
    /// set `QUACK_RS_TARGET_DUCKDB_VERSION=v1.5.6-dev123`, which the build
    /// silently drops.
    #[test]
    fn an_unknown_dev_engine_is_not_offered_remedies_that_cannot_apply() {
        for engine in ["v1.5.6-dev123", "0d3cd0e22e", ""] {
            let msg = AbiCheck::UnknownEngineVersion {
                engine_version: engine.to_owned(),
                compiled_slots: 546,
            }
            .error_message()
            .expect("a refusal has a message");
            assert!(msg.contains("not a release version"), "{engine}: {msg}");
            assert!(
                !msg.contains("set QUACK_RS_TARGET_DUCKDB_VERSION="),
                "{engine}: {msg}"
            );
            assert!(
                msg.contains("AbiPolicy::AllowUnknownEngine"),
                "{engine}: {msg}"
            );
        }
        // A release-shaped version keeps the declaration remedy, which works.
        let msg = AbiCheck::UnknownEngineVersion {
            engine_version: "v1.5.7".to_owned(),
            compiled_slots: 546,
        }
        .error_message()
        .expect("a refusal has a message");
        assert!(
            msg.contains("set QUACK_RS_TARGET_DUCKDB_VERSION=v1.5.7"),
            "{msg}"
        );
    }

    #[test]
    fn struct_size_is_a_whole_number_of_pointers() {
        assert_eq!(
            size_of::<duckdb_ext_api_v1>() % size_of::<*const c_void>(),
            0
        );
    }

    #[test]
    fn compiled_layout_is_one_we_have_verified() {
        let slots = compiled_slot_count();
        assert!(
            KNOWN_LAYOUTS.iter().any(|&(_, _, _, _, s)| s == slots),
            "libduckdb-sys resolved to a duckdb_ext_api_v1 with {slots} slots, which is not in \
             KNOWN_LAYOUTS. Re-run scripts/check-abi-table.py and add the new DuckDB release."
        );
    }

    #[test]
    fn stable_prefix_fits_inside_every_known_layout() {
        for &(_, _, _, _, slots) in KNOWN_LAYOUTS {
            assert!(slots > STABLE_API_SLOT_COUNT);
        }
    }

    #[test]
    fn known_layouts_are_sorted_and_non_overlapping() {
        let mut prev: Option<(u64, u64, u64)> = None;
        for &(ma, mi, lo, hi, _) in KNOWN_LAYOUTS {
            assert!(lo <= hi, "patch range {lo}..={hi} is inverted");
            let key = (ma, mi, lo);
            if let Some(p) = prev {
                assert!(p < key, "KNOWN_LAYOUTS must be sorted: {p:?} !< {key:?}");
            }
            prev = Some(key);
        }
    }

    #[test]
    fn slot_count_uniquely_identifies_a_layout() {
        // Two release families may not claim the same slot count, otherwise the
        // check in `check()` could pass for a layout it has not verified.
        let mut seen: Vec<usize> = KNOWN_LAYOUTS.iter().map(|&(.., s)| s).collect();
        seen.sort_unstable();
        let len_before = seen.len();
        seen.dedup();
        assert_eq!(
            len_before,
            seen.len(),
            "duplicate slot counts in KNOWN_LAYOUTS"
        );
    }

    #[test]
    fn parses_version_strings() {
        assert_eq!(parse_version("v1.5.4"), Some((1, 5, 4)));
        assert_eq!(parse_version("1.5.4"), Some((1, 5, 4)));
        assert_eq!(parse_version("v1.5"), None);
        assert_eq!(parse_version("v1.5.4.1"), None);
        assert_eq!(parse_version("v1.6.0-dev1234"), None);
        assert_eq!(parse_version(""), None);
        assert_eq!(parse_version("nonsense"), None);
    }

    #[test]
    fn maps_every_documented_release_family() {
        for (version, slots) in [
            ("v1.2.0", 408),
            ("v1.2.2", 408),
            ("v1.3.0", 428),
            ("v1.3.2", 428),
            ("v1.4.0", 459),
            ("v1.4.4", 459),
            ("v1.4.5", 459),
            ("v1.5.0", 545),
            ("v1.5.1", 545),
            ("v1.5.2", 546),
            ("v1.5.5", 546),
            ("v1.5.6", 546),
            ("v2.0.0", 548),
            ("v2.0.1", 548),
        ] {
            assert_eq!(expected_slot_count(version), Some(slots), "for {version}");
        }
    }

    /// The scenario the `abi-guard` CI job builds: `QUACK_RS_TARGET_DUCKDB_VERSION`
    /// declares v1.2.0 (408 slots) while `libduckdb-sys` is pinned to
    /// =1.10500.0, i.e. `DuckDB` 1.5.0's 545-slot layout.
    ///
    /// The job asserts on this exact message, and it must fire whatever the
    /// engine reports — the runner pulls `releases/latest`, so anything that
    /// depends on the engine version differing from the pin is a coin flip.
    /// Every engine argument below must reach the same verdict.
    #[test]
    fn declared_version_mismatch_matches_the_ci_regression_test() {
        for engine in [None, Some("v1.5.0"), Some("v1.5.5"), Some("v9.9.9")] {
            let check = decide(545, Some("v1.2.0"), engine);
            assert!(
                matches!(check, AbiCheck::DeclaredVersionMismatch { .. }),
                "engine {engine:?} gave {check:?}"
            );
            assert!(!check.is_compatible());
            let msg = check.error_message().expect("a refusal carries a message");
            assert!(
                msg.contains(
                    "QUACK_RS_TARGET_DUCKDB_VERSION says this extension was built against DuckDB"
                ),
                "the CI job greps for this exact prefix: {msg}"
            );
        }
    }

    #[test]
    fn does_not_extrapolate_beyond_verified_patches() {
        // Releases absent from the table (unreleased at the time it was last
        // regenerated) are unknown; guessing would defeat the purpose of the
        // guard.
        assert_eq!(expected_slot_count("v1.4.6"), None);
        assert_eq!(expected_slot_count("v1.5.7"), None);
        assert_eq!(expected_slot_count("v1.6.0"), None);
        assert_eq!(expected_slot_count("v2.0.2"), None);
        assert_eq!(expected_slot_count("v2.1.0"), None);
    }

    #[test]
    fn compatible_and_stable_only_are_the_only_passing_states() {
        assert!(AbiCheck::StableOnly.is_compatible());
        assert!(AbiCheck::Compatible {
            engine_version: "v1.5.4".into(),
            slots: 546
        }
        .is_compatible());
        assert!(!AbiCheck::LayoutMismatch {
            engine_version: "v1.5.0".into(),
            engine_slots: 545,
            compiled_slots: 546
        }
        .is_compatible());
        assert!(!AbiCheck::UnknownEngineVersion {
            engine_version: "v9.9.9".into(),
            compiled_slots: 546
        }
        .is_compatible());
        assert!(!AbiCheck::EngineVersionUnavailable {
            compiled_slots: 546
        }
        .is_compatible());
    }

    #[test]
    fn passing_states_have_no_error_message() {
        assert!(AbiCheck::StableOnly.error_message().is_none());
        assert!(AbiCheck::Compatible {
            engine_version: "v1.5.4".into(),
            slots: 546
        }
        .error_message()
        .is_none());
    }

    #[test]
    fn mismatch_message_names_both_layouts_and_the_remedy() {
        let msg = AbiCheck::LayoutMismatch {
            engine_version: "v1.5.0".into(),
            engine_slots: 545,
            compiled_slots: 546,
        }
        .error_message()
        .expect("mismatch must produce a message");
        assert!(msg.contains("546"));
        assert!(msg.contains("545"));
        assert!(msg.contains("v1.5.0"));
        // The remedy must be the stamping DuckDB 2.0 still loads: `C_STRUCT`
        // pinned to C API v1.5.6. `C_STRUCT_UNSTABLE` is named only as the
        // thing not to do.
        assert!(msg.contains("--abi-type C_STRUCT --duckdb-version v1.5.6"));
        assert!(msg.contains("Not `C_STRUCT_UNSTABLE`"));
        assert!(msg.contains("v2_entry_point!"));
        assert!(msg.contains("capi-v2-unstable"));
        assert!(!msg.contains("does not generate"));
    }

    #[test]
    fn mismatch_message_for_548_on_546_explains_duckdb_2_0_feature() {
        for engine_version in ["v1.5.6", "v1.5.5"] {
            let msg = AbiCheck::LayoutMismatch {
                engine_version: engine_version.into(),
                engine_slots: 546,
                compiled_slots: 548,
            }
            .error_message()
            .expect("mismatch must produce a message");
            assert!(msg.contains("548"), "{msg}");
            assert!(msg.contains("546"), "{msg}");
            assert!(msg.contains(engine_version), "{msg}");
            assert!(msg.contains("`duckdb-2-0`"), "{msg}");
            assert!(msg.contains("v2.0.0"), "{msg}");
            assert!(msg.contains("the 546-slot layout is stable"), "{msg}");
            assert!(!msg.contains("slot indices differ"), "{msg}");
            assert!(!msg.contains("older than v1.5.0"), "{msg}");
            assert!(msg.contains("v2_entry_point!"), "{msg}");
            assert!(msg.contains("capi-v2-unstable"), "{msg}");
            assert!(!msg.contains("does not generate"), "{msg}");
        }
    }

    #[test]
    fn unavailable_version_message_mentions_the_missing_probe() {
        let msg = AbiCheck::EngineVersionUnavailable {
            compiled_slots: 546,
        }
        .error_message()
        .expect("unavailable version must produce a message");
        assert!(msg.contains("duckdb_library_version"));
    }

    // ── The decision matrix ─────────────────────────────────────────────
    //
    // `decide` is the whole guard. These pin every branch, including engine
    // versions that do not exist yet — which is the case that decides whether an
    // extension survives a DuckDB release.

    #[test]
    fn a_known_engine_with_a_matching_layout_is_compatible() {
        assert!(matches!(
            decide(546, None, Some("v1.5.4")),
            AbiCheck::Compatible { slots: 546, .. }
        ));
    }

    #[test]
    fn a_known_engine_with_a_different_layout_is_a_mismatch() {
        assert!(matches!(
            decide(546, None, Some("v1.5.0")),
            AbiCheck::LayoutMismatch {
                engine_slots: 545,
                compiled_slots: 546,
                ..
            }
        ));
    }

    /// Regression: `DuckDB` v1.4.5 (459 slots) was missing from the table, so a
    /// 546-slot extension loaded into it was `UnknownEngineVersion` rather than
    /// a mismatch — and `AllowUnknownEngine` then let it load and segfault on
    /// its first unstable-region call. Every policy that refuses a verified
    /// mismatch must now refuse it.
    #[test]
    fn duckdb_1_4_5_is_a_verified_mismatch_for_a_1_5_build() {
        for compiled in [545, 546] {
            assert!(
                matches!(
                    decide(compiled, None, Some("v1.4.5")),
                    AbiCheck::LayoutMismatch {
                        engine_slots: 459,
                        ..
                    }
                ),
                "compiled {compiled}"
            );
        }
    }

    /// Regression: `DuckDB` v1.5.6 shipped after the table was last
    /// regenerated, so a `duckdb-1-5` extension built against it (or against
    /// v1.5.5) was refused as `UnknownEngineVersion` by the current `DuckDB`
    /// release. Its layout is the 546-slot one of v1.5.2 – v1.5.5.
    #[test]
    fn duckdb_1_5_6_has_the_1_5_2_layout() {
        assert!(matches!(
            decide(546, None, Some("v1.5.6")),
            AbiCheck::Compatible { slots: 546, .. }
        ));
        assert!(matches!(
            decide(545, None, Some("v1.5.6")),
            AbiCheck::LayoutMismatch {
                engine_slots: 546,
                compiled_slots: 545,
                ..
            }
        ));
    }

    /// `DuckDB` v2.0.0 appended two slots to the v1.5.2 – v1.5.6 layout, so a
    /// build against those bindings runs on it; a 1.5.0 build (545 slots, which
    /// v1.5.2 inserted into) does not, and neither does a 2.0 build on 1.5.6,
    /// which would read past the end of the engine's struct.
    #[test]
    fn duckdb_2_0_0_appends_to_the_1_5_2_layout() {
        assert!(matches!(
            decide(546, None, Some("v2.0.0")),
            AbiCheck::Compatible { slots: 546, .. }
        ));
        assert!(matches!(
            decide(548, None, Some("v2.0.0")),
            AbiCheck::Compatible { slots: 548, .. }
        ));
        assert!(matches!(
            decide(545, None, Some("v2.0.0")),
            AbiCheck::LayoutMismatch {
                engine_slots: 548,
                compiled_slots: 545,
                ..
            }
        ));
        // A 548-slot build (libduckdb-sys 1.20001.0) on DuckDB v1.5.6 (546 slots):
        // - Compatible when only the 546-slot prefix is needed (no `duckdb-2-0`);
        // - LayoutMismatch when `duckdb-2-0` requires all 548 slots.
        assert!(matches!(
            decide_with_min(548, 546, None, Some("v1.5.6")),
            AbiCheck::Compatible { slots: 546, .. }
        ));
        assert!(matches!(
            decide_with_min(548, 548, None, Some("v1.5.6")),
            AbiCheck::LayoutMismatch {
                engine_slots: 546,
                compiled_slots: 548,
                ..
            }
        ));
        // v1.5.0–v1.5.1 (545 slots) inserted slot 493 later, so NEVER compatible.
        assert!(matches!(
            decide_with_min(548, 546, None, Some("v1.5.0")),
            AbiCheck::LayoutMismatch {
                engine_slots: 545,
                compiled_slots: 548,
                ..
            }
        ));
        if cfg!(feature = "duckdb-2-0") {
            assert!(matches!(
                decide(548, None, Some("v1.5.6")),
                AbiCheck::LayoutMismatch {
                    engine_slots: 546,
                    compiled_slots: 548,
                    ..
                }
            ));
        } else {
            assert!(matches!(
                decide(548, None, Some("v1.5.6")),
                AbiCheck::Compatible { slots: 546, .. }
            ));
        }
        // Not extrapolated to an unverified patch release.
        assert!(matches!(
            decide(546, None, Some("v2.0.2")),
            AbiCheck::UnknownEngineVersion { .. }
        ));
    }

    #[test]
    fn default_api_version_selects_1_5_6_when_required() {
        assert_eq!(default_api_version_for(false, None), "v1.2.0");
        assert_eq!(default_api_version_for(false, Some("v1.5.5")), "v1.2.0");
        assert_eq!(default_api_version_for(false, Some("v1.5.6")), "v1.5.6");
        assert_eq!(default_api_version_for(false, Some("v2.0.2")), "v1.5.6");
        assert_eq!(default_api_version_for(true, None), "v1.5.6");
    }

    /// `DuckDB` v2.0.1 keeps v2.0.0's 548-slot layout (verified from its header
    /// by `scripts/check-abi-table.py` before it was listed), so it is checked
    /// exactly like v2.0.0. v2.0.2 is not in the table, and nothing in
    /// `DuckDB`'s own header promises a 2.0.x patch release keeps the layout
    /// (see "A `DuckDB` release the table has not seen" in the module docs): a
    /// `duckdb-1-5` build reports it as unknown, which `AbiPolicy::Strict`
    /// refuses with a message naming the remedies, and a build that declares
    /// v2.0.2 itself is accepted.
    #[test]
    fn duckdb_2_0_1_is_listed_and_an_unlisted_patch_release_is_unknown() {
        assert_eq!(expected_slot_count("v2.0.1"), Some(548));
        assert!(matches!(
            decide(548, None, Some("v2.0.1")),
            AbiCheck::Compatible { slots: 548, .. }
        ));
        assert!(matches!(
            decide(546, None, Some("v2.0.1")),
            AbiCheck::Compatible { slots: 546, .. }
        ));
        assert!(matches!(
            decide(545, None, Some("v2.0.1")),
            AbiCheck::LayoutMismatch {
                engine_slots: 548,
                compiled_slots: 545,
                ..
            }
        ));

        assert_eq!(expected_slot_count("v2.0.2"), None);
        for compiled in [546, 548] {
            let check = decide(compiled, None, Some("v2.0.2"));
            assert_eq!(
                check,
                AbiCheck::UnknownEngineVersion {
                    engine_version: "v2.0.2".into(),
                    compiled_slots: compiled,
                },
                "{compiled}-slot build"
            );
            let msg = check.error_message().expect("a refusal has a message");
            assert!(
                msg.contains("set QUACK_RS_TARGET_DUCKDB_VERSION=v2.0.2"),
                "{msg}"
            );
            assert!(msg.contains("upgrade quack-rs"), "{msg}");
            assert!(
                matches!(
                    decide(compiled, Some("v2.0.2"), Some("v2.0.2")),
                    AbiCheck::Compatible { .. }
                ),
                "{compiled}-slot build declaring v2.0.2"
            );
        }
        // Declaring v2.0.1 does not vouch for v2.0.2 either.
        assert!(matches!(
            decide(548, Some("v2.0.1"), Some("v2.0.2")),
            AbiCheck::UnknownEngineVersion { .. }
        ));
    }

    #[test]
    fn prefix_pairs_name_known_layouts_smaller_first() {
        for &(small, large) in PREFIX_LAYOUTS {
            assert!(small < large, "({small}, {large}) is not smaller-first");
            for slots in [small, large] {
                assert!(
                    KNOWN_LAYOUTS.iter().any(|&(.., s)| s == slots),
                    "{slots} is not a KNOWN_LAYOUTS slot count"
                );
            }
        }
    }

    #[test]
    fn an_unknown_engine_is_unknown_without_a_declaration() {
        assert!(matches!(
            decide(546, None, Some("v1.6.0")),
            AbiCheck::UnknownEngineVersion { .. }
        ));
    }

    #[test]
    fn declaring_the_engine_version_makes_an_unknown_release_compatible() {
        // The scenario that matters: DuckDB 1.6.0 ships, the community
        // repository rebuilds the extension against 1.6.0's headers, and the
        // build declares it. quack-rs has never heard of 1.6.0 and must still
        // accept it — the two structs came from the same header.
        assert!(matches!(
            decide(560, Some("v1.6.0"), Some("v1.6.0")),
            AbiCheck::Compatible { slots: 560, .. }
        ));
    }

    #[test]
    fn a_declaration_for_a_different_release_does_not_excuse_a_known_mismatch() {
        // Declared v1.5.4 (546) matches the compiled 546, so the declaration is
        // self-consistent — but the engine is v1.5.0, which is verifiably 545.
        assert!(matches!(
            decide(546, Some("v1.5.4"), Some("v1.5.0")),
            AbiCheck::LayoutMismatch {
                engine_slots: 545,
                compiled_slots: 546,
                ..
            }
        ));
    }

    #[test]
    fn a_declaration_contradicting_the_bindings_is_reported_first() {
        // Declared v1.5.5 (546 slots) but only 545 compiled in: Cargo resolved a
        // different libduckdb-sys than the build intended. Reported even though
        // the engine would otherwise look fine.
        assert!(matches!(
            decide(545, Some("v1.5.5"), Some("v1.5.0")),
            AbiCheck::DeclaredVersionMismatch {
                declared_slots: 546,
                compiled_slots: 545,
                ..
            }
        ));
    }

    #[test]
    fn an_unparseable_engine_version_is_unknown_not_a_match() {
        // A `-dev` build reports something like "v1.6.0-dev1234", which
        // `parse_version` rejects. It must not silently equal a declaration.
        assert!(matches!(
            decide(546, Some("v1.6.0"), Some("v1.6.0-dev1234")),
            AbiCheck::UnknownEngineVersion { .. }
        ));
    }

    #[test]
    fn a_missing_engine_version_is_never_compatible() {
        assert!(matches!(
            decide(546, Some("v1.5.4"), None),
            AbiCheck::EngineVersionUnavailable { .. }
        ));
    }

    #[test]
    fn declared_version_is_none_unless_it_parses() {
        // Nothing is set in this crate's own build, so it must be absent rather
        // than a bogus value that would short-circuit the check.
        assert_eq!(built_against_version(), None);
    }

    #[test]
    fn built_against_version_is_the_build_scripts_declaration() {
        // Holds however the crate was built: the value is exactly what build.rs
        // forwarded from QUACK_RS_TARGET_DUCKDB_VERSION, filtered for validity.
        assert_eq!(
            built_against_version(),
            option_env!("QUACK_RS_BUILT_AGAINST_DUCKDB").filter(|v| parse_version(v).is_some())
        );
    }

    #[test]
    fn a_declared_version_is_kept_only_if_it_parses() {
        assert_eq!(parse_declared_version(None), None);
        assert_eq!(parse_declared_version(Some("v1.5.5")), Some("v1.5.5"));
        assert_eq!(parse_declared_version(Some("1.4.4")), Some("1.4.4"));
        assert_eq!(parse_declared_version(Some("v1.6.0-dev42")), None);
        assert_eq!(parse_declared_version(Some("latest")), None);
        assert_eq!(parse_declared_version(Some("")), None);
    }

    #[test]
    fn declared_version_mismatch_is_a_failure_with_a_diagnostic() {
        let check = AbiCheck::DeclaredVersionMismatch {
            declared_version: "v1.5.0".into(),
            declared_slots: 545,
            compiled_slots: 546,
        };
        assert!(!check.is_compatible());
        let msg = check.error_message().expect("must produce a message");
        assert!(msg.contains("QUACK_RS_TARGET_DUCKDB_VERSION"), "{msg}");
        assert!(msg.contains("545") && msg.contains("546"), "{msg}");
        assert!(msg.contains("libduckdb-sys"), "{msg}");
    }

    #[test]
    fn unknown_version_message_lists_every_remedy_in_order() {
        let msg = AbiCheck::UnknownEngineVersion {
            engine_version: "v1.6.0".into(),
            compiled_slots: 546,
        }
        .error_message()
        .expect("unknown version must produce a message");
        // The message is what a user sees when a new DuckDB ships, so it has to
        // name the fix that does not require a quack-rs release first.
        let declare = msg
            .find("QUACK_RS_TARGET_DUCKDB_VERSION")
            .expect("declare remedy");
        let upgrade = msg.find("upgrade quack-rs").expect("upgrade remedy");
        let stable = msg
            .find("without the `duckdb-1-5`")
            .expect("stable-only remedy");
        assert!(declare < upgrade && upgrade < stable, "{msg}");
        // Never advise the opt-out: an unknown engine is exactly the case where
        // it can load a mis-dispatching binary (DuckDB v1.4.5 segfaulted this
        // way before it was added to the table).
        assert!(!msg.contains("AllowUnknownEngine"), "{msg}");
    }

    #[test]
    fn mismatch_message_for_a_pre_1_5_engine_does_not_advise_an_impossible_rebuild() {
        // A `duckdb-1-5` build cannot be compiled against DuckDB 1.4 headers, so
        // "rebuild against v1.4.4" alone is not actionable.
        let msg = AbiCheck::LayoutMismatch {
            engine_version: "v1.4.4".into(),
            engine_slots: 459,
            compiled_slots: 546,
        }
        .error_message()
        .expect("mismatch must produce a message");
        assert!(msg.contains("older than v1.5.0"), "{msg}");
        assert!(!msg.contains("AllowUnknownEngine"), "{msg}");
        let msg = AbiCheck::LayoutMismatch {
            engine_version: "v1.5.0".into(),
            engine_slots: 545,
            compiled_slots: 546,
        }
        .error_message()
        .expect("mismatch must produce a message");
        assert!(!msg.contains("older than v1.5.0"), "{msg}");
    }

    #[test]
    fn policies_are_ordered_from_safest_to_loosest() {
        // Strict and AllowUnknownEngine both reject a known-different layout;
        // only Trust skips the check outright. Pinned so a future variant does
        // not quietly widen the default.
        assert_eq!(AbiPolicy::default(), AbiPolicy::Strict);
        assert_ne!(AbiPolicy::AllowUnknownEngine, AbiPolicy::Trust);
        assert_ne!(AbiPolicy::AllowUnknownEngine, AbiPolicy::Strict);
    }

    #[test]
    fn default_policy_is_strict() {
        assert_eq!(AbiPolicy::default(), AbiPolicy::Strict);
    }

    #[test]
    fn unstable_api_flag_tracks_the_feature() {
        assert_eq!(uses_unstable_api(), cfg!(feature = "duckdb-1-5"));
    }

    #[test]
    fn min_required_slots_and_default_api_version_cover_all_feature_modes() {
        assert_eq!(
            min_required_slots_for(false, false, 548),
            STABLE_API_SLOT_COUNT
        );
        assert_eq!(min_required_slots_for(true, true, 548), 548);
        assert_eq!(min_required_slots_for(true, false, 548), 546);
        assert_eq!(min_required_slots_for(true, false, 546), 546);
        assert_eq!(min_required_slots_for(true, false, 545), 545);
        let unstable = uses_unstable_api();
        let v2 = cfg!(feature = "duckdb-2-0");
        assert_eq!(
            min_required_slots(548),
            min_required_slots_for(unstable, v2, 548)
        );

        let expected_ver = default_api_version_for(v2, built_against_version());
        assert_eq!(default_api_version(), expected_ver);
        assert_eq!(
            strict_abi_required(),
            option_env!("QUACK_RS_STRICT_ABI_ONLY").is_some()
        );
    }

    #[test]
    fn mismatch_msg_distinguishes_duckdb_2_0_appended_slots_from_real_shifts() {
        let appended = mismatch_msg("v1.5.6", 546, 548);
        assert!(appended.contains("DuckDB 2.0-appended"), "{appended}");

        // Same compiled 548 slots, but engine is 1.5.0 (545 slots — mid-struct shift).
        let shifted_150 = mismatch_msg("v1.5.0", 545, 548);
        assert!(
            !shifted_150.contains("DuckDB 2.0-appended"),
            "{shifted_150}"
        );

        // Same engine 546 slots, but extension compiled against 545 slots.
        let shifted_545 = mismatch_msg("v1.5.6", 546, 545);
        assert!(
            !shifted_545.contains("DuckDB 2.0-appended"),
            "{shifted_545}"
        );
    }

    #[test]
    fn pack_and_unpack_engine_version_roundtrips_all_components() {
        assert_eq!(unpack_engine_version(0), None);
        assert_eq!(unpack_engine_version(0x00FF_FFFF_FFFF_FFFF), None);
        assert_ne!(UNPARSEABLE_VERSION_SENTINEL, 0);
        assert_eq!(unpack_engine_version(UNPARSEABLE_VERSION_SENTINEL), None);

        for (ma, mi, pa) in [(0, 0, 0), (1, 5, 6), (2, 0, 1), (0x1234, 0x5678, 0x9ABC)] {
            let packed = pack_engine_version(ma, mi, pa);
            assert_ne!(packed, 0);
            assert_ne!(packed, 1);
            assert_ne!(packed, UNPARSEABLE_VERSION_SENTINEL);
            assert_eq!(unpack_engine_version(packed), Some((ma, mi, pa)));
        }

        // Components larger than `u16::MAX` saturate cleanly without corrupting neighbors.
        let saturated = pack_engine_version(u64::MAX, 2, 3);
        assert_eq!(
            unpack_engine_version(saturated),
            Some((u64::from(u16::MAX), 2, 3))
        );
    }

    #[test]
    fn parse_engine_version_prefix_accepts_dev_and_build_suffixes() {
        assert_eq!(parse_engine_version_prefix("v2.0.1"), Some((2, 0, 1)));
        assert_eq!(
            parse_engine_version_prefix("v2.0.1-dev123"),
            Some((2, 0, 1))
        );
        assert_eq!(parse_engine_version_prefix("v2.0.0+gabc"), Some((2, 0, 0)));
        assert_eq!(
            parse_engine_version_prefix("v1.5.6-rc1+meta"),
            Some((1, 5, 6))
        );
        assert_eq!(parse_engine_version_prefix("unknown"), None);
        assert_eq!(parse_engine_version_prefix(""), None);
    }
}
