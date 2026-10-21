use super::*;
use datafusion::arrow::datatypes::{DataType, Field, Schema};
use datafusion::common::config::ConfigOptions;
use datafusion::physical_plan::ExecutionPlan;
use datafusion::physical_plan::filter_pushdown::PushedDown;
use pks_common::storage_backend::ColumnarChunk;
use std::sync::Arc;

fn schema1() -> SchemaRef {
    Arc::new(Schema::new(vec![Field::new("id", DataType::Int64, false)]))
}

fn id_field() -> FieldDef {
    FieldDef {
        name: "id".into(),
        field_type: pks_common::entity::FieldType::I64,
        primary_key: true,
        ..Default::default()
    }
}

fn exec() -> Arc<PksScanExec> {
    Arc::new(PksScanExec::new(
        vec![ColumnarChunk {
            keys: vec![1],
            columns: vec![],
            field_names: vec!["id".to_string()],
        }],
        vec![id_field()],
        schema1(),
    ))
}

#[test]
fn gather_filters_reports_all_unsupported() {
    // PksScanExec 是叶子：parent_filters 一律报 unsupported（FilterExec 兜底）
    let exec = exec();
    let cfg = ConfigOptions::new();
    let filters: Vec<Arc<dyn datafusion::physical_expr::PhysicalExpr>> = vec![
        datafusion::physical_plan::expressions::lit(datafusion::scalar::ScalarValue::Int64(
            Some(1),
        )),
    ];
    let desc = exec
        .gather_filters_for_pushdown(
            datafusion::physical_plan::filter_pushdown::FilterPushdownPhase::Pre,
            filters,
            &cfg,
        )
        .expect("gather 协议返回");
    // 叶子单 child：唯一 child 的 parent_filters 全报 No
    //（公开访问器 parent_filters() → Vec<Vec<PushedDownPredicate>>）
    // scan 的 children() 与构造入参一致（new 不挂 child → 空）：
    // all_unsupported 按 children.len() 展开 → 无 child 时描述为空 vec。
    // 协议事实：parent_filters 是"每 child 每谓词"的矩阵，无 child 即无行。
    let per_child = desc.parent_filters();
    assert!(
        per_child.iter().all(|row| {
            row.iter().all(|pd| matches!(pd.discriminant, PushedDown::No))
        }),
        "有 child 行内必须全 No（chunk_live_rows 自行下推）"
    );
    assert_eq!(
        per_child.len(),
        exec.children().len(),
        "描述行数与 children 数一致（本构造为 0）"
    );
}

#[test]
fn handle_child_pushdown_without_dyn_filters_passthrough() {
    // env 未开（默认）：动态过滤挂载关闭 → all_unsupported 直通
    let exec = exec();
    let cfg = ConfigOptions::new();
    // 普通（非动态）parent filter：downcast 不出 DynamicFilter → dyn_filters 空
    let child_result = datafusion::physical_plan::filter_pushdown::ChildPushdownResult {
        parent_filters: vec![datafusion::physical_plan::filter_pushdown::ChildFilterPushdownResult {
            filter: datafusion::physical_plan::expressions::lit(
                datafusion::scalar::ScalarValue::Int64(Some(1)),
            ),
            child_results: vec![PushedDown::No],
        }],
        self_filters: vec![],
    };
    let prop = exec
        .handle_child_pushdown_result(
            datafusion::physical_plan::filter_pushdown::FilterPushdownPhase::Pre,
            child_result,
            &cfg,
        )
        .expect("handle 协议返回");
    assert!(
        prop.updated_node.is_none(),
        "普通 filter 不挂载：节点不替换（env 门默认关）"
    );
}

#[test]
fn apply_expressions_walks_without_dyn_filters() {
    use datafusion::common::tree_node::TreeNodeRecursion;
    let exec = exec();
    let visited = std::cell::Cell::new(0usize);
    let rec = exec
        .apply_expressions(&mut |_e| {
            visited.set(visited.get() + 1);
            Ok(TreeNodeRecursion::Continue)
        })
        .expect("apply_expressions 遍历");
    assert_eq!(rec, TreeNodeRecursion::Continue);
    assert_eq!(visited.get(), 0, "默认构造无 dyn filters：表达式集为空");
}

// ── 补测：Debug/with_new_children/evaluate 失败放行/Streaming 全链 ──
// （本模块无 deep_tests 的 helper，本地重定义最小构造）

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

fn i64_chunk(n: i64) -> ColumnarChunk {
    use pks_common::storage_backend::{ChunkColumn as CC, NullMask};
    ColumnarChunk {
        keys: (1..=n).collect(),
        columns: vec![
            CC::I64 { values: (1..=n).collect(), nulls: NullMask::new(vec![false; n as usize]) },
            CC::I64 { values: (1..=n).map(|i| i * 10).collect(), nulls: NullMask::new(vec![false; n as usize]) },
        ],
        field_names: vec!["id".to_string(), "v".to_string()],
    }
}

fn batch_123() -> RecordBatch {
    use datafusion::arrow::array::Int64Array;
    RecordBatch::try_new(
        schema1(),
        vec![Arc::new(Int64Array::from(vec![1, 2, 3]))],
    )
    .unwrap()
}

#[test]
fn debug_fmt_shows_partitions() {
    let exec = PksScanExec::new(vec![i64_chunk(1), i64_chunk(1)], id_v_fields(), schema2());
    let d = format!("{:?}", exec);
    assert!(d.contains("PksScanExec"), "{d}");
    assert!(d.contains("partitions: 2"), "Debug 格式 partitions: N —— {d}");
}

#[test]
fn with_new_children_returns_self() {
    let exec = PksScanExec::new(vec![i64_chunk(2)], id_v_fields(), schema2());
    let node: Arc<dyn ExecutionPlan> = Arc::new(exec);
    let out = node.clone().with_new_children(Vec::new()).unwrap();
    assert_eq!(out.name(), node.name(), "叶子节点原样返回");
    assert!(out.children().is_empty());
}

#[test]
fn dyn_filter_expr_error_passthrough() {
    // evaluate 失败（列不存在）→ 保守放行（FilterExec 权威兜底）
    let f: Arc<dyn datafusion::physical_expr::PhysicalExpr> = Arc::new(
        datafusion::physical_expr::expressions::Column::new("nope".into(), 99),
    );
    let out = PksScanExec::apply_dyn_filters(&[f], batch_123());
    assert_eq!(out.num_rows(), 3, "求值失败保守放行");
}

/// 写临时 .pax 文件并打开 LazyChunkStream（plan37 流式源）。
fn make_lazy_stream(path: &std::path::Path, total: i64) -> Arc<crate::storage::pks_backend::pax_lazy_stream::LazyChunkStream> {
    use pks_storage::pax_backend::utils::pax_lazy::LazyPaxSource;
    use pks_storage::pax_backend::utils::pax_stream::PaxStreamTableWriter;
    use pks_storage::pax_backend::utils::CompressionAlgo;
    use std::collections::HashSet;

    let entity = crate::entity::EntityDef {
        table_name: "orders".into(),
        fields: id_v_fields(),
        ..Default::default()
    };
    let mut writer = PaxStreamTableWriter::create(
        path,
        &entity,
        total as u64,
        CompressionAlgo::Lz4,
        true,
    )
    .unwrap();
    for i in 0..total {
        let row = serde_json::json!({ "id": i, "v": i * 10 });
        writer.push_row(i, row).unwrap();
    }
    writer.finish().unwrap();

    let src = Arc::new(LazyPaxSource::open(path, &entity).unwrap());
    Arc::new(crate::storage::pks_backend::pax_lazy_stream::LazyChunkStream::new(
        src,
        None,
        entity,
        vec![],
        HashSet::new(),
        vec![],
        "scan_exec_cov".to_string(),
        false,
        Vec::new(), // BATCH-15 七期：col_hints（本测不涉及）
        vec![],     // C-2：gin_probes（本测不涉及）
    ))
}

#[tokio::test]
async fn new_streaming_execute_roundtrip_all_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scan_exec_stream.pax");
    const TOTAL: i64 = 500;
    let stream = make_lazy_stream(&path, TOTAL);

    let exec = PksScanExec::new_streaming(stream, id_v_fields(), schema2(), Vec::new());
    assert!(exec.partition_count() >= 1, "分区数下限 1");
    // 全分区消费合计 = 写入行数（跨分区不重不漏）
    let mut total_rows = 0usize;
    for p in 0..exec.partition_count() {
        let mut s = exec
            .execute(p, Arc::new(TaskContext::default()))
            .expect("execute 分区");
        use futures::StreamExt;
        while let Some(b) = s.next().await {
            total_rows += b.expect("batch").num_rows();
        }
    }
    assert_eq!(total_rows as i64, TOTAL, "流式消费行数守恒");
}

#[tokio::test]
async fn streaming_statistics_inexact_and_owner_chain() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scan_exec_stats.pax");
    let stream = make_lazy_stream(&path, 300);

    // with_owner_allowed(空) = 无归属约束（链式构造不改变行为）
    let exec = PksScanExec::new_streaming(stream, id_v_fields(), schema2(), Vec::new())
        .with_owner_allowed(Vec::new());
    // 全表统计：Streaming 源 Inexact(estimated_rows)
    use datafusion::common::stats::Precision as Prec;
    let total = exec.partition_statistics(None).unwrap();
    assert!(
        matches!(total.num_rows, Prec::Inexact(300)),
        "Streaming 总行数 Inexact(300)，实际 {:?}",
        total.num_rows
    );
    // 单分区：均摊 Inexact
    let p0 = exec.partition_statistics(Some(0)).unwrap();
    assert!(matches!(p0.num_rows, Prec::Inexact(_)), "单分区均摊 Inexact");
    // 执行仍正常（owner 白名单空 = None 直通）
    let mut s = exec
        .execute(0, Arc::new(TaskContext::default()))
        .expect("execute");
    use futures::StreamExt;
    let mut rows = 0;
    while let Some(b) = s.next().await {
        rows += b.expect("batch").num_rows();
    }
    assert_eq!(rows, 300, "owner 空=无约束，行数守恒");
}
