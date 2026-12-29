# ABI Compatibility

This page explains DuckDB C Extension API ABI compatibility: which DuckDB releases a
quack-rs extension binary can load into, and how quack-rs guards against a layout
mismatch. A loadable extension does not link against DuckDB's symbols. DuckDB hands it a
pointer to a `duckdb_ext_api_v1` struct — an array of function pointers — and the
extension calls through it.

Two things have to agree about that struct's layout: the header your extension
was **compiled** against (whichever `libduckdb-sys` version Cargo resolved), and
the DuckDB binary that is **loading** it. When they disagree, every call lands on
the wrong slot.

## The struct has two halves

| Region | Slots | Guarantee |
|--------|-------|-----------|
| Stable | `0 .. 357` | Frozen since DuckDB v1.2.0 — same slots, same order, same signatures in every release through v2.0.1 (two slots, 114 and 138, were renamed `varint` → `bignum` in v1.4.0 with an identical struct layout) |
| Unstable | `357 ..` | Before v1.5.6, DuckDB twice **inserted** new entries in the middle, shifting every later slot; v2.0.0 – v2.0.1 only appended |

The stable prefix is what makes "build once, load anywhere" possible. The
unstable tail has not always been append-only:

| DuckDB | Total slots | What moved |
|--------|-------------|------------|
| v1.2.0 – v1.2.2 | 408 | baseline |
| v1.3.0 – v1.3.2 | 428 | appended |
| v1.4.0 – v1.4.5 | 459 | `duckdb_create_varint` → `duckdb_create_bignum`; appended |
| v1.5.0 – v1.5.1 | 545 | `duckdb_appender_clear` **inserted** at slot 410 |
| v1.5.2 – v1.5.6 | 546 | `duckdb_geometry_type_get_crs` **inserted** at slot 493 |
| v2.0.0 – v2.0.1 | 548 | `duckdb_create_timestamp_tz_ns`, `duckdb_get_timestamp_tz_ns` appended |

DuckDB v1.5.6 declares all 546 slots stable for extensions that target C API
v1.5.6 (earlier releases declared only the first 357 stable). The layout itself
is unchanged from v1.5.2. DuckDB v2.0.0 and v2.0.1 still declare C API v1.5.6
for this struct, and their first 546 declarations are textually identical to
v1.5.6's, so a build against the v1.5.2 – v1.5.6 bindings dispatches correctly
on v2.0.0 – v2.0.1.
`scripts/check-abi-table.py` derives this table from each release's
`duckdb_extension.h`.

Every family from v1.2 to v1.5 changed the unstable tail, and twice (v1.5.0 and
v1.5.2) an insertion in the middle shifted every later slot.

## Which half are you using?

Everything quack-rs exposes by default lives in the stable prefix: scalar,
aggregate, table and cast functions, vectors, data chunks, values, SQL macros,
replacement scans, the [`query`](../data/values-and-parameters.md) API and the
`datetime` conversions.

The `duckdb-1-5`, `duckdb-1-5-3`, `duckdb-1-5-4` and `duckdb-2-0` features wrap
the unstable half — covering scalar bind/init, copy functions in both
directions, the Arrow C Data Interface bridge, catalog access, `ErrorData`,
`FileSystem`, `Expression`, `SelectionVector`, config options, table descriptions,
`TIME_NS` values, `TIMESTAMPTZ_NS` (`duckdb-2-0`), and the client context.

`abi::uses_unstable_api()` reports which half a build uses. The book's own test
build enables `duckdb-1-5-4` (and therefore `duckdb-1-5`), so this block is
compiled there but not run:

```rust,no_run
use quack_rs::abi;

// false unless `duckdb-1-5` is enabled.
assert!(!abi::uses_unstable_api());
```

## Why DuckDB does not catch this for you

DuckDB validates the ABI metadata in your extension's footer:

| ABI type | Version field (`-dv`) means | Accepted by |
|----------|-------------|-------------|
| `C_STRUCT` | the **C API** version (`v1.2.0` or `v1.5.6`) | any DuckDB whose C API version is at least that — then handed the *whole* struct, unstable region included. v1.2.0 – v1.5.5 declare C API `v1.2.0`; v1.5.6 and v2.0.0 declare `v1.5.6` |
| `C_STRUCT_UNSTABLE` | an exact **DuckDB release** (`v1.5.5`, or `v2.0.1` for C API v2) | that exact release only; DuckDB 2.0 sends every such binary to the C API v2 entry point `<name>_init_c_api_v2`, which V1 entry points do not export (exported only via `v2_entry_point!` under the opt-in `capi-v2-unstable` feature) |

So a `C_STRUCT` `v1.2.0` binary that touches the unstable region loads happily
into the wrong DuckDB and then mis-dispatches. DuckDB's own `extension-template-c` says:

> WARNING: When set to 1, the `duckdb_extension.h` from the
> `TARGET_DUCKDB_VERSION` must be used, using any other version of the header is
> unsafe.

Built against v1.5.0's headers and loaded into v1.5.5, an extension calling
`ClientContext::from_connection` invokes `duckdb_destroy_client_context` on a
`duckdb_connection`. In practice:

```text
double free or corruption (out)
Aborted (core dumped)
```

## What quack-rs does

Two layers.

**Build metadata.** If you enable `duckdb-1-5`, build against the v1.5.2 – v1.5.6
bindings (`libduckdb-sys` `~1.10506.0`) and stamp the binary `C_STRUCT` with C API
`v1.5.6` (`quack_rs::DUCKDB_API_VERSION_1_5_6`): `append_metadata --abi-type C_STRUCT
--duckdb-version v1.5.6`. DuckDB v1.5.5 and earlier then refuse it at `LOAD` ("The
file was built for DuckDB C API version 'v1.5.6'..."), and v1.5.6 and v2.0.0 load
it. With `extension-ci-tools`, set in the `Makefile`:

```makefile
TARGET_DUCKDB_VERSION=v1.5.6
# and leave USE_UNSTABLE_C_API unset (or 0)
```

`generate_scaffold` writes this from a `ScaffoldConfig`, pins `libduckdb-sys` to
`~1.10506.0`, and rejects a `target_duckdb_version` that does not match
`use_unstable_c_api`:

```rust
use quack_rs_tools::scaffold::ScaffoldConfig;

let config = ScaffoldConfig {
    name: "my_ext".to_string(),
    target_duckdb_version: quack_rs::DUCKDB_API_VERSION_1_5_6.to_string(),
    ..ScaffoldConfig::default()
};
```

Stamping `C_STRUCT_UNSTABLE` with the exact DuckDB release
(`USE_UNSTABLE_C_API=1`, `use_unstable_c_api: true`) still pins a V1 binary to one
1.x release, whereas DuckDB 2.0 routes every `C_STRUCT_UNSTABLE` binary to the C API v2
entry point (`<name>_init_c_api_v2`, available behind `capi-v2-unstable` via
`v2_entry_point!`), and `extension-ci-tools` `v2.0-cyanoptera` still stamps
`C_STRUCT_UNSTABLE` when `USE_UNSTABLE_C_API=1`. The V1 scaffold refuses
`C_STRUCT_UNSTABLE` with a 2.x release; `append_metadata` accepts it with a reminder
about `capi-v2-unstable` and checks for `<name>_init_c_api_v2`.

**Runtime guard.** When a `duckdb-1-5*` feature is enabled, [`abi::check`] compares
the compiled-in slot count against the layout the running engine uses, resolved from
`duckdb_library_version()` — which lives at stable slot 7 and is therefore always
dispatched correctly. (Without those features the check reports `StableOnly` and
always passes.) The entry point applies it according to an [`AbiPolicy`]:

| Policy | Behaviour |
|--------|-----------|
| `Strict` (default) | Refuse to load, with a message naming both layouts and the fix |
| `AllowUnknownEngine` | Refuse a layout the table knows is different; allow a release the table has no entry for |
| `Warn` | Print the diagnostic to stderr, then load anyway (`set_error` would fail the load) |
| `Trust` | Skip the check |

`AllowUnknownEngine` and `Trust` are only as safe as your knowledge of the
engine: calling into the unstable region of a layout the extension was not built
for is undefined behaviour. Before DuckDB v1.4.5 was in quack-rs's table, a
v1.5.5 build loaded into v1.4.5 under `AllowUnknownEngine` and segfaulted.

The two lines below are alternatives: both define the same exported symbol, so
they do not compile together.

```rust,ignore
use quack_rs::abi::AbiPolicy;

// Default: Strict.
quack_rs::entry_point!(my_ext_init_c_api, register);

// Explicit — appropriate when the binary's metadata already makes DuckDB refuse
// the wrong release: C_STRUCT_UNSTABLE on 1.x. For C_STRUCT v1.5.6 (built
// against the v1.5.6 bindings) DuckDB refuses every release before v1.5.6,
// and Trust then rests on DuckDB's statement that C API v1.5.6 is stable;
// the default Strict guard checks the engine's layout instead.
quack_rs::entry_point!(my_ext_init_c_api, AbiPolicy::Trust, register);
```

A refused load looks like this (a v1.5.0 build loaded into DuckDB v1.5.5):

```text
DuckDB C extension API layout mismatch: this extension was built against a
duckdb_ext_api_v1 with 545 slots, but DuckDB v1.5.5 provides 546. The extension
uses the unstable region of the C API (quack-rs feature `duckdb-1-5`), whose slot
indices differ between these releases, so loading it would dispatch to the wrong
functions. Rebuild the extension against DuckDB v1.5.5. Stamp a V1 build that uses
the unstable region with `--abi-type C_STRUCT --duckdb-version v1.5.6` (with
extension-ci-tools: `TARGET_DUCKDB_VERSION=v1.5.6` and no `USE_UNSTABLE_C_API`)
so DuckDB itself refuses it before v1.5.6, from which the 546-slot layout is stable. Not
`C_STRUCT_UNSTABLE`: DuckDB 2.0 loads such a binary only through the C API v2
entry point (`<name>_init_c_api_v2`, exported only via `v2_entry_point!` under the
opt-in `capi-v2-unstable` feature).
```

For a `duckdb-2-0` build (548 slots) loaded into a 546-slot 1.5.x engine, the message
explains that slots 546–547 were appended in DuckDB v2.0.0 and advises upgrading to
DuckDB v2.0.0+ or rebuilding without the `duckdb-2-0` feature. For an engine older than
v1.5.0 the advice changes too: such an engine cannot run a `duckdb-1-5` build at all, so
the message says to build a variant without those features or to upgrade DuckDB.

## The bindings read the whole struct, so quack-rs bounds what they can reach

`libduckdb-sys` generates its `duckdb_ext_api_v1` with every slot of the release it was
generated from (546 for the 1.5.x bindings, 548 for 2.0), whatever quack-rs features are on.
Its `duckdb_rs_extension_api_init` asks DuckDB for the struct and reads **every one of those
slots** through the returned pointer before `abi::check` can run, because the check itself
reaches `duckdb_library_version` through that table. DuckDB's struct has only the engine's own
number of slots, so the pointer, handed over as it is, makes a build against the 546-slot
bindings loaded into DuckDB 1.4.x (459 slots) read 87 pointers (696 bytes on a 64-bit target)
past the end of it, and into 1.5.0 or 1.5.1 (545 slots) one pointer. That is a read outside the
object DuckDB returned, undefined behaviour whether or not the memory after it is mapped.
quack-rs up to 0.20.0 did this on every such `LOAD`, also for a default-feature build that
the check then lets load as `StableOnly`, and relied on the memory being mapped; no crash was
ever observed. Miri reports the read on any exactly sized table.

The entry points no longer hand it over. They wrap the `access` struct so that the bindings'
`get_api` returns a **zero-padded copy** of the engine's table, as long as the bindings' struct
and holding only the slots the engine has. The count comes from slot 7
(`duckdb_library_version`, in the stable prefix every engine provides, so safe to read first)
and the layout table; for a release the table does not list, `Strict` takes what DuckDB
guarantees for the C API version the extension asked for: the 546 slots of C API v1.5.6
(declared under `DUCKDB_API_VERSION_AT_LEAST(1, 5, 6)`) for v1.5.6 or later, the 357-slot
stable prefix before it. That holds even when the build declares the release with
`QUACK_RS_TARGET_DUCKDB_VERSION`: the declaration lets `Strict` load there, but it is the
build's word, not something checked, and a wrong one must not make the bindings read past the
engine's table. A declared build that calls a slot past the guarantee gets an error for that
call (the slot is NULL). Every other policy takes the whole compiled struct, as the bindings always
did, because those policies exist to run on releases the table lacks. A slot the engine does
not have is NULL: the bindings skip it, and a wrapper that needs it panics (a caught panic,
an ordinary SQL error) instead of calling whatever followed the engine's table.

This bounds the *read*. It does not make `Warn` or `Trust` safe on a mismatched layout: a
layout that **inserts** a slot (1.5.0 and 1.5.1 against 1.5.2 and later) still dispatches to
the wrong function, padded or not, which is what the layout check refuses.

## Unknown DuckDB versions

`Strict` also refuses a DuckDB release quack-rs has no verified layout for — a
newer release (such as v2.0.2 or v2.1.0), or a `-dev` build. That is deliberate:
DuckDB changed the unstable region in every minor release from 1.3.0 to 2.0.0, and
in the 1.5.2 patch release, so "unknown" is not evidence of "compatible". DuckDB's
own header says the same: DuckDB v2.0.0's `duckdb_extension.h` opens with "this API
is not yet stable, meaning it is only guaranteed to work for this specific DuckDB
version", and v2.0.0 itself added two slots to the band that v1.5.6 had declared
stable. So a `duckdb-1-5*` extension that loads into 1.5.6, 2.0.0 and 2.0.1 is refused by
a later release until a quack-rs release lists it or you rebuild with
`QUACK_RS_TARGET_DUCKDB_VERSION` set to it; an extension built with the default
features reports `StableOnly` and loads there. A build
against the v1.5.2 – v1.5.6 bindings is accepted on v2.0.0, whose layout only
appends to it; a build against 1.5.0/1.5.1 (545 slots) is still refused there.
The refusal lists the fixes, best first:

1. rebuild against the release you are targeting and set
   `QUACK_RS_TARGET_DUCKDB_VERSION` to it, which turns the check into a
   positive match without waiting for a quack-rs release;
2. upgrade quack-rs to a version whose layout table lists that release;
3. if the extension does not need the unstable region, build it without the
   `duckdb-1-5` features: the stable prefix is laid out identically in every
   DuckDB from v1.2.0 through v2.0.0.

It never suggests `AllowUnknownEngine` or `Trust`, for the reason above.

## Forbidding the permissive policies in a build

`Warn`, `AllowUnknownEngine` and `Trust` exist for builds that know more than
the layout table does. A deployment that must not ship any of them can say so
in the build rather than by reading every entry point: build the extension with
`QUACK_RS_REQUIRE_STRICT_ABI=1` in the environment, and every entry point
applies `Strict`, whatever policy its source names.
[`abi::strict_abi_required`] reports whether a build was made that way, and
[`AbiPolicy::effective`] gives the policy an entry point will apply. A value
other than `1`, `0` or empty also turns it on, with a build warning, so a
misspelt request does not produce the permissive build. It is an environment
variable, not a Cargo feature, so that `--all-features` and feature unification
cannot turn it on in a test build that exercises the other policies. CI builds
once with it set and checks that `Warn` and `Trust` are then refused.

It does not make an unlisted engine loadable: that still needs
`QUACK_RS_TARGET_DUCKDB_VERSION` (above) or a quack-rs release that lists it.

`scripts/check-abi-table.py` re-derives quack-rs's layout table from every
upstream release header and runs in CI, so the table tracks DuckDB.

[`abi::check`]: https://docs.rs/quack-rs/latest/quack_rs/abi/fn.check.html
[`AbiPolicy`]: https://docs.rs/quack-rs/latest/quack_rs/abi/enum.AbiPolicy.html
[`abi::strict_abi_required`]: https://docs.rs/quack-rs/latest/quack_rs/abi/fn.strict_abi_required.html
[`AbiPolicy::effective`]: https://docs.rs/quack-rs/latest/quack_rs/abi/enum.AbiPolicy.html#method.effective
