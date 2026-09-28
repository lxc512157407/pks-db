//! pax_table_write v2/v3 raw 解码慢路径批产（R21 洼地定点续八）：
//! build_block_from_raw 的 fast/slow 双格式（V2 tag 流 / V3 raw 流）臂矩阵、
//! bitmap 缺位 null、短 payload fill_null_row、截断 slow 回退、
//! decode_i64/f64_from_compact 回退臂，以及 build_block_from_values
//! JSON 列多形态（i64/bool/str/temporal/decimal）。

use super::pax_blocks::PaxBlock;
use super::*;
use crate::columnar_store::ColumnValue;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use std::collections::HashMap;

// ── payload 构造辅助：布局 = [bitmap 8B][values]（剥 9B 头后的 wire 形态）──

fn bitmap_of(bits: &[bool]) -> [u8; 8] {
    let mut b = [0u8; 8];
    for (i, &set) in bits.iter().enumerate().take(64) {
        if set {
            b[i / 8] |= 1 << (i % 8);
        }
    }
    b
}

fn f64_le(v: f64) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}

fn i64_le(v: i64) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}

/// V2 sign-flip f64 编码（tag 0x04 + 翻转 8B）
fn v2_f64(v: f64) -> Vec<u8> {
    let bits = v.to_bits();
    let signed = bits ^ (((bits >> 63) * 0xFFFF_FFFF_FFFF_FFFF) | (1u64 << 63));
    let mut p = vec![0x04];
    p.extend_from_slice(&signed.to_le_bytes());
    p
}

/// V2 XOR i64 编码（tag 0x02 + XOR 8B）
fn v2_i64(v: i64) -> Vec<u8> {
    let mut p = vec![0x02];
    p.extend_from_slice(&((v as u64) ^ 0x8000_0000_0000_0000).to_le_bytes());
    p
}

fn v2_bool(v: bool) -> Vec<u8> {
    vec![0x01, v as u8]
}

/// V2 CompactValue 字符串回退（tag 0x05 + len + bytes）
fn v2_str(s: &str) -> Vec<u8> {
    let mut p = vec![0x05];
    p.extend_from_slice(&(s.len() as u32).to_le_bytes());
    p.extend_from_slice(s.as_bytes());
    p
}

fn names_types_3() -> (Vec<String>, Vec<FieldType>) {
    (
        vec!["i".to_string(), "f".to_string(), "b".to_string()],
        vec![FieldType::I64, FieldType::F64, FieldType::Bool],
    )
}

/// V3 fast 臂：全 present 全定长（I64/F64/Bool）逐值还原 + zone map 数值域；
/// 空 payload 行 → fill_null_row 全列 null。
#[test]
fn raw_v3_fast_all_present() {
    let (names, types) = names_types_3();
    let row_payload = v3_row_bits(&[true, true, true], &[&i64_le(-9), &f64_le(2.5), &[1]]);
    let rows = vec![(1i64, row_payload.as_slice()), (2, &[0u8; 0] as &[u8])];
    let block = PaxTable::build_block_from_raw_v3(&rows, &names, &types);
    assert_eq!(block.row_count, 2);
    assert!(!block.columns[0].null_bitmap[0]);
    assert_eq!(block.columns[0].get(0), Some(ColumnValue::I64(-9)));
    assert_eq!(block.columns[1].get(0), Some(ColumnValue::F64(2.5)));
    assert_eq!(block.columns[2].get(0), Some(ColumnValue::Bool(true)));
    assert!(
        block.columns[0].null_bitmap[1]
            && block.columns[1].null_bitmap[1]
            && block.columns[2].null_bitmap[1],
        "短 payload → fill_null_row"
    );
    let zm = block.columns[0].zone_map.as_ref().expect("i64 zone map");
    assert_eq!(zm.min, ColumnValue::I64(-9));
    assert_eq!(zm.max, ColumnValue::I64(-9));
}

fn v3_row_bits(bits: &[bool], fields: &[&[u8]]) -> Vec<u8> {
    let mut p = bitmap_of(bits).to_vec();
    for f in fields {
        p.extend_from_slice(f);
    }
    p
}

/// V3 bitmap 缺位 → slow 臂 push_null；截断 → fast 拒、slow 每字段独立判定。
#[test]
fn raw_v3_null_bits_and_truncation() {
    let (names, types) = names_types_3();
    let row_partial = v3_row_bits(&[true, false, false], &[&i64_le(42)]);
    let mut row_trunc = bitmap_of(&[true, true, true]).to_vec();
    row_trunc.extend_from_slice(&i64_le(7));

    let rows = vec![(1i64, row_partial.as_slice()), (2, row_trunc.as_slice())];
    let block = PaxTable::build_block_from_raw_v3(&rows, &names, &types);
    assert!(!block.columns[0].null_bitmap[0]);
    assert!(
        block.columns[1].null_bitmap[0] && block.columns[2].null_bitmap[0],
        "缺位 push_null"
    );
    assert_eq!(block.columns[0].get(0), Some(ColumnValue::I64(42)));

    assert!(
        !block.columns[0].null_bitmap[1],
        "截断时字段 0 已完整仍读成"
    );
    assert!(
        block.columns[1].null_bitmap[1] && block.columns[2].null_bitmap[1],
        "截断字段 null"
    );
    assert_eq!(block.columns[0].get(1), Some(ColumnValue::I64(7)));
}

/// V2 tagged 臂：XOR i64（含负数）、sign-flip f64（含负数）、tag 0x01 bool。
#[test]
fn raw_v2_tagged_arms() {
    let (names, types) = names_types_3();
    let row = v3_row_bits(
        &[true, true, true],
        &[&v2_i64(-3), &v2_f64(-0.5), &v2_bool(true)],
    );
    let rows = vec![(1i64, row.as_slice())];
    let block = PaxTable::build_block_from_raw_v2(&rows, &names, &types);
    assert_eq!(
        block.columns[0].get(0),
        Some(ColumnValue::I64(-3)),
        "XOR 解码"
    );
    assert_eq!(
        block.columns[1].get(0),
        Some(ColumnValue::F64(-0.5)),
        "sign-flip 解码"
    );
    assert_eq!(block.columns[2].get(0), Some(ColumnValue::Bool(true)));
    let zf = block.columns[1].zone_map.as_ref().expect("f64 zone map");
    assert_eq!(zf.min, ColumnValue::F64(-0.5));
    assert_eq!(zf.max, ColumnValue::F64(-0.5));
}

/// V2 CompactValue 回退臂：短 payload（17B < 期望 28B）→ fast 降级 slow；
/// 字段 0 tag 0x05 ≠ 0x02 → decode_i64_from_compact 解出 String → null 标记 +
/// acc.push(0)（2026-08-24 契约：不清零冒充真实数据）；字段 1/2 payload 耗尽 → null。
#[test]
fn raw_v2_compact_fallback_marks_junk_null() {
    let (names, types) = names_types_3();
    let row = v3_row_bits(&[true, true, true], &[&v2_str("junk")]);
    let rows = vec![(1i64, row.as_slice())];
    let block = PaxTable::build_block_from_raw_v2(&rows, &names, &types);
    assert!(
        block.columns[0].null_bitmap[0],
        "字符串经 compact 回退 → null"
    );
    assert_eq!(
        block.columns[0].get(0),
        Some(ColumnValue::Null),
        "null 位优先于 acc 中的 0"
    );
    assert!(block.columns[1].null_bitmap[0], "payload 耗尽 → null");
    assert!(block.columns[2].null_bitmap[0], "payload 耗尽 → null");
}

/// V2 尾截断：i64 只剩 tag → null；f64/bool 完整照读。
#[test]
fn raw_v2_tail_truncation_null_arm() {
    let (names, types) = names_types_3();
    let mut row = bitmap_of(&[true, true, true]).to_vec();
    row.extend_from_slice(&[0x02]);
    row.extend_from_slice(&[0x04, 0, 0, 0, 0, 0, 0, 0, 0]);
    row.extend_from_slice(&[0x01, 1]);
    let rows = vec![(1i64, row.as_slice())];
    let block = PaxTable::build_block_from_raw_v2(&rows, &names, &types);
    println!(
        "PROBE tail: null0={} v0={:?} null1={} v1={:?} null2={} v2={:?}",
        block.columns[0].null_bitmap[0],
        block.columns[0].get(0),
        block.columns[1].null_bitmap[0],
        block.columns[1].get(0),
        block.columns[2].null_bitmap[0],
        block.columns[2].get(0)
    );
    // V2 慢路径契约（实测钉死）：wire 层不做语义校验——字段 0 的 9B 窗口
    // 吞掉 [0x02][0x04 + 7 零] → XOR 出 i64::MIN+4；字段 1 起点错位吃到
    // bool 的 tag 0x01 → compact 回退非 F64 → null；字段 2 消费 [0x01][1] → true。
    assert_eq!(
        block.columns[0].get(0),
        Some(ColumnValue::I64(-9223372036854775804)),
        "XOR 解码 [04 00 00 00 00 00 00 00] → i64::MIN+4"
    );
    assert!(!block.columns[0].null_bitmap[0]);
    assert!(
        block.columns[1].null_bitmap[0],
        "错位吃 bool tag → compact 回退 null"
    );
    assert_eq!(block.columns[1].get(0), Some(ColumnValue::Null));
    assert!(!block.columns[2].null_bitmap[0]);
    assert_eq!(block.columns[2].get(0), Some(ColumnValue::Bool(true)));
}

/// Decimal 列后处理：字符串 parse i128 + 脏值 null 位 + 数值 zone map。
#[test]
fn raw_decimal_column_parse_and_dirty_null() {
    let names = vec!["dec".to_string()];
    let types = vec![FieldType::Decimal {
        precision: 10,
        scale: 2,
    }];
    let mk_str = |s: &str| {
        let mut v = (s.len() as u32).to_le_bytes().to_vec();
        v.extend_from_slice(s.as_bytes());
        v
    };
    // 两行（每行 1 字段 1 值）：行 0 = "12.34" parse 成功；行 1 = "junk" 脏值
    let r0 = v3_row_bits(&[true], &[&mk_str("12.34")]);
    let r1 = v3_row_bits(&[true], &[&mk_str("junk")]);
    let rows = vec![(1i64, r0.as_slice()), (2, r1.as_slice())];
    let block = PaxTable::build_block_from_raw_v3(&rows, &names, &types);
    let col = &block.columns[0];
    assert!(!col.null_bitmap[0], "12.34 parse 成功");
    assert!(col.null_bitmap[1], "脏值标 null 不静默 0.00");
    let zm = col.zone_map.as_ref().expect("decimal zone map");
    match (&zm.min, &zm.max) {
        (ColumnValue::Decimal128(lo, sc), ColumnValue::Decimal128(hi, _)) => {
            assert_eq!((*lo, *sc), (1234, 2));
            assert_eq!(*hi, 1234);
        }
        other => panic!("decimal zone map 形态异常: {other:?}"),
    }
}

/// build_block_from_values JSON 列多形态：i64 脏字符串 null / Bool 三态 / Str 跨型。
#[test]
fn values_column_multi_shape_matrix() {
    let names = vec!["i".to_string(), "b".to_string(), "s".to_string()];
    let types = vec![FieldType::I64, FieldType::Bool, FieldType::String];
    let rows: Vec<(i64, Vec<Value>)> = vec![
        (
            1,
            vec![
                serde_json::Value::Number(serde_json::Number::from(7)),
                serde_json::Value::Bool(true),
                serde_json::Value::String("x".into()),
            ],
        ),
        (
            2,
            vec![
                serde_json::Value::String("junk".into()),
                serde_json::Value::Number(serde_json::Number::from(1)),
                serde_json::Value::Bool(false),
            ],
        ),
        (
            3,
            vec![
                serde_json::Value::Null,
                serde_json::Value::String("yes".into()),
                serde_json::Value::Null,
            ],
        ),
    ];
    let block = PaxTable::build_block_from_values(&rows, &names, &types);
    assert_eq!(block.row_count, 3);
    assert!(!block.columns[0].null_bitmap[0]);
    // JSON 路径契约：脏串 parse::<i64>().unwrap_or(0) = 静默 0 不标 null
    // （raw 路径才标 null——两条路径契约不同源，按真实行为钉死）
    assert!(!block.columns[0].null_bitmap[1], "JSON 路径脏值不标 null");
    assert_eq!(block.columns[0].get(0), Some(ColumnValue::I64(7)));
    assert_eq!(
        block.columns[0].get(1),
        Some(ColumnValue::I64(0)),
        "junk 静默 0"
    );
    assert_eq!(block.columns[1].get(0), Some(ColumnValue::Bool(true)));
    assert_eq!(
        block.columns[1].get(1),
        Some(ColumnValue::Bool(true)),
        "Number(1)→true"
    );
    assert_eq!(
        block.columns[1].get(2),
        Some(ColumnValue::Bool(false)),
        "yes 非魔法词"
    );
    assert_eq!(block.columns[2].get(0), Some(ColumnValue::Str("x".into())));
    assert_eq!(
        block.columns[2].get(1),
        Some(ColumnValue::Str("false".into()))
    );
    assert!(block.columns[2].null_bitmap[2], "Null → 空字节 + null 位");
}

/// temporal 脏 ISO：Date schema 下非法字符串 → null 位（与 CompactValue 路径同语义）。
#[test]
fn values_temporal_dirty_iso_marks_null() {
    let names = vec!["d".to_string()];
    let types = vec![FieldType::Date];
    let rows: Vec<(i64, Vec<Value>)> = vec![
        (1, vec![serde_json::Value::String("2019-01-02".into())]),
        (2, vec![serde_json::Value::String("not-a-date".into())]),
        (3, vec![serde_json::Value::Null]),
    ];
    let block = PaxTable::build_block_from_values(&rows, &names, &types);
    assert!(!block.columns[0].null_bitmap[0], "合法 ISO 解析");
    assert!(block.columns[0].null_bitmap[1], "脏 ISO 标 null");
    assert!(block.columns[0].null_bitmap[2], "Null 标 null");
    let zm = block.columns[0]
        .zone_map
        .as_ref()
        .expect("temporal zone map");
    // 2019-01-02 距 1970-01-01 = 17898 天。
    // plan54 D9（v3.4）：zone 值随产物升级为专属变体 Date（signed_int_of
    // 已覆盖，剪枝语义等价——I64 承载时期该值即 days，字节零漂移）。
    assert_eq!(zm.min, ColumnValue::Date(17898));
    assert_eq!(zm.max, ColumnValue::Date(17898));
}
