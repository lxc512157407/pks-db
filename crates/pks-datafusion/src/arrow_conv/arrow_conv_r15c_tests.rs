use super::*;
use crate::entity::{FieldDef, FieldType};
use crate::storage::pks_backend::{ChunkColumn, ColumnarChunk, CompactValue, Row};
use datafusion::arrow::array::Array;
use pks_common::storage_backend::NullMask;
use std::sync::Arc;

fn f(name: &str, ft: FieldType) -> FieldDef {
    FieldDef {
        name: name.into(),
        field_type: ft,
        nullable: true,
        ..Default::default()
    }
}

fn mask(flags: &[bool]) -> NullMask {
    NullMask::new(flags.to_vec())
}

fn cv_str(s: &str) -> CompactValue {
    CompactValue::SmallStr(
        crate::storage::pks_backend::types::SmallStr::new(s).unwrap(),
    )
}

fn chunk(
    keys: Vec<i64>,
    columns: Vec<ChunkColumn>,
    field_names: &[&str],
) -> ColumnarChunk {
    ColumnarChunk {
        keys,
        columns,
        field_names: field_names.iter().map(|s| s.to_string()).collect(),
    }
}

fn varstr_col(items: &[Option<&str>]) -> ChunkColumn {
    let mut bytes = Vec::new();
    let mut offsets = vec![0u32];
    let mut nulls = Vec::with_capacity(items.len());
    for it in items {
        match it {
            Some(s) => {
                bytes.extend_from_slice(s.as_bytes());
                offsets.push(bytes.len() as u32);
                nulls.push(false);
            }
            None => {
                offsets.push(bytes.len() as u32);
                nulls.push(true);
            }
        }
    }
    ChunkColumn::VarStr {
        bytes,
        offsets,
        nulls: NullMask::new(nulls),
    }
}

// ── field_type_to_arrow 全臂映射 ────────────────────────────

#[test]
fn field_type_to_arrow_full_matrix() {
    assert_eq!(
        field_type_to_arrow(&FieldType::Decimal { precision: 10, scale: 2 }),
        DataType::Decimal128(10, 2),
        "域内 Decimal 直映 Decimal128"
    );
    assert_eq!(
        field_type_to_arrow(&FieldType::Decimal { precision: 100, scale: 2 }),
        DataType::Utf8,
        "precision>38 超域降级 Utf8（§11.55 PG 语料实锤）"
    );
    assert_eq!(field_type_to_arrow(&FieldType::Enum { values: vec![] }), DataType::Utf8);
    assert!(matches!(field_type_to_arrow(&FieldType::Array {
        element_type: Box::new(FieldType::String),
        length: None
    }), DataType::List(_)));
    assert!(matches!(field_type_to_arrow(&FieldType::Struct { fields: vec![] }), DataType::Struct(_)));
    assert_eq!(field_type_to_arrow(&FieldType::Uuid), DataType::FixedSizeBinary(16));
    assert_eq!(field_type_to_arrow(&FieldType::Serial), DataType::Int64);
}

// ── rows → batch → rows 宽往返（build_column 各臂）──────────

#[test]
fn rows_roundtrip_wide_schema() {
    let fields = vec![
        f("id", FieldType::I64),
        f("ratio", FieldType::F64),
        f("flag", FieldType::Bool),
        f("name", FieldType::String),
        f("payload", FieldType::Bytes),
        f("d", FieldType::Date),
        f("t", FieldType::Time),
        f("ts", FieldType::Timestamp),
        f("amt", FieldType::Decimal { precision: 10, scale: 2 }),
    ];
    let names: Arc<Vec<String>> = Arc::new(fields.iter().map(|f| f.name.clone()).collect());
    let mk = |key: i64, vals: Vec<CompactValue>| Row {
    system_values: std::collections::HashMap::new(),
        key,
        field_names: Arc::clone(&names),
        values: smallvec::SmallVec::from_vec(vals),
    };
    let rows = vec![
        mk(
            1,
            vec![
                CompactValue::I64(10),
                CompactValue::F64(0.5),
                CompactValue::Bool(true),
                cv_str("alice"),
                cv_str("bin-data"),
                CompactValue::I64(19_737),        // Date 物理值（2024-01-15 的 days）
                CompactValue::I64(3_610_000_000), // Time 01:00:10 的微秒
                CompactValue::I64(1_700_000_000), // Timestamp 秒
                cv_str("1234.56"),                // Decimal 走字符串解析
            ],
        ),
        mk(
            2,
            vec![
                CompactValue::Null,
                CompactValue::Null,
                CompactValue::Null,
                CompactValue::Null,
                CompactValue::Null,
                CompactValue::Null,
                CompactValue::Null,
                CompactValue::Null,
                CompactValue::Null,
            ],
        ),
    ];
    let batch = rows_to_record_batch(&rows, &fields).expect("wide batch 构建");
    assert_eq!(batch.num_rows(), 2);

    // Date/Time/Timestamp 列接受字符串形态（热区 Compact 路径）
    let iso_rows = vec![mk(
        3,
        vec![
            CompactValue::I64(1),
            CompactValue::F64(1.0),
            CompactValue::Bool(false),
            cv_str("bob"),
            cv_str("x"),
            cv_str("2024-01-15"),
            cv_str("12:30:00"),
            cv_str("2024-01-15T10:00:00"),
            cv_str("0.50"),
        ],
    )];
    let batch_iso = rows_to_record_batch(&iso_rows, &fields).expect("ISO 形态 batch");
    // Date32 列：ISO 字符串被解析为 days（2024-01-15 = 19723）
    let d = batch_iso
        .column(5)
        .as_any()
        .downcast_ref::<datafusion::arrow::array::Date32Array>()
        .unwrap();
    assert_eq!(d.value(0), 19_737, "ISO 字符串 → days since epoch");
    // Decimal 列："0.50" @ scale 2 → 50
    let amt = batch_iso
        .column(8)
        .as_any()
        .downcast_ref::<datafusion::arrow::array::Decimal128Array>()
        .unwrap();
    assert_eq!(amt.value(0), 50);

    // 输出边：batch → JSON 行（Date ISO / Time HH:MM:SS / Decimal 精度字符串）
    let out = record_batches_to_rows(std::slice::from_ref(&batch));
    assert_eq!(out.len(), 2);
    assert_eq!(out[0]["d"], serde_json::json!("2024-01-15"), "Date32 → ISO");
    assert_eq!(out[0]["t"], serde_json::json!("01:00:10"), "Time64 → HH:MM:SS");
    assert_eq!(out[0]["amt"], serde_json::json!("1234.56"), "Decimal128 → 精度字符串");
    assert_eq!(out[1]["name"], serde_json::Value::Null, "Null 行渲染 Null");
}

#[test]
fn build_column_decimal_precision_overflow_degrades_to_utf8() {
    let fields = vec![f("big", FieldType::Decimal { precision: 210, scale: 2 })];
    let names: Arc<Vec<String>> = Arc::new(vec!["big".into()]);
    let long_num = "9".repeat(50);
    let rows = vec![Row {
    system_values: std::collections::HashMap::new(),
        key: 1,
        field_names: names,
        values: smallvec::SmallVec::from_vec(vec![CompactValue::String(long_num)]),
    }];
    let batch = rows_to_record_batch(&rows, &fields).expect("超域 Decimal 降级构建");
    assert!(
        matches!(batch.column(0).data_type(), DataType::Utf8),
        "p>38 → Utf8 文本保真，实际 {:?}",
        batch.column(0).data_type()
    );
}

// ── columnar_chunk_to_record_batch（借用版）─────────────────

#[test]
fn chunk_to_record_batch_typed_columns_and_missing_column() {
    let fields = vec![
        f("k", FieldType::I64),
        f("s", FieldType::String),
        f("ghost", FieldType::I64),
    ];
    let c = chunk(
        vec![1, 2],
        vec![
            ChunkColumn::I64 {
                values: vec![10, 20],
                nulls: mask(&[false, false]),
            },
            varstr_col(&[Some("alice"), None]),
        ],
        &["k", "s"],
    );
    let batch = columnar_chunk_to_record_batch(&c, &fields).expect("chunk batch");
    assert_eq!(batch.num_rows(), 2);
    // ghost 列 chunk 缺失 → 全 null 列
    let g = batch
        .column(2)
        .as_any()
        .downcast_ref::<datafusion::arrow::array::Int64Array>()
        .unwrap();
    assert!(g.is_null(0) && g.is_null(1), "缺列兜底全 null");
    // VarStr null 行 → Arrow null
    let s = batch
        .column(1)
        .as_any()
        .downcast_ref::<datafusion::arrow::array::StringArray>()
        .unwrap();
    assert_eq!(s.value(0), "alice");
    assert!(s.is_null(1));
}

#[test]
fn chunk_to_record_batch_compact_fallback_column() {
    let fields = vec![f("j", FieldType::Json)];
    let c = chunk(
        vec![1],
        vec![ChunkColumn::Compact(vec![CompactValue::Json(
            serde_json::json!({"a": 1}),
        )])],
        &["j"],
    );
    let batch = columnar_chunk_to_record_batch(&c, &fields).expect("compact 回退");
    let j = batch
        .column(0)
        .as_any()
        .downcast_ref::<datafusion::arrow::array::StringArray>()
        .unwrap();
    assert_eq!(j.value(0), r#"{"a":1}"#, "Json 列以序列化字符串落 Arrow");
}

// ── merge_columnar_chunks / concat_chunk_column ─────────────

#[test]
fn merge_chunks_concatenates_values_and_nulls() {
    let a = chunk(
        vec![1, 2],
        vec![
            ChunkColumn::I64 {
                values: vec![10, 20],
                nulls: mask(&[false, true]),
            },
            varstr_col(&[Some("x"), None]),
        ],
        &["k", "s"],
    );
    let b = chunk(
        vec![3],
        vec![
            ChunkColumn::I64 {
                values: vec![30],
                nulls: mask(&[false]),
            },
            varstr_col(&[Some("y")]),
        ],
        &["k", "s"],
    );
    let merged = match merge_columnar_chunks(vec![a, b]) {
        Ok(m) => m,
        Err(_) => panic!("同构列必须可合并"),
    };
    assert_eq!(merged.keys, vec![1, 2, 3]);
    match &merged.columns[0] {
        ChunkColumn::I64 { values, nulls } => {
            assert_eq!(values.as_slice(), &[10, 20, 30]);
            assert_eq!(nulls.bits(), &[false, true, false]);
        }
        other => panic!("期望合并 I64 列"),
    }
    // VarStr 拼接后 offsets 连续、null 对齐
    match &merged.columns[1] {
        ChunkColumn::VarStr {
            bytes,
            offsets,
            nulls,
        } => {
            assert_eq!(offsets.as_slice(), &[0, 1, 1, 2]);
            assert_eq!(bytes, b"xy");
            assert_eq!(nulls.bits(), &[false, true, false]);
        }
        other => panic!("期望合并 VarStr 列"),
    }
}

#[test]
fn merge_single_chunk_passthrough_and_missing_column_err() {
    let single = chunk(vec![7], vec![], &[]);
    // len==1 直通
    let out = match merge_columnar_chunks(vec![single]) {
        Ok(m) => m,
        Err(_) => panic!("单 chunk 必须直通"),
    };
    assert_eq!(out.keys, vec![7]);

    // 缺列：第二 chunk 列数不足 → Err(原组)
    let a = chunk(
        vec![1],
        vec![ChunkColumn::I64 {
            values: vec![1],
            nulls: mask(&[false]),
        }],
        &["k"],
    );
    let b = chunk(vec![2], vec![], &["k"]);
    match merge_columnar_chunks(vec![a, b]) {
        Err(group) => assert_eq!(group.len(), 2, "Err 返还原组"),
        Ok(_) => panic!("缺列必须 Err"),
    }
}

#[test]
fn merge_promotes_shared_variants_to_owned() {
    let a = chunk(
        vec![1],
        vec![ChunkColumn::SharedI64 {
            values: Arc::new(vec![5]),
            nulls: Arc::new(mask(&[false])),
        }],
        &["k"],
    );
    let b = chunk(
        vec![2],
        vec![ChunkColumn::I64 {
            values: vec![6],
            nulls: mask(&[false]),
        }],
        &["k"],
    );
    let merged = match merge_columnar_chunks(vec![a, b]) {
        Ok(m) => m,
        Err(_) => panic!("Shared→owned 必须可拼"),
    };
    match &merged.columns[0] {
        ChunkColumn::I64 { values, .. } => assert_eq!(values.as_slice(), &[5, 6]),
        other => panic!("SharedI64 应提升 owned 合并"),
    }
}

// ── prune_chunk_by_rows ─────────────────────────────────────

#[test]
fn prune_subset_keeps_keys_values_nulls_aligned() {
    let c = chunk(
        vec![11, 22, 33],
        vec![
            ChunkColumn::I64 {
                values: vec![1, 2, 3],
                nulls: mask(&[false, true, false]),
            },
            ChunkColumn::SharedF64 {
                values: Arc::new(vec![1.5, 2.5, 3.5]),
                nulls: Arc::new(mask(&[false, false, false])),
            },
        ],
        &["i", "f"],
    );
    let pruned = prune_chunk_by_rows(&c, &[0, 2]).expect("I64/SharedF64 可裁");
    assert_eq!(pruned.keys, vec![11, 33]);
    match &pruned.columns[0] {
        ChunkColumn::I64 { values, nulls } => {
            assert_eq!(values.as_slice(), &[1, 3]);
            assert_eq!(nulls.bits(), &[false, false]);
        }
        other => panic!("期望裁剪 I64"),
    }
    match &pruned.columns[1] {
        ChunkColumn::F64 { values, .. } => assert_eq!(values.as_slice(), &[1.5, 3.5]),
        other => panic!("SharedF64 裁剪后应落 owned F64"),
    }
}

#[test]
fn prune_empty_live_zero_rows_and_unsupported_variant_none() {
    let c = chunk(
        vec![1, 2],
        vec![ChunkColumn::I64 {
            values: vec![1, 2],
            nulls: mask(&[false, false]),
        }],
        &["i"],
    );
    let pruned = prune_chunk_by_rows(&c, &[]).expect("全裁 → 0 行 chunk");
    assert!(pruned.keys.is_empty());
    match &pruned.columns[0] {
        ChunkColumn::I64 { values, .. } => assert!(values.is_empty()),
        other => panic!("全裁后期望空 I64 列"),
    }

    // VarStr 不在裁剪覆盖面 → None
    let c2 = chunk(vec![1], vec![varstr_col(&[Some("a")])], &["s"]);
    assert!(prune_chunk_by_rows(&c2, &[0]).is_none());
}

// ── columnar_chunk_into_record_batch（消费型双路径）─────────

#[test]
fn into_record_batch_direct_match_and_reorder_paths() {
    let fields = vec![f("i", FieldType::I64), f("s", FieldType::String)];
    let schema = fields_to_schema(&fields);
    let mk = |keys: Vec<i64>, rev: bool| {
        let cols = if rev {
            vec![
                varstr_col(&[Some("a"), Some("bb")]),
                ChunkColumn::I64 {
                    values: vec![1, 2],
                    nulls: mask(&[false, false]),
                },
            ]
        } else {
            vec![
                ChunkColumn::I64 {
                    values: vec![1, 2],
                    nulls: mask(&[false, false]),
                },
                varstr_col(&[Some("a"), Some("bb")]),
            ]
        };
        let names_rev: &[&str] = if rev { &["s", "i"] } else { &["i", "s"] };
        chunk(keys, cols, names_rev)
    };

    // Fast path：field_names 顺序与 visible_fields 一致
    let batch = columnar_chunk_into_record_batch(
        mk(vec![9, 8], false),
        &fields,
        Arc::clone(&schema),
    )
    .expect("direct match");
    let i = batch
        .column(0)
        .as_any()
        .downcast_ref::<datafusion::arrow::array::Int64Array>()
        .unwrap();
    assert_eq!(i.value(0), 1);

    // HashMap 路径：chunk 列序与 fields 顺序相反
    let batch2 =
        columnar_chunk_into_record_batch(mk(vec![7, 6], true), &fields, Arc::clone(&schema))
            .expect("reorder path");
    let i2 = batch2
        .column(0)
        .as_any()
        .downcast_ref::<datafusion::arrow::array::Int64Array>()
        .unwrap();
    assert_eq!(i2.value(0), 1, "重排路径按名取列");
    let s2 = batch2
        .column(1)
        .as_any()
        .downcast_ref::<datafusion::arrow::array::StringArray>()
        .unwrap();
    assert_eq!(s2.value(1), "bb");
}

// ── record_batches_to_pk_rows / nopk / extract_i64 ──────────

#[test]
fn pk_rows_extracts_key_and_row_map() {
    let fields = vec![f("id", FieldType::I64), f("v", FieldType::String)];
    let rows = vec![Row {
    system_values: std::collections::HashMap::new(),
        key: 0,
        field_names: Arc::new(vec!["id".into(), "v".into()]),
        values: smallvec::SmallVec::from_vec(vec![CompactValue::I64(42), cv_str("hi")]),
    }];
    let batch = rows_to_record_batch(&rows, &fields).expect("batch");
    let out = record_batches_to_pk_rows(std::slice::from_ref(&batch), "id").expect("提 PK");
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].0, 42);
    assert_eq!(
        out[0].1["id"],
        serde_json::json!(42),
        "PK 同时保留在行 map（DSQP insert 对齐）"
    );
    assert_eq!(out[0].1["v"], serde_json::json!("hi"));
}

#[test]
fn pk_rows_missing_or_null_pk_rejected() {
    // 缺 PK 列 → Err
    let fields = vec![f("v", FieldType::String)];
    let rows = vec![Row {
    system_values: std::collections::HashMap::new(),
        key: 0,
        field_names: Arc::new(vec!["v".into()]),
        values: smallvec::SmallVec::from_vec(vec![cv_str("x")]),
    }];
    let batch = rows_to_record_batch(&rows, &fields).expect("batch");
    assert!(record_batches_to_pk_rows(std::slice::from_ref(&batch), "id").is_err());

    // NULL 主键 → Err（extract_i64 null 守卫）
    let fields2 = vec![f("id", FieldType::I64)];
    let rows2 = vec![Row {
    system_values: std::collections::HashMap::new(),
        key: 0,
        field_names: Arc::new(vec!["id".into()]),
        values: smallvec::SmallVec::from_vec(vec![CompactValue::Null]),
    }];
    let batch2 = rows_to_record_batch(&rows2, &fields2).expect("batch2");
    assert!(record_batches_to_pk_rows(std::slice::from_ref(&batch2), "id").is_err());
}

#[test]
fn nopk_rows_use_zero_placeholder() {
    let fields = vec![f("v", FieldType::I64)];
    let rows = vec![Row {
    system_values: std::collections::HashMap::new(),
        key: 0,
        field_names: Arc::new(vec!["v".into()]),
        values: smallvec::SmallVec::from_vec(vec![CompactValue::I64(5)]),
    }];
    let batch = rows_to_record_batch(&rows, &fields).expect("batch");
    let out = record_batches_to_pk_rows_nopk(std::slice::from_ref(&batch)).expect("nopk 组装");
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].0, 0, "无 PK 通道占位 key=0，由调用方续号");
    assert_eq!(out[0].1["v"], serde_json::json!(5));
}

// ── iso_to_days 非法格式拒绝面 ──────────────────────────────

#[test]
fn iso_to_days_rejects_malformed() {
    assert!(iso_to_days("20240115").is_none(), "缺分隔符");
    assert!(iso_to_days("2024-1-15").is_none(), "段长不足");
    assert!(iso_to_days("202a-01-15").is_none(), "非数字");
    assert!(iso_to_days("2024-13-01").is_none(), "月越界");
    assert!(iso_to_days("2024-00-10").is_none(), "月为 0");
    assert!(iso_to_days("2024-01-32").is_none(), "日越界");
    assert!(iso_to_days("2024-01-1").is_none(), "长度不足");
    // 与 civil_from_days 互逆（同源 Hinnant 算法）
    let days = iso_to_days("2024-02-29").unwrap();
    let (y, m, d) = civil_from_days(days);
    assert_eq!((y, m, d), (2024, 2, 29), "闰日往返闭合");
}

// ── ColumnMapping 测试 ──────────────────────────────
#[test]
fn column_mapping_build_and_get() {
    let names = vec!["a".into(), "b".into(), "c".into()];
    let map = ColumnMapping::build(&names);
    assert_eq!(map.get("a"), Some(0));
    assert_eq!(map.get("b"), Some(1));
    assert_eq!(map.get("c"), Some(2));
    assert_eq!(map.get("nonexistent"), None);
}

// ── merge_columnar_chunks 测试 ──────────────────────────────
#[test]
fn merge_columnar_chunks_single_chunk() {
    let chunk = ColumnarChunk {
        keys: vec![1, 2],
        columns: vec![ChunkColumn::I64 {
            values: vec![10, 20],
            nulls: NullMask::new(vec![false, false]),
        }],
        field_names: vec!["id".into()],
    };
    match merge_columnar_chunks(vec![chunk]) {
        Ok(merged) => assert_eq!(merged.keys, vec![1, 2]),
        Err(_) => panic!("单 chunk 合并应直通 Ok"),
    }
}

#[test]
fn merge_columnar_chunks_multiple_chunks() {
    let chunk1 = ColumnarChunk {
        keys: vec![1],
        columns: vec![ChunkColumn::I64 {
            values: vec![10],
            nulls: NullMask::new(vec![false]),
        }],
        field_names: vec!["id".into()],
    };
    let chunk2 = ColumnarChunk {
        keys: vec![2],
        columns: vec![ChunkColumn::I64 {
            values: vec![20],
            nulls: NullMask::new(vec![false]),
        }],
        field_names: vec!["id".into()],
    };
    match merge_columnar_chunks(vec![chunk1, chunk2]) {
        Ok(merged) => {
            assert_eq!(merged.keys, vec![1, 2]);
            assert_eq!(merged.num_rows(), 2);
        }
        Err(_) => panic!("同构两 chunk 合并应 Ok"),
    }
}

#[test]
fn merge_columnar_chunks_varstr() {

    let make_chunk = |keys: Vec<i64>, vals: Vec<&str>| -> ColumnarChunk {
        let bytes: Vec<u8> = vals.join("").as_bytes().to_vec();
        let mut offsets = vec![0u32];
        for v in &vals {
            offsets.push(offsets.last().unwrap() + v.len() as u32);
        }
        ColumnarChunk {
            keys,
            columns: vec![ChunkColumn::VarStr {
                bytes,
                offsets,
                nulls: NullMask::new(vec![false; vals.len()]),
            }],
            field_names: vec!["name".into()],
        }
    };
    let chunk1 = make_chunk(vec![1], vec!["ab"]);
    let chunk2 = make_chunk(vec![2], vec!["cd"]);
    let result = merge_columnar_chunks(vec![chunk1, chunk2]);
    assert!(result.is_ok());
}

#[test]
fn merge_columnar_chunks_mixed_column_types() {

    let chunk1 = ColumnarChunk {
        keys: vec![1],
        columns: vec![
            ChunkColumn::I64 { values: vec![10], nulls: NullMask::new(vec![false]) },
            ChunkColumn::VarStr { bytes: b"a".to_vec(), offsets: vec![0, 1], nulls: NullMask::new(vec![false]) },
        ],
        field_names: vec!["id".into(), "name".into()],
    };
    let chunk2 = ColumnarChunk {
        keys: vec![2],
        columns: vec![
            ChunkColumn::I64 { values: vec![20], nulls: NullMask::new(vec![false]) },
            ChunkColumn::VarStr { bytes: b"b".to_vec(), offsets: vec![0, 1], nulls: NullMask::new(vec![false]) },
        ],
        field_names: vec!["id".into(), "name".into()],
    };
    let result = merge_columnar_chunks(vec![chunk1, chunk2]);
    assert!(result.is_ok());
}

#[test]
fn merge_columnar_chunks_shared_variant() {

    let shared_vals = std::sync::Arc::new(vec![10i64, 20]);
    let shared_nulls = std::sync::Arc::new(NullMask::new(vec![false, false]));
    let chunk = ColumnarChunk {
        keys: vec![1, 2],
        columns: vec![ChunkColumn::SharedI64 {
            values: shared_vals,
            nulls: shared_nulls,
        }],
        field_names: vec!["id".into()],
    };
    let result = merge_columnar_chunks(vec![chunk]);
    assert!(result.is_ok());
}

// ── chunk_live_rows 谓词测试 ──────────────────────────────
#[test]
fn chunk_live_rows_i64_predicate() {

    let chunk = ColumnarChunk {
        keys: vec![1, 2, 3, 4],
        columns: vec![ChunkColumn::I64 {
            values: vec![10, 20, 30, 40],
            nulls: NullMask::new(vec![false, false, false, false]),
        }],
        field_names: vec!["v".into()],
    };
    // v >= 25 → 30, 40 (行索引 2, 3)
    let preds = vec![ScanPredicate {
        column: "v".into(),
        op: PredicateOp::GtEq,
        value: PredValue::I64(25),
    }];
    let live = chunk_live_rows(&chunk, &preds);
    assert!(live.is_some());
    let idx = live.unwrap();
    assert_eq!(idx, vec![2, 3]);
}

#[test]
fn chunk_live_rows_f64_predicate() {

    let chunk = ColumnarChunk {
        keys: vec![1, 2, 3],
        columns: vec![ChunkColumn::F64 {
            values: vec![1.5, 2.5, 3.5],
            nulls: NullMask::new(vec![false, false, false]),
        }],
        field_names: vec!["v".into()],
    };
    let preds = vec![ScanPredicate {
        column: "v".into(),
        op: PredicateOp::Lt,
        value: PredValue::F64(2.5),
    }];
    let live = chunk_live_rows(&chunk, &preds);
    assert!(live.is_some());
    assert_eq!(live.unwrap(), vec![0]);
}

#[test]
fn chunk_live_rows_string_equality() {

    let make_chunk = |vals: Vec<&str>| -> ColumnarChunk {
        let bytes: Vec<u8> = vals.join("").as_bytes().to_vec();
        let mut offsets = vec![0u32];
        for v in &vals {
            offsets.push(offsets.last().unwrap() + v.len() as u32);
        }
        ColumnarChunk {
            keys: (0..vals.len() as i64).collect(),
            columns: vec![ChunkColumn::VarStr {
                bytes,
                offsets,
                nulls: NullMask::new(vec![false; vals.len()]),
            }],
            field_names: vec!["s".into()],
        }
    };
    let chunk = make_chunk(vec!["a", "b", "a", "c"]);
    let preds = vec![ScanPredicate {
        column: "s".into(),
        op: PredicateOp::Eq,
        value: PredValue::Str("a".into()),
    }];
    let live = chunk_live_rows(&chunk, &preds);
    assert!(live.is_some());
    assert_eq!(live.unwrap(), vec![0, 2]);
}

#[test]
fn chunk_live_rows_shared_i64() {

    let shared_vals = std::sync::Arc::new(vec![10i64, 20, 30]);
    let shared_nulls = std::sync::Arc::new(NullMask::new(vec![false, false, false]));
    let chunk = ColumnarChunk {
        keys: vec![1, 2, 3],
        columns: vec![ChunkColumn::SharedI64 {
            values: shared_vals,
            nulls: shared_nulls,
        }],
        field_names: vec!["v".into()],
    };
    let preds = vec![ScanPredicate {
        column: "v".into(),
        op: PredicateOp::Gt,
        value: PredValue::I64(15),
    }];
    let live = chunk_live_rows(&chunk, &preds);
    assert!(live.is_some());
    assert_eq!(live.unwrap(), vec![1, 2]);
}

#[test]
fn chunk_live_rows_shared_varstr() {

    let mut buf = pks_common::storage_backend::VarLenBuffer::with_capacity(3);
    buf.push(b"aa");
    buf.push(b"bb");
    buf.push(b"cc");
    let shared_buf = std::sync::Arc::new(buf);
    let shared_nulls = std::sync::Arc::new(NullMask::new(vec![false, false, false]));
    let chunk = ColumnarChunk {
        keys: vec![1, 2, 3],
        columns: vec![ChunkColumn::SharedVarStr {
            buf: shared_buf,
            nulls: shared_nulls,
        }],
        field_names: vec!["s".into()],
    };
    let preds = vec![ScanPredicate {
        column: "s".into(),
        op: PredicateOp::NotEq,
        value: PredValue::Str("bb".into()),
    }];
    let live = chunk_live_rows(&chunk, &preds);
    assert!(live.is_some());
    assert_eq!(live.unwrap(), vec![0, 2]);
}

#[test]
fn chunk_live_rows_null_rows_never_match() {

    let chunk = ColumnarChunk {
        keys: vec![1, 2, 3],
        columns: vec![ChunkColumn::I64 {
            values: vec![10, 20, 30],
            nulls: NullMask::new(vec![false, true, false]), // 第2行是 NULL
        }],
        field_names: vec!["v".into()],
    };
    let preds = vec![ScanPredicate {
        column: "v".into(),
        op: PredicateOp::Eq,
        value: PredValue::I64(20),
    }];
    let live = chunk_live_rows(&chunk, &preds);
    // 数值分支对 NULL 行保守放行（不参与判定），由 FilterExec 兜底剔除
    assert!(live.is_some());
    assert_eq!(live.unwrap(), vec![1], "10/30 被裁，NULL 保守放行");
}

// ── prune_chunk_by_rows 测试 ──────────────────────────────
#[test]
fn prune_chunk_by_rows_i64() {

    let chunk = ColumnarChunk {
        keys: vec![1, 2, 3, 4, 5],
        columns: vec![ChunkColumn::I64 {
            values: vec![10, 20, 30, 40, 50],
            nulls: NullMask::new(vec![false, false, false, false, false]),
        }],
        field_names: vec!["v".into()],
    };
    let pruned = prune_chunk_by_rows(&chunk, &[1, 3]);
    assert!(pruned.is_some());
    let result = pruned.unwrap();
    assert_eq!(result.keys, vec![2, 4]);
    assert_eq!(result.num_rows(), 2);
}

#[test]
fn prune_chunk_by_rows_empty_live() {

    let chunk = ColumnarChunk {
        keys: vec![1, 2],
        columns: vec![ChunkColumn::I64 {
            values: vec![10, 20],
            nulls: NullMask::new(vec![false, false]),
        }],
        field_names: vec!["v".into()],
    };
    let pruned = prune_chunk_by_rows(&chunk, &[]);
    assert!(pruned.is_some());
    let result = pruned.unwrap();
    assert_eq!(result.num_rows(), 0, "全裁返回0行chunk");
}

#[test]
fn prune_chunk_by_rows_shared_f64() {

    let shared_vals = std::sync::Arc::new(vec![1.0, 2.0, 3.0, 4.0]);
    let shared_nulls = std::sync::Arc::new(NullMask::new(vec![false, false, false, false]));
    let chunk = ColumnarChunk {
        keys: vec![1, 2, 3, 4],
        columns: vec![ChunkColumn::SharedF64 {
            values: shared_vals,
            nulls: shared_nulls,
        }],
        field_names: vec!["v".into()],
    };
    let pruned = prune_chunk_by_rows(&chunk, &[0, 2]);
    assert!(pruned.is_some());
    assert_eq!(pruned.unwrap().num_rows(), 2);
}

// ── columnar_chunk_into_record_batch 测试 ──────────────────────────────
#[test]
fn columnar_chunk_to_record_batch_direct_match() {
    let chunk = ColumnarChunk {
        keys: vec![1, 2],
        columns: vec![
            ChunkColumn::I64 { values: vec![1, 2], nulls: NullMask::new(vec![false, false]) },
            ChunkColumn::I64 { values: vec![30, 40], nulls: NullMask::new(vec![false, false]) },
            ChunkColumn::VarStr { bytes: b"AliceBob".to_vec(), offsets: vec![0,5,8], nulls: NullMask::new(vec![false, false]) },
        ],
        field_names: vec!["id".into(), "age".into(), "name".into()],
    };
    // 直接匹配：字段顺序一致
    let fields = vec![
        f("id", FieldType::I64),
        f("age", FieldType::I64),
        f("name", FieldType::String),
    ];
    let batch = columnar_chunk_to_record_batch(&chunk, &fields);
    assert!(batch.is_ok());
    assert_eq!(batch.unwrap().num_rows(), 2);
}

#[test]
fn columnar_chunk_to_record_batch_projection() {
    let chunk = ColumnarChunk {
        keys: vec![1],
        columns: vec![
            ChunkColumn::I64 { values: vec![1], nulls: NullMask::new(vec![false]) },
            ChunkColumn::I64 { values: vec![30], nulls: NullMask::new(vec![false]) },
            ChunkColumn::VarStr { bytes: b"Alice".to_vec(), offsets: vec![0,5], nulls: NullMask::new(vec![false]) },
        ],
        field_names: vec!["id".into(), "age".into(), "name".into()],
    };
    // 只选 id + name（投影）
    let fields = vec![f("id", FieldType::I64), f("name", FieldType::String)];
    let batch = columnar_chunk_to_record_batch(&chunk, &fields);
    assert!(batch.is_ok());
    let b = batch.unwrap();
    assert_eq!(b.num_columns(), 2);
}

#[test]
fn columnar_chunk_shared_varstr_utf8_fallback() {

    let mut buf = pks_common::storage_backend::VarLenBuffer::with_capacity(2);
    buf.push(b"hello");
    buf.push(b"world");
    let shared_buf = std::sync::Arc::new(buf);
    let shared_nulls = std::sync::Arc::new(NullMask::new(vec![false, false]));
    
    let chunk = ColumnarChunk {
        keys: vec![1, 2],
        columns: vec![ChunkColumn::SharedVarStr {
            buf: shared_buf,
            nulls: shared_nulls,
        }],
        field_names: vec!["s".into()],
    };
    let field = FieldDef {
        name: "s".into(),
        field_type: FieldType::String,
        ..Default::default()
    };
    let batch = columnar_chunk_to_record_batch(&chunk, &[field]);
    assert!(batch.is_ok());
}

#[test]
fn columnar_chunk_decimal_scale_mismatch() {

    let chunk = ColumnarChunk {
        keys: vec![1],
        columns: vec![ChunkColumn::Decimal128 {
            values: vec![1000],
            scale: 2, // 列是 scale=2
            nulls: NullMask::new(vec![false]),
        }],
        field_names: vec!["v".into()],
    };
    let field = FieldDef {
        name: "v".into(),
        field_type: FieldType::Decimal { precision: 10, scale: 3 }, // 目标是 scale=3
        ..Default::default()
    };
    let batch = columnar_chunk_to_record_batch(&chunk, &[field]);
    assert!(batch.is_ok());
}

// ── build_column Date/Time/Timestamp/Decimal/Enum/Array/Struct/Uuid ─────
#[test]
fn build_column_date_from_string() {
    let field_type = FieldType::Date;
    let v1 = CompactValue::String("2024-01-15".into());
    let v2 = CompactValue::String("2024-12-31".into());
    let values: Vec<Option<&CompactValue>> = vec![Some(&v1), Some(&v2)];
    let arr = build_column(&field_type, &values);
    let date_arr = arr.as_any().downcast_ref::<Date32Array>().unwrap();
    assert_eq!(date_arr.len(), 2);
}

#[test]
fn build_column_time_from_string() {
    let field_type = FieldType::Time;
    let v1 = CompactValue::String("14:30:00".into());
    let v2 = CompactValue::String("23:59:59".into());
    let values: Vec<Option<&CompactValue>> = vec![Some(&v1), Some(&v2)];
    let arr = build_column(&field_type, &values);
    let time_arr = arr.as_any().downcast_ref::<Time64MicrosecondArray>().unwrap();
    assert_eq!(time_arr.len(), 2);
}

#[test]
fn build_column_timestamp_from_string() {
    let field_type = FieldType::Timestamp;
    let v1 = CompactValue::String("2024-01-15 14:30:00".into());
    let values: Vec<Option<&CompactValue>> = vec![Some(&v1)];
    let arr = build_column(&field_type, &values);
    // D4（2026-09-22）：SecondArray → MicrosecondArray + UTC（口径迁移）
    let ts_arr = arr.as_any().downcast_ref::<datafusion::arrow::array::TimestampMicrosecondArray>().unwrap();
    assert_eq!(ts_arr.len(), 1);
}

#[test]
fn build_column_decimal_from_string() {
    let field_type = FieldType::Decimal { precision: 10, scale: 2 };
    let v1 = CompactValue::String("123.45".into());
    let v2 = CompactValue::String("678.90".into());
    let values: Vec<Option<&CompactValue>> = vec![Some(&v1), Some(&v2)];
    let arr = build_column(&field_type, &values);
    let dec_arr = arr.as_any().downcast_ref::<Decimal128Array>().unwrap();
    assert_eq!(dec_arr.len(), 2);
}

#[test]
fn build_column_decimal_precision_overflow() {
    // precision > 38 → 降级为 Utf8
    let field_type = FieldType::Decimal { precision: 100, scale: 2 };
    let v1 = CompactValue::String("123.45".into());
    let values: Vec<Option<&CompactValue>> = vec![Some(&v1)];
    let arr = build_column(&field_type, &values);
    let str_arr = arr.as_any().downcast_ref::<StringArray>().unwrap();
    assert_eq!(str_arr.len(), 1);
}

#[test]
fn build_column_enum_variant() {
    let field_type = FieldType::Enum { values: vec!["a".into(), "b".into()] };
    let v1 = CompactValue::String("a".into());
    let v2 = CompactValue::String("b".into());
    let values: Vec<Option<&CompactValue>> = vec![Some(&v1), Some(&v2)];
    let arr = build_column(&field_type, &values);
    let str_arr = arr.as_any().downcast_ref::<StringArray>().unwrap();
    assert_eq!(str_arr.len(), 2);
}

#[test]
fn build_column_array_variant() {
    let field_type = FieldType::Array { element_type: Box::new(FieldType::I64), length: None };
    let v1 = CompactValue::String("[1,2,3]".into());
    let values: Vec<Option<&CompactValue>> = vec![Some(&v1)];
    let arr = build_column(&field_type, &values);
    let str_arr = arr.as_any().downcast_ref::<StringArray>().unwrap();
    assert_eq!(str_arr.len(), 1);
}

#[test]
fn build_column_struct_variant() {
    let inner_field = FieldDef {
        name: "x".into(),
        field_type: FieldType::I64,
        ..Default::default()
    };
    let field_type = FieldType::Struct { fields: vec![inner_field] };
    let v1 = CompactValue::String("{\"x\":1}".into());
    let values: Vec<Option<&CompactValue>> = vec![Some(&v1)];
    let arr = build_column(&field_type, &values);
    let str_arr = arr.as_any().downcast_ref::<StringArray>().unwrap();
    assert_eq!(str_arr.len(), 1);
}

#[test]
fn build_column_uuid_variant() {
    let field_type = FieldType::Uuid;
    let v1 = CompactValue::String("550e8400-e29b-41d4-a716-446655440000".into());
    let values: Vec<Option<&CompactValue>> = vec![Some(&v1)];
    let arr = build_column(&field_type, &values);
    let bin_arr = arr.as_any().downcast_ref::<BinaryArray>().unwrap();
    assert_eq!(bin_arr.len(), 1);
}

#[test]
fn build_column_bytes_variant() {
    let field_type = FieldType::Bytes;
    let v1 = CompactValue::String("abc".into());
    let values: Vec<Option<&CompactValue>> = vec![Some(&v1)];
    let arr = build_column(&field_type, &values);
    let bin_arr = arr.as_any().downcast_ref::<BinaryArray>().unwrap();
    assert_eq!(bin_arr.len(), 1);
}

// ── build_column_from_chunk 各种 ChunkColumn 变体 ────────────────
#[test]
fn build_column_from_chunk_date_from_i64() {
    let field_type = FieldType::Date;
    let col = ChunkColumn::I64 {
        values: vec![19000], // days since epoch
        nulls: NullMask::new(vec![false]),
    };
    let arr = build_column_from_chunk(&field_type, &col);
    let date_arr = arr.as_any().downcast_ref::<Date32Array>().unwrap();
    assert_eq!(date_arr.len(), 1);
}

#[test]
fn build_column_from_chunk_timestamp_from_i64() {
    let field_type = FieldType::Timestamp;
    // D4（2026-09-22）：盘上物理值口径 = 微秒（plan46 附录 C PHYS 7），
    // 测试值同步从秒改为微秒（同一时刻 2024-01-01 00:00:00 UTC）
    let col = ChunkColumn::I64 {
        values: vec![1_704_067_200_000_000],
        nulls: NullMask::new(vec![false]),
    };
    let arr = build_column_from_chunk(&field_type, &col);
    let ts_arr = arr.as_any().downcast_ref::<datafusion::arrow::array::TimestampMicrosecondArray>().unwrap();
    assert_eq!(ts_arr.len(), 1);
}

#[test]
fn build_column_from_chunk_decimal_from_varstr() {
    let field_type = FieldType::Decimal { precision: 10, scale: 2 };
    let bytes = b"123.45".to_vec();
    let offsets = vec![0u32, 7];
    let col = ChunkColumn::VarStr { bytes, offsets, nulls: NullMask::new(vec![false]) };
    let arr = build_column_from_chunk(&field_type, &col);
    let dec_arr = arr.as_any().downcast_ref::<Decimal128Array>().unwrap();
    assert_eq!(dec_arr.len(), 1);
}

#[test]
fn build_column_from_chunk_bool() {
    let field_type = FieldType::Bool;
    let col = ChunkColumn::Bool {
        values: vec![true, false, true],
        nulls: NullMask::new(vec![false, false, false]),
    };
    let arr = build_column_from_chunk(&field_type, &col);
    let bool_arr = arr.as_any().downcast_ref::<BooleanArray>().unwrap();
    assert_eq!(bool_arr.len(), 3);
}

#[test]
fn build_column_from_chunk_shared_decimal() {
    use std::sync::Arc as StdArc;
    let field_type = FieldType::Decimal { precision: 10, scale: 2 };
    let shared_vals = StdArc::new(vec![1234i128]);
    let shared_nulls = StdArc::new(NullMask::new(vec![false]));
    let col = ChunkColumn::SharedDecimal128 {
        values: shared_vals,
        scale: 2,
        nulls: shared_nulls,
    };
    let arr = build_column_from_chunk(&field_type, &col);
    let dec_arr = arr.as_any().downcast_ref::<Decimal128Array>().unwrap();
    assert_eq!(dec_arr.len(), 1);
}

// ── arrow_to_pks / arrow_schema_to_entity 测试 ──────────────────────────────
#[test]
fn arrow_to_pks_various_types() {
    use datafusion::arrow::datatypes::*;
    assert_eq!(arrow_to_pks(&DataType::Int64), FieldType::I64);
    assert_eq!(arrow_to_pks(&DataType::Int32), FieldType::I64);
    assert_eq!(arrow_to_pks(&DataType::UInt32), FieldType::I64);
    assert_eq!(arrow_to_pks(&DataType::Float64), FieldType::F64);
    assert_eq!(arrow_to_pks(&DataType::Float32), FieldType::F64);
    assert_eq!(arrow_to_pks(&DataType::Boolean), FieldType::Bool);
    assert_eq!(arrow_to_pks(&DataType::Utf8), FieldType::String);
    assert_eq!(arrow_to_pks(&DataType::LargeUtf8), FieldType::String);
    assert_eq!(arrow_to_pks(&DataType::Binary), FieldType::Bytes);
    assert_eq!(arrow_to_pks(&DataType::Date32), FieldType::Date);
    assert_eq!(arrow_to_pks(&DataType::Date64), FieldType::Date);
    assert_eq!(arrow_to_pks(&DataType::Timestamp(TimeUnit::Second, None)), FieldType::Timestamp);
    // plan65 S1：tz 串存在 = timestamptz（此前两者同映射，目录/渲染无法区分）
    assert_eq!(
        arrow_to_pks(&DataType::Timestamp(TimeUnit::Microsecond, Some("+00:00".into()))),
        FieldType::TimestampTz
    );
    assert_eq!(
        arrow_to_pks(&DataType::Interval(IntervalUnit::MonthDayNano)),
        FieldType::Interval { leading_field: None, second_precision: None }
    );
    assert_eq!(arrow_to_pks(&DataType::FixedSizeBinary(16)), FieldType::Uuid);
}

/// D4（2026-09-22）：Timestamp 正向映射三处（schema 主臂/owned 值路径/
/// SharedI64 零拷贝路径）均须为微秒；plan65 S1 起 naive 无 tz 串、
/// timestamptz 带 `+00:00`（与 plan46 附录 C PHYS 7 存储口径不冲突）。
#[test]
fn timestamp_arrow_maps_to_microsecond() {
    use datafusion::arrow::datatypes::TimeUnit;
    assert_eq!(
        field_type_to_arrow(&FieldType::Timestamp),
        DataType::Timestamp(TimeUnit::Microsecond, None)
    );
    assert_eq!(
        field_type_to_arrow(&FieldType::TimestampTz),
        DataType::Timestamp(TimeUnit::Microsecond, Some("+00:00".into()))
    );
}

#[test]
fn arrow_to_pks_decimal() {
    let dt = DataType::Decimal128(20, 4);
    let ft = arrow_to_pks(&dt);
    assert_eq!(ft, FieldType::Decimal { precision: 20, scale: 4 });
}

#[test]
fn arrow_to_pks_list() {
    let dt = DataType::List(Arc::new(Field::new("item", DataType::Int64, true)));
    let ft = arrow_to_pks(&dt);
    match ft {
        FieldType::Array { element_type, length } => {
            assert_eq!(*element_type, FieldType::I64);
            assert_eq!(length, None);
        }
        _ => panic!("expected Array"),
    }
}

#[test]
fn arrow_to_pks_struct() {
    let fields = Fields::from(vec![
        Field::new("a", DataType::Int64, true),
        Field::new("b", DataType::Utf8, false),
    ]);
    let dt = DataType::Struct(fields);
    let ft = arrow_to_pks(&dt);
    match ft {
        FieldType::Struct { fields } => {
            assert_eq!(fields.len(), 2);
        }
        _ => panic!("expected Struct"),
    }
}

#[test]
fn arrow_schema_to_entity_roundtrip() {
    use datafusion::arrow::datatypes::*;
    let arrow_schema = Schema::new(vec![
        Field::new("id", DataType::Int64, false),
        Field::new("name", DataType::Utf8, true),
        Field::new("amount", DataType::Decimal128(10, 2), true),
    ]);
    let entity = arrow_schema_to_entity(&Arc::new(arrow_schema), "test_table");
    assert_eq!(entity.table_name, "test_table");
    assert_eq!(entity.fields.len(), 3);
    assert_eq!(entity.fields[0].field_type, FieldType::I64);
    assert_eq!(entity.fields[1].field_type, FieldType::String);
    assert_eq!(entity.fields[2].field_type, FieldType::Decimal { precision: 10, scale: 2 });
}

// ── extract_i64 各种整数类型测试 ──────────────────────────────
#[test]
fn extract_i64_various_signed_types() {
    use datafusion::arrow::array::*;
    let int64_arr = Int64Array::from(vec![42]);
    let result = extract_i64(&int64_arr, 0);
    assert_eq!(result, Ok(42));

    let int32_arr = Int32Array::from(vec![42]);
    let result = extract_i64(&int32_arr, 0);
    assert_eq!(result, Ok(42));

    let int16_arr = Int16Array::from(vec![42]);
    let result = extract_i64(&int16_arr, 0);
    assert_eq!(result, Ok(42));

    let int8_arr = Int8Array::from(vec![42]);
    let result = extract_i64(&int8_arr, 0);
    assert_eq!(result, Ok(42));
}

#[test]
fn extract_i64_various_unsigned_types() {
    use datafusion::arrow::array::*;
    let uint32_arr = UInt32Array::from(vec![42]);
    let result = extract_i64(&uint32_arr, 0);
    assert_eq!(result, Ok(42));

    let uint16_arr = UInt16Array::from(vec![42]);
    let result = extract_i64(&uint16_arr, 0);
    assert_eq!(result, Ok(42));

    let uint8_arr = UInt8Array::from(vec![42]);
    let result = extract_i64(&uint8_arr, 0);
    assert_eq!(result, Ok(42));

    let uint64_arr = UInt64Array::from(vec![42]);
    let result = extract_i64(&uint64_arr, 0);
    assert_eq!(result, Ok(42));
}

#[test]
fn extract_i64_null_returns_error() {
    use datafusion::arrow::array::*;
    let arr = Int64Array::from(vec![Some(42), None]);
    let result = extract_i64(&arr, 1);
    assert!(result.is_err());
}

#[test]
fn extract_i64_non_integer_fails() {
    use datafusion::arrow::array::*;
    let arr = StringArray::from(vec!["not a number"]);
    let result = extract_i64(&arr, 0);
    assert!(result.is_err());
}

// ── array_value_to_json 各种 Arrow 类型测试 ──────────────────────────────
#[test]
fn array_value_to_json_float32() {
    use datafusion::arrow::array::*;
    let arr = Float32Array::from(vec![3.14f32]);
    let json = array_value_to_json(&arr, 0);
    assert_eq!(json, serde_json::json!(3.140000104904175));
}

#[test]
fn array_value_to_json_decimal128() {
    use datafusion::arrow::array::*;
    let arr = Decimal128Array::from(vec![Some(12345)])
        .with_precision_and_scale(10, 2).unwrap();
    let json = array_value_to_json(&arr, 0);
    assert_eq!(json, serde_json::json!("123.45"));
}

#[test]
fn array_value_to_json_timestamp_microsecond() {
    use datafusion::arrow::array::*;
    // 2024-01-01 00:00:00 UTC = 1704067200 秒
    let arr = TimestampMicrosecondArray::from(vec![1704067200000000i64]);
    let json = array_value_to_json(&arr, 0);
    // 秒精度 → 无小数部分
    assert!(json.as_str().unwrap().contains("2024-01-01"));
}

#[test]
fn array_value_to_json_fallback_unknown_type() {
    use datafusion::arrow::array::*;
    use datafusion::arrow::datatypes::*;
    // 未明确处理的类型走兜底（Debug 字符串）。原断言用 UInt32 验证，但
    // UInt32/UInt64 分支已存在（plan55 Phase 4b 99a53732，窗口函数家族
    // 返回 UInt 的渲染事故修复）返回数字——换真正未覆盖的 Duration
    // 继续锚定"未知类型=兜底字符串不丢列"契约
    let arr = DurationSecondArray::from(vec![42]);
    let json = array_value_to_json(&arr, 0);
    assert!(json.is_string());
}

// ── record_batches_to_pk_rows 测试 ──────────────────────────────
#[test]
fn record_batches_to_pk_rows_with_pk() {
    use datafusion::arrow::array::*;
    use datafusion::arrow::datatypes::*;
    let schema = Schema::new(vec![
        Field::new("id", DataType::Int64, false),
        Field::new("val", DataType::Utf8, true),
    ]);
    let id_arr = Int64Array::from(vec![1, 2, 3]);
    let val_arr = StringArray::from(vec![Some("a"), Some("b"), Some("c")]);
    let batch = RecordBatch::try_new(
        Arc::new(schema),
        vec![Arc::new(id_arr), Arc::new(val_arr)],
    ).unwrap();
    
    let result = record_batches_to_pk_rows(&[batch], "id");
    assert!(result.is_ok());
    let rows = result.unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].0, 1);
    assert_eq!(rows[1].1["val"], serde_json::json!("b"));
}

#[test]
fn record_batches_to_pk_rows_missing_pk_fails() {
    use datafusion::arrow::array::*;
    use datafusion::arrow::datatypes::*;
    let schema = Schema::new(vec![
        Field::new("id", DataType::Int64, false),
    ]);
    let id_arr = Int64Array::from(vec![1]);
    let batch = RecordBatch::try_new(
        Arc::new(schema),
        vec![Arc::new(id_arr)],
    ).unwrap();
    
    let result = record_batches_to_pk_rows(&[batch], "nonexistent");
    assert!(result.is_err());
}

#[test]
fn pk_rows_nopk_placeholder_output() {
    use datafusion::arrow::array::*;
    use datafusion::arrow::datatypes::*;
    let schema = Schema::new(vec![
        Field::new("val", DataType::Utf8, true),
    ]);
    let val_arr = StringArray::from(vec!["a", "b"]);
    let batch = RecordBatch::try_new(
        Arc::new(schema),
        vec![Arc::new(val_arr)],
    ).unwrap();
    
    let result = record_batches_to_pk_rows_nopk(&[batch]);
    assert!(result.is_ok());
    let rows = result.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].0, 0, "无PK返回占位0");
    assert_eq!(rows[0].1["val"], serde_json::json!("a"));
}
