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

/// plan64 horology 批：PG time 文本规范化（horology.slt 语料形态）。
#[test]
fn normalize_pg_time_text_horology_forms() {
    // 紧凑 HHMMSS[.f]（语料 040506.789 / 040506.07）
    assert_eq!(ExtendedValue::normalize_pg_time_text("040506.789"), "04:05:06.789");
    assert_eq!(ExtendedValue::normalize_pg_time_text("040506.07"), "04:05:06.07");
    assert_eq!(ExtendedValue::normalize_pg_time_text("040506"), "04:05:06");
    assert_eq!(ExtendedValue::normalize_pg_time_text("0405"), "04:05");
    // T 前缀（T040506 / T04:05:06 / T04:05）
    assert_eq!(ExtendedValue::normalize_pg_time_text("T040506.789"), "04:05:06.789");
    assert_eq!(ExtendedValue::normalize_pg_time_text("T04:05:06.07"), "04:05:06.07");
    assert_eq!(ExtendedValue::normalize_pg_time_text("T040506"), "04:05:06");
    assert_eq!(ExtendedValue::normalize_pg_time_text("T04:05"), "04:05");
    // 尾部时区偏移（timetz→time 语义丢偏移；PG 7.4 起接受）
    assert_eq!(ExtendedValue::normalize_pg_time_text("040506.789+08"), "04:05:06.789");
    assert_eq!(ExtendedValue::normalize_pg_time_text("040506.789-08"), "04:05:06.789");
    assert_eq!(ExtendedValue::normalize_pg_time_text("T040506.789+08"), "04:05:06.789");
    assert_eq!(ExtendedValue::normalize_pg_time_text("04:05:06-08"), "04:05:06");
    // 标准形态零扰动
    assert_eq!(ExtendedValue::normalize_pg_time_text("04:05:06"), "04:05:06");
    assert_eq!(ExtendedValue::normalize_pg_time_text("01:23:45 PM"), "01:23:45 PM");
    // 未知形态原样（诚实报错交下游）
    assert_eq!(ExtendedValue::normalize_pg_time_text("not-a-time"), "not-a-time");
}

/// plan64 horology 批 B：PG 紧凑时间戳规范化（horology.slt 8 条实锚）。
#[test]
fn normalize_pg_timestamp_text_horology_forms() {
    // 紧凑 + 偏移（±HH）
    assert_eq!(
        ExtendedValue::normalize_pg_timestamp_text("20011227 040506+08").as_deref(),
        Some("2001-12-26 20:05:06")
    );
    assert_eq!(
        ExtendedValue::normalize_pg_timestamp_text("20011227 040506-08").as_deref(),
        Some("2001-12-27 12:05:06")
    );
    // 带亚秒 + T 分隔
    assert_eq!(
        ExtendedValue::normalize_pg_timestamp_text("20011227T040506.789+08").as_deref(),
        Some("2001-12-26 20:05:06.789")
    );
    assert_eq!(
        ExtendedValue::normalize_pg_timestamp_text("20011227T040506.789-08").as_deref(),
        Some("2001-12-27 12:05:06.789")
    );
    // 点/斜杠分隔日期（PG 输入格式族）
    assert_eq!(
        ExtendedValue::normalize_pg_timestamp_text("2001.12.27 04:05:06.789-08").as_deref(),
        Some("2001-12-27 12:05:06.789")
    );
    assert_eq!(
        ExtendedValue::normalize_pg_timestamp_text("2001/12/27 04:05:06.789-08").as_deref(),
        Some("2001-12-27 12:05:06.789")
    );
    // 标准形态零扰动
    assert_eq!(
        ExtendedValue::normalize_pg_timestamp_text("2001-12-27 04:05:06").as_deref(),
        Some("2001-12-27 04:05:06")
    );
    // 不可解析原样 None（诚实报错交下游）
    assert_eq!(ExtendedValue::normalize_pg_timestamp_text("not-a-ts"), None);
}

/// plan64 horology 批 B：iso_ts_to_secs/micros 端到端（写路径真实入口）。
#[test]
fn iso_ts_compact_offset_e2e() {
    // +08 偏移折算 UTC：2001-12-27 04:05:06+08 = 2001-12-26 20:05:06 UTC
    let secs = ExtendedValue::iso_ts_to_secs("20011227 040506+08").unwrap();
    assert_eq!(
        ExtendedValue::iso_ts_to_secs("2001-12-26 20:05:06").unwrap(),
        secs
    );
    let us = ExtendedValue::iso_ts_to_micros("20011227T040506.789-08").unwrap();
    assert_eq!(
        ExtendedValue::iso_ts_to_micros("2001-12-27 12:05:06.789").unwrap(),
        us
    );
}

/// plan64 horology 续批：Julian 时间戳族 + allballs。
#[test]
fn julian_timestamp_and_allballs_forms() {
    // J2452271 = 2001-12-27（UTC 零点）
    assert_eq!(
        ExtendedValue::normalize_pg_timestamp_text("J2452271").as_deref(),
        Some("2001-12-27 00:00:00")
    );
    // +08 偏移：2001-12-27T00:00+08 = 2001-12-26 16:00 UTC
    //（PG 期望 Wed Dec 26 08:00:00 2001 PST = 同一时刻）
    assert_eq!(
        ExtendedValue::normalize_pg_timestamp_text("J2452271+08").as_deref(),
        Some("2001-12-26 16:00:00")
    );
    // .5 小数日 = 12:00
    assert_eq!(
        ExtendedValue::normalize_pg_timestamp_text("J2452271.5-08").as_deref(),
        Some("2001-12-27 20:00:00")
    );
    // J + 时间体 + 偏移：J2452271 04:05:06+08 = 2001-12-26 20:05:06 UTC
    assert_eq!(
        ExtendedValue::normalize_pg_timestamp_text("J2452271 04:05:06+08").as_deref(),
        Some("2001-12-26 20:05:06")
    );
    // 紧凑时间体
    assert_eq!(
        ExtendedValue::normalize_pg_timestamp_text("J2452271T040506-08").as_deref(),
        Some("2001-12-27 12:05:06")
    );
    // allballs：日期+allballs = 该日零点（2001-12-27 00:00 UTC 渲染 PST=16:00 前日）
    assert_eq!(
        ExtendedValue::normalize_pg_timestamp_text("2001-12-27 allballs").as_deref(),
        Some("2001-12-27 00:00:00"),
    );
    // 独立 allballs（time 域语义 00:00:00）
    assert_eq!(
        ExtendedValue::normalize_pg_timestamp_text("allballs").as_deref(),
        Some("1970-01-01 00:00:00"),
    );
    // 非 Julian 域（普通 J 开头文本）
    assert_eq!(ExtendedValue::normalize_pg_timestamp_text("J2451187x"), None);
}

/// plan70 ① horology：Julian 亚秒保真（L121/L126 实锚）——
/// `J2452271T040506.789-08` 的小数秒 .789 不得被整数除法吞掉。
#[test]
fn julian_timestamp_subsecond_preserved() {
    // 无亚秒：J2452271T040506-08 = 2001-12-27 12:05:06 UTC（PG Thu Dec 27 04:05:06 PST）
    assert_eq!(
        ExtendedValue::normalize_pg_timestamp_text("J2452271T040506-08").as_deref(),
        Some("2001-12-27 12:05:06")
    );
    // 含亚秒：J2452271T040506.789-08 = 2001-12-27 12:05:06.789 UTC（PG 同含 .789）
    assert_eq!(
        ExtendedValue::normalize_pg_timestamp_text("J2452271T040506.789-08").as_deref(),
        Some("2001-12-27 12:05:06.789")
    );
    // +08 偏移 + 亚秒
    assert_eq!(
        ExtendedValue::normalize_pg_timestamp_text("J2452271T040506.789+08").as_deref(),
        Some("2001-12-26 20:05:06.789")
    );
}

/// plan70 ① horology：allballs 在 timestamptz 语境须解释为 **UTC 午夜**（非本地午夜）。
#[test]
fn allballs_timestamptz_is_utc_midnight() {
    let anchor = chrono::Local::now();
    // `2001-12-27 allballs` 期望 UTC 00:00:00（PG Dec 26 16:00 PST）
    assert_eq!(
        ExtendedValue::resolve_pg_timestamptz_literal_at("2001-12-27 allballs", anchor)
            .as_deref(),
        Some("2001-12-27 00:00:00")
    );
    // 独立 allballs（无日期）→ 会话日期 UTC 午夜（仅断言形态，避免时区依赖）
    let r = ExtendedValue::resolve_pg_timestamptz_literal_at("allballs", anchor);
    assert!(r.is_some());
    assert!(r.unwrap().ends_with(" 00:00:00"));
}

/// plan70 ① horology：BC 年号解析（4714 BC → 年 -4713；PG 天文记年 1 BC = 年 0）。
#[test]
fn bc_date_year_conversion() {
    // ISO BC
    assert_eq!(
        ExtendedValue::normalize_pg_timestamp_text("4714-11-24 BC").as_deref(),
        Some("-4713-11-24 00:00:00")
    );
    // 紧凑 BC
    assert_eq!(
        ExtendedValue::normalize_pg_timestamp_text("47141124 BC").as_deref(),
        Some("-4713-11-24 00:00:00")
    );
    // 非 BC 不受影响
    assert_eq!(
        ExtendedValue::normalize_pg_timestamp_text("4714-11-24").as_deref(),
        Some("4714-11-24 00:00:00")
    );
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
