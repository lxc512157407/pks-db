//! tests（自 extended_types.rs 内联块外置，内容 1:1）。

#[cfg(test)]
use super::*;

#[test]
fn time_str_to_us_four_forms_and_dirty_values() {
    // 24h 带秒
    assert_eq!(ExtendedValue::time_str_to_us("00:00:00"), Some(0));
    assert_eq!(ExtendedValue::time_str_to_us("12:34:56"), Some(45_296_000_000));
    assert_eq!(ExtendedValue::time_str_to_us("23:59:59"), Some(86_399_000_000));
    // 24h 带秒 + 小数微秒（%.f）
    assert_eq!(ExtendedValue::time_str_to_us("01:02:03.500"), Some(3_723_500_000));
    // 24h 不带秒（HH:MM）
    assert_eq!(ExtendedValue::time_str_to_us("12:34"), Some(45_240_000_000));
    // 12h 带秒 AM/PM
    assert_eq!(ExtendedValue::time_str_to_us("01:23:45 PM"), Some(48_225_000_000), "13:23:45");
    assert_eq!(ExtendedValue::time_str_to_us("12:00:00 AM"), Some(0), "12 AM = 零点");
    assert_eq!(ExtendedValue::time_str_to_us("12:00:00 PM"), Some(43_200_000_000), "12 PM = 正午");
    // 12h 不带秒
    assert_eq!(ExtendedValue::time_str_to_us("01:23 PM"), Some(48_180_000_000), "13:23:00");
    // 首尾空白容错（trim）
    assert_eq!(ExtendedValue::time_str_to_us("  09:08:07  "), Some(32_887_000_000));
    // 脏值 → None（调用方标 null 位）
    assert_eq!(ExtendedValue::time_str_to_us("24:00:00"), None, "24 点非法");
    assert_eq!(ExtendedValue::time_str_to_us("12:60:00"), None, "60 分非法");
    assert_eq!(ExtendedValue::time_str_to_us("not-a-time"), None);
    assert_eq!(ExtendedValue::time_str_to_us(""), None);
    assert_eq!(ExtendedValue::time_str_to_us("1970-01-01"), None, "日期串不落时间通道");
}

#[test]
fn iso_date_to_days_matches_epoch_semantics() {
    // 与 Arrow Date32 / ExtendedValue::date 同构：days since 1970-01-01
    assert_eq!(ExtendedValue::iso_date_to_days("1970-01-01"), Some(0));
    assert_eq!(ExtendedValue::iso_date_to_days("2019-01-02"), Some(17898));
    // 与 date() 权威实现互验
    let via_ctor = match ExtendedValue::date(2019, 1, 2).unwrap() {
        ExtendedValue::Date(d) => d,
        _ => panic!("not a date"),
    };
    assert_eq!(ExtendedValue::iso_date_to_days("2019-01-02"), Some(via_ctor));
    // 边界与脏值
    assert_eq!(ExtendedValue::iso_date_to_days("1969-12-31"), Some(-1));
    assert_eq!(ExtendedValue::iso_date_to_days("2019-02-30"), None);
    assert_eq!(ExtendedValue::iso_date_to_days("not-a-date"), None);
    assert_eq!(ExtendedValue::iso_date_to_days(""), None);
    // 尾随空白容错
    assert_eq!(ExtendedValue::iso_date_to_days(" 2019-01-02 "), Some(17898));
}

#[test]
fn iso_ts_to_secs_three_forms() {
    // 空格分隔 / T 分隔 / 纯日期（零点）
    assert_eq!(
        ExtendedValue::iso_ts_to_secs("2019-01-02 00:00:00"),
        ExtendedValue::iso_ts_to_secs("2019-01-02T00:00:00")
    );
    assert_eq!(
        ExtendedValue::iso_ts_to_secs("2019-01-02"),
        ExtendedValue::iso_ts_to_secs("2019-01-02 00:00:00")
    );
    // 已知锚点：2019-01-02 00:00:00 UTC = 1546387200
    assert_eq!(ExtendedValue::iso_ts_to_secs("2019-01-02 00:00:00"), Some(1546387200));
    assert_eq!(ExtendedValue::iso_ts_to_secs("garbage"), None);
}

#[test]
fn test_date_creation() {
    let date = ExtendedValue::date(2024, 7, 11).unwrap();
    assert!(matches!(date, ExtendedValue::Date(_)));

    let display = date.to_display_string();
    println!("Date display: {}", display);
    assert!(display.contains("2024"));
}

#[test]
fn test_timestamp_now() {
    let ts = ExtendedValue::timestamp_now();
    assert!(matches!(ts, ExtendedValue::Timestamp(_)));

    if let ExtendedValue::Timestamp(secs) = ts {
        assert!(secs > 1700000000); // 2023年以后的时间戳
    }
}

#[test]
fn test_decimal_creation() {
    let decimal = ExtendedValue::decimal(10, 2, "123.45").unwrap();
    assert!(matches!(decimal, ExtendedValue::Decimal { .. }));

    if let ExtendedValue::Decimal {
        precision,
        scale,
        value,
    } = decimal
    {
        assert_eq!(precision, 10);
        assert_eq!(scale, 2);
        assert_eq!(value, "123.45");
    }
}

#[test]
fn test_uuid_parsing() {
    let uuid_str = "550e8400-e29b-41d4-a716-446655440000";
    let uuid = ExtendedValue::uuid(uuid_str).unwrap();
    assert!(matches!(uuid, ExtendedValue::Uuid(_)));

    let display = uuid.to_display_string();
    assert!(display.contains("550e8400"));
}

#[test]
fn test_array_creation() {
    let arr = ExtendedValue::Array(vec![
        ExtendedValue::I64(1),
        ExtendedValue::I64(2),
        ExtendedValue::I64(3),
    ]);

    let display = arr.to_display_string();
    assert!(display.contains("1"));
    assert!(display.contains("2"));
    assert!(display.contains("3"));
}

#[test]
fn test_type_converter() {
    let json_value = serde_json::json!("2024-07-11");
    let extended = TypeConverter::from_json_value(&json_value, &FieldType::Date).unwrap();
    assert!(matches!(extended, ExtendedValue::Date(_)));

    let back = TypeConverter::to_json_value(&extended);
    assert!(matches!(back, serde_json::Value::String(_)));
}
