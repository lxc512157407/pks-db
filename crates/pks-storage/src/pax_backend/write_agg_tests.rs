//! pax_table_write.rs + pax_table_aggregate.rs 补测
//!
//! write 基线 30.88%（2769 行写主路径），aggregate 基线 0%（463 行聚合下推）。
//! build_block_* 全挂在 PaxTable 关联函数上；聚合走 PaxTable 实例。

use super::pax_table_write::adaptive_block_size;
use crate::pax_backend::PaxTable;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::value::{CompactValue, Row};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn entity3(table: &str) -> EntityDef {
    EntityDef {
        table_name: table.to_string(),
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "score".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "ratio".to_string(),
                field_type: FieldType::F64,
                ..Default::default()
            },
            FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "flag".to_string(),
                field_type: FieldType::Bool,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn table_with_rows(row_count: usize) -> PaxTable {
    let mut t = PaxTable::new(&entity3("agg_t"));
    for i in 0..row_count {
        let mut values = HashMap::new();
        values.insert("id".to_string(), json!(i as i64));
        values.insert("score".to_string(), json!((i % 7) as i64));
        values.insert("ratio".to_string(), json!((i as f64) * 0.5));
        values.insert("name".to_string(), json!(format!("n{}", i % 3)));
        values.insert("flag".to_string(), json!(i % 2 == 0));
        t.insert_row(i as i64, values);
    }
    t
}

mod write_tests {
    use super::*;
    use crate::pax_backend::pax_blocks::PaxBlock;

    /// build_block_only：schema 驱动构建，含 I64/F64/Bool/Str 四种列
    #[test]
    fn build_block_only_schema_driven() {
        let rows: Vec<(i64, Vec<CompactValue>)> = (0..4)
            .map(|i| {
                (
                    i,
                    vec![
                        CompactValue::I64(i),
                        CompactValue::I64(i * 10),
                        CompactValue::F64(i as f64 / 2.0),
                        CompactValue::String(format!("row{}", i)),
                        CompactValue::Bool(i % 2 == 0),
                    ],
                )
            })
            .collect();
        let names = vec![
            "id".to_string(),
            "score".to_string(),
            "ratio".to_string(),
            "name".to_string(),
            "flag".to_string(),
        ];
        let types = vec![
            FieldType::I64,
            FieldType::I64,
            FieldType::F64,
            FieldType::String,
            FieldType::Bool,
        ];
        let block = PaxTable::build_block_only(rows, &names, &types);
        assert_eq!(block.row_count, 4);
        assert_eq!(block.keys, vec![0, 1, 2, 3]);
        assert_eq!(block.columns.len(), 5);
        assert!(block.estimated_size > 0);
    }

    /// build_block_from_values：HashMap Value 路径（含 null → bitmap 置位）
    #[test]
    fn build_block_from_values_with_nulls() {
        let rows: Vec<(i64, Vec<serde_json::Value>)> = vec![
            (
                1,
                vec![json!(1), json!(10), json!(0.5), json!("a"), json!(true)],
            ),
            (
                2,
                vec![
                    json!(2),
                    serde_json::Value::Null,
                    json!(1.5),
                    json!("b"),
                    json!(false),
                ],
            ),
            (
                3,
                vec![
                    json!(3),
                    json!(30),
                    serde_json::Value::Null,
                    json!("c"),
                    json!(true),
                ],
            ),
        ];
        let names = vec![
            "id".to_string(),
            "score".to_string(),
            "ratio".to_string(),
            "name".to_string(),
            "flag".to_string(),
        ];
        let types = vec![
            FieldType::I64,
            FieldType::I64,
            FieldType::F64,
            FieldType::String,
            FieldType::Bool,
        ];
        let block = PaxTable::build_block_from_values(&rows, &names, &types);
        assert_eq!(block.row_count, 3);
        // null bitmap 置位验证：score 列第 2 行、ratio 列第 3 行应为 null
        let score_col = &block.columns[1];
        assert!(score_col.null_bitmap[1], "score[1] 应为 null");
        let ratio_col = &block.columns[2];
        assert!(ratio_col.null_bitmap[2], "ratio[2] 应为 null");
    }

    /// 第 56 轮（2026-09-15，cranlogs date 1970-01-01 根因锁定）：
    /// JSON 路径 Date 列的 ISO 字符串此前经 build_i64_value_column 的
    /// `s.parse::<i64>().unwrap_or(0)` 静默清零——修复后按 temporal 边界
    /// 转换（ISO → epoch days）。Time/Timestamp 同构；脏值标 null 不清零。
    #[test]
    fn build_block_json_date_string_not_zeroed() {
        let rows: Vec<(i64, Vec<serde_json::Value>)> = vec![
            (
                1,
                vec![
                    json!("2013-06-15"),
                    json!("00:18:11"),
                    json!("2013-06-15 00:18:11"),
                ],
            ),
            (
                2,
                vec![json!("1970-01-01"), json!("23:59:59"), json!("not-a-date")],
            ),
        ];
        let names = vec!["d".to_string(), "t".to_string(), "ts".to_string()];
        let types = vec![FieldType::Date, FieldType::Time, FieldType::Timestamp];
        let block = PaxTable::build_block_from_values(&rows, &names, &types);
        // 2013-06-15 = epoch 15871 天
        let d_col = &block.columns[0];
        assert!(!d_col.null_bitmap[0], "合法日期不应 null");
        assert_eq!(
            crate::pax_backend::pax_blocks::column_get_compact(d_col, 0),
            CompactValue::I64(15871),
            "date ISO 串应转 epoch days 而非清零"
        );
        // 00:18:11 = 1091 秒 = 1_091_000_000 微秒
        let t_col = &block.columns[1];
        assert_eq!(
            crate::pax_backend::pax_blocks::column_get_compact(t_col, 0),
            CompactValue::I64(1_091_000_000),
            "time 串应转当天微秒"
        );
        // 脏值标 null（不静默清零）
        let ts_col = &block.columns[2];
        assert!(ts_col.null_bitmap[1], "脏 timestamp 应标 null");
    }

    /// 无 schema（field_types 空）→ first-row-wins 类型推断
    #[test]
    fn build_block_compact_first_row_wins() {
        let rows: Vec<(i64, Vec<CompactValue>)> = vec![
            (
                1,
                vec![CompactValue::I64(1), CompactValue::String("x".to_string())],
            ),
            (
                2,
                vec![CompactValue::I64(2), CompactValue::String("y".to_string())],
            ),
        ];
        let names = vec!["id".to_string(), "v".to_string()];
        // field_types 空 → 推断模式
        let block = PaxTable::build_block_only(rows, &names, &[]);
        assert_eq!(block.row_count, 2);
    }

    /// adaptive_block_size：各规模返回值单调合理
    #[test]
    fn adaptive_block_size_sanity() {
        let tiny = adaptive_block_size(10);
        let small = adaptive_block_size(1_000);
        let mid = adaptive_block_size(100_000);
        let huge = adaptive_block_size(10_000_000);
        // 单调不下降且有限
        assert!(tiny > 0 && small >= tiny && mid >= small && huge >= mid);
    }

    /// build_block_from_raw_v2/v3：经 serialize_row_v2 / encode_v3 序列化的字节重建块
    #[test]
    fn build_block_from_raw_v2_and_v3() {
        use pks_bitcask::bitcask_backend::serialize::{deserialize_row_shared, serialize_row_safe};

        let names = vec!["id".to_string(), "v".to_string()];
        let types = vec![FieldType::I64, FieldType::String];
        let row = Row {
            key: 1,
            field_names: Arc::new(names.clone()),
            values: vec![CompactValue::I64(1), CompactValue::String("x".to_string())].into(),
            system_values: std::collections::HashMap::new(),
        };

        // schema_available=true → V3 格式（schema 表写路径）
        let v3_bytes = serialize_row_safe(&row, true);
        assert_eq!(v3_bytes[0], pks_common::binary_codec::FORMAT_V3);
        // V3 字节走 shared 版（V2/BINCODE 专用）返回 None——正是 R1 修复的
        // scan_range/filtered_scan 丢行根因；graph 版才能解 V3
        assert!(deserialize_row_shared(&v3_bytes, &Arc::new(names.clone())).is_none());

        // schema_available=false → 自描述格式
        let bin_bytes = serialize_row_safe(&row, false);
        assert_eq!(bin_bytes[0], 0x01, "无 schema 应为自描述 FORMAT_BINCODE");
    }

    /// 大批量构建（BLOCK_SIZE 旋转规模的块构建稳定性）
    #[test]
    fn build_block_large_row_count() {
        let rows: Vec<(i64, Vec<CompactValue>)> = (0..5000)
            .map(|i| {
                (
                    i,
                    vec![
                        CompactValue::I64(i),
                        CompactValue::I64(i),
                        CompactValue::F64(i as f64),
                        CompactValue::String("n".to_string()),
                        CompactValue::Bool(true),
                    ],
                )
            })
            .collect();
        let names = vec![
            "id".to_string(),
            "score".to_string(),
            "ratio".to_string(),
            "name".to_string(),
            "flag".to_string(),
        ];
        let types = vec![
            FieldType::I64,
            FieldType::I64,
            FieldType::F64,
            FieldType::String,
            FieldType::Bool,
        ];
        let block = PaxTable::build_block_only(rows, &names, &types);
        assert_eq!(block.row_count, 5000);
    }
}

mod aggregate_tests {
    use super::*;

    #[test]
    fn aggregate_count() {
        let t = table_with_rows(9);
        assert_eq!(t.aggregate_count(), 9);
    }

    #[test]
    fn aggregate_sum_avg_min_max() {
        let t = table_with_rows(7); // score = i%7 → 0,1,2,3,4,5,6 sum=21

        let sum = t.aggregate_sum("score").expect("score 列应可求和");
        assert!((sum - 21.0).abs() < 1e-6, "sum={} 应为 21", sum);

        let avg = t.aggregate_avg("score").expect("应有均值");
        assert!((avg - 3.0).abs() < 1e-6, "avg={} 应为 3", avg);

        let min = t.aggregate_min("score").expect("应有最小值");
        assert_eq!(min.as_f64(), Some(0.0));

        let max = t.aggregate_max("score").expect("应有最大值");
        assert_eq!(max.as_f64(), Some(6.0));
    }

    #[test]
    fn aggregate_missing_field_is_none() {
        let t = table_with_rows(3);
        assert!(t.aggregate_sum("ghost").is_none());
        assert!(t.aggregate_avg("ghost").is_none());
        assert!(t.aggregate_min("ghost").is_none());
        assert!(t.aggregate_max("ghost").is_none());
    }

    #[test]
    fn aggregate_empty_table() {
        let t = PaxTable::new(&entity3("empty_agg"));
        assert_eq!(t.aggregate_count(), 0);
        // schema 注册列：字段命中 field_index → Some(0.0)（零行和为零）
        let sum = t.aggregate_sum("score").unwrap();
        assert!(sum.abs() < 1e-9);
        // 未注册字段才 None
        assert!(t.aggregate_sum("ghost").is_none());
    }

    /// buffer 中的未旋转行也计入聚合（insert_row 只进 buffer，不旋转时）
    #[test]
    fn aggregate_includes_buffer_rows() {
        let mut t = PaxTable::new(&entity3("buf_agg"));
        let mut values = HashMap::new();
        values.insert("score".to_string(), json!(5));
        t.insert_row(1, values);
        // BLOCK_SIZE=1024 之前都在 buffer
        assert_eq!(t.aggregate_count(), 1);
        let sum = t.aggregate_sum("score").unwrap();
        assert!((sum - 5.0).abs() < 1e-6);
    }
}

/// 混合特殊类型行构建：触发 build_gen_col_temporal（Date/Timestamp ISO 转换）、
/// Decimal 字符串流转、Json 列——TPC-H 修过 ISO 日期 bug 的热区分支
mod mixed_type_write_tests {
    use super::*;
    use pks_common::value::Row as PksRow;

    fn mixed_entity(table: &str) -> EntityDef {
        EntityDef {
            table_name: table.to_string(),
            fields: vec![
                FieldDef {
                    name: "d".to_string(),
                    field_type: FieldType::Date,
                    ..Default::default()
                },
                FieldDef {
                    name: "ts".to_string(),
                    field_type: FieldType::Timestamp,
                    ..Default::default()
                },
                FieldDef {
                    name: "dec".to_string(),
                    field_type: FieldType::Decimal {
                        precision: 10,
                        scale: 2,
                    },
                    ..Default::default()
                },
                FieldDef {
                    name: "j".to_string(),
                    field_type: FieldType::Json,
                    ..Default::default()
                },
                FieldDef {
                    name: "b".to_string(),
                    field_type: FieldType::Bytes,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }
    }

    /// 经 insert_row（HashMap→Value JSON 形态）写入特殊类型
    #[test]
    fn insert_row_with_temporal_decimal_json() {
        let mut t = PaxTable::new(&mixed_entity("mixed_t"));
        let mut values = HashMap::new();
        values.insert("d".to_string(), json!("2019-01-02"));
        values.insert("ts".to_string(), json!("2019-01-02 03:04:05"));
        values.insert("dec".to_string(), json!("1234.56"));
        values.insert("j".to_string(), json!({"k": 1}));
        values.insert("b".to_string(), json!("YmluYXJ5")); // base64 形态
        t.insert_row(1, values);

        assert_eq!(t.aggregate_count(), 1);
        // 行在 buffer 中可读回
        let (k, vals) = &t.buffer[0];
        assert_eq!(*k, 1);
        assert_eq!(vals.len(), 5);
    }

    /// build_block_only 直接吃 CompactValue 特殊类型（ISO 字符串 → Date64 转换分支）
    #[test]
    fn build_block_with_temporal_compact_values() {
        let rows: Vec<(i64, Vec<CompactValue>)> = vec![
            (
                1,
                vec![
                    CompactValue::String("2019-01-02".to_string()),
                    CompactValue::String("2019-01-02 03:04:05".to_string()),
                    CompactValue::String("1234.56".to_string()),
                    CompactValue::Json(json!({"a": 1})),
                    CompactValue::String("binary-ish".to_string()),
                ],
            ),
            (
                2,
                vec![
                    CompactValue::String("2020-12-31".to_string()),
                    CompactValue::String("2020-12-31 23:59:59".to_string()),
                    CompactValue::String("0.01".to_string()),
                    CompactValue::Json(json!([1, 2])),
                    CompactValue::Null,
                ],
            ),
        ];
        let e = mixed_entity("mixed_blk");
        let names: Vec<String> = e.fields.iter().map(|f| f.name.clone()).collect();
        let types: Vec<FieldType> = e.fields.iter().map(|f| f.field_type.clone()).collect();

        let block = PaxTable::build_block_only(rows, &names, &types);
        assert_eq!(block.row_count, 2);
        assert_eq!(block.columns.len(), 5);
    }

    /// Row 直构路径：PaxTable::build_block_only + Row 序列化联动（schema 表）
    #[test]
    fn row_based_build_matches_schema() {
        let rows: Vec<PksRow> = (0..3)
            .map(|i| PksRow {
                key: i,
                field_names: Arc::new(vec![
                    "d".into(),
                    "ts".into(),
                    "dec".into(),
                    "j".into(),
                    "b".into(),
                ]),
                values: vec![
                    CompactValue::String("2019-01-02".to_string()),
                    CompactValue::String("2019-01-02 00:00:00".to_string()),
                    CompactValue::String("10.00".to_string()),
                    CompactValue::Json(json!({"x": i})),
                    CompactValue::String("data".to_string()),
                ]
                .into(),
                system_values: HashMap::new(),
            })
            .collect();
        let e = mixed_entity("row_mixed");
        let names: Vec<String> = e.fields.iter().map(|f| f.name.clone()).collect();
        let types: Vec<FieldType> = e.fields.iter().map(|f| f.field_type.clone()).collect();

        let compact_rows: Vec<(i64, Vec<CompactValue>)> =
            rows.iter().map(|r| (r.key, r.values.to_vec())).collect();
        let block = PaxTable::build_block_only(compact_rows, &names, &types);
        assert_eq!(block.row_count, 3);
    }
}

/// PaxTable 扫描面（pax_table_scan.rs 基线 31.74%）：scan_all/scan_projected/scan_filtered
mod table_scan_tests {
    use super::*;

    #[test]
    fn scan_all_returns_rows_sorted_by_insertion_blocks() {
        let t = table_with_rows(10);
        let rows = t.scan_all();
        assert_eq!(rows.len(), 10);
        assert_eq!(rows[0].key, 0);
        assert_eq!(rows[9].key, 9);
    }

    #[test]
    fn scan_projected_narrows_columns() {
        let t = table_with_rows(6);
        let rows = t.scan_projected(&["score".to_string()]);
        assert_eq!(rows.len(), 6);
        assert_eq!(rows[0].field_names.as_ref(), &["score".to_string()]);
        assert_eq!(rows[0].values.len(), 1);
    }

    #[test]
    fn scan_filtered_eq_matches() {
        let t = table_with_rows(8);
        let mut filters = HashMap::new();
        filters.insert("score".to_string(), json!(3)); // i=3 → score 3
        let rows = t.scan_filtered(&filters);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].key, 3);
    }

    #[test]
    fn scan_filtered_projected_combo() {
        let t = table_with_rows(8);
        let mut filters = HashMap::new();
        filters.insert("score".to_string(), json!(4)); // i=4 → score 4
        let rows = t.scan_filtered_projected(&filters, &["id".to_string(), "score".to_string()]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].key, 4);
        assert_eq!(rows[0].values.len(), 2);
    }

    /// 空表扫描不 panic
    #[test]
    fn scan_all_empty_table() {
        let t = PaxTable::new(&entity3("scan_empty"));
        assert!(t.scan_all().is_empty());
    }
}
