//! bitcask::region::helpers parse_value_to_json 族补测（plan41.1 P1，2026-09-18）
//!
//! 缺口出处：9/12 llvm-cov 基线 helpers.rs 25.97%（parse_value_to_json /
//! parse_value_to_json_with_types / build_sorted_indexes 零覆盖；
//! 内嵌 helpers_tests 只盖 pack/unpack/region_path），此后无补测。

use super::helpers::{build_sorted_indexes, parse_value_to_json, parse_value_to_json_with_types};
use crate::bitcask::format::{encode_insert_payload, encode_namespace_payload, FORMAT_BINCODE, FORMAT_V2};
use crate::bitcask::journal::{Journal, SyncPolicy};
use pks_common::entity::FieldType;
use pks_common::value::{CompactValue, Row};
use std::sync::Arc;

fn row2(key: i64, id: i64, v: &str) -> Row {
    Row {
        key,
        field_names: Arc::new(vec!["id".to_string(), "v".to_string()]),
        values: vec![CompactValue::I64(id), CompactValue::String(v.to_string())].into(),
     system_values: std::collections::HashMap::new()}
}

/// BINCODE 格式完整 value：[0x01][key 8B][自描述 payload]
fn bincode_value(key: i64, row: &Row) -> Vec<u8> {
    let mut buf = vec![FORMAT_BINCODE];
    buf.extend_from_slice(&key.to_le_bytes());
    buf.extend_from_slice(&crate::bitcask_backend::serialize::types::encode_self_describing_payload(
        row,
    ));
    buf
}

/// V2 格式完整 value：[0x02][key 8B][serialize_row_v2 剥壳 payload]
fn v2_value(key: i64, row: &Row) -> Vec<u8> {
    let shared = row.field_names.clone();
    let mut buf = vec![FORMAT_V2];
    buf.extend_from_slice(&key.to_le_bytes());
    buf.extend_from_slice(
        &crate::bitcask_backend::serialize::row_codec::serialize_row_v2(row, &shared)[9..],
    );
    buf
}

/// V3 格式完整 value：[0x03][key 8B][serialize_row_safe 剥壳 payload]
fn v3_value(key: i64, row: &Row) -> Vec<u8> {
    let mut buf = vec![pks_common::binary_codec::FORMAT_V3];
    buf.extend_from_slice(&key.to_le_bytes());
    buf.extend_from_slice(
        &crate::bitcask_backend::serialize::row_codec::serialize_row_safe(row, true)[9..],
    );
    buf
}

// ── parse_value_to_json ───────────────────────────────────────────────

/// JSON 回退分支：遗留 JSON value 直接解析
#[test]
fn json_fallback_parses_legacy_value() {
    let out = parse_value_to_json(br#"{"age":30,"name":"ann"}"#, None).expect("JSON 回退应成功");
    assert_eq!(out["age"], 30);
    assert_eq!(out["name"], "ann");
}

/// 全分支失败：非法字节返回 None（不 panic）
#[test]
fn garbage_value_returns_none() {
    assert!(parse_value_to_json(&[0xFF, 0xFE, 0xFD], None).is_none());
    assert!(parse_value_to_json(b"not-json{{{", None).is_none());
}

/// 短 BINCODE 头（len<=9）：进 JSON 回退分支，非法即 None
#[test]
fn short_format_prefix_falls_back_to_json() {
    assert!(parse_value_to_json(&[FORMAT_BINCODE, 1, 2, 3], None).is_none());
}

/// BINCODE 分支：自描述 payload 内嵌字段名解码（shared_fn 为空 → embedded 分支）
#[test]
fn bincode_value_decodes_via_self_describing() {
    let row = row2(42, 7, "hello");
    let value = bincode_value(42, &row);
    let empty_fn = Arc::new(Vec::new());
    let out = parse_value_to_json(&value, Some(&empty_fn))
        .expect("BINCODE 自描述解码应成功");
    assert_eq!(out["id"], 7);
    assert_eq!(out["v"], "hello");
}

/// V2 分支：有 schema 解码成功；无 schema（None）返回 None 不 panic
#[test]
fn v2_value_needs_schema() {
    let row = row2(9, 3, "v2val");
    let value = v2_value(9, &row);

    let shared = row.field_names.clone();
    let out = parse_value_to_json(&value, Some(&shared)).expect("V2 带 schema 应成功");
    assert_eq!(out["id"], 3);
    assert_eq!(out["v"], "v2val");

    assert!(
        parse_value_to_json(&value, None).is_none(),
        "V2 无 schema 必须返回 None（shared_fn? 守卫）"
    );
}

// ── parse_value_to_json_with_types ────────────────────────────────────

/// V3 typeless 分支：field_names + field_types 解码
#[test]
fn v3_value_decodes_with_types() {
    let row = row2(5, 11, "typed");
    let value = v3_value(5, &row);
    let names = row.field_names.clone();
    let types = vec![FieldType::I64, FieldType::String];
    let out = parse_value_to_json_with_types(&value, &names, &types)
        .expect("V3 带 types 应成功");
    assert_eq!(out["id"], 11);
    assert_eq!(out["v"], "typed");
}

/// 非 V3 value 复用 parse_value_to_json：V2/BINCODE/JSON 各回退一路
#[test]
fn with_types_falls_back_to_v2_and_json() {
    let names = Arc::new(vec!["id".to_string(), "v".to_string()]);
    let types = vec![FieldType::I64, FieldType::String];

    let v2 = v2_value(3, &row2(3, 1, "fb"));
    let out = parse_value_to_json_with_types(&v2, &names, &types).expect("V2 回退");
    assert_eq!(out["v"], "fb");

    let out = parse_value_to_json_with_types(br#"{"id":8}"#, &names, &types)
        .expect("JSON 回退");
    assert_eq!(out["id"], 8);

    assert!(parse_value_to_json_with_types(&[0x09, 1], &names, &types).is_none());
}

// ── build_sorted_indexes ──────────────────────────────────────────────

/// 封存构建：Namespace 先收录 schema → V2 Insert 解码 → 排序索引 + 双 ZoneMap
#[test]
fn build_sorted_indexes_collects_schema_then_decodes() {
    let dir = tempfile::Builder::new()
        .prefix("pks_build_idx")
        .tempdir()
        .expect("tempdir");
    let journal =
        Journal::open(&dir.path().join("j.journal"), SyncPolicy::WriteThrough).expect("journal");

    // Namespace 记录在 Insert 之前（先到先收录）
    journal
        .append(
            &encode_namespace_payload(2, b"t", &["id".to_string(), "v".to_string()])
                .expect("encode ns"),
        )
        .expect("append ns");
    let row = row2(1, 5, "zz");
    // V2 value 必须经 encode_insert_payload 包装成 Insert 记录
    // （裸 append 会被 journal 当作 tag 字节解析——曾由此误判为 Namespace）
    journal
        .append(
            &encode_insert_payload(2, &1i64.to_le_bytes(), &v2_value(1, &row), 0, false)
                .expect("encode insert"),
        )
        .expect("append v2 insert");
    // 非法 Insert：解码失败静默跳过
    journal.append(&encode_insert_payload(9, b"x", &[0xEE; 4], 0, false).expect("encode")).expect("append bad");

    let (sorted, field_zone, by_ns) = build_sorted_indexes(0, &journal);

    let idx = sorted.get("id").expect("id 字段应有排序索引");
    assert_eq!(idx.entries.len(), 1);
    assert_eq!(idx.entries[0].0, 5.0, "id=5 → f64 键");
    assert!(idx.entries[0].1 != 0, "记录指针应为打包 ptr");

    assert!(
        field_zone.fields.contains_key("id"),
        "聚合 ZoneMap 收录 id"
    );
    let ns_zone = by_ns.get(&2).expect("ns=2 隔离 ZoneMap");
    assert!(ns_zone.fields.contains_key("id"));
}

/// 空 journal：全默认输出
#[test]
fn build_sorted_indexes_empty_journal() {
    let dir = tempfile::Builder::new()
        .prefix("pks_build_empty")
        .tempdir()
        .expect("tempdir");
    let journal =
        Journal::open(&dir.path().join("j.journal"), SyncPolicy::WriteThrough).expect("journal");
    let (sorted, field_zone, by_ns) = build_sorted_indexes(0, &journal);
    assert!(sorted.is_empty());
    assert!(field_zone.fields.is_empty());
    assert!(by_ns.is_empty());
}
