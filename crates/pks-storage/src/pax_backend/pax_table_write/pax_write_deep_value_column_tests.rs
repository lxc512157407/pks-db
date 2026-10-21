use super::*;
use pks_common::entity::{EntityDef, FieldDef, FieldType};

fn build_block_json(
    rows: Vec<(i64, Vec<Value>)>,
    names: &[&str],
    types: &[FieldType],
) -> super::super::pax_blocks::PaxBlock {
    let names: Vec<String> = names.iter().map(|s| s.to_string()).collect();
    crate::pax_backend::PaxTable::build_block_from_values(&rows, &names, types)
}

fn rows_of(pairs: Vec<(i64, Value)>) -> Vec<(i64, Vec<Value>)> {
    pairs.into_iter().map(|(k, v)| (k, vec![v])).collect()
}

fn scan1(b: &super::super::pax_blocks::PaxBlock, name: &str) -> Vec<CompactValue> {
    b.scan_rows(&[name.to_string()])
        .into_iter()
        .map(|r| r.values[0].clone())
        .collect()
}

#[test]
fn i64_column_number_string_bool_null_matrix() {
    // 四形态同列：Number / 数字字符串 / Bool / Null
    let rows = rows_of(vec![
        (1, serde_json::json!(42)),
        (2, serde_json::json!("777")),
        (3, serde_json::json!(true)),
        (4, serde_json::Value::Null),
    ]);
    let b = build_block_json(rows, &["v"], &[FieldType::I64]);
    assert_eq!(b.row_count, 4);
    let back = scan1(&b, "v");
    assert_eq!(back[0].to_json_value().as_i64(), Some(42));
    assert_eq!(
        back[1].to_json_value().as_i64(),
        Some(777),
        "数字字符串 parse"
    );
    assert_eq!(back[2].to_json_value().as_i64(), Some(1), "true→1");
    assert_eq!(back[3], CompactValue::Null, "Null 直传");
}

#[test]
fn i64_column_dirty_string_zero_not_null() {
    // 非 temporal I64 列的脏串：值 0 但不标 null（与 temporal 列脏值标 null
    // 的语义差异——两路径都按产品行为锁定）
    let rows = rows_of(vec![(1, serde_json::json!("not_a_num"))]);
    let b = build_block_json(rows, &["v"], &[FieldType::I64]);
    assert_eq!(
        b.columns[0].null_bitmap,
        vec![false],
        "普通 I64 列脏串不标 null"
    );
    let back = scan1(&b, "v");
    assert_eq!(back[0].to_json_value().as_i64(), Some(0));
}

#[test]
fn f64_column_all_forms_and_null() {
    let rows = rows_of(vec![
        (1, serde_json::json!(1.5)),
        (2, serde_json::json!("2.25")),
        (3, serde_json::json!(false)),
        (4, serde_json::Value::Null),
    ]);
    let b = build_block_json(rows, &["v"], &[FieldType::F64]);
    let back = scan1(&b, "v");
    assert_eq!(back[0].to_json_value().as_f64(), Some(1.5));
    assert_eq!(back[1].to_json_value().as_f64(), Some(2.25));
    assert_eq!(back[2].to_json_value().as_f64(), Some(0.0), "false→0.0");
    assert_eq!(back[3], CompactValue::Null);
}

#[test]
fn bool_column_string_forms_precise() {
    // "true"/"1" → true；"yes" 不认（精确语义）；Number 按 !=0
    let rows = rows_of(vec![
        (1, serde_json::json!("true")),
        (2, serde_json::json!("1")),
        (3, serde_json::json!("yes")),
        (4, serde_json::json!(2)),
        (5, serde_json::json!(0)),
    ]);
    let b = build_block_json(rows, &["v"], &[FieldType::Bool]);
    let back = scan1(&b, "v");
    assert_eq!(back[0].to_json_value().as_bool(), Some(true));
    assert_eq!(back[1].to_json_value().as_bool(), Some(true));
    assert_eq!(back[2].to_json_value().as_bool(), Some(false), "yes 不认");
    assert_eq!(back[3].to_json_value().as_bool(), Some(true), "2!=0");
    assert_eq!(back[4].to_json_value().as_bool(), Some(false), "0==0");
}

#[test]
fn str_column_coerces_non_str_to_text() {
    // Number/Bool 落 Str 列 → to_string 形态；Null → 空字节 + null 位
    let rows = rows_of(vec![
        (1, serde_json::json!("alpha")),
        (2, serde_json::json!(123)),
        (3, serde_json::json!(true)),
        (4, serde_json::Value::Null),
    ]);
    let b = build_block_json(rows, &["v"], &[FieldType::String]);
    let back = scan1(&b, "v");
    assert_eq!(back[0].to_json_value().as_str(), Some("alpha"));
    assert_eq!(back[1].to_json_value().as_str(), Some("123"));
    assert_eq!(back[2].to_json_value().as_str(), Some("true"));
    assert_eq!(back[3], CompactValue::Null);
}

#[test]
fn date_column_iso_string_converted_not_zeroed() {
    // 第 56 轮修复回归锁：ISO 串不得静默清零（1970-01-01 = days 0）
    let rows = rows_of(vec![
        (1, serde_json::json!("2013-06-15")),
        (2, serde_json::json!("1970-01-02")),
        (3, serde_json::json!("garbage-date")),
    ]);
    let b = build_block_json(rows, &["d"], &[FieldType::Date]);
    let back = scan1(&b, "d");
    assert_eq!(
        back[0].to_json_value().as_i64(),
        Some(15871),
        "2013-06-15 距 epoch 天数"
    );
    assert_eq!(
        back[1].to_json_value().as_i64(),
        Some(1),
        "1970-01-02 = 1 天"
    );
    assert_eq!(back[2], CompactValue::Null, "脏日期标 null 不清零");
}

#[test]
fn timestamp_column_iso_ts_to_secs() {
    // 三形态产品口径：空格分隔 / T 分隔 / 纯日期零点；Z 后缀不在支持面（naive 语义）
    let rows = rows_of(vec![
        (1, serde_json::json!("1970-01-01 00:00:30")),
        (2, serde_json::json!("not-a-ts")),
    ]);
    let b = build_block_json(rows, &["ts"], &[FieldType::Timestamp]);
    let back = scan1(&b, "ts");
    assert_eq!(back[0].to_json_value().as_i64(), Some(30));
    assert_eq!(back[1], CompactValue::Null);
}

#[test]
fn decimal_column_parse_and_dirty_null() {
    // Decimal → i128(scale)；Number 走文本 parse 保精度；脏值标 null
    let rows = rows_of(vec![
        (1, serde_json::json!("12.34")),
        (2, serde_json::json!(7)),
        (3, serde_json::json!("abc")),
        (4, serde_json::Value::Null),
    ]);
    let b = build_block_json(
        rows,
        &["m"],
        &[FieldType::Decimal {
            precision: 10,
            scale: 2,
        }],
    );
    let back = scan1(&b, "m");
    assert_eq!(back[0].to_json_value().as_str(), Some("12.34"));
    assert_eq!(
        back[1].to_json_value().as_str(),
        Some("7.00"),
        "整数补 scale 位"
    );
    assert_eq!(back[2], CompactValue::Null, "脏 decimal 标 null");
    assert_eq!(back[3], CompactValue::Null);
}

#[test]
fn missing_column_marks_null() {
    // 行 values 比 schema 短：缺列位标 null（None 分支）
    let rows = vec![(1i64, vec![serde_json::json!(5)])];
    let b = build_block_json(rows, &["a", "b"], &[FieldType::I64, FieldType::I64]);
    let back = b.scan_rows(&["a".to_string(), "b".to_string()]);
    assert_eq!(back[0].values[0].to_json_value().as_i64(), Some(5));
    assert_eq!(back[0].values[1], CompactValue::Null, "缺列标 null");
}

#[test]
fn adaptive_block_size_four_tiers() {
    assert_eq!(adaptive_block_size(0), 1024);
    assert_eq!(adaptive_block_size(9_999), 1024);
    assert_eq!(adaptive_block_size(10_000), 4096);
    assert_eq!(adaptive_block_size(99_999), 4096);
    assert_eq!(adaptive_block_size(100_000), 8192);
    assert_eq!(adaptive_block_size(999_999), 8192);
    assert_eq!(adaptive_block_size(1_000_000), 16384, "上限档");
}

#[test]
fn col_kind_classification_matrix() {
    use pks_common::entity::FieldType as FT;
    assert_eq!(ColKind::from_field_type(&FT::F64), ColKind::F64);
    assert_eq!(ColKind::from_field_type(&FT::Bool), ColKind::Bool);
    for ft in [FT::String, FT::Bytes, FT::Json, FT::Enum { values: vec![], is_set: false }] {
        assert_eq!(ColKind::from_field_type(&ft), ColKind::Str);
    }
    // Decimal→Str 关键防清零映射（TPC-H 2026-08-21 实锤：归 I64 会被
    // unwrap_or(0) 清零）——此断言是回归锚
    assert_eq!(
        ColKind::from_field_type(&FT::Decimal {
            precision: 38,
            scale: 4
        }),
        ColKind::Str
    );
    for ft in [FT::I64, FT::Serial, FT::Date, FT::Timestamp, FT::Uuid] {
        assert_eq!(ColKind::from_field_type(&ft), ColKind::I64);
    }
    // from_compact_value（无 schema first-row-wins）
    assert_eq!(
        ColKind::from_compact_value(&CompactValue::I64(1)),
        ColKind::I64
    );
    assert_eq!(
        ColKind::from_compact_value(&CompactValue::F64(1.0)),
        ColKind::F64
    );
    assert_eq!(
        ColKind::from_compact_value(&CompactValue::Bool(true)),
        ColKind::Bool
    );
    let ss = pks_common::value::SmallStr::new("x").unwrap();
    assert_eq!(
        ColKind::from_compact_value(&CompactValue::SmallStr(ss)),
        ColKind::Str
    );
    assert_eq!(
        ColKind::from_compact_value(&CompactValue::Null),
        ColKind::I64,
        "Null→I64 兜底"
    );
}

#[test]
fn insert_compact_batch_flush_compact_lifecycle() {
    let entity = EntityDef {
        table_name: "cb".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "s".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let mut t = crate::pax_backend::PaxTable::new(&entity);
    let rows: Vec<(i64, Vec<CompactValue>)> = (1..=40)
        .map(|i| {
            (
                i,
                vec![
                    CompactValue::I64(i),
                    CompactValue::SmallStr(
                        pks_common::value::SmallStr::new(&format!("s{i}")).unwrap(),
                    ),
                ],
            )
        })
        .collect();
    t.insert_compact_batch(rows);
    assert!(
        !t.buffer_compact.is_empty(),
        "<BLOCK_SIZE 行进 buffer_compact（满载 chunk 直接建块不落地）"
    );
    t.flush_buffer_compact();
    assert_eq!(t.scan_all().len(), 40, "flush 后全行可扫");
    let blocks_before = t.blocks.len();
    t.flush_buffer_compact();
    assert_eq!(t.blocks.len(), blocks_before, "二次 flush 空 buffer 无操作");
}
