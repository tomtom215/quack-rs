// SPDX-License-Identifier: MIT
use quack_rs::config::DbConfig;
use quack_rs::instance_cache::InstanceCache;
use quack_rs_tools::testing::InMemoryDb;

#[test]
fn open_in_memory_via_cache() {
    let _db = InMemoryDb::open().unwrap();
    let cache = InstanceCache::new();
    let mut db = cache.get_or_create(c"", None).expect("get_or_create");
    unsafe { libduckdb_sys::duckdb_close(&raw mut db) };
}

fn scratch_db(tag: &str) -> std::ffi::CString {
    let path = std::env::temp_dir().join(format!(
        "quack_rs_instance_cache_{tag}_{}.duckdb",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    std::ffi::CString::new(path.to_str().expect("utf-8 temp dir")).expect("no NUL")
}

#[test]
fn a_different_config_for_a_cached_instance_is_an_error() {
    let _dispatch = InMemoryDb::open().unwrap();
    let cache = InstanceCache::new();
    let path = scratch_db("config");
    let mut first = cache.get_or_create(&path, None).expect("first open");
    let config = DbConfig::new().unwrap().set("threads", "1").unwrap();
    let err = cache
        .get_or_create(&path, Some(&config))
        .expect_err("a conflicting config must be refused");
    assert!(err.as_str().contains("different configuration"), "{err}");
    unsafe { libduckdb_sys::duckdb_close(&raw mut first) };
    let _ = std::fs::remove_file(path.to_str().unwrap_or_default());
}

#[test]
fn one_cache_serves_concurrent_threads() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<InstanceCache>();
    let _dispatch = InMemoryDb::open().unwrap();
    let cache = InstanceCache::new();
    let path = scratch_db("threads");
    let opened = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let mut db = cache.get_or_create(&path, None).expect("open");
                opened.wait();
                unsafe { libduckdb_sys::duckdb_close(&raw mut db) };
            });
        }
    });
    let _ = std::fs::remove_file(path.to_str().unwrap_or_default());
}
