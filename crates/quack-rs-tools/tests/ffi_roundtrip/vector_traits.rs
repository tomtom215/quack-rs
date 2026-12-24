// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Force trait dispatch for both the native and mock implementations.

use super::Fixture;
use quack_rs::interval::DuckInterval;
use quack_rs::types::{LogicalType, TypeId};
use quack_rs::vector::{
    uuid_to_storage, OwnedVector, StructReader, StructWriter, VectorRead, VectorReader,
    VectorWrite, VectorWriter,
};
use quack_rs_tools::testing::{MockReadError, MockVectorReader as Mock};

#[test]
fn trait_round_trips_match_mock_rows() {
    let fx = Fixture::open();
    macro_rules! check {
        ($ty:expr, $write:ident, $read:ident, $value:expr, $mock:expr $(, $width:expr)?) => {{
            let value = $value;
            let mock = $mock;
            let vector = OwnedVector::new(&$ty, 2).unwrap();
            // SAFETY: each invocation pairs a physical type and its matching
            // methods. Both rows fit, and writing ends before reading begins.
            unsafe {
                {
                    let mut writer = VectorWriter::from_vector(vector.as_raw());
                    let w: &mut dyn VectorWrite = &mut writer;
                    w.set_null(0);
                    w.$write(0, $($width,)? value);
                    w.set_valid(0);
                    w.set_null(1);
                }
                let live = VectorReader::from_vector(vector.as_raw(), 2);
                let readers: [&dyn VectorRead;2] = [&live, &mock];
                for reader in readers {
                    assert_eq!(reader.row_count(),2);
                    assert!(reader.is_valid(0));
                    assert!(!reader.is_valid(1));
                    assert_eq!(reader.$read(0 $(, $width)?), value);
                }
                // Only the mock permits a checked lookup at the exclusive end.
                assert_eq!(mock.get_checked(live.row_count()), Err(MockReadError::OutOfBounds{row:2,len:2}));
            }
        }};
    }
    macro_rules! scalar {
        ($ty:ident, $write:ident, $read:ident, $from:ident, $value:expr) => {
            check!(
                LogicalType::new(TypeId::$ty),
                $write,
                $read,
                $value,
                Mock::$from([Some($value), None])
            )
        };
    }
    scalar!(TinyInt, write_i8, read_i8, from_i8s, -11);
    scalar!(SmallInt, write_i16, read_i16, from_i16s, -300);
    scalar!(Integer, write_i32, read_i32, from_i32s, -70000);
    scalar!(BigInt, write_i64, read_i64, from_i64s, i64::MIN);
    scalar!(HugeInt, write_i128, read_i128, from_i128s, i128::MIN);
    scalar!(UTinyInt, write_u8, read_u8, from_u8s, 255);
    scalar!(USmallInt, write_u16, read_u16, from_u16s, 40000);
    scalar!(UInteger, write_u32, read_u32, from_u32s, u32::MAX);
    scalar!(UBigInt, write_u64, read_u64, from_u64s, u64::MAX);
    scalar!(UHugeInt, write_u128, read_u128, from_u128s, u128::MAX);
    scalar!(Float, write_f32, read_f32, from_f32s, -0.25);
    scalar!(Double, write_f64, read_f64, from_f64s, 0.125);
    scalar!(Boolean, write_bool, read_bool, from_bools, true);
    scalar!(
        Varchar,
        write_varchar,
        read_str,
        from_strs,
        "long string 🦆"
    );
    scalar!(Blob, write_blob, read_blob, from_blobs, &b"\0\xffraw"[..]);
    scalar!(Date, write_date, read_date, from_i32s, -25);
    scalar!(Time, write_time, read_time, from_i64s, 123_456);
    scalar!(
        TimeNs,
        write_time_ns,
        read_time_ns,
        from_time_ns,
        123_456_789
    );
    scalar!(
        Timestamp,
        write_timestamp,
        read_timestamp,
        from_i64s,
        -1_234_567
    );
    if fx.engine_version_tuple() >= (2, 0, 0) {
        scalar!(
            TimestampTzNs,
            write_timestamp_tz_ns,
            read_timestamp_tz_ns,
            from_timestamp_tz_ns,
            -123_456_789
        );
    }
    let interval = DuckInterval {
        months: -2,
        days: 3,
        micros: 47,
    };
    scalar!(
        Interval,
        write_interval,
        read_interval,
        from_intervals,
        interval
    );
    let uuid = u128::MAX - 9;
    check!(
        LogicalType::new(TypeId::Uuid),
        write_uuid,
        read_uuid,
        uuid,
        Mock::from_i128s([Some(uuid_to_storage(uuid)), None])
    );
    for width in [4, 9, 18, 38] {
        check!(
            LogicalType::decimal(width, 2),
            write_decimal,
            read_decimal,
            -1234,
            Mock::from_decimals(width, [Some(-1234), None]),
            width
        );
    }
}

#[test]
fn struct_fields_match_mock_columns() {
    let fx = Fixture::open();
    let packed = fx
        .scalar("SELECT TIMETZ '12:34:56+02'", |r, i| {
            // SAFETY: the result is a non-NULL TIMETZ.
            unsafe { r.read_time_tz(i) }
        })
        .unwrap();
    macro_rules! field {
        ($ty:expr,$write:ident,$read:ident,$value:expr,$get:ident,$mock:expr $(,$width:expr)?) => {{
            let ty = LogicalType::struct_type_from_logical(&[("v",$ty)]);
            let vector = OwnedVector::new(&ty, 3).unwrap();
            let mock = $mock;
            // SAFETY: one child matching the chosen methods and three rows.
            // The mock models the child after applying parent validity.
            unsafe {
                {
                    let mut writer = StructWriter::new(vector.as_raw(),1);
                    writer.field_mut(0).$write(0,$($width,)? $value);
                    writer.set_null(1,0);
                    writer.set_row_null(2);
                }
                let reader = StructReader::new(vector.as_raw(),1,3);
                for row in 0..3 {
                    let valid = reader.is_row_valid(row) && reader.is_valid(row,0);
                    assert_eq!(valid, mock.is_valid(row));
                    let value = valid.then(|| reader.$read(row,0 $(,$width)?));
                    assert_eq!(value,mock.$get(row));
                }
                assert!(reader.is_row_valid(1));
                assert!(!reader.is_row_valid(2));
            }
        }};
    }
    field!(
        LogicalType::decimal(30, 3),
        write_decimal,
        read_decimal,
        -(1_i128 << 80),
        try_get_decimal,
        Mock::from_decimals(30, [Some(-(1_i128 << 80)), None, None]),
        30
    );
    field!(
        LogicalType::new(TypeId::UHugeInt),
        write_u128,
        read_u128,
        u128::MAX,
        try_get_u128,
        Mock::from_u128s([Some(u128::MAX), None, None])
    );
    field!(
        LogicalType::new(TypeId::TimeTz),
        write_time_tz,
        read_time_tz,
        packed,
        try_get_u64,
        Mock::from_u64s([Some(packed), None, None])
    );
    field!(
        LogicalType::new(TypeId::TimeNs),
        write_time_ns,
        read_time_ns,
        7_654_321,
        try_get_time_ns,
        Mock::from_time_ns([Some(7_654_321), None, None])
    );
    macro_rules! timestamp {
        ($ty:ident,$write:ident,$read:ident) => {
            field!(
                LogicalType::new(TypeId::$ty),
                $write,
                $read,
                -7_654_321,
                try_get_i64,
                Mock::from_i64s([Some(-7_654_321), None, None])
            )
        };
    }
    timestamp!(TimestampS, write_timestamp_s, read_timestamp_s);
    timestamp!(TimestampMs, write_timestamp_ms, read_timestamp_ms);
    timestamp!(TimestampNs, write_timestamp_ns, read_timestamp_ns);
    timestamp!(TimestampTz, write_timestamp_tz, read_timestamp_tz);
    if fx.engine_version_tuple() >= (2, 0, 0) {
        field!(
            LogicalType::new(TypeId::TimestampTzNs),
            write_timestamp_tz_ns,
            read_timestamp_tz_ns,
            -7_654_321,
            try_get_timestamp_tz_ns,
            Mock::from_timestamp_tz_ns([Some(-7_654_321), None, None])
        );
    }
}
