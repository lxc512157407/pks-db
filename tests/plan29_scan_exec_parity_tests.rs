//! plan29 对拍测试：`PksScanExec` 流式输出 vs 旧 eager 路径（循环
//! `columnar_chunk_into_record_batch` + MemTable 语义）逐单元格等价。
//!
//! 放集成测试（而非 lib #[cfg(test)]）：lib test 编译被 router.rs 同事 WIP 的
//! pre-existing 错误挡住（与 plan27 对拍测试同理由）。
//!
//! 运行：cargo test --test plan29_scan_exec_parity --features sql-full -- --test-threads=2
#![cfg(feature = "sql-full")]

use datafusion::physical_plan::ExecutionPlan;
use pks_db::datafusion::arrow_conv::{columnar_chunk_into_record_batch, fields_to_schema};
use pks_db::datafusion::pks_scan_exec::PksScanExec;
use pks_db::entity::{FieldDef, FieldType};
use pks_db::storage::pks_backend::{ChunkColumn, ColumnarChunk};
use std::sync::Arc;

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
    use datafusion::arrow::util::display::array_value_to_string;
    assert_eq!(a.num_columns(), b.num_columns(), "列数不一致");
    assert_eq!(a.num_rows(), b.num_rows(), "行数不一致");
    assert_eq!(a.schema(), b.schema(), "schema 不一致");
    for c in 0..a.num_columns() {
        for i in 0..a.num_rows() {
            assert_eq!(
                a.column(c).is_null(i),
                b.column(c).is_null(i),
                "列 {c} 行 {i} null 位不一致"
            );
            if !a.column(c).is_null(i) {
                let va = array_value_to_string(a.column(c), i).unwrap_or_default();
                let vb = array_value_to_string(b.column(c), i).unwrap_or_default();
                assert_eq!(va, vb, "列 {c} 行 {i} 值不一致");
            }
        }
    }
}

/// 标准混排 chunk（五变体，含 null/空串/负数边界）。
/// ColumnarChunk 无 Clone（列缓冲大、语义不该随意克隆）——需要两份时调两次。
fn sample_chunk(base_key: i64) -> ColumnarChunk {
    ColumnarChunk {
        keys: vec![base_key, base_key + 1, base_key + 2],
        field_names: vec![
            "i".into(),
            "f".into(),
            "b".into(),
            "s".into(),
            "d".into(),
        ],
        columns: vec![
            ChunkColumn::I64 {
                values: vec![10, 0, -7],
                nulls: vec![false, true, false].into(),
            },
            ChunkColumn::F64 {
                values: vec![1.5, -2.25, 0.0],
                nulls: vec![false, false, true].into(),
            },
            ChunkColumn::Bool {
                values: vec![true, false, true],
                nulls: vec![false, false, false].into(),
            },
            ChunkColumn::VarStr {
                bytes: b"hello\0world".to_vec(),
                offsets: vec![0, 5, 5, 10],
                nulls: vec![false, true, false].into(),
            },
            ChunkColumn::Decimal128 {
                values: vec![12345, 0, -99],
                scale: 2,
                nulls: vec![false, true, false].into(),
            },
        ],
    }
}

fn sample_i64_chunk(base: i64) -> ColumnarChunk {
    ColumnarChunk {
        keys: vec![base, base + 1],
        field_names: vec!["i".into()],
        columns: vec![ChunkColumn::I64 {
            values: vec![base, -base],
            nulls: vec![false, false].into(),
        }],
    }
}

fn empty_i64_chunk() -> ColumnarChunk {
    ColumnarChunk {
        keys: Vec::new(),
        field_names: vec!["i".into()],
        columns: vec![ChunkColumn::I64 {
            values: Vec::new(),
            nulls: Vec::new().into(),
        }],
    }
}

/// 旧 eager 路径的等价复刻（plan29 前 pks_provider 列直出分支）：
/// 循环消费转换全部 chunk（空行 chunk 跳过；全空则补一个空 batch）。
fn eager_batches(
    chunks: Vec<ColumnarChunk>,
    fields: &[FieldDef],
    schema: Arc<datafusion::arrow::datatypes::Schema>,
) -> Vec<datafusion::arrow::record_batch::RecordBatch> {
    let mut batches = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        if chunk.num_rows() == 0 {
            continue;
        }
        batches
            .push(columnar_chunk_into_record_batch(chunk, fields, fields_to_schema(fields)).expect("eager 转换失败"));
    }
    if batches.is_empty() {
        batches.push(datafusion::arrow::record_batch::RecordBatch::new_empty(schema));
    }
    batches
}

/// 收集 PksScanExec 全分区输出。execute 在 DF54 是同步签名（返回 Result 非
/// Future）；流消费无 IO，futures::executor 足矣，不需要 tokio runtime。
fn stream_batches(exec: &Arc<PksScanExec>) -> Vec<datafusion::arrow::record_batch::RecordBatch> {
    let mut out = Vec::new();
    for p in 0..exec.properties().output_partitioning().partition_count() {
        let stream = exec
            .execute(p, Arc::new(datafusion::execution::TaskContext::default()))
            .expect("execute 失败");
        let mut stream = Box::pin(stream);
        futures::executor::block_on(async {
            use futures::StreamExt as _;
            while let Some(item) = stream.next().await {
                out.push(item.expect("流内错误"));
            }
        });
    }
    out
}

#[test]
fn scan_exec_parities_multi_chunk() {
    let fields = fields_of(&[
        ("i", FieldType::I64),
        ("f", FieldType::F64),
        ("b", FieldType::Bool),
        ("s", FieldType::String),
        ("d", FieldType::Decimal { precision: 10, scale: 2 }),
    ]);
    let schema = fields_to_schema(&fields);
    let eager = eager_batches(
        vec![sample_chunk(1), sample_chunk(10), sample_chunk(100)],
        &fields,
        Arc::clone(&schema),
    );
    let exec = Arc::new(PksScanExec::new(
        vec![sample_chunk(1), sample_chunk(10), sample_chunk(100)],
        fields,
        schema,
    ));
    let streamed = stream_batches(&exec);
    assert_eq!(streamed.len(), eager.len(), "分区数不一致");
    for (sa, ea) in streamed.iter().zip(eager.iter()) {
        assert_batches_equal(sa, ea);
    }
}

#[test]
fn scan_exec_parities_single_chunk() {
    let fields = fields_of(&[("i", FieldType::I64), ("s", FieldType::String)]);
    let schema = fields_to_schema(&fields);
    let mk = || ColumnarChunk {
        keys: vec![42],
        field_names: vec!["i".into(), "s".into()],
        columns: vec![
            ChunkColumn::I64 { values: vec![7], nulls: vec![false].into() },
            ChunkColumn::VarStr {
                bytes: b"x".to_vec(),
                offsets: vec![0, 1],
                nulls: vec![false].into(),
            },
        ],
    };
    let eager = eager_batches(vec![mk()], &fields, Arc::clone(&schema));
    let exec = Arc::new(PksScanExec::new(vec![mk()], fields, schema));
    let streamed = stream_batches(&exec);
    assert_eq!(streamed.len(), 1);
    assert_batches_equal(&streamed[0], &eager[0]);
}

#[test]
fn scan_exec_parities_empty_table() {
    // 空表：chunks 为空 → 1 个空分区，0 行 batch 维持 schema（与旧路径一致）
    let fields = fields_of(&[("i", FieldType::I64)]);
    let schema = fields_to_schema(&fields);
    let eager = eager_batches(Vec::new(), &fields, Arc::clone(&schema));
    let exec = Arc::new(PksScanExec::new(Vec::new(), fields, schema));
    let streamed = stream_batches(&exec);
    assert_eq!(streamed.len(), 1, "空表应恰有 1 个空分区");
    assert_eq!(streamed[0].num_rows(), 0);
    assert_batches_equal(&streamed[0], &eager[0]);
}

#[test]
fn scan_exec_parities_empty_row_chunk_in_middle() {
    // 中间夹 0 行 chunk：分区存在但零行（与旧路径"跳过空 chunk"输出等价）
    let fields = fields_of(&[("i", FieldType::I64)]);
    let schema = fields_to_schema(&fields);
    let eager = eager_batches(
        vec![sample_i64_chunk(1), empty_i64_chunk(), sample_i64_chunk(5)],
        &fields,
        Arc::clone(&schema),
    );
    let exec = Arc::new(PksScanExec::new(
        vec![sample_i64_chunk(1), empty_i64_chunk(), sample_i64_chunk(5)],
        fields,
        schema,
    ));
    let streamed = stream_batches(&exec);
    // 旧路径跳过空 chunk → 2 个 batch；新路径 3 分区但中间是 0 行 batch
    let non_empty: Vec<_> = streamed.iter().filter(|b| b.num_rows() > 0).collect();
    assert_eq!(non_empty.len(), eager.len(), "非空 batch 数应与旧路径一致");
    for (sa, ea) in non_empty.into_iter().zip(eager.iter()) {
        assert_batches_equal(sa, ea);
    }
    assert_eq!(streamed.len(), 3, "分区数应保持 3（空 chunk 分区在）");
    assert_eq!(streamed[1].num_rows(), 0, "中间分区应为 0 行");
}

#[test]
fn scan_exec_projection_subset_fields() {
    // 投影子集：fields 只含 2 列，chunk 3 列——PksScanExec 按 fields 输出
    // （arrow_conv 对缺列/多列的回落语义与旧路径共用同一函数，天然一致）
    let subset = fields_of(&[("i", FieldType::I64), ("f", FieldType::F64)]);
    let schema = fields_to_schema(&subset);
    let mk = || ColumnarChunk {
        keys: vec![1, 2],
        field_names: vec!["i".into(), "s".into(), "f".into()],
        columns: vec![
            ChunkColumn::I64 { values: vec![1, 2], nulls: vec![false, true].into() },
            ChunkColumn::VarStr {
                bytes: b"ab".to_vec(),
                offsets: vec![0, 1, 2],
                nulls: vec![false, false].into(),
            },
            ChunkColumn::F64 { values: vec![0.5, 1.5], nulls: vec![false, false].into() },
        ],
    };
    let eager = eager_batches(vec![mk()], &subset, Arc::clone(&schema));
    let exec = Arc::new(PksScanExec::new(vec![mk()], subset, schema));
    let streamed = stream_batches(&exec);
    assert_eq!(streamed.len(), 1);
    assert_batches_equal(&streamed[0], &eager[0]);
}

#[test]
fn scan_exec_empty_projection_keeps_row_count() {
    // 空投影（count(*)）：fields 为空 → 0 列 batch，但行数必须保留——
    // 回归锚点：plan29 接线初版曾把空投影降级为全字段导致 DataFusion
    // 物理计划 schema 校验失败（(physical) 5 vs (logical) 0），且 0 列
    // batch 若不钉 row_count 会让 count(*) 数出 0。
    let schema = fields_to_schema(&[]); // 0 列 schema
    let exec = Arc::new(PksScanExec::new(
        vec![sample_chunk(1), sample_chunk(10)], // 每块 3 行
        Vec::new(),
        schema,
    ));
    let streamed = stream_batches(&exec);
    assert_eq!(streamed.len(), 2, "每 chunk 一个分区");
    for (p, b) in streamed.iter().enumerate() {
        assert_eq!(b.num_columns(), 0, "分区 {p} 应为 0 列");
        assert_eq!(b.num_rows(), 3, "分区 {p} 行数应保留为 3（count(*) 依赖）");
    }
}

#[test]
fn scan_exec_double_execute_errors_loudly() {
    // 同一 plan 实例重复 execute 同分区 = 响亮报错（不静默空数据）
    let fields = fields_of(&[("i", FieldType::I64)]);
    let schema = fields_to_schema(&fields);
    let exec = Arc::new(PksScanExec::new(
        vec![sample_i64_chunk(1)],
        fields,
        schema,
    ));
    let ctx = Arc::new(datafusion::execution::TaskContext::default());
    let s1 = exec
        .execute(0, Arc::clone(&ctx))
        .expect("首次 execute 应成功");
    let mut s1 = Box::pin(s1);
    futures::executor::block_on(async {
        use futures::StreamExt as _;
        while let Some(item) = s1.next().await {
            item.expect("首次消费应成功");
        }
    });
    // SendableRecordBatchStream 未实现 Debug（expect_err 不可用），match 断言
    match exec.execute(0, ctx) {
        Ok(_) => panic!("重复 execute 同一分区应报错，实际返回了流"),
        Err(err) => assert!(
            err.to_string().contains("cannot execute twice"),
            "错误信息应说明不可重复执行，实际：{err}"
        ),
    }
}
