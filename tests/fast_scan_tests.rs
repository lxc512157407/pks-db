//! fast_scan.rs 覆盖率测试 — BitcaskBackend 快速扫描解码
//!
//! 覆盖 fast_scan_row / fast_scan_values_v2 /
//! fast_scan_values_v2_projected / deserialize_row_projected_opt 的全部路径。
//!
//! V2 格式：FORMAT_V2(0x02) + key(8B LE) + bitmap(8B LE) + values
//! Bincode 自描述格式：FORMAT_BINCODE(0x01) + key(8B LE) + bincode payload

use std::sync::Arc;

use pks_db::storage::binary_codec::encode_value_to_bytes;
use pks_db::storage::bitcask::format::FORMAT_BINCODE;
use pks_db::storage::bitcask_backend::serialize::fast_scan::{
    deserialize_row_projected_opt, fast_scan_row, fast_scan_values_v2,
    fast_scan_values_v2_projected,
};
use pks_db::storage::pks_backend::CompactValue;

const FORMAT_V2: u8 = 0x02;

fn make_field_names() -> Arc<Vec<String>> {
    Arc::new(vec![
        "id".to_string(),
        "name".to_string(),
        "age".to_string(),
        "city".to_string(),
    ])
}

fn encode_v2_value(value: &CompactValue) -> Vec<u8> {
    let mut buf = Vec::new();
    encode_value_to_bytes(value, &mut buf);
    buf
}

// ═══════════════════════════════════════════════════════════════
// fast_scan_row — 完整格式快速扫描
// ═══════════════════════════════════════════════════════════════

#[test]
fn fast_scan_row_empty_bytes_returns_none() {
    let fn_names = make_field_names();
    assert!(fast_scan_row(&[], &fn_names).is_none());
}

#[test]
fn fast_scan_row_unknown_format_returns_none() {
    let fn_names = make_field_names();
    // 未知格式标识
    assert!(fast_scan_row(&[0xFF], &fn_names).is_none());
    // 格式标识但长度不足
    assert!(fast_scan_row(&[FORMAT_V2], &fn_names).is_none());
    assert!(fast_scan_row(&[FORMAT_BINCODE], &fn_names).is_none());
}

#[test]
fn fast_scan_row_v2_format_too_short_returns_none() {
    let fn_names = make_field_names();
    // FORMAT_V2 + key(8B) = 9B，但需要 > 17B 才能有 bitmap(8B)
    let mut bytes = vec![FORMAT_V2];
    bytes.extend_from_slice(&42i64.to_le_bytes()); // key
    assert_eq!(bytes.len(), 9);
    assert!(fast_scan_row(&bytes, &fn_names).is_none());
}

#[test]
fn fast_scan_row_v2_minimal_all_nulls() {
    let fn_names = make_field_names();
    // FORMAT_V2(1B) + key(8B) + bitmap(8B all 0s) = 17B
    let key = 42i64;
    let bitmap = 0u64; // 全部字段为 Null
    let mut bytes = vec![FORMAT_V2];
    bytes.extend_from_slice(&key.to_le_bytes());
    bytes.extend_from_slice(&bitmap.to_le_bytes());

    let row = fast_scan_row(&bytes, &fn_names).expect("应成功解码");
    assert_eq!(row.key, key);
    assert_eq!(row.values.len(), 4);
    for v in &row.values {
        assert!(matches!(v, CompactValue::Null));
    }
}

#[test]
fn fast_scan_row_v2_with_some_fields_set() {
    let fn_names = make_field_names();
    let key = 100i64;
    // bitmap: bits 1 and 2 置 1 (name, age)
    let bitmap = (1u64 << 1) | (1u64 << 2);

    let mut bytes = vec![FORMAT_V2];
    bytes.extend_from_slice(&key.to_le_bytes());
    bytes.extend_from_slice(&bitmap.to_le_bytes());

    // name: "alice"
    let name_val = CompactValue::from("alice");
    bytes.extend(encode_v2_value(&name_val));

    // age: 25
    let age_val = CompactValue::from(25i64);
    bytes.extend(encode_v2_value(&age_val));

    let row = fast_scan_row(&bytes, &fn_names).expect("应成功解码");
    assert_eq!(row.key, key);
    assert_eq!(row.values.len(), 4);

    // id = Null (bit 0 = 0)
    assert!(matches!(row.values[0], CompactValue::Null));
    // name = "alice" (bit 1 = 1)
    assert_eq!(row.values[1], name_val);
    // age = 25 (bit 2 = 1)
    assert_eq!(row.values[2], age_val);
    // city = Null (bit 3 = 0)
    assert!(matches!(row.values[3], CompactValue::Null));
}

#[test]
fn fast_scan_row_v2_all_fields_set() {
    let fn_names = make_field_names();
    let key = 999i64;
    // bitmap: bits 0-3 全部置 1
    let bitmap = 0b1111u64;

    let mut bytes = vec![FORMAT_V2];
    bytes.extend_from_slice(&key.to_le_bytes());
    bytes.extend_from_slice(&bitmap.to_le_bytes());

    // id: 999
    bytes.extend(encode_v2_value(&CompactValue::from(999i64)));
    // name: "bob"
    bytes.extend(encode_v2_value(&CompactValue::from("bob")));
    // age: 30
    bytes.extend(encode_v2_value(&CompactValue::from(30i64)));
    // city: "NYC"
    bytes.extend(encode_v2_value(&CompactValue::from("NYC")));

    let row = fast_scan_row(&bytes, &fn_names).expect("应成功解码");
    assert_eq!(row.key, key);
    assert_eq!(row.values.len(), 4);
    assert_eq!(row.values[0], CompactValue::from(999i64));
    assert_eq!(row.values[1], CompactValue::from("bob"));
    assert_eq!(row.values[2], CompactValue::from(30i64));
    assert_eq!(row.values[3], CompactValue::from("NYC"));
}

// ═══════════════════════════════════════════════════════════════
// fast_scan_values_v2 — V2 数据部分快速解码
// ═══════════════════════════════════════════════════════════════

#[test]
fn fast_scan_values_v2_data_too_short_returns_none() {
    let fn_names = make_field_names();
    // 需要至少 8B bitmap
    assert!(fast_scan_values_v2(1, &[], &fn_names).is_none());
    assert!(fast_scan_values_v2(1, &[0, 1, 2, 3, 4, 5, 6], &fn_names).is_none());
}

#[test]
fn fast_scan_values_v2_all_nulls() {
    let fn_names = make_field_names();
    let bitmap = 0u64;

    let row = fast_scan_values_v2(77, &bitmap.to_le_bytes(), &fn_names).expect("应成功解码");

    assert_eq!(row.key, 77);
    assert_eq!(row.values.len(), 4);
    for v in &row.values {
        assert!(matches!(v, CompactValue::Null));
    }
}

#[test]
fn fast_scan_values_v2_partial_fields() {
    let fn_names = make_field_names();
    // bitmap: bit 3 (city) 置 1
    let bitmap = 1u64 << 3;
    let mut data = bitmap.to_le_bytes().to_vec();

    // city: "SF"
    let city_val = CompactValue::from("SF");
    data.extend(encode_v2_value(&city_val));

    let row = fast_scan_values_v2(123, &data, &fn_names).expect("应成功解码");

    assert_eq!(row.key, 123);
    assert_eq!(row.values.len(), 4);
    assert!(matches!(row.values[0], CompactValue::Null)); // id
    assert!(matches!(row.values[1], CompactValue::Null)); // name
    assert!(matches!(row.values[2], CompactValue::Null)); // age
    assert_eq!(row.values[3], city_val); // city
}

// ═══════════════════════════════════════════════════════════════
// fast_scan_values_v2_projected — V2 投影解码
// ═══════════════════════════════════════════════════════════════

#[test]
fn fast_scan_values_v2_projected_data_too_short_returns_none() {
    let full_fn = make_field_names();
    let projected_fn = Arc::new(vec!["name".to_string()]);
    let field_indices = &[1];

    assert!(
        fast_scan_values_v2_projected(1, &[], &full_fn, field_indices, &projected_fn).is_none()
    );
    assert!(
        fast_scan_values_v2_projected(1, &[1, 2, 3], &full_fn, field_indices, &projected_fn)
            .is_none()
    );
}

#[test]
fn fast_scan_values_v2_projected_select_single_field() {
    let full_fn = make_field_names();
    let projected_fn = Arc::new(vec!["age".to_string()]);
    let field_indices = &[2]; // age at index 2

    // bitmap: bit 1 (name), bit 2 (age), bit 3 (city)
    let bitmap = (1u64 << 1) | (1u64 << 2) | (1u64 << 3);
    let mut data = bitmap.to_le_bytes().to_vec();

    // name (skip: not in projection)
    data.extend(encode_v2_value(&CompactValue::from("alice")));
    // age (include: in projection)
    data.extend(encode_v2_value(&CompactValue::from(25i64)));
    // city (skip: not in projection)
    data.extend(encode_v2_value(&CompactValue::from("NYC")));

    let row = fast_scan_values_v2_projected(42, &data, &full_fn, field_indices, &projected_fn)
        .expect("应成功解码");

    assert_eq!(row.key, 42);
    assert_eq!(row.values.len(), 1);
    assert_eq!(row.values[0], CompactValue::from(25i64));
}

#[test]
fn fast_scan_values_v2_projected_select_multiple_fields() {
    let full_fn = make_field_names();
    let projected_fn = Arc::new(vec!["id".to_string(), "city".to_string()]);
    let field_indices = &[0, 3]; // id and city

    // bitmap: all 4 fields set
    let bitmap = 0b1111u64;
    let mut data = bitmap.to_le_bytes().to_vec();

    // id
    data.extend(encode_v2_value(&CompactValue::from(100i64)));
    // name (skip)
    data.extend(encode_v2_value(&CompactValue::from("alice")));
    // age (skip)
    data.extend(encode_v2_value(&CompactValue::from(25i64)));
    // city
    data.extend(encode_v2_value(&CompactValue::from("LA")));

    let row = fast_scan_values_v2_projected(100, &data, &full_fn, field_indices, &projected_fn)
        .expect("应成功解码");

    assert_eq!(row.key, 100);
    assert_eq!(row.values.len(), 2);
    assert_eq!(row.values[0], CompactValue::from(100i64));
    assert_eq!(row.values[1], CompactValue::from("LA"));
}

#[test]
fn fast_scan_values_v2_projected_field_outside_64bit_range() {
    // 索引 >= 64 时 target_set 不包含该位，应跳过
    let full_fn = Arc::new(vec!["f0".to_string(), "f1".to_string()]);
    let projected_fn = Arc::new(vec!["f0".to_string()]);
    let field_indices = &[0, 65]; // 65 超出 64 位，应忽略

    let bitmap = 0b11u64; // both fields set
    let mut data = bitmap.to_le_bytes().to_vec();

    // f0
    data.extend(encode_v2_value(&CompactValue::from(10i64)));
    // f1
    data.extend(encode_v2_value(&CompactValue::from(20i64)));

    let row = fast_scan_values_v2_projected(1, &data, &full_fn, field_indices, &projected_fn)
        .expect("应成功解码");

    // 仅 f0 被包含，f1 索引 65 超出 64 位范围不处理
    assert_eq!(row.key, 1);
    assert_eq!(row.values.len(), 1);
    assert_eq!(row.values[0], CompactValue::from(10i64));
}

// ═══════════════════════════════════════════════════════════════
// deserialize_row_projected_opt — 格式感知投影解码
// ═══════════════════════════════════════════════════════════════

#[test]
fn deserialize_row_projected_opt_empty_bytes_returns_none() {
    let full_fn = make_field_names();
    let projected_fn = Arc::new(vec!["name".to_string()]);
    let field_indices = &[1];

    // V3 才需要 field_types（第 3 参），V2/短路径传空切片保持原行为
    assert!(
        deserialize_row_projected_opt(&[], &full_fn, &[], field_indices, &projected_fn).is_none()
    );
}

#[test]
fn deserialize_row_projected_opt_unknown_format_returns_none() {
    let full_fn = make_field_names();
    let projected_fn = Arc::new(vec!["name".to_string()]);
    let field_indices = &[1];

    assert!(
        deserialize_row_projected_opt(&[0xFF], &full_fn, &[], field_indices, &projected_fn)
            .is_none()
    );
}

#[test]
fn deserialize_row_projected_opt_v2_format_too_short_returns_none() {
    let full_fn = make_field_names();
    let projected_fn = Arc::new(vec!["name".to_string()]);
    let field_indices = &[1];

    // FORMAT_V2 + key(8B) = 9B，但需要 > 9B 才能有 bitmap
    let mut bytes = vec![FORMAT_V2];
    bytes.extend_from_slice(&42i64.to_le_bytes());
    assert!(
        deserialize_row_projected_opt(&bytes, &full_fn, &[], field_indices, &projected_fn)
            .is_none()
    );
}

#[test]
fn deserialize_row_projected_opt_v2_success() {
    let full_fn = make_field_names();
    let projected_fn = Arc::new(vec!["age".to_string()]);
    let field_indices = &[2];

    let key = 123i64;
    let bitmap = (1u64 << 1) | (1u64 << 2) | (1u64 << 3);

    let mut bytes = vec![FORMAT_V2];
    bytes.extend_from_slice(&key.to_le_bytes());
    bytes.extend_from_slice(&bitmap.to_le_bytes());

    // name
    bytes.extend(encode_v2_value(&CompactValue::from("alice")));
    // age
    bytes.extend(encode_v2_value(&CompactValue::from(25i64)));
    // city
    bytes.extend(encode_v2_value(&CompactValue::from("SF")));

    let row = deserialize_row_projected_opt(&bytes, &full_fn, &[], field_indices, &projected_fn)
        .expect("应成功解码");

    assert_eq!(row.key, key);
    assert_eq!(row.values.len(), 1);
    assert_eq!(row.values[0], CompactValue::from(25i64));
}

#[test]
fn deserialize_row_projected_opt_bincode_format_too_short_returns_none() {
    let full_fn = make_field_names();
    let projected_fn = Arc::new(vec!["name".to_string()]);
    let field_indices = &[1];

    // FORMAT_BINCODE + key(8B) = 9B，但需要 > 13B
    let mut bytes = vec![FORMAT_BINCODE];
    bytes.extend_from_slice(&42i64.to_le_bytes());
    assert!(
        deserialize_row_projected_opt(&bytes, &full_fn, &[], field_indices, &projected_fn)
            .is_none()
    );
}

// ═══════════════════════════════════════════════════════════════
// 边界：字段索引 0-63 边界情况
// ═══════════════════════════════════════════════════════════════

#[test]
fn fast_scan_values_v2_64th_field_index_boundary() {
    // 测试第 63 位字段（u64 最高位）
    let mut fields = Vec::new();
    for i in 0..64 {
        fields.push(format!("f{}", i));
    }
    let fn_names = Arc::new(fields);

    // bitmap: 仅最高位 (bit 63) 置 1
    let bitmap = 1u64 << 63;
    let mut data = bitmap.to_le_bytes().to_vec();
    // 该字段的值
    data.extend(encode_v2_value(&CompactValue::from(999i64)));

    let row = fast_scan_values_v2(1, &data, &fn_names).expect("应成功解码");

    assert_eq!(row.key, 1);
    assert_eq!(row.values.len(), 64);

    // bit 63 字段应有值
    assert_eq!(row.values[63], CompactValue::from(999i64));

    // 其余字段应为 Null
    for i in 0..63 {
        assert!(
            matches!(row.values[i], CompactValue::Null),
            "字段 {} 应为 Null",
            i
        );
    }
}
