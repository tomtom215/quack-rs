// SPDX-License-Identifier: MIT
use quack_rs::selection_vector::SelectionVector;
use quack_rs::types::{LogicalType, TypeId};
use quack_rs::vector::ops::{copy_selected, OwnedVector};
use quack_rs::vector::{VectorReader, VectorWriter};
use quack_rs_tools::testing::InMemoryDb;

#[test]
fn an_owned_vector_round_trips_values() {
    let _db = InMemoryDb::open().expect("dispatch table");
    let ty = LogicalType::new(TypeId::BigInt);
    let vector = OwnedVector::new(&ty, 16).expect("allocate");
    assert!(!vector.as_raw().is_null());
    let mut writer = unsafe { VectorWriter::from_vector(vector.as_raw()) };
    for row in 0..16 {
        unsafe { writer.write_i64(row, i64::try_from(row).unwrap() * 10) };
    }
    let reader = unsafe { VectorReader::from_vector(vector.as_raw(), 16) };
    for row in 0..16 {
        assert_eq!(
            unsafe { reader.read_i64(row) },
            i64::try_from(row).unwrap() * 10
        );
    }
}

#[test]
fn copy_selected_lands_flat_and_readable() {
    let _db = InMemoryDb::open().expect("dispatch table");
    let ty = LogicalType::new(TypeId::BigInt);
    let src = OwnedVector::new(&ty, 32).expect("allocate src");
    let dst = OwnedVector::new(&ty, 32).expect("allocate dst");
    let mut writer = unsafe { VectorWriter::from_vector(src.as_raw()) };
    for row in 0..32 {
        unsafe { writer.write_i64(row, i64::try_from(row).unwrap()) };
    }
    let kept: Vec<u32> = (0..32u32).filter(|i| i % 2 == 1).rev().collect();
    let mut sel = SelectionVector::new(kept.len()).expect("allocate");
    sel.as_mut_slice().copy_from_slice(&kept);
    unsafe { copy_selected(src.as_raw(), dst.as_raw(), &sel, kept.len(), 0, 0) };
    let reader = unsafe { VectorReader::from_vector(dst.as_raw(), kept.len()) };
    for (row, &want) in kept.iter().enumerate() {
        assert_eq!(unsafe { reader.read_i64(row) }, i64::from(want));
    }
}

#[test]
fn a_capacity_whose_byte_size_wraps_is_refused() {
    let _db = InMemoryDb::open().expect("dispatch table");
    let hugeint = LogicalType::new(TypeId::HugeInt);
    let err = OwnedVector::new(&hugeint, (1_usize << 60) + 2).expect_err("must refuse");
    assert!(err.as_str().contains("out of range"), "{err}");
    assert!(OwnedVector::new(&LogicalType::new(TypeId::BigInt), 1 << 61).is_err());
    #[cfg(target_pointer_width = "64")]
    assert!(OwnedVector::new(&hugeint, (1_usize << 37) + 1).is_err());
}

#[test]
fn an_array_child_counts_against_the_capacity_bound() {
    let _db = InMemoryDb::open().expect("dispatch table");
    let arr = LogicalType::array(TypeId::BigInt, 1000);
    assert!(OwnedVector::new(&arr, 1 << 28).is_err());
    assert!(OwnedVector::new(&arr, 2048).is_ok());
    let nested = LogicalType::struct_type_from_logical(&[(
        "xs",
        LogicalType::list_from_logical(&LogicalType::array(TypeId::Integer, 99_999)),
    )]);
    assert!(OwnedVector::new(&nested, 1 << 21).is_err());
    assert!(OwnedVector::new(&nested, 4).is_ok());
    let mut deep = LogicalType::array(TypeId::TinyInt, 99_999);
    for _ in 0..3 {
        deep = LogicalType::array_from_logical(&deep, 99_999);
    }
    assert!(OwnedVector::new(&deep, 1).is_err());
}

#[test]
fn creating_a_vector_of_an_unusable_type_is_an_error() {
    let _db = InMemoryDb::open().expect("dispatch table");
    let ty = LogicalType::new(TypeId::Any);
    assert!(OwnedVector::new(&ty, 8).is_err());
}
