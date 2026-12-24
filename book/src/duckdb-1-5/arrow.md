# Arrow Interop

> **Requires the `duckdb-1-5-4` feature flag.**

DuckDB's C API has a family of conversion functions (present since 1.4.4) that
move data directly between a `duckdb_data_chunk` and the
[Arrow C Data Interface](https://arrow.apache.org/docs/format/CDataInterface.html),
without a query result in between. The `quack_rs::arrow` module wraps all eight
of them.

## No `arrow` crate dependency

The Arrow C Data Interface is an **ABI**, not a library: `ArrowSchema` and
`ArrowArray` are plain `#[repr(C)]` records with a `release` callback.
`libduckdb-sys` defines them directly — and asserts in its own test suite that
they match arrow-rs's `FFI_ArrowSchema` / `FFI_ArrowArray` field for field — so
`quack-rs` speaks Arrow without pulling in the `arrow` crate, and an extension
that *does* use arrow-rs bridges across with a pointer cast.

## Why the feature is `duckdb-1-5-4` and not `duckdb-1-5`

All eight C functions are already in `duckdb_ext_api_v1` in DuckDB **1.4.4**
(`extension_api.hpp` at v1.4.4, slots 410 to 434; they moved to 411 to 509 in
1.5.0). The floor comes from the bindings: `libduckdb-sys` declared both records
as *opaque zero-sized* bindgen placeholders (`_unused: [u8; 0]`) until
**1.10504.0**, and the caller-allocated structs these functions need cannot be
created from a zero-sized type. `src/arrow.rs` carries a `const` assertion that
fails with exactly that message against an older binding. Because the feature
implies `duckdb-1-5`, an extension built with it also needs a DuckDB 1.5.0+
engine.

## The types

- `ArrowOptions` wraps `duckdb_arrow_options` and is freed by `duckdb_destroy_arrow_options`.
- `ArrowSchema` wraps the `ArrowSchema` ABI record and is freed by `release(schema)`.
- `ArrowArray` wraps the `ArrowArray` ABI record and is freed by `release(array)`.
- `ArrowConvertedSchema` wraps `duckdb_arrow_converted_schema` and is freed by
  `duckdb_destroy_arrow_converted_schema`.

`RawArrowSchema` and `RawArrowArray` are the ABI records themselves, re-exported
for code that already speaks the raw interface.

## Exporting a chunk

`ArrowOptions` carries the settings DuckDB renders Arrow with — the timezone for
`TIMESTAMPTZ`, the string offset width, registered extension types. Take them
from the *result* whose chunks you are exporting, so schema and data agree:

```rust,no_run
use quack_rs::arrow::{data_chunk_to_arrow, to_arrow_schema};
use quack_rs::query::QueryResult;

# fn demo(result: &mut QueryResult) -> Result<(), Box<dyn std::error::Error>> {
// SAFETY: the connection that ran this query stays open while `options` is
// in use — the options point at that connection's client context.
let options = unsafe { result.arrow_options() }?;

let columns: Vec<(String, quack_rs::types::LogicalType)> = (0..result.column_count())
    .filter_map(|i| Some((result.column_name(i)?, result.column_logical_type(i)?)))
    .collect();
let pairs: Vec<(&str, &quack_rs::types::LogicalType)> =
    columns.iter().map(|(n, t)| (n.as_str(), t)).collect();

let schema = to_arrow_schema(&options, &pairs)?;
assert_eq!(schema.format(), Some("+s")); // a record batch is a struct

while let Some(chunk) = result.next_chunk()? {
    let array = data_chunk_to_arrow(&options, &chunk)?;
    // hand `array` (plus `schema`) to any Arrow consumer
    let _ = array;
}
# Ok(())
# }
```

### `ArrowOptions` must not outlive its connection

The options hold a raw pointer to the connection's client context, and the
conversion functions dereference it. Used after the connection is closed they
read freed memory. `ArrowOptions<'conn>` carries that lifetime:

- `ArrowOptions::from_connection(&con)` is safe. It borrows the
  `OwnedConnection`, so the compiler rejects a `drop(con)` while the options
  are still in use.
- `ArrowOptions::from_raw_connection(raw)` (for a raw `duckdb_connection`) and
  `QueryResult::arrow_options()` / `ArrowOptions::from_result` are `unsafe`. A
  `QueryResult` does not borrow the connection that ran it, so nothing checks
  that the connection is still open. The caller must keep it open for as long
  as the options are used.

## Importing an array

Going the other way needs the Arrow schema translated into DuckDB's own type
descriptors first. That translation is reusable — do it once, not per batch:

```rust,no_run
use quack_rs::arrow::{data_chunk_from_arrow, schema_from_arrow, ArrowArray, ArrowSchema};

# fn demo(
#     con: libduckdb_sys::duckdb_connection,
#     schema: &mut ArrowSchema,
#     array: ArrowArray,
# ) -> Result<(), Box<dyn std::error::Error>> {
// SAFETY: `con` is a live DuckDB connection.
let converted = unsafe { schema_from_arrow(con, schema) }?;
// SAFETY: same connection; `array` was built against `schema`.
let chunk = unsafe { data_chunk_from_arrow(con, array, &converted) }?;
let _ = chunk.size();
# Ok(())
# }
```

Note the asymmetry, which mirrors what DuckDB actually does:

- `schema_from_arrow` **borrows** the schema. You still own it and it is released
  when its `ArrowSchema` drops.
- `data_chunk_from_arrow` **takes** the array by value. Before DuckDB
  clears the release callback, Rust releases the record on return. This
  includes preflight failures, native shape rejection before transfer and
  zero-column schemas on hosts before 2.0. Once DuckDB clears the callback,
  it alone releases the array, even when conversion subsequently fails.

The resulting chunk shares most buffers. The wrapper copies dictionary and
null-type columns into flat vectors for direct reads.

## Shape checks before import

For portability, use zero parent offset and exactly as many rows in each
child as in the parent. With one INTEGER child these are the observed results.

| Parent / child rows | DuckDB 1.5.6 | DuckDB 2.0.1 |
|---|---|---|
| 3 / 2 | Rust rejects before import | Rust rejects before import |
| 3 / 3 or 4 / 4 | All rows | All rows |
| 3 / 4 | First three rows | Engine rejects before transfer |

A child offset selects the first value and validity bit for this INTEGER
column. A parent offset is refused. The wrapper also checks for a released
record, missing children and mismatched column counts before the engine can
dereference the child pointers. Older hosts can read past the end otherwise.

It also refuses a **zero-row** array. DuckDB passes `arrow_array->length`
through as the chunk's capacity, and a capacity of zero trips a
`D_ASSERT(size > 0)` that aborts a debug build of DuckDB, while a release build
carries on. Skip empty batches, or create the empty chunk directly with
[`OwnedDataChunk::new`](https://docs.rs/quack-rs/latest/quack_rs/query/struct.OwnedDataChunk.html#method.new).

What it cannot check, and what `data_chunk_from_arrow`'s `# Safety` section
therefore makes the caller's job:

- **The array must conform to the converted schema.** Nothing in an Arrow
  array records its type, so DuckDB reads each child's buffers as the format
  the *schema* declares. An `int32` child imported under a `utf8` schema has
  its values read as string offsets into a buffer that does not exist. Arrays
  exported with `data_chunk_to_arrow` under the schema you converted conform.
- **A fixed-width dictionary whose indices can be NULL needs one element of
  padding** past its values: DuckDB points NULL indices at an entry there,
  and the copy `data_chunk_from_arrow` makes of every dictionary column reads
  it (`docs/upstream-duckdb-reports.md`, item 29).
- **The buffers must be as long as the lengths say**, and `length` must be
  the true row count. DuckDB allocates the chunk for `length` rows before its
  error handling starts, so an absurd length is an allocation failure that
  aborts the process.

It also refuses valid Arrow layouts that DuckDB imports wrongly: it walks the
array alongside its schema and returns `InvalidInput`, naming the node, for

- a **record batch with a nonzero `offset`** (the top-level struct array): DuckDB ignores
  a top-level offset and would import the wrong rows. The error says to export the batch
  without an offset and slice its children instead; an arrow-rs `RecordBatch::slice` is
  exported that way;
- a list, large list or map whose offsets are negative, decrease, or end past the child
  (DuckDB reads the child through them without a bounds check: a segmentation fault on 1.5.6
  and 2.0.0), a list view with a negative offset or size, a child (struct field, fixed-size-list
  child, union member) shorter than the rows its parent reads, and a dictionary index outside the
  dictionary;
- an offset below the top level that DuckDB applies to the wrong rows: a
  struct inside an offset struct or a list, a union's members, a run-end-encoded
  array's value validity (`docs/upstream-duckdb-reports.md`, item 24);
- a dictionary with NULLs under a list that starts past element 0, or with more
  than 2048 rows and NULLs of its own or an enclosing struct's, which DuckDB
  copies past a 2048-row heap mask (items 9 and 25);
- a dictionary whose values are themselves dictionary-encoded (item 26);
- list views that overlap or leave gaps (item 27);
- a sparse union whose `+us:` type codes are not `0, 1, …` (item 28), or
  whose `null_count` is not 0 (item 32);
- a dictionary whose `null_count` is -1 ("not computed", item 31);
- a `geoarrow.wkb` column read as more than 2048 rows (item 33);
- a run-end-encoded array where DuckDB reads a plain one: a fixed-size list's
  child, or another run-end array's values (item 24).

Arrays that `data_chunk_to_arrow` produced, paired with the schema they were
produced with, never take these shapes. Arrays from other producers can: one
that slices a nested array without copying it may leave offsets below the top
level. Copying the slice before export avoids them. Every error DuckDB
reports from the conversion arrives as `InvalidInput`. Display decodes DuckDB
exception JSON and leaves plain text intact. Use `ErrorData::message()` before
converting the error to retrieve the original text, including metadata.

## Round trips are not always exact

Two types come back different from an Arrow round trip through DuckDB's own
converters:

- `TIMETZ` comes back as `TIME` with the offset dropped:
  `01:02:03+05:30` returns as `01:02:03`.
- `BIT` comes back as `BLOB`.

Check the converted types (`ArrowConvertedSchema`) when a round trip must be
lossless.

DuckDB would export three kinds of value wrongly, with no error (checked on
1.4.4, 1.5.0 and 1.5.5), so `data_chunk_to_arrow` checks the chunk first and
refuses one that holds such a value, at any nesting depth:

- An `INTERVAL` whose microseconds exceed about ±106,751 days (2,562,047
  hours) would wrap, because Arrow counts nanoseconds in an `i64` and DuckDB
  multiplies by 1000 unchecked: `INTERVAL 2562048 HOUR` would export as a
  negative interval.
- A 39-digit `UHUGEINT` would export as a `decimal128(38, 0)` it does not
  fit; from 2^127 it comes out negative (`2^128 - 1` becomes `-1`).
- A 39-digit `HUGEINT` would export as a `decimal128(38, 0)` it does not fit,
  unless `arrow_lossless_conversion` is set (then it exports as a 16-byte
  fixed-size binary and is not refused).

After the export, the array is also checked against the schema DuckDB
declares for the chunk's types. Before 1.5.5, `BIGNUM` (and, from 1.5.0,
`GEOMETRY`) exported under `arrow_output_version = '1.4'` is written as
binary views while the schema declares plain binary, which a consumer reads as
offsets (`docs/upstream-duckdb-reports.md`, item 34); such an export is
refused. Set `arrow_output_version = '1.0'` on those releases.

## Bridging to arrow-rs

This sketch uses the `arrow` crate's `FFI_ArrowArray`, which quack-rs does not
depend on, so it is not compiled with the book:

```rust,ignore
// quack-rs -> arrow-rs
let ffi: FFI_ArrowArray = unsafe { std::mem::transmute(array.into_raw()) };

// arrow-rs -> quack-rs, neutralising the source so only one side releases
let array = unsafe { ArrowArray::take_from(std::ptr::from_mut(&mut ffi).cast()) };
```

`take_from` moves the record out and writes a released placeholder back, so the
foreign wrapper's own `Drop` becomes a no-op instead of a double free.

## Thread safety

None of these types are `Send` or `Sync`. The Arrow C Data Interface says nothing
about which thread may call `release`, and `duckdb_arrow_options` wraps a
`ClientProperties` tied to the connection's client context.
