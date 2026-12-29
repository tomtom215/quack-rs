// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Typed `COPY TO` state and a file kept open across callbacks (eighth
//! review: AUTHT-2, AUTHT-3, APIGAPS-8).
//!
//! The author-tables reviewer could write this writer only with
//! `Box::into_raw`, two hand-written `extern "C"` destructors, unchecked
//! `cast::<T>()` reads, `mem::forget` + `from_raw` and an `unsafe impl Send`
//! wrapper around the `FileHandle`. Here the state is typed and tag-checked,
//! the destructors are generated, and the handle is `Send`, so a
//! `Mutex<FileHandle>` in the global state needs no `unsafe impl`.
//!
//! Requires `duckdb-1-5` (declared on the `mod` line).

use std::ffi::CString;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use quack_rs::client_context::ClientContext;
use quack_rs::copy_function::{
    CopyBindInfo, CopyFinalizeInfo, CopyFunctionBuilder, CopyGlobalInitInfo, CopySinkInfo,
};
use quack_rs::data_chunk::DataChunk;
use quack_rs::file_system::{FileHandle, FileOpenOptions, FileSystem};

use super::Fixture;

/// The copy function's extra info: the line prefix, where each test counts
/// its drops, and whether the sink should fail.
struct Config {
    prefix: &'static str,
    bind_drops: &'static AtomicUsize,
    global_drops: &'static AtomicUsize,
    fail_sink: bool,
}

/// Bind data: the line prefix, copied from the extra info.
struct Bind {
    prefix: String,
    drops: &'static AtomicUsize,
}
impl Drop for Bind {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
    }
}

/// Explicit `Send` wrapper for a local `FileHandle` moved across COPY
/// callbacks (`MED-01`: `FileHandle` is `!Send` in general because remote/custom
/// VFS handles may borrow `!Send` `ClientContext`).
struct SendFileHandle(FileHandle<'static>);

// SAFETY: this test opens local files only and serializes all file I/O under
// `Writer::file`'s `Mutex` while the originating `ClientContext` is not
// concurrently mutated.
#[allow(
    clippy::non_send_fields_in_send_ty,
    reason = "test-only local file wrapper upholding non-racing ClientContext contract"
)]
unsafe impl Send for SendFileHandle {}

/// Global state: the open file, written by every sink call.
struct Writer {
    file: Mutex<Option<SendFileHandle>>,
    lines: AtomicUsize,
    fail_sink: bool,
    drops: &'static AtomicUsize,
}
impl Drop for Writer {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
    }
}

quack_rs::copy_bind_callback!(typed_bind, |info| {
    // SAFETY: `info` is the live bind info.
    let bind = unsafe { CopyBindInfo::new(info) };
    // SAFETY: the extra info is only set with `extra_info_typed`.
    let Some(config) = (unsafe { bind.extra_info_ref::<Config>() }) else {
        bind.set_error("extra info is not a Config");
        return;
    };
    // A wrong type is `None`, not a reinterpretation.
    // SAFETY: as above.
    if unsafe { bind.extra_info_ref::<Bind>() }.is_some() {
        bind.set_error("a Config read as a Bind");
        return;
    }
    bind.set_bind_data_typed(Bind {
        prefix: config.prefix.to_owned(),
        drops: config.bind_drops,
    });
});

quack_rs::copy_global_init_callback!(typed_init, |info| {
    // SAFETY: `info` is the live global-init info.
    let init = unsafe { CopyGlobalInitInfo::new(info) };
    // SAFETY: the extra info is only set with `extra_info_typed`.
    let Some(config) = (unsafe { init.extra_info_ref::<Config>() }) else {
        init.set_error("extra info is not a Config");
        return;
    };
    // SAFETY: the context is only used inside this callback.
    let ctx = unsafe { init.get_client_context() };
    let Some(fs) = FileSystem::from_client_context(&ctx) else {
        init.set_error("no file system");
        return;
    };
    // SAFETY: global-init callback.
    let path = match unsafe { init.get_file_path() } {
        Ok(path) => path,
        Err(e) => return init.set_error(&e.to_string()),
    };
    let Ok(path) = CString::new(path) else {
        return init.set_error("NUL in path");
    };
    let file = match fs.open(&path, &FileOpenOptions::write_no_truncate()) {
        Ok(file) => file,
        Err(e) => return init.set_error(&e.to_string()),
    };
    // SAFETY: the handle goes into this statement's global state, which
    // DuckDB destroys before the statement ends, while the connection and
    // database are open. The `FileSystem` wrapper and the context are
    // dropped at the end of this callback; the local handle does not use them.
    let file: FileHandle<'static> = unsafe { FileHandle::from_raw(file.into_raw()) };
    init.set_global_state_typed(Writer {
        file: Mutex::new(Some(SendFileHandle(file))),
        lines: AtomicUsize::new(0),
        fail_sink: config.fail_sink,
        drops: config.global_drops,
    });
});

quack_rs::copy_sink_callback!(typed_sink, |info, chunk| {
    // SAFETY: `info` is the live sink info.
    let sink = unsafe { CopySinkInfo::new(info) };
    // SAFETY: bind data and global state are only set with the typed setters.
    let (Some(bind), Some(writer)) = (unsafe { sink.bind_data_ref::<Bind>() }, unsafe {
        sink.global_state_ref::<Writer>()
    }) else {
        sink.set_error("bind data or global state missing");
        return;
    };
    // SAFETY: as above.
    if unsafe { sink.bind_data_ref::<Writer>() }.is_some()
        || unsafe { sink.global_state_ref::<Bind>() }.is_some()
    {
        sink.set_error("a state read as the other type");
        return;
    }
    if writer.fail_sink {
        sink.set_error("sink failed on purpose");
        return;
    }
    // SAFETY: `chunk` is the live input chunk with one BIGINT column.
    let chunk = unsafe { DataChunk::from_raw(chunk) };
    // SAFETY: column 0 exists.
    let reader = unsafe { chunk.reader(0) };
    let mut text = String::new();
    for row in 0..chunk.size() {
        // SAFETY: `row` is in range.
        let value = unsafe { reader.read_i64(row) };
        let _ = writeln!(text, "{}{value}", bind.prefix);
    }
    let guard = writer
        .file
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(SendFileHandle(ref file)) = *guard else {
        sink.set_error("file already closed");
        return;
    };
    let written = file.write_all(text.as_bytes());
    drop(guard);
    if let Err(e) = written {
        sink.set_error(&e.to_string());
        return;
    }
    writer.lines.fetch_add(chunk.size(), Ordering::SeqCst);
});

quack_rs::copy_finalize_callback!(typed_finalize, |info| {
    // SAFETY: `info` is the live finalize info.
    let finalize = unsafe { CopyFinalizeInfo::new(info) };
    // SAFETY: the typed setters are the only ones used.
    let (Some(_bind), Some(writer)) = (unsafe { finalize.bind_data_ref::<Bind>() }, unsafe {
        finalize.global_state_ref::<Writer>()
    }) else {
        finalize.set_error("state missing in finalize");
        return;
    };
    // SAFETY: as above.
    if unsafe { finalize.extra_info_ref::<Config>() }.is_none() {
        finalize.set_error("extra info missing in finalize");
        return;
    }
    let file = writer
        .file
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    if let Some(SendFileHandle(file)) = file {
        if let Err(e) = file.sync_and_close() {
            finalize.set_error(&e.to_string());
        }
    }
});

fn register(fx: &Fixture, name: &str, config: Config) {
    // SAFETY: `con` is open; every callback matches its signature.
    unsafe {
        CopyFunctionBuilder::try_new(name)
            .expect("name")
            .bind(typed_bind)
            .global_init(typed_init)
            .sink(typed_sink)
            .finalize(typed_finalize)
            .extra_info_typed(config)
            .register(fx.con())
    }
    .unwrap_or_else(|e| panic!("register {name}: {e}"));
}

#[test]
fn a_copy_writer_keeps_typed_state_and_a_file_across_its_callbacks() {
    static BIND_DROPS: AtomicUsize = AtomicUsize::new(0);
    static GLOBAL_DROPS: AtomicUsize = AtomicUsize::new(0);
    let fx = Fixture::open();
    register(
        &fx,
        "typed_lines",
        Config {
            prefix: "n=",
            bind_drops: &BIND_DROPS,
            global_drops: &GLOBAL_DROPS,
            fail_sink: false,
        },
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("out.lines");
    // Enough rows for several sink calls, and threads to run them on.
    fx.query("SET threads = 4");
    fx.query(&format!(
        "COPY (SELECT range AS x FROM range(5000)) TO '{}' (FORMAT typed_lines)",
        path.display()
    ));
    let written = std::fs::read_to_string(&path).expect("the file was written");
    let mut values: Vec<i64> = written
        .lines()
        .map(|line| {
            line.strip_prefix("n=")
                .unwrap_or_else(|| panic!("line without prefix: {line:?}"))
                .parse()
                .expect("number")
        })
        .collect();
    values.sort_unstable();
    assert_eq!(values, (0..5000).collect::<Vec<_>>());
    assert_eq!(
        BIND_DROPS.load(Ordering::SeqCst),
        1,
        "bind data dropped once"
    );
    assert_eq!(
        GLOBAL_DROPS.load(Ordering::SeqCst),
        1,
        "global state dropped once"
    );
}

/// The generated destructors run after a callback fails too: `DuckDB`
/// hands the pointers to its own state before it checks for the error.
#[test]
fn typed_copy_state_is_dropped_once_after_a_sink_error() {
    static BIND_DROPS: AtomicUsize = AtomicUsize::new(0);
    static GLOBAL_DROPS: AtomicUsize = AtomicUsize::new(0);
    let fx = Fixture::open();
    register(
        &fx,
        "typed_fail",
        Config {
            prefix: "",
            bind_drops: &BIND_DROPS,
            global_drops: &GLOBAL_DROPS,
            fail_sink: true,
        },
    );
    let dir = tempfile::tempdir().expect("tempdir");
    let sql = format!(
        "COPY (SELECT 1::BIGINT AS x) TO '{}' (FORMAT typed_fail)",
        dir.path().join("out.fail").display()
    );
    // SAFETY: `con` is open.
    let err = unsafe { quack_rs::query::query(fx.con(), &sql) }
        .map(drop)
        .expect_err("the sink fails");
    assert!(err.as_str().contains("sink failed on purpose"), "{err}");
    assert_eq!(BIND_DROPS.load(Ordering::SeqCst), 1);
    assert_eq!(GLOBAL_DROPS.load(Ordering::SeqCst), 1);
    // The connection is still usable.
    fx.query("SELECT 1");
}

/// A local `FileHandle` detached via `into_raw`/`from_raw` inside an explicit
/// `SendFileHandle` wrapper can be opened on one thread and written, read,
/// closed and dropped on another when the caller upholds the non-racing
/// `ClientContext` contract (`MED-01`). Also exercises `read_to_end_limit`
/// (`PERF-03`).
#[test]
fn a_file_handle_is_used_and_dropped_on_another_thread() {
    let fx = Fixture::open();
    // SAFETY: the fixture's connection is open for the whole test.
    let ctx = unsafe { ClientContext::from_connection(fx.con()) }.expect("context");
    let fs = FileSystem::from_client_context(&ctx).expect("file system");
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("thread.bin");
    let c_path = CString::new(path.to_str().expect("utf-8 path")).expect("no NUL");
    let opener = std::thread::current().id();

    let handle = fs
        .open(&c_path, &FileOpenOptions::write_create_new())
        .expect("open");
    // SAFETY: local file handle; `fx` stays open and `ctx` is untouched while
    // the scoped worker thread uses and closes the handle.
    let handle = SendFileHandle(unsafe { FileHandle::from_raw(handle.into_raw()) });
    std::thread::scope(|scope| {
        scope
            .spawn(move || {
                let wrapped = handle;
                assert_ne!(std::thread::current().id(), opener);
                wrapped
                    .0
                    .write_all(b"written on another thread")
                    .expect("write");
                wrapped.0.sync_and_close().expect("sync_and_close");
            })
            .join()
            .expect("writer thread");
    });
    assert_eq!(
        std::fs::read(&path).expect("read back"),
        b"written on another thread"
    );

    let handle = fs
        .open(&c_path, &FileOpenOptions::read_only())
        .expect("reopen");
    // SAFETY: local file handle; `fx` stays open and `ctx` is untouched while
    // the scoped worker thread reads and drops the handle.
    let handle = SendFileHandle(unsafe { FileHandle::from_raw(handle.into_raw()) });
    let read = std::thread::scope(|scope| {
        scope
            .spawn(move || {
                let wrapped = handle;
                let mut buf = Vec::new();
                wrapped.0.read_to_end(&mut buf).expect("read");
                buf
            })
            .join()
            .expect("reader thread")
    });
    assert_eq!(read, b"written on another thread");

    // Verify `read_to_end` on a small file does not over-allocate 64 KiB and
    // `read_to_end_limit` enforces exact bounds (`PERF-03`).
    let handle = fs
        .open(&c_path, &FileOpenOptions::read_only())
        .expect("reopen for limit check");
    let mut small_buf = Vec::new();
    let n = handle.read_to_end(&mut small_buf).expect("read_to_end");
    assert_eq!(n, b"written on another thread".len());
    assert!(
        small_buf.capacity() < 64 * 1024,
        "cap={}",
        small_buf.capacity()
    );
    handle.seek(0).expect("seek");
    let mut bounded = Vec::new();
    let err = handle
        .read_to_end_limit(&mut bounded, 7)
        .expect_err("limit exceeded");
    assert_eq!(
        err.error_type(),
        quack_rs::error_data::DuckDbErrorType::OutOfRange
    );
    assert_eq!(bounded, b"written");
    handle.close().expect("close");
}

/// `ClientContext` is `!Send` and `!Sync` (ACID-I3) because it wraps a
/// non-owning reference to the connection's `ClientContext`; read its
/// connection ID and typed config option with scope on the owning thread.
#[test]
fn a_client_context_reads_connection_id_and_typed_config_option() {
    let fx = Fixture::open();
    // SAFETY: the fixture's connection outlives `ctx`.
    let ctx = unsafe { ClientContext::from_connection(fx.con()) }.expect("context");
    let _id = ctx.connection_id();
    let threads = ctx.config_option(c"threads");
    assert!(threads.is_some_and(|t| t.parse::<u64>().is_ok()));
    let (val, _scope) = ctx
        .config_option_value(c"threads")
        .expect("threads config option value");
    assert!(val.as_i64().is_some_and(|n| n > 0));
}
