use super::*;
use datafusion::arrow::array::{Int64Array, UInt64Array};
use datafusion::arrow::datatypes::{DataType, Field, Schema};
use datafusion::common::stats::Precision;
use datafusion::common::ScalarValue;
use datafusion::physical_expr::expressions;
use datafusion::physical_plan::ExecutionPlan;
use pks_common::storage_backend::NullMask;
use pks_common::storage_backend::{ChunkColumn, ColumnarChunk};
use std::sync::Arc;

fn schema2() -> SchemaRef {
    Arc::new(Schema::new(vec![
        Field::new("id", DataType::Int64, false),
        Field::new("v", DataType::Int64, true),
    ]))
}

fn id_v_fields() -> Vec<FieldDef> {
    vec![
        FieldDef { name: "id".into(), field_type: pks_common::entity::FieldType::I64, primary_key: true, ..Default::default() },
        FieldDef { name: "v".into(), field_type: pks_common::entity::FieldType::I64, ..Default::default() },
    ]
}

/// I64 两列 chunk：id = keys，v = 10..；n 行
fn i64_chunk(n: i64) -> ColumnarChunk {
    ColumnarChunk {
        keys: (1..=n).collect(),
        columns: vec![
            ChunkColumn::I64 { values: (1..=n).collect(), nulls: NullMask::new(vec![false; n as usize]) },
            ChunkColumn::I64 { values: (1..=n).map(|i| i * 10).collect(), nulls: NullMask::new(vec![false; n as usize]) },
        ],
        field_names: vec!["id".to_string(), "v".to_string()],
    }
}

fn mk_cmp(
    schema: &SchemaRef,
    op: datafusion::logical_expr::Operator,
    v: i64,
) -> Arc<dyn datafusion::physical_expr::PhysicalExpr> {
    Arc::new(expressions::BinaryExpr::new(
        expressions::col("id", schema).unwrap(),
        op,
        expressions::lit(ScalarValue::Int64(Some(v))),
    ))
}

fn batch_123() -> RecordBatch {
    let schema = Arc::new(Schema::new(vec![Field::new("id", DataType::Int64, false)]));
    RecordBatch::try_new(
        schema,
        vec![Arc::new(Int64Array::from(vec![1, 2, 3]))],
    )
    .unwrap()
}

fn num_rows_of(exec: &PksScanExec, p: usize) -> usize {
    let ctx = Arc::new(TaskContext::default());
    let mut stream = exec.execute(p, ctx).expect("execute");
    use futures::StreamExt;
    let mut rows = 0;
    while let Some(b) = futures::executor::block_on(stream.next()) {
        rows += b.expect("batch").num_rows();
    }
    rows
}

// ── apply_dyn_filters ──

#[test]
fn dyn_filters_empty_passthrough() {
    let b = batch_123();
    let out = PksScanExec::apply_dyn_filters(&[], b.clone());
    assert_eq!(out.num_rows(), 3, "空 filters 直通");
}

#[test]
fn dyn_filter_gt_prunes_rows() {
    let schema = batch_123().schema();
    let f = mk_cmp(&schema, datafusion::logical_expr::Operator::Gt, 1);
    let out = PksScanExec::apply_dyn_filters(&[f], batch_123());
    assert_eq!(out.num_rows(), 2, "id > 1 → 2,3");
}

#[test]
fn dyn_filters_multi_and() {
    let schema = batch_123().schema();
    let filters = vec![
        mk_cmp(&schema, datafusion::logical_expr::Operator::Gt, 1), // id > 1
        mk_cmp(&schema, datafusion::logical_expr::Operator::Lt, 3), // id < 3
    ];
    let out = PksScanExec::apply_dyn_filters(&filters, batch_123());
    assert_eq!(out.num_rows(), 1, "1<id<3 → id=2");
}

#[test]
fn dyn_filter_non_boolean_conservative_passthrough() {
    // 非布尔结果（数值表达式）：downcast 失败 → 保守放行（FilterExec 兜底）
    let schema = batch_123().schema();
    let f = mk_cmp(&schema, datafusion::logical_expr::Operator::Plus, 1);
    let out = PksScanExec::apply_dyn_filters(&[f], batch_123());
    assert_eq!(out.num_rows(), 3, "非布尔 filter 放行");
}

// ── owner_prune_chunk（P3 安全裁剪，全分支）──

fn owner_chunk_varstr(owner_bytes: &[u8], offsets: Vec<u32>, nulls: Vec<bool>) -> ColumnarChunk {
    ColumnarChunk {
        keys: (1..=nulls.len() as i64).collect(),
        columns: vec![
            ChunkColumn::VarStr {
                bytes: owner_bytes.to_vec(),
                offsets,
                nulls: NullMask::new(nulls),
            },
        ],
        field_names: vec![crate::auth::OWNER_FIELD.to_string()],
    }
}

#[test]
fn owner_prune_varstr_allow_and_deny() {
    // "alice" | "bob"（offsets [0,5,8]）
    // 语义实锤（2026-09-17 R2）：prune_chunk_by_rows 只支持 I64/F64 变体，
    // VarStr owner 列【部分命中/全不命中】裁不动 → Err（fail-closed 安全
    // 失败——源码契约"任何结构异常都以 Err 终止而非放行"）。安全方向正确；
    // 可用性挂账登记（部分命中 lazy 查询报错而非裁行返回）。
    let all = owner_prune_chunk(
        owner_chunk_varstr(b"alicebob", vec![0, 5, 8], vec![false, false]),
        &["alice".to_string(), "bob".to_string()],
    )
    .unwrap();
    assert_eq!(all.num_rows(), 2, "全命中 → 零拷贝原样（不进 prune）");
    // 部分命中 → Err（fail-closed）
    let partial = owner_prune_chunk(
        owner_chunk_varstr(b"alicebob", vec![0, 5, 8], vec![false, false]),
        &["alice".to_string()],
    );
    assert!(partial.is_err(), "VarStr 裁不动 = Err 而非放行");
    // 全不命中 → Err（同 fail-closed）
    let none = owner_prune_chunk(
        owner_chunk_varstr(b"alicebob", vec![0, 5, 8], vec![false, false]),
        &["carol".to_string()],
    );
    assert!(none.is_err());
}


#[test]
fn owner_prune_null_owner_denied() {
    // owner NULL = 无归属 → 白名单语义下拒绝；VarStr 部分裁剪不可行 → Err
    //（fail-closed，与 allow_and_deny 同语义）
    let c = owner_chunk_varstr(b"alice", vec![0, 5], vec![false, true]);
    assert!(owner_prune_chunk(c, &["alice".to_string()]).is_err(), "部分命中 Err");
}


#[test]
fn owner_prune_missing_column_fail_closed() {
    // 无 owner 列（白名单在则表必有归属列）→ Err（安全失败，不放行）
    let c = ColumnarChunk {
        keys: vec![1],
        columns: vec![ChunkColumn::I64 { values: vec![1], nulls: NullMask::new(vec![false]) }],
        field_names: vec!["v".to_string()],
    };
    assert!(owner_prune_chunk(c, &["alice".to_string()]).is_err());
}

#[test]
fn owner_prune_compact_column_paths() {
    // Compact 回退列：SmallStr 命中 / String 命中 / Null 拒 / 非字符串 Err
    let mk = |vals: Vec<crate::storage::pks_backend::CompactValue>| ColumnarChunk {
        keys: (1..=vals.len() as i64).collect(),
        columns: vec![ChunkColumn::Compact(vals)],
        field_names: vec![crate::auth::OWNER_FIELD.to_string()],
    };
    let ss = |s: &str| crate::storage::pks_backend::CompactValue::SmallStr(pks_common::value::SmallStr::new(s).unwrap());
    let c = mk(vec![ss("alice"), crate::storage::pks_backend::CompactValue::String("bob".into())]);
    let pruned = owner_prune_chunk(c, &["alice".to_string(), "bob".to_string()]).unwrap();
    assert_eq!(pruned.num_rows(), 2, "SmallStr/String 双形态命中");

    // Null owner + alice 部分命中：Compact 变体同样不在 prune 覆盖面 → Err
    let c = mk(vec![crate::storage::pks_backend::CompactValue::Null, ss("alice")]);
    assert!(owner_prune_chunk(c, &["alice".to_string()]).is_err(), "部分命中 Err（fail-closed）");

    let c = mk(vec![crate::storage::pks_backend::CompactValue::I64(5)]);
    assert!(owner_prune_chunk(c, &["alice".to_string()]).is_err(), "非字符串 owner Err");
}

#[test]
fn owner_prune_unsupported_variant_err() {
    // owner 列是 I64 变体：结构异常 → Err（fail-closed，不放行）
    let c = ColumnarChunk {
        keys: vec![1],
        columns: vec![ChunkColumn::I64 { values: vec![1], nulls: NullMask::new(vec![false]) }],
        field_names: vec![crate::auth::OWNER_FIELD.to_string()],
    };
    assert!(owner_prune_chunk(c, &["alice".to_string()]).is_err());
}

// ── partition_statistics（Chunks 源 Exact 口径）──

#[test]
fn statistics_chunks_exact_per_partition_and_total() {
    let exec = PksScanExec::new(
        vec![i64_chunk(3), i64_chunk(5)],
        id_v_fields(),
        schema2(),
    );
    let total = exec.partition_statistics(None).unwrap();
    assert!(matches!(total.num_rows, Precision::Exact(8)), "总和 Exact(8)");
    let p0 = exec.partition_statistics(Some(0)).unwrap();
    assert!(matches!(p0.num_rows, Precision::Exact(3)));
}

#[test]
fn statistics_null_count_column_stats() {
    // I64 列 nulls = [false, true, false] → null_count Exact(1)
    let chunk = ColumnarChunk {
        keys: vec![1, 2, 3],
        columns: vec![
            ChunkColumn::I64 { values: vec![1, 0, 3], nulls: NullMask::new(vec![false, true, false]) },
        ],
        field_names: vec!["id".to_string()],
    };
    let schema = Arc::new(Schema::new(vec![Field::new("id", DataType::Int64, true)]));
    let exec = PksScanExec::new(vec![chunk], id_v_fields(), schema);
    let st = exec.partition_statistics(None).unwrap();
    assert!(matches!(
        st.column_statistics[0].null_count,
        Precision::Exact(1)
    ));
}

#[test]
fn metrics_set_available() {
    let exec = PksScanExec::new(vec![], id_v_fields(), schema2());
    assert!(exec.metrics().is_some(), "plan39 S12 可观测性挂载");
}

#[test]
fn display_shows_partition_count() {
    let exec = PksScanExec::new(
        vec![i64_chunk(1), i64_chunk(1)],
        id_v_fields(),
        schema2(),
    );
    let d = datafusion::physical_plan::displayable(&exec).one_line().to_string();
    assert!(d.contains("PksScanExec"), "{d}");
    assert!(d.contains("partitions=2"), "{d}");
}

// ── execute 契约 ──

#[tokio::test]
async fn execute_partition_out_of_bounds_err() {
    let exec = PksScanExec::new(vec![], id_v_fields(), schema2());
    let r = exec.execute(5, Arc::new(TaskContext::default()));
    assert!(r.is_err(), "分区越界 Err");
}

#[tokio::test]
async fn double_execute_same_partition_loud_error() {
    // take 所有权契约：同一 plan 实例重复 execute 同分区 = 响亮报错
    // （不静默空数据——防御性兜底）
    let exec = PksScanExec::new(vec![i64_chunk(2)], id_v_fields(), schema2());
    let ctx = Arc::new(TaskContext::default());
    let s1 = exec.execute(0, Arc::clone(&ctx)).expect("首次执行");
    drop(s1);
    let r = exec.execute(0, ctx);
    assert!(r.is_err(), "二次执行同分区必须 Err（take 语义）");
    assert!(format!("{}", r.err().unwrap()).contains("already consumed"));
}

#[tokio::test]
async fn empty_projection_row_count_pinned() {
    // 空投影（count(*)）：0 列 batch 行数必须钉住（否则 count 数出 0）
    let exec = PksScanExec::new(vec![i64_chunk(7)], Vec::<FieldDef>::new(), Arc::new(Schema::new(Vec::<Field>::new())));
    let mut stream = exec
        .execute(0, Arc::new(TaskContext::default()))
        .expect("execute");
    use futures::StreamExt;
    let mut last = None;
    while let Some(b) = stream.next().await {
        last = Some(b.expect("batch"));
    }
    let b = last.expect("至少一个 batch");
    assert_eq!(b.num_columns(), 0, "0 列");
    assert_eq!(b.num_rows(), 7, "row_count 钉住块行数");
}

#[tokio::test]
async fn eager_chunks_rows_roundtrip() {
    // eager 源主路径：chunk → batch 值往返
    let exec = PksScanExec::new(vec![i64_chunk(3)], id_v_fields(), schema2());
    let mut stream = exec
        .execute(0, Arc::new(TaskContext::default()))
        .expect("execute");
    use futures::StreamExt;
    let mut total = 0;
    let mut last_v = None;
    while let Some(b) = stream.next().await {
        let b = b.expect("batch");
        total += b.num_rows();
        let arr = b
            .column(1)
            .as_any()
            .downcast_ref::<Int64Array>()
            .expect("v 列 Int64");
        if arr.len() > 0 {
            last_v = Some(arr.value(arr.len() - 1));
        }
    }
    assert_eq!(total, 3);
    assert_eq!(last_v, Some(30), "v = id*10 尾值");
}
