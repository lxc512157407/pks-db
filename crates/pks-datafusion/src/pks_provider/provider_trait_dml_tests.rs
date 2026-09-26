use super::*;
use crate::storage::pks_backend::StorageBackend as _;
use datafusion::common::stats::Precision;
use datafusion::prelude::SessionContext;
use pks_common::value::CompactValue;
use pks_storage::pax_backend::PaxBackend;

fn col_expr(name: &str) -> Expr {
    Expr::Column(datafusion::common::Column::from_name(name))
}
fn lit_i64(v: i64) -> Expr {
    Expr::Literal(ScalarValue::Int64(Some(v)), None)
}
fn bin(op: Operator, l: Expr, r: Expr) -> Expr {
    Expr::BinaryExpr(datafusion::logical_expr::BinaryExpr {
        left: Box::new(l),
        op,
        right: Box::new(r),
    })
}

fn dml_setup() -> (SessionContext, Arc<PksTableProvider>, Arc<dyn StorageBackend>) {
    let storage: Arc<dyn StorageBackend> = Arc::new(PaxBackend::new());
    let entity = Arc::new(EntityDef {
        table_name: "dm".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "v".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    });
    storage.create_table(&entity).unwrap();
    let p = Arc::new(PksTableProvider::new(storage.clone(), "dm", entity));
    let ctx = SessionContext::new();
    ctx.register_table("dm", p.clone() as Arc<dyn TableProvider>).unwrap();
    (ctx, p, storage)
}

/// DML 返回契约 = 单行 UInt64 "count" batch——行数恒 1，count 值在列里。
fn count_value(b: &RecordBatch) -> u64 {
    b.column(0)
        .as_any()
        .downcast_ref::<datafusion::arrow::array::UInt64Array>()
        .unwrap()
        .value(0)
}

/// seed 直写（replace_binary 走热区，count() 不可见；scan/delete 可见）
fn seed(s: &dyn StorageBackend) {
    for (k, v) in [(1i64, 10i64), (2, 20)] {
        s.replace_binary(
            "dm",
            k,
            &[CompactValue::I64(k), CompactValue::I64(v)],
        )
        .unwrap();
    }
}

#[test]
fn table_type_is_base() {
    let (_ctx, p, _s) = dml_setup();
    assert!(matches!(p.table_type(), TableType::Base));
}

#[test]
fn pushdown_exact_inexact_unsupported_matrix() {
    let (_ctx, p, _s) = dml_setup();
    // eager 表：eq 单列 = Exact（scan_filtered 真执行）
    let e_eq = bin(Operator::Eq, col_expr("id"), lit_i64(1));
    let r = p.supports_filters_pushdown(&[&e_eq]).unwrap();
    assert!(matches!(r[0], TableProviderFilterPushDown::Exact), "eager eq → Exact");
    // 范围 = Inexact（RangeHint 剪枝 + FilterExec 兜底）
    let e_gt = bin(Operator::Gt, col_expr("v"), lit_i64(5));
    let r = p.supports_filters_pushdown(&[&e_gt]).unwrap();
    assert!(matches!(r[0], TableProviderFilterPushDown::Inexact));
    // 不可解析（列 op 列）= Unsupported（谓词根本不进 scan）
    let e_cc = bin(Operator::Eq, col_expr("id"), col_expr("v"));
    let r = p.supports_filters_pushdown(&[&e_cc]).unwrap();
    assert!(matches!(r[0], TableProviderFilterPushDown::Unsupported));
    // 同列双 eq：合并丢条件 → 不得 Exact
    let r = p.supports_filters_pushdown(&[&e_eq, &e_eq]).unwrap();
    assert!(
        !matches!(r[0], TableProviderFilterPushDown::Exact),
        "同列多 op 的 $eq 声明 Exact 会丢过滤器（Q21 静默错误教训）"
    );
}

#[tokio::test]
async fn statistics_exact_when_unconstrained() {
    let (ctx, p, _s) = dml_setup();
    // SQL INSERT 走 provider.insert_into；count() 热区补偿已修，
    // replace_binary 直写行同样计入（回归见 pks-storage backend_count_hot_zone_tests）
    let mut df = ctx.sql("INSERT INTO dm VALUES (1, 10), (2, 20)").await.unwrap();
    let _ = df.collect().await.unwrap();
    let st = p.statistics().expect("statistics 有值");
    assert!(
        matches!(st.num_rows, Precision::Exact(2)),
        "无归属约束 → Exact 行数（CBO 用）"
    );
}

#[tokio::test]
async fn insert_into_via_sql_values() {
    let (ctx, _p, storage) = dml_setup();
    let mut df = ctx
        .sql("INSERT INTO dm VALUES (1, 10), (2, 20)")
        .await
        .expect("INSERT 计划");
    let _ = df.collect().await.expect("执行");
    assert_eq!(storage.count("dm").unwrap(), 2, "provider.insert_into 落库");
}

#[tokio::test]
async fn delete_from_expr_checked_row_level() {
    let (ctx, p, storage) = dml_setup();
    seed(storage.as_ref());
    let state = ctx.state();
    let filters = vec![bin(Operator::Eq, col_expr("id"), lit_i64(1))];
    let plan = p.delete_from(&state, filters).await.expect("DELETE");
    let batches = datafusion::physical_plan::collect(plan, state.task_ctx()).await.unwrap();
    assert_eq!(count_value(&batches[0]), 1, "count plan 报删 1 行");
    // scan 口径（count() 热区补偿已修，replace_binary 行对两口径均可见）
    assert_eq!(storage.scan("dm").unwrap().len(), 1, "剩 id=2");
}

#[tokio::test]
async fn delete_empty_filters_rejected_zero_rows() {
    // 第四刀回归锚：filters=[] 拒绝执行（防 optimizer 吞 WHERE 误删全表）
    let (ctx, p, storage) = dml_setup();
    seed(storage.as_ref());
    let state = ctx.state();
    let plan = p.delete_from(&state, vec![]).await.expect("不 panic，返回删 0 行");
    let batches = datafusion::physical_plan::collect(plan, state.task_ctx()).await.unwrap();
    assert_eq!(count_value(&batches[0]), 0, "count 值 = 0（单行 batch，值才是计数）");
    assert_eq!(storage.scan("dm").unwrap().len(), 2, "数据未动");
}

#[tokio::test]
async fn update_set_where_via_provider() {
    let (ctx, p, storage) = dml_setup();
    seed(storage.as_ref());
    let state = ctx.state();
    let assignments = vec![("v".to_string(), lit_i64(99))];
    let filters = vec![bin(Operator::Eq, col_expr("id"), lit_i64(2))];
    let plan = p.update(&state, assignments, filters).await.expect("UPDATE");
    let batches = datafusion::physical_plan::collect(plan, state.task_ctx()).await.unwrap();
    assert_eq!(count_value(&batches[0]), 1, "updated=1");
    // 值验证：id=2 的 v → 99
    let rows = storage.scan("dm").unwrap();
    let v2 = rows
        .iter()
        .find(|r| r.values[0].to_json_value().as_i64() == Some(2))
        .map(|r| r.values[1].to_json_value().as_i64());
    assert_eq!(v2, Some(Some(99)));
}

#[tokio::test]
async fn truncate_clears_all() {
    let (ctx, p, storage) = dml_setup();
    seed(storage.as_ref());
    let state = ctx.state();
    let plan = p.truncate(&state).await.expect("TRUNCATE");
    let _ = datafusion::physical_plan::collect(plan, state.task_ctx()).await.unwrap();
    assert_eq!(storage.scan("dm").unwrap().len(), 0, "truncate 后 scan 空");
}

#[tokio::test]
async fn immutable_table_delete_forbidden() {
    // 不可变表第二层防御：__audit_log 系 DELETE 一律拒
    let storage: Arc<dyn StorageBackend> = Arc::new(PaxBackend::new());
    let entity = Arc::new(EntityDef {
        table_name: "__audit_log".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
        ],
        ..Default::default()
    });
    storage.create_table(&entity).unwrap();
    let p = PksTableProvider::new(storage, "__audit_log", entity);
    let ctx = SessionContext::new();
    let state = ctx.state();
    let r = p.delete_from(&state, vec![bin(Operator::Eq, col_expr("id"), lit_i64(1))]).await;
    assert!(r.is_err(), "不可变表 DELETE 拒");
    let r = p.truncate(&state).await;
    assert!(r.is_err(), "不可变表 TRUNCATE 拒");
}
