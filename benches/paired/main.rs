// SPDX-License-Identifier: MIT
//! One sample per process. The driver selects the baseline or candidate loop.
use quack_rs::{
    aggregate::{AggregateState, FfiState},
    arrow::{data_chunk_to_arrow, ArrowArray, ArrowOptions},
    client_context::ClientContext,
    database::OwnedDatabase,
    file_system::{FileOpenOptions, FileSystem},
    query::OwnedConnection,
    types::{LogicalType, TypeId},
    value::Value,
    warning::{ExtensionWarning, WarningCollector, WarningSeverity},
};
use std::{
    hint::black_box,
    sync::atomic::{AtomicUsize, Ordering::Relaxed},
    time::Instant,
};
mod count;

fn timed<T>(f: impl FnOnce() -> T) -> (u128, usize, T) {
    let a = count::CALLS.load(Relaxed);
    let start = Instant::now();
    let out = black_box(f());
    (
        start.elapsed().as_nanos(),
        count::CALLS.load(Relaxed) - a,
        out,
    )
}
fn warning(n: usize) {
    let w = WarningCollector::with_limit(if n == 0 { 10000 } else { n });
    let emit = || {
        w.emit(ExtensionWarning {
            code: "test",
            severity: WarningSeverity::Critical,
            message: String::new(),
            cwe: None,
        })
    };
    for _ in 0..n {
        emit();
    }
    let (ns, a, ()) = timed(|| {
        for _ in 0..1000 {
            emit();
        }
    });
    assert_eq!(w.len() + w.dropped() as usize, n + 1000);
    println!("{ns},{a},{},{}", w.len(), w.dropped());
}
fn file(con: &OwnedConnection, path: &str) {
    // SAFETY: the connection outlives the context and handle.
    let ctx = unsafe { ClientContext::from_connection(con.as_raw()) }.unwrap();
    let fs = FileSystem::from_client_context(&ctx).unwrap();
    let f = fs
        .open(
            &std::ffi::CString::new(path).unwrap(),
            &FileOpenOptions::read_only(),
        )
        .unwrap();
    let mut buf = vec![];
    let (ns, a, n) = timed(|| f.read_to_end(&mut buf).unwrap());
    assert_eq!(n, buf.len());
    assert_eq!(buf, std::fs::read(path).unwrap());
    let digest = buf.iter().fold(0xcbf29ce484222325u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    });
    println!("{ns},{a},{},{digest:x}", buf.capacity());
}
fn list(n: usize) {
    let items: Vec<_> = (0..n as i64).map(Value::bigint).collect();
    let list = Value::list_value(&LogicalType::new(TypeId::BigInt), &items).unwrap();
    if n == 100000 {
        let (ns, a, text) = timed(|| list.as_str().unwrap());
        assert_eq!(text, format!("{:?}", (0..n).collect::<Vec<_>>()));
        println!("{ns},{a},0,{}", text.len());
    } else {
        let mut ns = 0;
        let mut a = 0;
        for _ in 0..65536 / n {
            let (t, c, values) = timed(|| list.list_items());
            ns += t;
            a += c;
            assert_eq!(values.len(), n);
            for (i, v) in values.iter().enumerate() {
                assert_eq!(v.as_i64(), Some(i as i64));
            }
        }
        println!("{ns},{a},0,65536");
    }
}
fn union(con: &OwnedConnection) {
    let mut q=con.query("SELECT CASE WHEN i%11=0 THEN NULL WHEN i%3=0 THEN union_value(a := i)::UNION(a BIGINT,b BIGINT) ELSE union_value(b := i)::UNION(a BIGINT,b BIGINT) END FROM range(4096) t(i)").unwrap();
    let chunks = [
        q.next_chunk().unwrap().unwrap(),
        q.next_chunk().unwrap().unwrap(),
    ];
    assert!(chunks.iter().all(|c| c.size() == 2048));
    let mut out = Vec::with_capacity(500 * 2048);
    let (ns, a, ()) = timed(|| {
        for k in 0..500 {
            // SAFETY: both flat UNION chunks stay alive and unchanged.
            unsafe {
                let r = chunks[k % 2].reader(0);
                #[cfg(candidate)]
                out.extend(r.read_union_tags());
                #[cfg(not(candidate))]
                out.extend((0..2048).map(|i| r.is_valid(i).then(|| r.read_union_tag(i))));
            }
        }
    });
    assert_eq!(out.len(), 500 * 2048);
    for (j, tag) in out.iter().enumerate() {
        let i = j % 4096;
        assert_eq!(*tag, (i % 11 != 0).then_some(u8::from(i % 3 != 0)));
    }
    println!("{ns},{a},0,{}", out.len());
}
static DROPS: AtomicUsize = AtomicUsize::new(0);
#[derive(Default)]
struct Sum(u64);
impl AggregateState for Sum {}
impl Drop for Sum {
    fn drop(&mut self) {
        DROPS.fetch_add(1, Relaxed);
    }
}
fn groups(n: usize) {
    type State = FfiState<Sum>;
    let width = 1000000 / n;
    // SAFETY: one distinct aligned DuckDB allocation per group, initialized
    // before access. Exclusive borrows end before any slot is revisited.
    unsafe {
        let mut slots: Vec<_> = (0..n)
            .map(|_| {
                let p: libduckdb_sys::duckdb_aggregate_state =
                    libduckdb_sys::duckdb_malloc(State::size() as _).cast();
                assert!(!p.is_null());
                State::init_callback(std::ptr::null_mut(), p);
                p
            })
            .collect();
        let (ns, a, ()) = timed(|| {
            let mut i = 0;
            while i < 1000000 {
                let g = i / width;
                let end = ((g + 1) * width).min((i / 2048 + 1) * 2048);
                #[cfg(candidate)]
                let state = State::with_state_mut(black_box(slots[g])).unwrap();
                for row in i..end {
                    #[cfg(not(candidate))]
                    let state = State::with_state_mut(black_box(slots[g])).unwrap();
                    state.0 += black_box(row as u64);
                }
                i = end;
            }
        });
        let mut total = 0;
        for (g, p) in slots.iter().enumerate() {
            let sum = State::with_state_mut(*p).unwrap().0;
            assert_eq!(
                sum,
                ((g * width) as u64..((g + 1) * width) as u64).sum::<u64>()
            );
            total += sum;
        }
        assert_eq!(total, 499999500000);
        State::destroy_callback(slots.as_mut_ptr(), n as _);
        assert_eq!(DROPS.load(Relaxed), n);
        for p in slots {
            libduckdb_sys::duckdb_free(p.cast());
        }
        println!("{ns},{a},{n},{total}");
    }
}
fn arrow(con: &OwnedConnection, mode: &str) {
    let opts = ArrowOptions::from_connection(con).unwrap();
    let sql=match mode {
        "invalid-huge"=>"SELECT CASE WHEN i=2047 THEN 10::HUGEINT*10000000000000000000000000000000000000::HUGEINT ELSE i END FROM range(2048) t(i)",
        "invalid-interval"=>"SELECT CASE WHEN i=2047 THEN INTERVAL '10000000000000000 microseconds' ELSE INTERVAL '1 second' END FROM range(2048) t(i)",
        _=>"SELECT CASE WHEN i%11<>0 THEN i::HUGEINT END, CASE WHEN i%11<>0 THEN i*INTERVAL '1 microsecond' END FROM range(2048) t(i)",
    };
    let mut q = con.query(sql).unwrap();
    let chunk = q.next_chunk().unwrap().unwrap();
    assert_eq!(chunk.size(), 2048);
    if mode.starts_with("invalid") {
        let (ns, a, ()) = timed(|| {
            for _ in 0..300 {
                let Err(e) = data_chunk_to_arrow(&opts, &chunk) else {
                    panic!("accepted invalid export")
                };
                assert!(e.to_string().contains(if mode == "invalid-huge" {
                    "HUGEINT"
                } else {
                    "INTERVAL"
                }));
            }
        });
        println!("{ns},{a},0,300-errors");
        return;
    }
    let mut ns = 0;
    let mut a = 0;
    for _ in 0..300 {
        let (t, c, mut array) = timed(|| {
            if mode == "raw" {
                let mut out = ArrowArray::empty();
                // SAFETY: live handles and fresh output. Only valid input uses this path.
                unsafe {
                    let e = libduckdb_sys::duckdb_data_chunk_to_arrow(
                        opts.as_raw(),
                        chunk.as_raw(),
                        out.as_mut_ptr(),
                    );
                    assert!(!quack_rs::error_data::ErrorData::from_raw(e).has_error());
                }
                out
            } else {
                data_chunk_to_arrow(&opts, &chunk).unwrap()
            }
        });
        ns += t;
        a += c;
        assert_eq!(array.len(), 2048);
        assert_eq!(array.child_count(), 2);
        for col in 0..2 {
            // SAFETY: the producer owns live decimal128 and month_day_nano
            // buffers until release. Read only initialized, non-NULL rows.
            unsafe {
                let r = &*array.child(col).unwrap().as_ptr();
                assert_eq!(
                    (r.length, r.offset, r.n_buffers, r.null_count),
                    (2048, 0, 2, 187)
                );
                let valid = (*r.buffers).cast::<u8>();
                let data = (*r.buffers.add(1)).cast::<u8>();
                for i in 0..2048 {
                    assert_eq!(*valid.add(i / 8) & (1 << (i % 8)) != 0, i % 11 != 0);
                    if i % 11 != 0 {
                        let v = data.add(i * 16).cast::<i128>().read_unaligned();
                        assert_eq!(
                            v,
                            if col == 0 {
                                i as i128
                            } else {
                                (i as i128 * 1000) << 64
                            }
                        );
                    }
                }
            }
        }
        assert!(!array.is_released());
        array.release();
        assert!(array.is_released());
    }
    println!("{ns},{a},300,614400");
}

fn main() {
    // Catch stale workspace artifacts before accepting any measurement.
    let probe = WarningCollector::with_limit(1);
    for severity in [WarningSeverity::High, WarningSeverity::Critical] {
        probe.emit(ExtensionWarning {
            code: "probe",
            severity,
            message: String::new(),
            cwe: None,
        });
    }
    assert_eq!(
        probe.drain()[0].severity == WarningSeverity::Critical,
        cfg!(candidate)
    );
    let args: Vec<_> = std::env::args().collect();
    let _dispatch = quack_rs_tools::testing::InMemoryDb::open().unwrap();
    let db = OwnedDatabase::open_in_memory().unwrap();
    let con = db.connect().unwrap();
    con.execute("SET threads=1").unwrap();
    match args[1].as_str() {
        "warning" => warning(args[2].parse().unwrap()),
        "file" => file(&con, &args[2]),
        "list" => list(args[2].parse().unwrap()),
        "union" => union(&con),
        "arrow" => arrow(&con, &args[2]),
        "groups" => groups(args[2].parse().unwrap()),
        _ => panic!("unknown case"),
    }
}
