//! plan27 对拍测试：消费型零拷贝 `columnar_chunk_into_record_batch` vs 借用版
//! `columnar_chunk_to_record_batch` 逐单元格等价。
//!
//! 放集成测试（而非 lib #[cfg(test)]）：lib test 编译被 router.rs 同事 WIP 的
//! pre-existing 错误挡住；集成测试只编正常 lib（cargo check --lib 零错误）。
//!
//! 运行：cargo test --test arrow_conv_zerocopy_parity --features sql-full -- --test-threads=2
#![cfg(feature = "sql-full")]

use pks_db::datafusion::arrow_conv::{
    columnar_chunk_into_record_batch, columnar_chunk_to_record_batch, fields_to_schema,
};
use pks_db::entity::{FieldDef, FieldType};
use pks_db::storage::pks_backend::{ChunkColumn, ColumnarChunk};

fn fields_of(specs: &[(&str, FieldType)]) -> Vec<FieldDef> {
    specs
        .iter()
        .map(|(n, t)| FieldDef {
            name: (*n).into(),
            field_type: t.clone(),
            ..Default::default()
        })
        .collect()
}

/// 两 batch 逐单元格对拍：schema 相同 + 每列 (值, null位) 完全一致。
fn assert_batches_equal(
    a: &datafusion::arrow::record_batch::RecordBatch,
    b: &datafusion::arrow::record_batch::RecordBatch,
) {
    use datafusion::arrow::array::Array;
    assert_eq!(a.num_columns(), b.num_columns(), "列数不一致");
    let la: Vec<usize> = (0..a.num_columns()).map(|c| a.column(c).len()).collect();
    let lb: Vec<usize> = (0..b.num_columns()).map(|c| b.column(c).len()).collect();
    assert_eq!(
        a.num_rows(),
        b.num_rows(),
        "行数不一致：borrowed rows={} cols_len={la:?}；owned rows={} cols_len={lb:?}",
        a.num_rows(),
        b.num_rows()
    );
    assert_eq!(a.schema(), b.schema(), "schema 不一致");
    for c in 0..a.num_columns() {
        let (ca, cb) = (a.column(c), b.column(c));
        for i in 0..a.num_rows() {
            assert_eq!(
                ca.is_null(i),
                cb.is_null(i),
                "列 {c} 行 {i} null 位不一致"
            );
            if !ca.is_null(i) {
                // 值比较走 arrow 内置 display 工具（类型无关的规范化字符串）
                use datafusion::arrow::util::display::array_value_to_string;
                let va = array_value_to_string(ca, i).unwrap_or_default();
                let vb = array_value_to_string(cb, i).unwrap_or_default();
                assert_eq!(va, vb, "列 {c} 行 {i} 值不一致");
            }
        }
    }
}

#[test]
fn into_chunk_parities_i64_f64_bool_varstr() {
    // 四个 typed 变体同 chunk 混排，含 null / 空串 / 重复值边界
    let fields = fields_of(&[
        ("i", FieldType::I64),
        ("f", FieldType::F64),
        ("b", FieldType::Bool),
        ("s", FieldType::String),
    ]);
    let chunk = ColumnarChunk {
        keys: vec![1, 2, 3, 4],
        field_names: vec!["i".into(), "f".into(), "b".into(), "s".into()],
        columns: vec![
            ChunkColumn::I64 {
                values: vec![10, 0, 30, -7],
                nulls: vec![false, true, false, false].into(),
            },
            ChunkColumn::F64 {
                values: vec![1.5, 2.25, -0.125, 0.0],
                nulls: vec![false, false, true, false].into(),
            },
            ChunkColumn::Bool {
                values: vec![true, false, true, false],
                nulls: vec![false, false, false, true].into(),
            },
            ChunkColumn::VarStr {
                bytes: b"aabbccc".to_vec(),
                // 4 值："aa","", "bb","ccc"（空串 offsets 相邻 2,2）
                offsets: vec![0, 2, 2, 4, 7],
                nulls: vec![false, false, true, false].into(),
            },
        ],
    };
    let borrowed =
        columnar_chunk_to_record_batch(&chunk, &fields).expect("borrowed 版构建失败");
    let owned = columnar_chunk_into_record_batch(chunk, &fields, fields_to_schema(&fields)).expect("owned 版构建失败");
    assert_batches_equal(&borrowed, &owned);
}

#[test]
fn into_chunk_parity_decimal_and_timestamp_date() {
    let fields = fields_of(&[
        ("d", FieldType::Decimal { precision: 15, scale: 2 }),
        ("ts", FieldType::Timestamp),
        ("dt", FieldType::Date),
    ]);
    let chunk = ColumnarChunk {
        keys: vec![1, 2, 3],
        field_names: vec!["d".into(), "ts".into(), "dt".into()],
        columns: vec![
            ChunkColumn::VarStr {
                bytes: b"250.00-12.599.99".to_vec(),
                offsets: vec![0, 6, 11, 16],
                nulls: vec![false, false, true].into(),
            },
            ChunkColumn::I64 {
                values: vec![1700000000, 0, 42],
                nulls: vec![false, true, false].into(),
            },
            ChunkColumn::I64 {
                values: vec![19000, 20000, 21000],
                nulls: vec![false, false, false].into(),
            },
        ],
    };
    let borrowed =
        columnar_chunk_to_record_batch(&chunk, &fields).expect("borrowed 版构建失败");
    let owned = columnar_chunk_into_record_batch(chunk, &fields, fields_to_schema(&fields)).expect("owned 版构建失败");
    assert_batches_equal(&borrowed, &owned);
}

#[test]
fn into_chunk_parity_invalid_utf8_falls_back() {
    use datafusion::arrow::array::{Array, StringArray};
    // VarStr bytes 含无效 UTF-8：消费版须回落借用路径，坏值→null 语义不变
    let fields = fields_of(&[("s", FieldType::String)]);
    let chunk = ColumnarChunk {
        keys: vec![1, 2],
        field_names: vec!["s".into()],
        columns: vec![ChunkColumn::VarStr {
            bytes: vec![0x61, 0xff, 0xfe, 0x62], // "a" + 坏字节 + "b"
            offsets: vec![0, 1, 4],
            nulls: vec![false, false].into(),
        }],
    };
    let borrowed = columnar_chunk_to_record_batch(&chunk, &fields).unwrap();
    let owned = columnar_chunk_into_record_batch(chunk, &fields, fields_to_schema(&fields)).unwrap();
    assert_batches_equal(&borrowed, &owned);
    // 直接断言语义：行 0 有效 "a"，行 1 坏 → null
    let sa = owned
        .column(0)
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap();
    assert_eq!(sa.value(0), "a");
    assert!(sa.is_null(1));
}

#[test]
fn into_chunk_parity_missing_column_and_compact_fallback() {
    // fields 含 chunk 缺列（全 null）+ Compact 回退列 + 类型不匹配列（I64 字段遇 VarStr）
    let fields = fields_of(&[
        ("a", FieldType::I64),
        ("missing", FieldType::String),
        ("c", FieldType::F64),
        ("x", FieldType::I64),
    ]);
    let chunk = ColumnarChunk {
        keys: vec![1, 2],
        field_names: vec!["a".into(), "c".into(), "x".into()],
        columns: vec![
            ChunkColumn::I64 {
                values: vec![5, 6],
                nulls: vec![false, false].into(),
            },
            ChunkColumn::Compact(vec![
                pks_db::storage::pks_backend::CompactValue::F64(0.5),
                pks_db::storage::pks_backend::CompactValue::Null,
            ]),
            ChunkColumn::VarStr {
                bytes: b"77".to_vec(),
                // 2 个值："77",""（offsets.len()==n+1 契约）
                offsets: vec![0, 2, 2],
                nulls: vec![false, false].into(),
            },
        ],
    };
    let borrowed =
        columnar_chunk_to_record_batch(&chunk, &fields).expect("borrowed 版构建失败");
    let owned = columnar_chunk_into_record_batch(chunk, &fields, fields_to_schema(&fields)).expect("owned 版构建失败");
    assert_batches_equal(&borrowed, &owned);
}

#[test]
fn into_chunk_empty_chunk_zero_rows() {
    let fields = fields_of(&[("i", FieldType::I64)]);
    let chunk = ColumnarChunk {
        keys: vec![],
        field_names: vec!["i".into()],
        columns: vec![ChunkColumn::I64 {
            values: vec![],
            nulls: vec![].into(),
        }],
    };
    let batch = columnar_chunk_into_record_batch(chunk, &fields, fields_to_schema(&fields)).unwrap();
    assert_eq!(batch.num_rows(), 0);
    assert_eq!(batch.num_columns(), 1);
}

#[test]
fn into_chunk_all_null_columns() {
    // 全 null 列（nulls 全 true）：validity 位图路径 + 值缓冲全默认值
    let fields = fields_of(&[("i", FieldType::I64), ("s", FieldType::String)]);
    let chunk = ColumnarChunk {
        keys: vec![1, 2, 3],
        field_names: vec!["i".into(), "s".into()],
        columns: vec![
            ChunkColumn::I64 {
                values: vec![0, 0, 0],
                nulls: vec![true, true, true].into(),
            },
            ChunkColumn::VarStr {
                bytes: vec![],
                offsets: vec![0, 0, 0, 0],
                nulls: vec![true, true, true].into(),
            },
        ],
    };
    let borrowed = columnar_chunk_to_record_batch(&chunk, &fields).unwrap();
    let owned = columnar_chunk_into_record_batch(chunk, &fields, fields_to_schema(&fields)).unwrap();
    assert_batches_equal(&borrowed, &owned);
    use datafusion::arrow::array::Array;
    for i in 0..3 {
        assert!(owned.column(0).is_null(i));
        assert!(owned.column(1).is_null(i));
    }
}

#[test]
fn into_chunk_single_row_and_schema_field_order() {
    use datafusion::arrow::array::Array;
    // 单行 + fields 顺序与 chunk 列序不同（field_names 反排）
    let fields = fields_of(&[("s", FieldType::String), ("i", FieldType::I64)]);
    let chunk = ColumnarChunk {
        keys: vec![9],
        field_names: vec!["i".into(), "s".into()],
        columns: vec![
            ChunkColumn::I64 {
                values: vec![9],
                nulls: vec![false].into(),
            },
            ChunkColumn::VarStr {
                bytes: b"solo".to_vec(),
                offsets: vec![0, 4],
                nulls: vec![false].into(),
            },
        ],
    };
    let borrowed = columnar_chunk_to_record_batch(&chunk, &fields).unwrap();
    let owned = columnar_chunk_into_record_batch(chunk, &fields, fields_to_schema(&fields)).unwrap();
    assert_batches_equal(&borrowed, &owned);
    assert_eq!(
        owned.schema().field(0).name(),
        "s",
        "输出列序须按 fields 而非 chunk"
    );
}

#[test]
fn into_chunk_parity_decimal128_native_and_rescale() {
    use datafusion::arrow::array::Array;
    use datafusion::arrow::datatypes::DataType;
    use datafusion::arrow::util::display::array_value_to_string;
    // plan28：原生 ChunkColumn::Decimal128 对拍。
    // d1：chunk scale 与 schema 一致 → 零拷贝 Buffer 直进路径；
    // d2：chunk scale 3 vs schema scale 2 → 逐值 rescale 路径（25.000 → 25.00）。
    let fields = fields_of(&[
        ("d1", FieldType::Decimal { precision: 15, scale: 2 }),
        ("d2", FieldType::Decimal { precision: 15, scale: 2 }),
    ]);
    let chunk = ColumnarChunk {
        keys: vec![1, 2, 3],
        field_names: vec!["d1".into(), "d2".into()],
        columns: vec![
            ChunkColumn::Decimal128 {
                // 25000@2 → "250.00"；-1@2 → "-0.01"；第三行 null
                values: vec![25000, -1, 7],
                scale: 2,
                nulls: vec![false, false, true].into(),
            },
            ChunkColumn::Decimal128 {
                // 25000@3 → rescale 2500@2 → "25.00"；12345@3 → 1234@2 → "12.34"（截断）
                values: vec![25000, 12345, 0],
                scale: 3,
                nulls: vec![false, false, false].into(),
            },
        ],
    };
    let borrowed = columnar_chunk_to_record_batch(&chunk, &fields).unwrap();
    let owned = columnar_chunk_into_record_batch(chunk, &fields, fields_to_schema(&fields)).unwrap();
    assert_batches_equal(&borrowed, &owned);
    // 绝对值断言（防两路径一起错）：Arrow 侧须是原生 Decimal128(15,2)，非字符串回退
    for batch in [&borrowed, &owned] {
        assert!(
            matches!(batch.column(0).data_type(), DataType::Decimal128(15, 2)),
            "d1 须为原生 Decimal128(15,2)，实际 {:?}",
            batch.column(0).data_type()
        );
        assert!(matches!(
            batch.column(1).data_type(),
            DataType::Decimal128(15, 2)
        ));
    }
    let c0 = owned.column(0);
    assert_eq!(array_value_to_string(c0, 0).unwrap(), "250.00");
    assert_eq!(array_value_to_string(c0, 1).unwrap(), "-0.01");
    assert!(c0.is_null(2));
    let c1 = owned.column(1);
    assert_eq!(array_value_to_string(c1, 0).unwrap(), "25.00");
    assert_eq!(array_value_to_string(c1, 1).unwrap(), "12.34");
}
