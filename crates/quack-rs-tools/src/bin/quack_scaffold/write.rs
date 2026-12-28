// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Writing the generated files: everything is checked before anything is
//! written, so a refusal leaves the directory as it was.

use std::fmt::Write as _;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use quack_rs_tools::scaffold::GeneratedFile;

/// How many existing files a refusal names before it says "and N more".
const NAMED: usize = 5;

/// Writes `files` under `dir`, creating directories as needed.
///
/// Refused, with nothing written:
///
/// - `dir` exists and is not a directory;
/// - a file to write, or a directory on its way inside `dir`, is a symbolic
///   link (writing would follow it out of the project), or a file's path is a
///   directory;
/// - without `force`, a file to write already exists.
///
/// # Errors
///
/// The refusal, or the first write that failed, naming its path.
pub fn write_project(dir: &Path, files: &[GeneratedFile], force: bool) -> Result<(), String> {
    match fs::metadata(dir) {
        Ok(meta) if !meta.is_dir() => {
            return Err(format!("{} exists and is not a directory", dir.display()));
        }
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(format!("cannot use {}: {e}", dir.display())),
    }

    let mut existing = Vec::new();
    for file in files {
        let path = dir.join(&file.path);
        check_inside(dir, &file.path)?;
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => {
                return Err(format!("{} is a directory", path.display()));
            }
            Ok(_) => existing.push(file.path.as_str()),
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot use {}: {e}", path.display())),
        }
    }
    if !force && !existing.is_empty() {
        let mut named = existing[..existing.len().min(NAMED)].join(", ");
        if existing.len() > NAMED {
            let _ = write!(named, " and {} more", existing.len() - NAMED);
        }
        return Err(format!(
            "{} already has {named}; pass --force to overwrite the files the scaffold \
             generates (nothing was written)",
            dir.display()
        ));
    }

    for (idx, file) in files.iter().enumerate() {
        let path = ensure_parent_dirs(dir, &file.path)?;
        write_file_safely(&path, file.content.as_bytes(), force, idx)?;
    }
    Ok(())
}

/// Creates `dir` and every intermediate directory of `relative` one component
/// at a time, refusing if any existing or newly observed component is a
/// symbolic link or non-directory (`MED-14`).
fn ensure_parent_dirs(dir: &Path, relative: &str) -> Result<PathBuf, String> {
    match fs::create_dir_all(dir) {
        Ok(()) => {}
        Err(e) => return Err(format!("cannot create {}: {e}", dir.display())),
    }
    let mut parts = relative.split('/').peekable();
    let mut cur = PathBuf::from(dir);
    while let Some(part) = parts.next() {
        cur.push(part);
        if parts.peek().is_some() {
            match fs::create_dir(&cur) {
                Ok(()) => {}
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(format!("cannot create {}: {e}", cur.display())),
            }
            let meta = fs::symlink_metadata(&cur)
                .map_err(|e| format!("cannot inspect {}: {e}", cur.display()))?;
            if meta.file_type().is_symlink() {
                return Err(format!(
                    "{} is a symbolic link; refusing to write through it",
                    cur.display()
                ));
            }
            if !meta.is_dir() {
                return Err(format!("{} exists and is not a directory", cur.display()));
            }
        }
    }
    Ok(cur)
}

/// Writes `bytes` to `path` without following a symlink at `path`:
/// - When `!force`, uses `OpenOptions::create_new(true)` (`O_CREAT | O_EXCL`),
///   which atomically refuses both existing files and dangling symlinks.
/// - When `force`, stages bytes into a unique sibling temp file opened with
///   `create_new(true)`, verifies `path` is not a symlink or directory, and
///   atomically replaces it with `fs::rename`.
fn write_file_safely(path: &Path, bytes: &[u8], force: bool, seq: usize) -> Result<(), String> {
    use std::io::Write as _;

    if !force {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        f.write_all(bytes)
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        return Ok(());
    }

    let parent = path
        .parent()
        .ok_or_else(|| format!("cannot determine parent directory of {}", path.display()))?;
    let pid = std::process::id();
    let mut tmp_path = None;
    let mut tmp_file = None;
    for attempt in 0_u32..100 {
        let candidate = parent.join(format!(".quack_scaffold_tmp_{pid}_{seq}_{attempt}"));
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            Ok(f) => {
                tmp_path = Some(candidate);
                tmp_file = Some(f);
                break;
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => {
                return Err(format!(
                    "cannot create temporary file for {}: {e}",
                    path.display()
                ));
            }
        }
    }
    let (Some(tmp_path), Some(mut tmp_file)) = (tmp_path, tmp_file) else {
        return Err(format!(
            "cannot allocate unique temporary file for {}",
            path.display()
        ));
    };

    if let Err(e) = tmp_file.write_all(bytes).and_then(|()| tmp_file.flush()) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("cannot write {}: {e}", path.display()));
    }
    drop(tmp_file);

    match fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!(
                "{} is a symbolic link; refusing to write through it",
                path.display()
            ));
        }
        Ok(meta) if meta.is_dir() => {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("{} is a directory", path.display()));
        }
        Ok(_) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("cannot inspect {}: {e}", path.display()));
        }
    }

    if let Err(e) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("cannot write {}: {e}", path.display()));
    }
    Ok(())
}

/// Refuses a symbolic link at `relative` or at any directory on the way to it
/// inside `dir`: `fs::write` would follow it, out of the project.
fn check_inside(dir: &Path, relative: &str) -> Result<(), String> {
    let mut path = PathBuf::from(dir);
    for part in relative.split('/') {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(format!(
                    "{} is a symbolic link; refusing to write through it",
                    path.display()
                ));
            }
            Ok(_) => {}
            // Nothing below a missing path exists either.
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(format!("cannot use {}: {e}", path.display())),
        }
    }
    Ok(())
}
