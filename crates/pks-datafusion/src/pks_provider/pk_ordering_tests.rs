//! plan61 P0.3-③：provider 声明输出有序 ⇒ 免 SortExec（2026-10-08）。
//!
//! 验证链：全局 PK 有序表（compaction 后布局）上 `ORDER BY pk` 的物理计划
//! 不含 SortExec（provider 的 `with_pk_ordering` 把 PK 升序声明进
//! EquivalenceProperties，优化器 enforce_sorting 阶段查等价类命中即消）；
//! 乱序表（跨批重叠未压实）不声明——SortExec 保留（宁可多排不可错序）。
//! 值正确性锚点：两种布局 ORDER BY 结果升序且键数正确。

use datafusion::physical_plan::displayable;
use datafusion::prelude::SessionContext;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use std::collections::HashMap;
use std::sync::Arc;

fn entity() -> EntityDef {
    EntityDef {
        table_name: "ord_case".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "v".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn backend() -> (pks_storage::pax_backend::PaxBackend, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let b = pks_storage::pax_backend::PaxBackend::new_with_wal(dir.path()).unwrap();
    b.create_table(&entity()).unwrap();
    (b, dir)
}

fn insert_keys(b: &pks_storage::pax_backend::PaxBackend, keys: &[i64]) {
    for &k in keys {
        let mut v = HashMap::new();
        // id 列值显式给（Row.key 只是物理主键，SQL 列面读的是 id 字段值——
        // 缺列即 Null→默认 0，ORDER BY id 语义就错了）
        v.insert("id".to_string(), serde_json::json!(k));
        v.insert("v".to_string(), serde_json::json!(k * 10));
        b.insert("ord_case", k, v).unwrap();
    }
}

/// 计划树里 SortExec 节点数。
async fn sort_exec_count(ctx: &SessionContext, sql: &str) -> usize {
    let df = ctx.sql(sql).await.unwrap();
    let plan = df.create_physical_plan().await.unwrap();
    displayable(plan.as_ref())
        .indent(true)
        .to_string()
        .matches("SortExec")
        .count()
}

fn register(
    ctx: &SessionContext,
    b: pks_storage::pax_backend::PaxBackend,
) {
    let storage: Arc<dyn StorageBackend> = Arc::new(b);
    let provider = crate::pks_provider::PksTableProvider::new(
        storage,
        "ord_case",
        Arc::new(entity()),
    );
    ctx.register_table("ord_case", Arc::new(provider)).unwrap();
}

async fn ordered_ids(ctx: &SessionContext) -> Vec<i64> {
    let rows = ctx
        .sql("SELECT id FROM ord_case ORDER BY id")
        .await
        .unwrap()
        .collect()
        .await
        .unwrap();
    rows[0]
        .column(0)
        .as_any()
        .downcast_ref::<datafusion::arrow::array::Int64Array>()
        .unwrap()
        .values()
        .to_vec()
}

#[tokio::test]
async fn pk_sorted_table_eliminates_sort_exec() {
    let (b, _d) = backend();
    // 有序表：单批 0..4096（开关默认 ON，rotate 全局排序切块）
    insert_keys(&b, &(0..4096).collect::<Vec<_>>());
    b.rotate_hot_to_cold("ord_case").unwrap();
    assert!(
        b.is_globally_pk_sorted("ord_case"),
        "单批有序写入 + rotate 后应全局有序"
    );

    let ctx = SessionContext::new();
    register(&ctx, b);

    // ORDER BY id：有序声明 ⇒ 0 个 SortExec
    let n_sorted = sort_exec_count(&ctx, "SELECT id, v FROM ord_case ORDER BY id").await;
    assert_eq!(n_sorted, 0, "有序表 ORDER BY pk 物理计划应免 SortExec");

    // 值锚点：结果确实升序
    let ids = ordered_ids(&ctx).await;
    assert_eq!(ids.len(), 4096);
    let bad: Vec<(i64, i64)> = ids
        .windows(2)
        .filter(|w| w[0] >= w[1])
        .map(|w| (w[0], w[1]))
        .take(5)
        .collect();
    assert!(
        bad.is_empty(),
        "ORDER BY 结果应严格升序，前几个逆序对：{bad:?}，首尾 {}..{}",
        ids.first().copied().unwrap_or(-1),
        ids.last().copied().unwrap_or(-1)
    );
}

#[tokio::test]
async fn overlapping_table_keeps_sort_exec() {
    let (b, _d) = backend();
    // 乱序表：开关 OFF + 乱序插入（乱序到达布局——无 sorted 块）
    b.set_sort_cold_flush_by_pk(false);
    let mut keys: Vec<i64> = (0..4096).collect();
    keys.reverse();
    insert_keys(&b, &keys);
    b.rotate_hot_to_cold("ord_case").unwrap();
    assert!(
        !b.is_globally_pk_sorted("ord_case"),
        "乱序布局应判非全局有序"
    );

    let ctx = SessionContext::new();
    register(&ctx, b);

    // 乱序表：不声明 ⇒ SortExec 保留（正确性兜底）
    let n_sorted = sort_exec_count(&ctx, "SELECT id, v FROM ord_case ORDER BY id").await;
    assert!(
        n_sorted >= 1,
        "乱序表 ORDER BY pk 必须保留 SortExec（n={n_sorted}）"
    );

    // 值锚点：结果仍正确
    let ids = ordered_ids(&ctx).await;
    assert_eq!(ids.len(), 4096, "全键集 4096");
    assert!(ids.windows(2).all(|w| w[0] < w[1]), "结果应严格升序");
}
