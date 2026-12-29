// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

use super::*;

#[test]
fn writer_write_and_read_i64() {
    let mut w = MockVectorWriter::new(3);
    w.write_i64(0, 42);
    w.write_i64(1, -100);
    w.set_null(2);
    assert_eq!(w.try_get_i64(0), Some(42));
    assert_eq!(w.try_get_i64(1), Some(-100));
    assert!(w.is_null(2));
}

/// A real vector has a fixed capacity; the mock used to grow silently, so
/// a test could pass for a callback that writes out of bounds.
#[test]
#[should_panic(expected = "out of bounds for a mock vector of capacity 1")]
fn writer_refuses_to_write_past_its_capacity() {
    let mut w = MockVectorWriter::new(1);
    w.write_i64(5, 99);
}

#[test]
#[should_panic(expected = "out of bounds")]
fn writer_set_null_past_capacity_panics() {
    MockVectorWriter::new(2).set_null(2);
}

#[test]
fn writer_set_null_hides_a_previous_value() {
    let mut w = MockVectorWriter::new(1);
    w.write_i64(0, 42);
    assert!(!w.is_null(0));
    w.set_null(0);
    assert!(w.is_null(0));
    assert_eq!(w.try_get_i64(0), None);
    assert!(w.is_written(0));
}

/// Validated against `DuckDB` 1.5.5: `set_null` followed by `write_i64` on a
/// real output vector still reads back NULL. The mock used to report the
/// written value, so it hid exactly that bug.
#[test]
fn writer_write_after_set_null_stays_null_like_duckdb() {
    let mut w = MockVectorWriter::new(1);
    w.set_null(0);
    w.write_i64(0, 7);
    assert!(w.is_null(0));
    assert_eq!(w.try_get_i64(0), None);
    w.set_valid(0);
    assert_eq!(w.try_get_i64(0), Some(7));
}

/// Validated against `DuckDB` 1.5.5: rows a callback never writes come back
/// valid (with stale data), not NULL. The mock used to report them NULL.
#[test]
fn writer_unwritten_rows_are_valid_but_unwritten() {
    let w = MockVectorWriter::new(2);
    assert!(!w.is_null(0));
    assert!(!w.is_written(0));
    assert_eq!(w.get(0), None);
}

#[test]
fn writer_varchar() {
    let mut w = MockVectorWriter::new(2);
    w.write_varchar(0, "hello");
    w.set_null(1);
    assert_eq!(w.try_get_str(0), Some("hello"));
    assert!(w.is_null(1));
}

#[test]
fn writer_all_types_round_trip() {
    let mut w = MockVectorWriter::new(10);
    w.write_i8(0, 127);
    w.write_i16(1, 1000);
    w.write_i32(2, 100_000);
    w.write_i64(3, 1_000_000_000);
    w.write_u8(4, 255);
    w.write_u32(5, 999);
    w.write_u64(6, u64::MAX);
    w.write_f32(7, std::f32::consts::PI);
    w.write_f64(8, std::f64::consts::PI);
    w.write_bool(9, true);

    assert!(matches!(w.get(0), Some(MockDuckValue::I8(127))));
    assert!(matches!(w.get(1), Some(MockDuckValue::I16(1000))));
    assert!(matches!(w.get(2), Some(MockDuckValue::I32(100_000))));
    assert_eq!(w.try_get_i64(3), Some(1_000_000_000));
    assert!(matches!(w.get(4), Some(MockDuckValue::U8(255))));
    assert_eq!(w.try_get_bool(9), Some(true));
}

#[test]
fn reader_from_i64s() {
    let r = MockVectorReader::from_i64s([Some(1), None, Some(3)]);
    assert_eq!(r.row_count(), 3);
    assert!(r.is_valid(0));
    assert!(!r.is_valid(1));
    assert!(r.is_valid(2));
    assert_eq!(r.try_get_i64(0), Some(1));
    assert_eq!(r.try_get_i64(1), None);
    assert_eq!(r.try_get_i64(2), Some(3));
}

#[test]
fn reader_from_strs() {
    let r = MockVectorReader::from_strs([Some("hello"), None, Some("world")]);
    assert_eq!(r.try_get_str(0), Some("hello"));
    assert_eq!(r.try_get_str(1), None);
    assert_eq!(r.try_get_str(2), Some("world"));
}

/// Reading past the end is refused, as the writer refuses writing past it: a
/// real reader has no bounds check, so an off-by-one loop must fail here
/// rather than pass.
#[test]
#[should_panic(expected = "row 99 is out of bounds for a mock reader of 1 row(s)")]
fn reader_out_of_bounds_is_valid_panics() {
    let r = MockVectorReader::from_i64s([Some(1)]);
    let _ = r.is_valid(99);
}

#[test]
#[should_panic(expected = "row 1 is out of bounds for a mock reader of 1 row(s)")]
fn reader_out_of_bounds_typed_getter_panics() {
    let r = MockVectorReader::from_i64s([Some(1)]);
    let _ = r.try_get_i64(1);
}

#[test]
fn reader_from_i32s() {
    let r = MockVectorReader::from_i32s([Some(10), None, Some(-5)]);
    assert_eq!(r.row_count(), 3);
    assert!(r.is_valid(0));
    assert!(!r.is_valid(1));
    assert_eq!(r.try_get_i32(0), Some(10));
    assert_eq!(r.try_get_i32(1), None);
    assert_eq!(r.try_get_i32(2), Some(-5));
}

#[test]
fn reader_from_f64s() {
    let r = MockVectorReader::from_f64s([Some(1.5), None, Some(-2.72)]);
    assert_eq!(r.row_count(), 3);
    assert!(r.is_valid(0));
    assert!(!r.is_valid(1));
    assert_eq!(r.try_get_f64(0), Some(1.5));
    assert_eq!(r.try_get_f64(1), None);
    assert_eq!(r.try_get_f64(2), Some(-2.72));
}

#[test]
fn reader_from_bools() {
    let r = MockVectorReader::from_bools([Some(true), None, Some(false)]);
    assert_eq!(r.row_count(), 3);
    assert!(r.is_valid(0));
    assert!(!r.is_valid(1));
    assert_eq!(r.try_get_bool(0), Some(true));
    assert_eq!(r.try_get_bool(1), None);
    assert_eq!(r.try_get_bool(2), Some(false));
}

#[test]
fn writer_typed_getters_i32() {
    let mut w = MockVectorWriter::new(2);
    w.write_i32(0, 42);
    w.set_null(1);
    assert_eq!(w.try_get_i32(0), Some(42));
    assert_eq!(w.try_get_i32(1), None);
    // Wrong type returns None
    assert_eq!(w.try_get_i64(0), None);
}

#[test]
fn writer_typed_getters_f64() {
    let mut w = MockVectorWriter::new(2);
    w.write_f64(0, 2.72);
    w.set_null(1);
    assert_eq!(w.try_get_f64(0), Some(2.72));
    assert_eq!(w.try_get_f64(1), None);
}

#[test]
fn writer_typed_getters_bool() {
    let mut w = MockVectorWriter::new(2);
    w.write_bool(0, true);
    w.write_bool(1, false);
    assert_eq!(w.try_get_bool(0), Some(true));
    assert_eq!(w.try_get_bool(1), Some(false));
}

#[test]
fn writer_u16_round_trip() {
    let mut w = MockVectorWriter::new(1);
    w.write_u16(0, 12345);
    assert!(matches!(w.get(0), Some(MockDuckValue::U16(12345))));
}

#[test]
fn writer_i128_round_trip() {
    let mut w = MockVectorWriter::new(1);
    w.write_i128(0, i128::MAX);
    assert!(matches!(w.get(0), Some(MockDuckValue::I128(v)) if *v == i128::MAX));
}

#[test]
fn writer_interval_round_trip() {
    let interval = DuckInterval {
        months: 1,
        days: 2,
        micros: 3_000_000,
    };
    let mut w = MockVectorWriter::new(1);
    w.write_interval(0, interval);
    assert_eq!(w.try_get_interval(0), Some(interval));
}

#[test]
fn reader_interval_round_trip() {
    let interval = DuckInterval {
        months: 6,
        days: 15,
        micros: 500_000,
    };
    let r = MockVectorReader::new([Some(MockDuckValue::Interval(interval))]);
    assert_eq!(r.try_get_interval(0), Some(interval));
}

#[test]
fn reader_wrong_type_returns_none() {
    let r = MockVectorReader::from_i64s([Some(42)]);
    assert_eq!(r.try_get_i32(0), None);
    assert_eq!(r.try_get_f64(0), None);
    assert_eq!(r.try_get_bool(0), None);
    assert_eq!(r.try_get_str(0), None);
    assert_eq!(r.try_get_interval(0), None);
}

#[test]
fn writer_is_empty() {
    let w = MockVectorWriter::new(0);
    assert!(w.is_empty());
    let w2 = MockVectorWriter::new(1);
    assert!(!w2.is_empty());
}

#[test]
fn writer_len_is_its_capacity() {
    assert_eq!(MockVectorWriter::new(0).len(), 0);
    assert_eq!(MockVectorWriter::new(5).len(), 5);
}

#[test]
fn writer_try_get_i8_round_trip() {
    let mut w = MockVectorWriter::new(1);
    w.write_i8(0, -42);
    assert_eq!(w.try_get_i8(0), Some(-42));
}

#[test]
fn writer_try_get_i16_round_trip() {
    let mut w = MockVectorWriter::new(1);
    w.write_i16(0, 1234);
    assert_eq!(w.try_get_i16(0), Some(1234));
}

#[test]
fn writer_try_get_u8_round_trip() {
    let mut w = MockVectorWriter::new(1);
    w.write_u8(0, 255);
    assert_eq!(w.try_get_u8(0), Some(255));
}

#[test]
fn writer_try_get_u16_round_trip() {
    let mut w = MockVectorWriter::new(1);
    w.write_u16(0, 60000);
    assert_eq!(w.try_get_u16(0), Some(60000));
}

#[test]
fn writer_try_get_u32_round_trip() {
    let mut w = MockVectorWriter::new(1);
    w.write_u32(0, 123_456);
    assert_eq!(w.try_get_u32(0), Some(123_456));
}

#[test]
fn writer_try_get_u64_round_trip() {
    let mut w = MockVectorWriter::new(1);
    w.write_u64(0, u64::MAX);
    assert_eq!(w.try_get_u64(0), Some(u64::MAX));
}

#[test]
fn writer_try_get_f32_round_trip() {
    let mut w = MockVectorWriter::new(1);
    w.write_f32(0, 2.5);
    assert_eq!(w.try_get_f32(0), Some(2.5));
}

#[test]
fn writer_try_get_i128_round_trip() {
    let mut w = MockVectorWriter::new(1);
    w.write_i128(0, i128::MIN);
    assert_eq!(w.try_get_i128(0), Some(i128::MIN));
}

#[test]
fn reader_from_i8s() {
    let r = MockVectorReader::from_i8s([Some(1), None, Some(-1)]);
    assert_eq!(r.row_count(), 3);
    assert_eq!(r.try_get_i8(0), Some(1));
    assert!(!r.is_valid(1));
    assert_eq!(r.try_get_i8(2), Some(-1));
}

#[test]
fn reader_from_i16s() {
    let r = MockVectorReader::from_i16s([Some(100), None]);
    assert_eq!(r.try_get_i16(0), Some(100));
    assert!(!r.is_valid(1));
}

#[test]
fn reader_from_u8s() {
    let r = MockVectorReader::from_u8s([Some(255), None]);
    assert_eq!(r.try_get_u8(0), Some(255));
}

#[test]
fn reader_from_u16s() {
    let r = MockVectorReader::from_u16s([Some(60000)]);
    assert_eq!(r.try_get_u16(0), Some(60000));
}

#[test]
fn reader_from_u32s() {
    let r = MockVectorReader::from_u32s([Some(999_999)]);
    assert_eq!(r.try_get_u32(0), Some(999_999));
}

#[test]
fn reader_from_u64s() {
    let r = MockVectorReader::from_u64s([Some(u64::MAX), None]);
    assert_eq!(r.try_get_u64(0), Some(u64::MAX));
    assert!(!r.is_valid(1));
}

#[test]
fn reader_from_f32s() {
    let r = MockVectorReader::from_f32s([Some(1.5), None]);
    assert_eq!(r.try_get_f32(0), Some(1.5));
}

#[test]
fn reader_from_i128s() {
    let r = MockVectorReader::from_i128s([Some(i128::MAX), None]);
    assert_eq!(r.try_get_i128(0), Some(i128::MAX));
}

#[test]
fn reader_from_intervals() {
    let iv = DuckInterval {
        months: 1,
        days: 2,
        micros: 3,
    };
    let r = MockVectorReader::from_intervals([Some(iv), None]);
    assert_eq!(r.try_get_interval(0), Some(iv));
    assert!(!r.is_valid(1));
}

#[test]
fn mock_double_pattern() {
    // Demonstrates extracting callback logic into a testable pure-Rust function.
    fn double_values(reader: &MockVectorReader, writer: &mut MockVectorWriter) {
        for i in 0..reader.row_count() {
            if reader.is_valid(i) {
                let v = reader.try_get_i64(i).unwrap_or(0);
                writer.write_i64(i, v * 2);
            } else {
                writer.set_null(i);
            }
        }
    }

    let reader = MockVectorReader::from_i64s([Some(1), Some(5), None, Some(-3)]);
    let mut writer = MockVectorWriter::new(4);
    double_values(&reader, &mut writer);

    assert_eq!(writer.try_get_i64(0), Some(2));
    assert_eq!(writer.try_get_i64(1), Some(10));
    assert!(writer.is_null(2));
    assert_eq!(writer.try_get_i64(3), Some(-6));
}

#[test]
fn writer_blob_round_trip() {
    let mut w = MockVectorWriter::new(2);
    w.write_blob(0, b"hello bytes");
    w.set_null(1);
    assert_eq!(w.try_get_blob(0), Some(b"hello bytes".as_slice()));
    assert_eq!(w.try_get_blob(1), None);
    // Wrong type returns None
    assert_eq!(w.try_get_i64(0), None);
}

#[test]
fn writer_uuid_round_trip() {
    let mut w = MockVectorWriter::new(1);
    let uuid_val: u128 = 0x0123_4567_89ab_cdef_0123_4567_89ab_cdef;
    w.write_uuid(0, uuid_val);
    assert_eq!(w.try_get_uuid(0), Some(uuid_val));
}

#[test]
fn writer_date_round_trip() {
    let mut w = MockVectorWriter::new(1);
    w.write_date(0, 19815); // days since epoch
    assert_eq!(w.try_get_i32(0), Some(19815));
}

#[test]
fn writer_timestamp_round_trip() {
    let mut w = MockVectorWriter::new(1);
    w.write_timestamp(0, 1_711_756_800_000_000); // micros since epoch
    assert_eq!(w.try_get_i64(0), Some(1_711_756_800_000_000));
}

#[test]
fn writer_time_round_trip() {
    let mut w = MockVectorWriter::new(1);
    w.write_time(0, 43_200_000_000); // noon in micros
    assert_eq!(w.try_get_i64(0), Some(43_200_000_000));
}

#[test]
fn reader_blob_round_trip() {
    let r = MockVectorReader::from_blobs([Some(b"data".as_slice()), None]);
    assert_eq!(r.try_get_blob(0), Some(b"data".as_slice()));
    assert_eq!(r.try_get_blob(1), None);
    assert!(!r.is_valid(1));
}

#[test]
fn reader_uuid_round_trip() {
    let bits: u128 = 0x0ead_beef_cafe_babe_1234_5678_9abc_def0;
    let storage = quack_rs::vector::uuid_to_storage(bits);
    let r = MockVectorReader::from_i128s([Some(storage)]);
    // The UUID accessor undoes DuckDB's top-bit flip; the raw i128
    // accessor does not. A mock that conflated the two would let a
    // callback pass its tests and still write the wrong UUID.
    assert_eq!(r.try_get_uuid(0), Some(bits));
    assert_eq!(r.try_get_i128(0), Some(storage));
    #[allow(
        clippy::cast_sign_loss,
        reason = "reinterpreting i128 storage bits as u128 to verify top-bit flip"
    )]
    {
        assert_ne!(storage as u128, bits);
    }
}

#[test]
fn generic_row_loop_runs_against_mock_via_shared_vector_traits() {
    use quack_rs::vector::{VectorRead, VectorWrite};

    unsafe fn double_generic<R: VectorRead, W: VectorWrite>(reader: &R, writer: &mut W) {
        for row in 0..reader.row_count() {
            if unsafe { reader.is_valid(row) } {
                let v = unsafe { reader.read_i64(row) };
                unsafe { writer.write_i64(row, v * 2) };
            } else {
                unsafe { writer.set_null(row) };
            }
        }
    }

    let reader = MockVectorReader::from_i64s([Some(3), None, Some(-7)]);
    let mut writer = MockVectorWriter::new(3);
    unsafe { double_generic(&reader, &mut writer) };
    assert_eq!(writer.try_get_i64(0), Some(6));
    assert!(writer.is_null(1));
    assert_eq!(writer.try_get_i64(2), Some(-14));
}

#[test]
fn checked_reads_distinguish_oob_null_and_wrong_type() {
    let reader = MockVectorReader::from_i64s([Some(42), None]);
    assert_eq!(reader.read_i64_checked(0), Ok(42));
    assert_eq!(
        reader.read_i64_checked(1),
        Err(MockReadError::Null { row: 1 })
    );
    assert_eq!(
        reader.read_i64_checked(2),
        Err(MockReadError::OutOfBounds { row: 2, len: 2 })
    );
    assert_eq!(
        reader.read_str_checked(0),
        Err(MockReadError::WrongType {
            row: 0,
            expected: "VARCHAR",
            actual: "BIGINT",
        })
    );
}

#[test]
fn new_duckdb_types_round_trip_through_mock_vectors() {
    let mut w = MockVectorWriter::new(6);
    w.write_u128(0, u128::MAX);
    w.write_time_ns(1, 123_456_789);
    w.write_timestamp_tz_ns(2, -987_654_321);
    w.write_decimal(3, 18, -42_000);
    w.write_bit(4, &[0x03, 0xFF]);
    w.write_bignum(5, &[0x80, 0x00, 0x01, 0x01]);
    assert_eq!(w.try_get_u128(0), Some(u128::MAX));
    assert_eq!(w.try_get_time_ns(1), Some(123_456_789));
    assert_eq!(w.try_get_timestamp_tz_ns(2), Some(-987_654_321));
    assert_eq!(w.try_get_decimal(3), Some(-42_000));
    assert_eq!(w.try_get_bit(4), Some(&[0x03, 0xFF][..]));
    assert_eq!(w.try_get_bignum(5), Some(&[0x80, 0x00, 0x01, 0x01][..]));
}

#[test]
fn med14_mock_vector_validates_decimal_bit_and_bignum() {
    let mut w = MockVectorWriter::new(3);
    assert!(w.try_write_decimal(0, 4, 70_000).is_err());
    assert!(w.try_write_decimal(0, 0, 0).is_err());
    assert!(w.try_write_decimal(0, 39, 0).is_err());
    assert!(w.try_write_decimal(0, 4, 9_999).is_ok());

    assert!(w.try_write_bit(1, &[]).is_err());
    assert!(w.try_write_bit(1, &[8, 0xFF]).is_err());
    assert!(w.try_write_bit(1, &[5, 0x07]).is_err());
    assert!(w.try_write_bit(1, &[5, 0xFF]).is_ok());

    assert!(w.try_write_bignum(2, &[]).is_err());
    assert!(w.try_write_bignum(2, &[0x80, 0x01]).is_err());
    assert!(w.try_write_bignum(2, &[0x80, 0x00, 0x01, 0x00]).is_ok());
}

#[test]
fn mock_getters_preserve_nulls_and_reject_other_types() {
    let wrong = MockVectorReader::from_strs([Some("1")]);
    macro_rules! check {
        ($from:ident,$get:ident,$value:expr) => {{
            let reader = MockVectorReader::$from([Some($value), None]);
            assert_eq!(reader.$get(0), Some($value));
            assert_eq!(reader.$get(1), None);
            assert_eq!(wrong.$get(0), None);
        }};
    }
    check!(from_i8s, try_get_i8, i8::MIN);
    check!(from_i16s, try_get_i16, i16::MIN);
    check!(from_i32s, try_get_i32, i32::MIN);
    check!(from_i64s, try_get_i64, i64::MIN);
    check!(from_i128s, try_get_i128, i128::MIN);
    check!(from_u8s, try_get_u8, u8::MAX);
    check!(from_u16s, try_get_u16, u16::MAX);
    check!(from_u32s, try_get_u32, u32::MAX);
    check!(from_u64s, try_get_u64, u64::MAX);
    check!(from_u128s, try_get_u128, u128::MAX);
    check!(from_f32s, try_get_f32, -0.25);
    check!(from_f64s, try_get_f64, 0.125);
    check!(from_bools, try_get_bool, false);
    check!(from_time_ns, try_get_time_ns, 1234);
    check!(from_timestamp_tz_ns, try_get_timestamp_tz_ns, -1234);
    check!(
        from_intervals,
        try_get_interval,
        DuckInterval {
            months: 1,
            days: -5,
            micros: 9
        }
    );
    check!(from_bits, try_get_bit, &[3, 0xfa][..]);
    check!(from_bignums, try_get_bignum, &[0x80, 0, 1, 42][..]);
    check!(from_blobs, try_get_blob, &[0, 255][..]);
    let decimal = MockVectorReader::from_decimals(38, [Some(-42), None]);
    assert_eq!(decimal.try_get_decimal(0), Some(-42));
    assert_eq!(decimal.try_get_decimal(1), None);
    assert_eq!(wrong.try_get_decimal(0), None);
    assert_eq!(decimal.try_get_str(0), None);
    assert_eq!(wrong.try_get_uuid(0), None);
}

#[test]
fn checked_mock_reads_report_row_and_actual_type() {
    let reader = MockVectorReader::from_bools([Some(false), None]);
    macro_rules! check {
        ($method:ident,$name:literal) => {{
            assert_eq!(
                reader.$method(0),
                Err(MockReadError::WrongType {
                    row: 0,
                    expected: $name,
                    actual: "BOOLEAN"
                })
            );
            assert_eq!(reader.$method(1), Err(MockReadError::Null { row: 1 }));
            assert_eq!(
                reader.$method(2),
                Err(MockReadError::OutOfBounds { row: 2, len: 2 })
            );
        }};
    }
    check!(read_i32_checked, "INTEGER");
    check!(read_i64_checked, "BIGINT");
    check!(read_f64_checked, "DOUBLE");
    check!(read_str_checked, "VARCHAR");

    assert!(MockReadError::OutOfBounds { row: 2, len: 2 }
        .to_string()
        .contains("out of bounds"));
    assert!(MockReadError::Null { row: 1 }.to_string().contains("NULL"));
    assert!(MockReadError::WrongType {
        row: 0,
        expected: "BIGINT",
        actual: "BOOLEAN"
    }
    .to_string()
    .contains("expected BIGINT"));
}

#[test]
fn writer_write_str_and_canonical_bignum_edges() {
    let mut w = MockVectorWriter::new(4);
    w.write_str(0, "hello");
    assert_eq!(w.try_get_str(0), Some("hello"));

    // Positive zero: negative == false, first == mask (0), count == 1 -> valid.
    assert!(w.try_write_bignum(0, &[0x80, 0x00, 0x01, 0x00]).is_ok());
    // Positive single non-zero byte.
    assert!(w.try_write_bignum(1, &[0x80, 0x00, 0x01, 0x05]).is_ok());
    // Positive multi-byte with non-zero mid header byte (256-byte magnitude).
    let mut pos_256 = vec![0x80, 0x01, 0x00];
    pos_256.push(0x01);
    pos_256.resize(3 + 256, 0x00);
    assert!(w.try_write_bignum(2, &pos_256).is_ok());
    // Positive multi-byte with leading zero is non-canonical.
    assert!(w
        .try_write_bignum(3, &[0x80, 0x00, 0x02, 0x00, 0x05])
        .is_err());

    // Negative -1: hi=0x7f, mid=0xff, lo=0xfe (count=1), first=0xfe (!= 0xff) -> valid.
    assert!(w.try_write_bignum(0, &[0x7f, 0xff, 0xfe, 0xfe]).is_ok());
    // Negative with first == 0xff (leading zero in ones'-complement) -> invalid even for count==1.
    assert!(w.try_write_bignum(1, &[0x7f, 0xff, 0xfe, 0xff]).is_err());
    // Negative 256-byte magnitude: !(0x0100) & 0x7fffff -> hi=0x7f, mid=0xfe, lo=0xff.
    let mut neg_256 = vec![0x7f, 0xfe, 0xff];
    neg_256.push(0xfe);
    neg_256.resize(3 + 256, 0xff);
    assert!(w.try_write_bignum(2, &neg_256).is_ok());
    // Negative 65536-byte magnitude exercises hi ^ mask (hi = 0x7e, mid = 0xff, lo = 0xff).
    let mut neg_65536 = vec![0x7e, 0xff, 0xff];
    neg_65536.push(0xfe);
    neg_65536.resize(3 + 65_536, 0xff);
    assert!(w.try_write_bignum(3, &neg_65536).is_ok());
    // Header length mismatch and < 4 bytes rejected.
    assert!(w.try_write_bignum(0, &[0x80, 0x00, 0x02, 0x01]).is_err());
    assert!(w
        .try_write_bignum(0, &[0x80, 0x00, 0x01, 0x01, 0x02])
        .is_err());
    assert!(w.try_write_bignum(0, &[0x80, 0x00, 0x00]).is_err());
}
