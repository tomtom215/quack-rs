// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! File system access (`DuckDB` 1.5.0+).
//!
//! This module exposes `DuckDB`'s virtual file system (VFS) to extensions, so a
//! custom table function, replacement scan, or copy function can read and write
//! files through the *same* abstraction `DuckDB` uses internally. That means
//! transparently honouring `httpfs` (`s3://`, `http://`), in-memory files, and
//! any other registered file system — rather than reaching for `std::fs` and
//! only ever seeing local disk.
//!
//! # Obtaining a [`FileSystem`]
//!
//! Get one from a [`ClientContext`] (which you can obtain from most function
//! callbacks):
//!
//! ```rust,no_run
//! use quack_rs::client_context::ClientContext;
//! use quack_rs::file_system::{FileOpenOptions, FileSystem};
//!
//! # fn demo(ctx: &ClientContext) -> Option<()> {
//! let fs = FileSystem::from_client_context(ctx)?;
//! let opts = FileOpenOptions::read_only();
//! let handle = fs.open(c"data.csv", &opts).ok()?;
//! let mut contents = Vec::new();
//! handle.read_to_end(&mut contents).ok()?;
//! # Some(())
//! # }
//! ```

use std::ffi::CStr;
use std::marker::PhantomData;
use std::os::raw::c_void;

use libduckdb_sys::{
    duckdb_client_context_get_file_system, duckdb_create_file_open_options,
    duckdb_destroy_file_handle, duckdb_destroy_file_open_options, duckdb_destroy_file_system,
    duckdb_file_flag, duckdb_file_flag_DUCKDB_FILE_FLAG_APPEND,
    duckdb_file_flag_DUCKDB_FILE_FLAG_CREATE, duckdb_file_flag_DUCKDB_FILE_FLAG_CREATE_NEW,
    duckdb_file_flag_DUCKDB_FILE_FLAG_READ, duckdb_file_flag_DUCKDB_FILE_FLAG_WRITE,
    duckdb_file_handle, duckdb_file_handle_close, duckdb_file_handle_error_data,
    duckdb_file_handle_read, duckdb_file_handle_seek, duckdb_file_handle_size,
    duckdb_file_handle_sync, duckdb_file_handle_tell, duckdb_file_handle_write,
    duckdb_file_open_options, duckdb_file_open_options_set_flag, duckdb_file_system,
    duckdb_file_system_error_data, duckdb_file_system_open, DuckDBSuccess,
};

use crate::client_context::ClientContext;
use crate::error_data::ErrorData;

/// A file-open mode flag, mirroring `duckdb_file_flag`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FileFlag {
    /// Open for reading.
    Read,
    /// Open for writing.
    Write,
    /// Create the file if it does not exist. Requires [`Write`][Self::Write].
    Create,
    /// Create the file, failing if it already exists. Requires
    /// [`Write`][Self::Write].
    ///
    /// Setting it also sets [`Create`][Self::Create]: `DuckDB` maps it to
    /// `FILE_FLAGS_EXCLUSIVE_CREATE`, which only means "fail if it exists" in
    /// combination with `FILE_FLAGS_FILE_CREATE` (`O_EXCL` without `O_CREAT`
    /// is ignored by `open(2)`), and on its own neither created a missing file
    /// nor refused an existing one.
    ///
    /// # Windows behaviour by `DuckDB` version
    ///
    /// - **`DuckDB` 2.0.0+**: `LocalFileSystem::OpenFile` maps
    ///   `FILE_FLAGS_EXCLUSIVE_CREATE` to `CREATE_NEW`, refusing an existing
    ///   file just like Unix (`O_CREAT | O_EXCL`).
    /// - **`DuckDB` 1.5.x**: `DuckDB`'s local file system on Windows ignored
    ///   the exclusive flag and opened with `OPEN_ALWAYS` whenever `Create`
    ///   was set (`src/common/local_file_system.cpp`, checked in `DuckDB`
    ///   1.5.5 and 1.5.6), so an existing file was opened untruncated without
    ///   error. Do not rely on `CreateNew` for mutual exclusion on Windows if
    ///   your extension still targets `DuckDB` 1.5.x.
    CreateNew,
    /// Open in append mode.
    Append,
}

impl FileFlag {
    /// Converts to the `DuckDB` C API constant.
    #[must_use]
    const fn to_raw(self) -> duckdb_file_flag {
        match self {
            Self::Read => duckdb_file_flag_DUCKDB_FILE_FLAG_READ,
            Self::Write => duckdb_file_flag_DUCKDB_FILE_FLAG_WRITE,
            Self::Create => duckdb_file_flag_DUCKDB_FILE_FLAG_CREATE,
            Self::CreateNew => duckdb_file_flag_DUCKDB_FILE_FLAG_CREATE_NEW,
            Self::Append => duckdb_file_flag_DUCKDB_FILE_FLAG_APPEND,
        }
    }
}

/// RAII wrapper for `duckdb_file_open_options`.
///
/// Describes how a file should be opened. Automatically destroyed when dropped.
pub struct FileOpenOptions {
    options: duckdb_file_open_options,
}

impl FileOpenOptions {
    /// Creates an empty set of file-open options.
    #[must_use]
    pub fn new() -> Self {
        // SAFETY: duckdb_create_file_open_options allocates an owned handle.
        let options = unsafe { duckdb_create_file_open_options() };
        Self { options }
    }

    /// Creates options configured for read-only access.
    #[must_use]
    pub fn read_only() -> Self {
        let opts = Self::new();
        opts.enable_flag(FileFlag::Read);
        opts
    }

    /// Creates options configured for writing, creating the file if it does not
    /// exist and opening an existing file **without truncating it**.
    ///
    /// # Warning: no truncation (`O_TRUNC` is not in `DuckDB`'s C API v1)
    ///
    /// `DuckDB`'s C API v1 `duckdb_file_flag` does not expose a truncate flag
    /// (`FILE_FLAGS_FILE_CREATE_NEW` / `O_TRUNC`), nor a file-truncate call.
    /// Opening an existing file with `write_no_truncate()` positions the handle
    /// at offset 0 while keeping the existing file length: writing fewer bytes
    /// than the previous contents leaves stale trailing bytes intact.
    ///
    /// Prefer [`write_create_new`][Self::write_create_new] when creating a
    /// fresh output file (refuses existing files on Unix and on Windows in
    /// `DuckDB` 2.0+) or [`write_append`][Self::write_append] when appending.
    /// If you must overwrite a local file cleanly, remove or write to a
    /// temporary file and rename it.
    #[must_use]
    pub fn write_no_truncate() -> Self {
        let opts = Self::new();
        opts.enable_flag(FileFlag::Write);
        opts.enable_flag(FileFlag::Create);
        opts
    }

    /// Creates options configured for writing to a brand-new file, failing if
    /// the file already exists (on Unix, and on Windows in `DuckDB` 2.0.0+).
    ///
    /// Enables [`FileFlag::Write`] and [`FileFlag::CreateNew`] (which also
    /// enables [`FileFlag::Create`]). See [`FileFlag::CreateNew`] for the
    /// `DuckDB` 1.5.x Windows `OPEN_ALWAYS` caveat.
    #[must_use]
    pub fn write_create_new() -> Self {
        let opts = Self::new();
        opts.enable_flag(FileFlag::Write);
        opts.enable_flag(FileFlag::CreateNew);
        opts
    }

    /// Creates options configured for appending to a file, creating it if it
    /// does not exist.
    ///
    /// Enables [`FileFlag::Write`], [`FileFlag::Create`], and
    /// [`FileFlag::Append`].
    #[must_use]
    pub fn write_append() -> Self {
        let opts = Self::new();
        opts.enable_flag(FileFlag::Write);
        opts.enable_flag(FileFlag::Create);
        opts.enable_flag(FileFlag::Append);
        opts
    }

    /// Enables a file-open flag, returning `true` on success.
    ///
    /// Enabling [`FileFlag::CreateNew`] also enables [`FileFlag::Create`]; see
    /// [`FileFlag::CreateNew`].
    pub fn enable_flag(&self, flag: FileFlag) -> bool {
        if self.options.is_null() {
            return false;
        }
        if flag == FileFlag::CreateNew && !self.enable_flag(FileFlag::Create) {
            return false;
        }
        // SAFETY: self.options is a valid duckdb_file_open_options.
        let state = unsafe { duckdb_file_open_options_set_flag(self.options, flag.to_raw(), true) };
        state == DuckDBSuccess
    }

    /// Sets a file-open flag, returning `true` on success.
    ///
    /// Setting [`FileFlag::CreateNew`] also sets [`FileFlag::Create`]; see
    /// there.
    ///
    /// # `value == false` is rejected without calling `DuckDB`
    ///
    /// `duckdb_file_open_options_set_flag` ignores its `bool` parameter and
    /// unconditionally ORs the flag in (`src/main/capi/file_system-c.cpp`).
    /// Passing `value == false` therefore returns `false` immediately without
    /// invoking the C API, so it can never accidentally *enable* `flag`. Prefer
    /// [`enable_flag`][Self::enable_flag] in new code, and build a fresh
    /// `FileOpenOptions` if you need a different set of flags.
    pub fn set_flag(&self, flag: FileFlag, value: bool) -> bool {
        if !value {
            return false;
        }
        self.enable_flag(flag)
    }

    /// Returns the raw handle without consuming the options.
    #[inline]
    #[must_use]
    pub const fn as_raw(&self) -> duckdb_file_open_options {
        self.options
    }
}

impl Default for FileOpenOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for FileOpenOptions {
    fn drop(&mut self) {
        if !self.options.is_null() {
            // SAFETY: self.options is a valid handle that we own.
            unsafe { duckdb_destroy_file_open_options(&raw mut self.options) };
        }
    }
}

/// RAII wrapper for a `duckdb_file_system`.
///
/// Automatically destroyed when dropped.
///
/// # Lifetime
///
/// `duckdb_client_context_get_file_system` does not hand out an owned file
/// system: its wrapper holds a *reference* to the connection's client file
/// system, which the connection's `ClientContext` owns and frees when the
/// connection closes. Using the handle after that is a heap use-after-free, so
/// a `FileSystem` borrows the [`ClientContext`] it came from for `'ctx`.
///
/// ```rust,compile_fail,E0505
/// use quack_rs::client_context::ClientContext;
/// use quack_rs::file_system::{FileOpenOptions, FileSystem};
///
/// fn demo(ctx: ClientContext) {
///     let fs = FileSystem::from_client_context(&ctx).unwrap();
///     drop(ctx); // error[E0505]: cannot move out of `ctx` because it is borrowed
///     let _ = fs.open(c"data.csv", &FileOpenOptions::read_only());
/// }
/// ```
///
/// [`FileHandle`]s opened through it borrow it in turn, so a handle cannot
/// outlive the file system, the client context, or — through the context's
/// contract — the connection and database behind them.
pub struct FileSystem<'ctx> {
    fs: duckdb_file_system,
    _context: PhantomData<&'ctx ClientContext>,
}

impl<'ctx> FileSystem<'ctx> {
    /// Obtains the file system associated with a [`ClientContext`].
    ///
    /// The result borrows `context`; see the type-level docs for why.
    ///
    /// Returns `None` if `DuckDB` does not provide one.
    #[must_use]
    pub fn from_client_context(context: &'ctx ClientContext) -> Option<Self> {
        // SAFETY: context.as_raw() is a valid duckdb_client_context.
        let fs = unsafe { duckdb_client_context_get_file_system(context.as_raw()) };
        if fs.is_null() {
            None
        } else {
            Some(Self {
                fs,
                _context: PhantomData,
            })
        }
    }

    /// Wraps a raw `duckdb_file_system` handle, taking ownership.
    ///
    /// # Safety
    ///
    /// `fs` must be a valid, non-null `duckdb_file_system` handle that the caller
    /// no longer manages, and the connection whose client context it was
    /// obtained from must stay open for all of `'ctx` — the handle refers to
    /// that connection's file system, which is freed when it closes.
    #[inline]
    #[must_use]
    pub const unsafe fn from_raw(fs: duckdb_file_system) -> Self {
        Self {
            fs,
            _context: PhantomData,
        }
    }

    /// Returns the raw handle.
    #[inline]
    #[must_use]
    pub const fn as_raw(&self) -> duckdb_file_system {
        self.fs
    }

    /// Opens `path` with the given `options`.
    ///
    /// The handle borrows this file system; see [`FileHandle`].
    ///
    /// # Errors
    ///
    /// Returns the structured [`ErrorData`] if the file cannot be opened.
    pub fn open(
        &self,
        path: &CStr,
        options: &FileOpenOptions,
    ) -> Result<FileHandle<'_>, ErrorData> {
        let mut handle: duckdb_file_handle = std::ptr::null_mut();
        // SAFETY: self.fs, path, and options.as_raw() are all valid; handle is a
        // valid out-pointer.
        let state = unsafe {
            duckdb_file_system_open(self.fs, path.as_ptr(), options.as_raw(), &raw mut handle)
        };
        if state == DuckDBSuccess && !handle.is_null() {
            // SAFETY: open succeeded, so handle is a valid owned file handle.
            Ok(unsafe { FileHandle::from_raw(handle) })
        } else {
            Err(self.error_data())
        }
    }

    /// Returns the structured error from the most recent failed operation.
    #[must_use]
    pub fn error_data(&self) -> ErrorData {
        // SAFETY: self.fs is valid; the call returns an owned error data handle.
        let raw = unsafe { duckdb_file_system_error_data(self.fs) };
        // SAFETY: raw is an owned duckdb_error_data (possibly null).
        unsafe { ErrorData::from_raw(raw) }
    }
}

impl Drop for FileSystem<'_> {
    fn drop(&mut self) {
        if !self.fs.is_null() {
            // SAFETY: self.fs is a valid handle that we own.
            unsafe { duckdb_destroy_file_system(&raw mut self.fs) };
        }
    }
}

/// Buffer growth step for [`FileHandle::read_to_end`] when the handle cannot
/// report a size — 64 KiB, matching the order of magnitude of `DuckDB`'s own
/// file-read buffers.
const CHUNK: usize = 64 * 1024;

/// RAII wrapper for an open `duckdb_file_handle`.
///
/// Automatically closed and destroyed when dropped.
///
/// # Lifetime
///
/// A handle refers to the database's underlying file system: once the
/// database is closed (`duckdb_close` on the last reference), every method is
/// a use-after-free — valgrind reports an invalid read in
/// `duckdb::FileHandle::Read`. The handle therefore borrows the
/// [`FileSystem`] that opened it for `'fs`, which in turn borrows the
/// [`ClientContext`] whose contract keeps the connection (and so the
/// database) open. Using a handle after its file system is gone does not
/// compile:
///
/// ```rust,compile_fail,E0505
/// use quack_rs::client_context::ClientContext;
/// use quack_rs::file_system::{FileOpenOptions, FileSystem};
///
/// fn demo(ctx: &ClientContext) {
///     let fs = FileSystem::from_client_context(ctx).unwrap();
///     let handle = fs.open(c"data.csv", &FileOpenOptions::read_only()).unwrap();
///     drop(fs); // error[E0505]: cannot move out of `fs` because it is borrowed
///     let _ = handle.size();
/// }
/// ```
///
/// # Threads
///
/// A `FileHandle` is neither [`Send`] nor [`Sync`]. `FileSystem::open` goes
/// through `DuckDB`'s `ClientFileSystem` / `ClientContextFileOpener`, which
/// borrows the `!Send + !Sync` [`ClientContext`].
/// Remote or custom VFS handles (such as `httpfs`) can retain that opener and
/// read connection settings or logging state during `read`, `write`, or `close`,
/// so moving a handle to another thread while the connection's `ClientContext`
/// is still usable on the original thread is unsound in general.
///
/// ```rust,compile_fail
/// fn assert_send<T: Send>() {}
/// assert_send::<quack_rs::file_system::FileHandle<'static>>();
/// ```
///
/// ```rust,compile_fail
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<quack_rs::file_system::FileHandle<'static>>();
/// ```
///
/// # Keeping a file open across callbacks
///
/// A `COPY ... TO` writer opens its file in `global_init`, writes it in
/// `sink` and closes it in `finalize`, so the handle has to live in the
/// statement's global state, which is `'static` and shared by every sink
/// thread. Because `FileHandle` is `!Send`, keeping one in `Send + Sync`
/// global state requires an explicit wrapper whose `unsafe impl Send` accepts
/// responsibility that the opened VFS handle will not race with concurrent
/// mutations on the originating `ClientContext` (serialized under a `Mutex`):
///
/// ```rust,no_run
/// use std::sync::Mutex;
/// use quack_rs::copy_function::{CopyFinalizeInfo, CopyGlobalInitInfo};
/// use quack_rs::file_system::{FileHandle, FileOpenOptions, FileSystem};
///
/// struct SendFileHandle(FileHandle<'static>);
///
/// // SAFETY: used only for a file handle serialized under a Mutex across COPY
/// // callbacks while the originating ClientContext is not concurrently mutated.
/// unsafe impl Send for SendFileHandle {}
///
/// struct Writer {
///     file: Mutex<Option<SendFileHandle>>,
/// }
///
/// # fn global_init(info: &CopyGlobalInitInfo) -> Result<(), String> {
/// // SAFETY: the context is only used inside this callback.
/// let ctx = unsafe { info.get_client_context() };
/// let fs = FileSystem::from_client_context(&ctx).ok_or("no file system")?;
/// // SAFETY: DuckDB copies the path out before the callback returns.
/// let path = unsafe { info.get_file_path() }.map_err(|e| e.to_string())?;
/// let path = std::ffi::CString::new(path).map_err(|e| e.to_string())?;
/// let file = fs
///     .open(&path, &FileOpenOptions::write_create_new())
///     .map_err(|e| e.to_string())?;
/// // SAFETY: the handle ends up in this statement's global state, which
/// // DuckDB destroys before the statement finishes, while the connection and
/// // the database it was opened against are still open.
/// let file: FileHandle<'static> = unsafe { FileHandle::from_raw(file.into_raw()) };
/// info.set_global_state_typed(Writer { file: Mutex::new(Some(SendFileHandle(file))) });
/// # Ok(())
/// # }
///
/// # fn finalize(info: &CopyFinalizeInfo) {
/// // SAFETY: global state was set with `set_global_state_typed::<Writer>`.
/// if let Some(writer) = unsafe { info.global_state_ref::<Writer>() } {
///     if let Some(SendFileHandle(file)) = writer.file.lock().unwrap_or_else(|e| e.into_inner()).take() {
///         if let Err(e) = file.sync_and_close() {
///             info.set_error(&e.to_string());
///         }
///     }
/// }
/// # }
/// ```
///
/// `sink` reads the handle with `global_state_ref::<Writer>()` and locks the
/// mutex to write; `finalize` takes the handle out and calls
/// [`sync_and_close`][Self::sync_and_close] so sync/close errors are reported
/// to `DuckDB` instead of being discarded by `Drop`.
#[must_use = "dropping a FileHandle silently discards close errors; call sync_and_close() or close()"]
pub struct FileHandle<'fs> {
    handle: duckdb_file_handle,
    _file_system: PhantomData<&'fs ()>,
}

impl FileHandle<'_> {
    /// Wraps a raw `duckdb_file_handle`, taking ownership.
    ///
    /// # Safety
    ///
    /// `handle` must be a valid, non-null `duckdb_file_handle` that the caller no
    /// longer manages, and the database it was opened against must stay open
    /// for the whole of the lifetime the caller picks for the result.
    #[inline]
    pub const unsafe fn from_raw(handle: duckdb_file_handle) -> Self {
        Self {
            handle,
            _file_system: PhantomData,
        }
    }

    /// Returns the raw handle.
    #[inline]
    #[must_use]
    pub const fn as_raw(&self) -> duckdb_file_handle {
        self.handle
    }

    /// Consumes the `FileHandle` and returns the raw handle without closing
    /// it, the inverse of [`from_raw`][Self::from_raw].
    ///
    /// The caller takes over closing (`duckdb_file_handle_close`) and
    /// destroying (`duckdb_destroy_file_handle`) it — or hands it back to
    /// `from_raw`, which is how a handle is moved into state that outlives
    /// this borrow (see [Keeping a file open across
    /// callbacks](Self#keeping-a-file-open-across-callbacks)).
    #[inline]
    #[must_use]
    pub const fn into_raw(self) -> duckdb_file_handle {
        let raw = self.handle;
        std::mem::forget(self);
        raw
    }

    /// Reads up to `buf.len()` bytes into `buf`, returning the number of bytes
    /// read (0 at end of file).
    ///
    /// # Errors
    ///
    /// Returns the structured [`ErrorData`] on read failure.
    pub fn read(&self, buf: &mut [u8]) -> Result<usize, ErrorData> {
        let size = i64::try_from(buf.len()).unwrap_or(i64::MAX);
        // SAFETY: self.handle is valid; buf is writable for `size` bytes.
        let n = unsafe {
            duckdb_file_handle_read(self.handle, buf.as_mut_ptr().cast::<c_void>(), size)
        };
        if n < 0 {
            Err(self.error_data())
        } else {
            Ok(usize::try_from(n).unwrap_or(0))
        }
    }

    /// Writes up to `buf.len()` bytes from `buf`, returning the number written.
    ///
    /// # Errors
    ///
    /// Returns the structured [`ErrorData`] on write failure.
    pub fn write(&self, buf: &[u8]) -> Result<usize, ErrorData> {
        let size = i64::try_from(buf.len()).unwrap_or(i64::MAX);
        // SAFETY: self.handle is valid; buf is readable for `size` bytes.
        let n =
            unsafe { duckdb_file_handle_write(self.handle, buf.as_ptr().cast::<c_void>(), size) };
        if n < 0 {
            Err(self.error_data())
        } else {
            Ok(usize::try_from(n).unwrap_or(0))
        }
    }

    /// Reads exactly `buf.len()` bytes, or fails.
    ///
    /// `duckdb_file_handle_read` returns "the number of bytes **actually**
    /// read", so a single `read` can come up short on any file system — and
    /// `httpfs` is exactly where that happens. This loops until the buffer is
    /// full.
    ///
    /// # Errors
    ///
    /// Returns the structured [`ErrorData`] on read failure, or a
    /// [`DuckDbErrorType::Io`][crate::error_data::DuckDbErrorType::Io] error if
    /// the file ends before `buf` is filled or if the file system reports more
    /// bytes read than the buffer length.
    pub fn read_exact(&self, buf: &mut [u8]) -> Result<(), ErrorData> {
        let mut filled = 0;
        while filled < buf.len() {
            let remaining = buf.len() - filled;
            let read = self.read(&mut buf[filled..])?;
            if read == 0 {
                return Err(ErrorData::new(
                    crate::error_data::DuckDbErrorType::Io,
                    &format!(
                        "unexpected end of file: wanted {} bytes, got {filled}",
                        buf.len()
                    ),
                ));
            }
            if read > remaining {
                return Err(ErrorData::new(
                    crate::error_data::DuckDbErrorType::Io,
                    &format!(
                        "file system read returned {read} bytes for a {remaining}-byte buffer"
                    ),
                ));
            }
            filled += read;
        }
        Ok(())
    }

    /// Appends the rest of the file to `buf`, returning how many bytes were
    /// added.
    ///
    /// Reads from the current position to end of file, looping over short reads.
    /// When the handle reports a known remaining size, only that size (capped at
    /// `MAX_READ_RESERVE`) is reserved up front rather than over-allocating a
    /// full 64 KiB chunk for small files. If the buffer fills, a small stack
    /// read checks for more data before growing it fallibly. An error leaves
    /// all previously read bytes in the buffer.
    ///
    /// For untrusted or remote streams, prefer
    /// [`read_to_end_limit`][Self::read_to_end_limit] to cap memory growth.
    ///
    /// # Errors
    ///
    /// Returns the structured [`ErrorData`] on read failure,
    /// [`DuckDbErrorType::OutOfMemory`][crate::error_data::DuckDbErrorType::OutOfMemory]
    /// if growing `buf` fails, or
    /// [`DuckDbErrorType::Io`][crate::error_data::DuckDbErrorType::Io] if the
    /// file system reports more bytes read than requested.
    pub fn read_to_end(&self, buf: &mut Vec<u8>) -> Result<usize, ErrorData> {
        self.read_stream(buf, None)
    }

    /// Appends up to `max_bytes` from the rest of the file to `buf`, returning
    /// how many bytes were added.
    ///
    /// Unlike [`read_to_end`][Self::read_to_end], this refuses files or streams
    /// that yield more than `max_bytes` bytes (returning
    /// [`DuckDbErrorType::OutOfRange`][crate::error_data::DuckDbErrorType::OutOfRange])
    /// without reading past the limit. An error leaves all bytes read up to
    /// `max_bytes` in `buf`.
    ///
    /// # Errors
    ///
    /// Returns the structured [`ErrorData`] on read failure,
    /// [`DuckDbErrorType::OutOfRange`][crate::error_data::DuckDbErrorType::OutOfRange]
    /// if the file contains more than `max_bytes` remaining bytes,
    /// [`DuckDbErrorType::OutOfMemory`][crate::error_data::DuckDbErrorType::OutOfMemory]
    /// if growing `buf` fails, or
    /// [`DuckDbErrorType::Io`][crate::error_data::DuckDbErrorType::Io] if the
    /// file system reports more bytes read than requested.
    pub fn read_to_end_limit(
        &self,
        buf: &mut Vec<u8>,
        max_bytes: usize,
    ) -> Result<usize, ErrorData> {
        self.read_stream(buf, Some(max_bytes))
    }

    fn read_stream(&self, buf: &mut Vec<u8>, limit: Option<usize>) -> Result<usize, ErrorData> {
        // Start from the remaining length when the handle can report it, so the
        // common case is a single exact-sized allocation, but never rely on it:
        // a stream may report no size at all.
        let remaining = match (self.size(), self.tell()) {
            (Ok(size), Ok(position)) => Some(size.saturating_sub(position)),
            _ => None,
        };
        reserve_for_read(buf, remaining, limit);

        append_stream_bounded(buf, limit, |bytes| self.read(bytes)).map_err(|err| match err {
            StreamError::Read(e) => e,
            StreamError::Oom => ErrorData::new(
                crate::error_data::DuckDbErrorType::OutOfMemory,
                "failed to allocate buffer while reading file",
            ),
            StreamError::ReadOverflow { got, max } => ErrorData::new(
                crate::error_data::DuckDbErrorType::Io,
                &format!("file system read returned {got} bytes for a {max}-byte buffer"),
            ),
            StreamError::LimitExceeded { limit } => ErrorData::new(
                crate::error_data::DuckDbErrorType::OutOfRange,
                &format!("file exceeded maximum read limit of {limit} bytes"),
            ),
        })
    }

    /// Writes all of `buf`, or fails.
    ///
    /// Like [`read_exact`][Self::read_exact], this exists because
    /// `duckdb_file_handle_write` reports the number of bytes *actually*
    /// written.
    ///
    /// # Errors
    ///
    /// Returns the structured [`ErrorData`] on write failure, or a
    /// [`DuckDbErrorType::Io`][crate::error_data::DuckDbErrorType::Io] error if
    /// `DuckDB` stops accepting bytes before the buffer is drained or reports
    /// more bytes written than provided.
    pub fn write_all(&self, buf: &[u8]) -> Result<(), ErrorData> {
        let mut written = 0;
        while written < buf.len() {
            let remaining = buf.len() - written;
            let n = self.write(&buf[written..])?;
            if n == 0 {
                return Err(ErrorData::new(
                    crate::error_data::DuckDbErrorType::Io,
                    &format!("write stalled: wanted {} bytes, wrote {written}", buf.len()),
                ));
            }
            if n > remaining {
                return Err(ErrorData::new(
                    crate::error_data::DuckDbErrorType::Io,
                    &format!("file system write reported {n} bytes for a {remaining}-byte buffer"),
                ));
            }
            written += n;
        }
        Ok(())
    }

    /// Seeks to an absolute byte `position`.
    ///
    /// # Errors
    ///
    /// Returns the structured [`ErrorData`] if the seek fails, and an
    /// `InvalidInput` error, without calling `DuckDB`, for a position past
    /// `i64::MAX`, which `DuckDB`'s seek cannot take (it used to be clamped,
    /// and a file system that accepts that offset returned `Ok`).
    pub fn seek(&self, position: u64) -> Result<(), ErrorData> {
        let Ok(pos) = i64::try_from(position) else {
            return Err(ErrorData::new(
                crate::error_data::DuckDbErrorType::InvalidInput,
                &format!("FileHandle::seek: position {position} is past i64::MAX"),
            ));
        };
        // SAFETY: self.handle is valid.
        let state = unsafe { duckdb_file_handle_seek(self.handle, pos) };
        self.check(state)
    }

    /// Returns the current byte offset within the file.
    ///
    /// # Errors
    ///
    /// Returns the structured [`ErrorData`] if `DuckDB` cannot report the
    /// position. The C API signals that with a negative return value, which is
    /// far too easy to clamp to zero by accident.
    pub fn tell(&self) -> Result<u64, ErrorData> {
        // SAFETY: self.handle is valid.
        let position = unsafe { duckdb_file_handle_tell(self.handle) };
        u64::try_from(position).map_err(|_| self.error_data())
    }

    /// Returns the total size of the file in bytes.
    ///
    /// # Errors
    ///
    /// Returns the structured [`ErrorData`] if `DuckDB` cannot report the size.
    pub fn size(&self) -> Result<u64, ErrorData> {
        // SAFETY: self.handle is valid.
        let size = unsafe { duckdb_file_handle_size(self.handle) };
        u64::try_from(size).map_err(|_| self.error_data())
    }

    /// Flushes buffered writes to durable storage.
    ///
    /// # Errors
    ///
    /// Returns the structured [`ErrorData`] if the sync fails.
    pub fn sync(&self) -> Result<(), ErrorData> {
        // SAFETY: self.handle is valid.
        let state = unsafe { duckdb_file_handle_sync(self.handle) };
        self.check(state)
    }

    /// Flushes buffered writes to durable storage and closes the file.
    ///
    /// Always closes the handle even if [`sync`][Self::sync] fails, returning
    /// the sync error first if both fail.
    ///
    /// # Errors
    ///
    /// Returns the structured [`ErrorData`] if either sync or close fails.
    pub fn sync_and_close(self) -> Result<(), ErrorData> {
        let sync_res = self.sync();
        let close_res = self.close();
        sync_res.and(close_res)
    }

    /// Closes and destroys the file handle, consuming `self`.
    ///
    /// Consuming the handle prevents both double-closing and use-after-close:
    ///
    /// ```rust,compile_fail,E0382
    /// use quack_rs::file_system::FileHandle;
    ///
    /// fn demo(handle: FileHandle<'_>) {
    ///     let _ = handle.close();
    ///     let _ = handle.write(b"after close"); // error[E0382]: use of moved value
    /// }
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the structured [`ErrorData`] if the close fails. On error, the
    /// internal handle is cleared so `Drop` does not retry the failed close
    /// (and does not call `duckdb_destroy_file_handle`, which would retry
    /// `Close()` outside any `try`/`catch` and abort the process).
    pub fn close(mut self) -> Result<(), ErrorData> {
        if self.handle.is_null() {
            return Ok(());
        }
        // SAFETY: self.handle is a valid handle that we own.
        let state = unsafe { duckdb_file_handle_close(self.handle) };
        if state == DuckDBSuccess {
            // SAFETY: close succeeded; destroy frees the wrapper and nulls self.handle.
            unsafe { duckdb_destroy_file_handle(&raw mut self.handle) };
            Ok(())
        } else {
            let err = self.error_data();
            // Clear the handle so Drop does not retry a throwing close.
            self.handle = std::ptr::null_mut();
            Err(err)
        }
    }

    /// Returns the structured error from the most recent failed operation.
    #[must_use]
    pub fn error_data(&self) -> ErrorData {
        // SAFETY: self.handle is valid; the call returns an owned error data.
        let raw = unsafe { duckdb_file_handle_error_data(self.handle) };
        // SAFETY: raw is an owned duckdb_error_data (possibly null).
        unsafe { ErrorData::from_raw(raw) }
    }

    /// Converts a `duckdb_state` into a `Result`, reading the handle's error
    /// data on failure.
    fn check(&self, state: libduckdb_sys::duckdb_state) -> Result<(), ErrorData> {
        if state == DuckDBSuccess {
            Ok(())
        } else {
            Err(self.error_data())
        }
    }
}

impl Drop for FileHandle<'_> {
    fn drop(&mut self) {
        if self.handle.is_null() {
            return;
        }
        // `duckdb_destroy_file_handle` calls `Close()` outside any `try`
        // (`file_system-c.cpp`), so a close that throws — possible for a
        // handle from an extension's file system — would escape the C API
        // and abort the process. `duckdb_file_handle_close` catches, so it
        // closes first; destroy's second `Close()` is then a no-op for
        // `DuckDB`'s own handles (`local_file_system.cpp`). If the close
        // failed, destroy would retry it with no `try`, so the handle is
        // leaked instead. Call [`close`][FileHandle::close] first to see
        // the error.
        // SAFETY: self.handle is a valid handle that we own.
        let state = unsafe { duckdb_file_handle_close(self.handle) };
        if state == DuckDBSuccess {
            // SAFETY: as above; destroy nulls the handle.
            unsafe { duckdb_destroy_file_handle(&raw mut self.handle) };
        }
    }
}

crate::debug_repr::impl_handle_debug!(FileOpenOptions.options);

impl core::fmt::Debug for FileSystem<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FileSystem").field("fs", &self.fs).finish()
    }
}

impl core::fmt::Debug for FileHandle<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FileHandle")
            .field("handle", &self.handle)
            .finish()
    }
}

/// The most [`FileHandle::read_to_end`] reserves up front from the size the
/// file reports; past it the buffer grows as data actually arrives.
const MAX_READ_RESERVE: usize = 256 * 1024 * 1024;

/// Failure modes of [`append_stream_bounded`].
#[derive(Debug, PartialEq, Eq)]
enum StreamError<E> {
    Read(E),
    Oom,
    ReadOverflow { got: usize, max: usize },
    LimitExceeded { limit: usize },
}

/// Reserves room for a read when the remaining length is `remaining` (`Some(n)`
/// when `size()`/`tell()` succeeded, `None` for unsized streams), bounded by an
/// optional caller `limit`.
///
/// The size is a hint, not a promise: a remote file system reports whatever
/// the server's `Content-Length` says, and an infallible `reserve` of an
/// impossible size aborts the whole process. When `remaining` is known and
/// small, reserve that exact amount instead of rounding up to a 64 KiB `CHUNK`
/// (`PERF-03`); when `remaining` is `Some(0)`, skip up-front allocation
/// completely (the 32-byte stack probe checks for EOF).
fn reserve_for_read(buf: &mut Vec<u8>, remaining: Option<u64>, limit: Option<usize>) {
    let cap = limit.map_or(MAX_READ_RESERVE, |l| l.min(MAX_READ_RESERVE));
    if cap == 0 {
        return;
    }
    match remaining {
        Some(0) => {}
        Some(rem) => {
            let hint = usize::try_from(rem).unwrap_or(usize::MAX);
            let wanted = hint.min(cap);
            if buf.try_reserve_exact(wanted).is_err() {
                let _ = buf.try_reserve(CHUNK.min(cap));
            }
        }
        None => {
            let _ = buf.try_reserve(CHUNK.min(cap));
        }
    }
}

fn append_stream_bounded<E>(
    buf: &mut Vec<u8>,
    limit: Option<usize>,
    mut read_into: impl FnMut(&mut [u8]) -> Result<usize, E>,
) -> Result<usize, StreamError<E>> {
    let start = buf.len();
    loop {
        let filled = buf.len();
        let read_so_far = filled - start;
        if let Some(max) = limit {
            if read_so_far >= max {
                // Probe one extra byte to distinguish exact-fit EOF from overflow.
                let mut probe = [0u8; 1];
                let n = read_into(&mut probe).map_err(StreamError::Read)?;
                if n == 0 {
                    return Ok(read_so_far);
                }
                if n > probe.len() {
                    return Err(StreamError::ReadOverflow {
                        got: n,
                        max: probe.len(),
                    });
                }
                return Err(StreamError::LimitExceeded { limit: max });
            }
        }
        let allowed = limit.map_or(usize::MAX, |max| max - read_so_far);
        let spare = buf.capacity() - filled;
        if spare == 0 {
            // A reported size is only a hint. Probe without reallocating,
            // then grow fallibly only if the stream really has more data.
            let mut probe = [0u8; 32];
            let probe_len = probe.len().min(allowed);
            let n = read_into(&mut probe[..probe_len]).map_err(StreamError::Read)?;
            if n == 0 {
                return Ok(read_so_far);
            }
            if n > probe_len {
                return Err(StreamError::ReadOverflow {
                    got: n,
                    max: probe_len,
                });
            }
            let grow = n.max(CHUNK.min(allowed));
            if buf.try_reserve(grow).is_err() && buf.try_reserve(n).is_err() {
                return Err(StreamError::Oom);
            }
            buf.extend_from_slice(&probe[..n]);
            continue;
        }
        let step = spare.min(CHUNK).min(allowed);
        buf.resize(filled + step, 0);
        // Only initialize this window once. A short read leaves the rest
        // ready for the next call, even when the source trickles in bytes.
        let mut offset = filled;
        while offset < buf.len() {
            let avail = buf.len() - offset;
            match read_into(&mut buf[offset..]) {
                Ok(0) => {
                    buf.truncate(offset);
                    return Ok(offset - start);
                }
                Ok(n) if n > avail => {
                    buf.truncate(offset);
                    return Err(StreamError::ReadOverflow { got: n, max: avail });
                }
                Ok(n) => offset += n,
                Err(error) => {
                    buf.truncate(offset);
                    return Err(StreamError::Read(error));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eof_never_grows_an_exact_fit_and_a_hint_is_not_a_limit() {
        use std::io::Read;
        for size in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, CHUNK * 2 + 39] {
            let mut buf = Vec::with_capacity(CHUNK);
            buf.push(7);
            let cap = buf.capacity();
            let bytes = vec![42; size];
            let mut source = bytes.as_slice();
            let n = append_stream_bounded(&mut buf, None, |out| {
                let len = out.len().min(17);
                source.read(&mut out[..len])
            })
            .unwrap();
            assert_eq!(n, size);
            assert_eq!(buf[0], 7);
            assert_eq!(&buf[1..], bytes);
            if size < cap {
                assert_eq!(buf.capacity(), cap);
            }
        }
    }

    #[test]
    fn read_error_preserves_partial_data_including_at_the_probe() {
        for capacity in [3, 20] {
            let mut buf = Vec::with_capacity(capacity);
            let mut first = true;
            let result = append_stream_bounded(&mut buf, None, |out| {
                if !first {
                    return Err(std::io::ErrorKind::Interrupted);
                }
                first = false;
                out[..3].copy_from_slice(b"abc");
                Ok(3)
            });
            assert_eq!(
                result,
                Err(StreamError::Read(std::io::ErrorKind::Interrupted))
            );
            assert_eq!(buf, b"abc");
            assert_eq!(buf.capacity(), capacity);
        }
    }

    /// A file reporting an impossible size must not abort the process: the
    /// up-front reservation is capped, and a small known size reserves only
    /// what is needed rather than a full 64 KiB chunk (`PERF-03`).
    #[test]
    fn reserve_for_read_caps_and_uses_exact_small_hints() {
        let mut buf = Vec::new();
        reserve_for_read(&mut buf, Some(u64::MAX), None);
        assert!(buf.capacity() >= CHUNK);
        assert!(buf.capacity() <= MAX_READ_RESERVE * 2, "{}", buf.capacity());

        let mut empty = Vec::new();
        reserve_for_read(&mut empty, Some(0), None);
        assert_eq!(empty.capacity(), 0, "empty file reserves zero bytes");

        let mut small = Vec::new();
        reserve_for_read(&mut small, Some(10), None);
        assert!(small.capacity() >= 10, "reserves at least the small hint");
        assert!(
            small.capacity() < CHUNK,
            "small known file must not allocate a 64 KiB chunk (got {})",
            small.capacity()
        );

        let mut unknown = Vec::new();
        reserve_for_read(&mut unknown, None, None);
        assert!(
            unknown.capacity() >= CHUNK,
            "unknown stream reserves a chunk"
        );

        let mut mid = Vec::new();
        reserve_for_read(&mut mid, Some(1024 * 1024), None);
        assert!(mid.capacity() >= 1024 * 1024, "the hint is used when sane");

        let mut limited = Vec::new();
        reserve_for_read(&mut limited, Some(1024 * 1024), Some(128));
        assert!(limited.capacity() >= 128);
        assert!(limited.capacity() < CHUNK);
    }

    #[test]
    fn append_stream_bounded_enforces_limit_and_rejects_vfs_overflow() {
        use std::io::Read;

        // Exact fit at limit succeeds.
        let mut buf = Vec::new();
        let data = b"0123456789";
        let mut src = data.as_slice();
        let n = append_stream_bounded(&mut buf, Some(10), |out| src.read(out)).unwrap();
        assert_eq!(n, 10);
        assert_eq!(buf, data);

        // One byte over limit fails without appending the extra byte.
        let mut buf = Vec::new();
        let mut src = b"0123456789X".as_slice();
        let err = append_stream_bounded(&mut buf, Some(10), |out| src.read(out)).unwrap_err();
        assert!(
            matches!(err, StreamError::LimitExceeded { limit: 10 }),
            "{err:?}"
        );
        assert_eq!(buf, b"0123456789");

        // Zero-byte limit: empty file succeeds, non-empty fails.
        let mut buf = Vec::new();
        let mut empty = b"".as_slice();
        assert!(matches!(
            append_stream_bounded(&mut buf, Some(0), |out| empty.read(out)),
            Ok(0)
        ));
        let mut one = b"a".as_slice();
        assert!(matches!(
            append_stream_bounded(&mut buf, Some(0), |out| one.read(out)),
            Err(StreamError::LimitExceeded { limit: 0 })
        ));

        // Buggy custom VFS returning n > buf.len() returns ReadOverflow instead
        // of panicking or leaving trailing zero bytes (`LOW-04`).
        let mut buf = Vec::with_capacity(8);
        let err = append_stream_bounded::<()>(&mut buf, None, |out| Ok(out.len() + 5)).unwrap_err();
        assert_eq!(err, StreamError::ReadOverflow { got: 13, max: 8 });
        assert!(buf.is_empty(), "trailing zeros must be truncated on error");
    }

    #[test]
    fn file_flag_distinct_raw_values() {
        let flags = [
            FileFlag::Read,
            FileFlag::Write,
            FileFlag::Create,
            FileFlag::CreateNew,
            FileFlag::Append,
        ];
        for (i, a) in flags.iter().enumerate() {
            for b in flags.iter().skip(i + 1) {
                assert_ne!(a.to_raw(), b.to_raw(), "{a:?} and {b:?} share a raw value");
            }
        }
    }

    #[test]
    fn set_flag_false_never_calls_ffi() {
        let opts = FileOpenOptions {
            options: std::ptr::null_mut(),
        };
        assert!(!opts.set_flag(FileFlag::Write, false));
        assert!(!opts.set_flag(FileFlag::CreateNew, false));
        assert!(!opts.enable_flag(FileFlag::Write));
    }
}
