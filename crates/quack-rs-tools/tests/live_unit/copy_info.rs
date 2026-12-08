// SPDX-License-Identifier: MIT
use quack_rs::copy_function::CopyBindInfo;
use quack_rs_tools::testing::InMemoryDb;

#[test]
fn column_type_is_none_out_of_range() {
    let _db = InMemoryDb::open().expect("dispatch table");
    let info = unsafe { CopyBindInfo::new(std::ptr::null_mut()) };
    assert_eq!(info.column_count(), 0);
    assert!(unsafe { info.column_type(0) }.is_none());
}
