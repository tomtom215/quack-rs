// SPDX-License-Identifier: MIT
use quack_rs::selection_vector::SelectionVector;
use quack_rs_tools::testing::InMemoryDb;

#[test]
fn round_trips_indices() {
    let _db = InMemoryDb::open().unwrap();
    let mut sel = SelectionVector::new(4).expect("allocate");
    assert_eq!(sel.len(), 4);
    assert!(!sel.is_empty());
    sel.as_mut_slice().copy_from_slice(&[7, 0, 3, 1]);
    assert_eq!(sel.as_slice(), &[7, 0, 3, 1]);
}
