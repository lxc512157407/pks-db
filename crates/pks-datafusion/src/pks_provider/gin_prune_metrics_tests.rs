//! C-2 深化：GIN 倒排候选率 EXPLAIN ANALYZE 可见性（2026-10-21）。
//!
//! 验证链：包含谓词（`@>`）→ provider 识别 `InvertedIndexSelection` →
//! 挂 `PruningMetrics("gin_candidate_pruning")` → 执行后 metrics 集里读出
//! 「N total → M matched」（N = 参与必要条件判定的行，M = 进入下游的行）。
//!
//! 断言要点：
//! - 有包含谓词时指标**必须出现**且剪枝率 > 0（真剪了，不是 0/0 占位）；
//! - 无包含谓词时不挂该指标（不给无意义的 0 行噪声）；
//! - 指标值与谓词真值行数一致（候选率语义正确，不是拍脑袋常数）。

use datafusion::physical_plan::metrics::MetricValue;
use datafusion::prelude::SessionContext;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use std::collections::HashMap;
use std::sync::Arc;

fn entity() -> EntityDef {
    EntityDef {
        table_name: "gin_rate".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "data".into(),
                field_type: FieldType::Json,
                json_gin: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 4096 行：偶数行 {"a":1}、奇数行 {"b":1}（键空间对半分）。
///
/// ⚠️ 值取常量 1 而非 i：这样 `json_contains(data, '{"a":1}')` 的**键空间与真值
/// 同时成立**，必要条件剪掉的行确实等于 FilterExec 终判丢弃的行，候选率口径
/// 才对得上真值（若写成 {"a": i}，剪枝率照样好看但真值只有 i==1 一行）。
fn backend() -> (pks_storage::pax_backend::PaxBackend, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let b = pks_storage::pax_backend::PaxBackend::new_with_wal(dir.path()).unwrap();
    b.create_table(&entity()).unwrap();
    for i in 0..4096i64 {
        let data = if i % 2 == 0 {
            serde_json::json!({"a": 1})
        } else {
            serde_json::json!({"b": 1})
        };
        let mut v = HashMap::new();
        v.insert("id".to_string(), serde_json::json!(i));
        v.insert("data".to_string(), data);
        b.insert("gin_rate", i, v).unwrap();
    }
    // force：普通 rotate 有 is_table_hot 守卫会跳过（表刚写入=热），
    // 块不落 = GIN 剪枝无块可剪（剪枝率恒 0，测的就不是剪枝了）。
    // 判据用 is_globally_pk_sorted（rotate 返回值不是块数，勿当断言依据）。
    b.rotate_hot_to_cold_force("gin_rate").unwrap();
    assert!(
        b.is_globally_pk_sorted("gin_rate"),
        "rotate 后应有落盘块（剪枝前提）"
    );
    (b, dir)
}

fn register(ctx: &SessionContext, b: pks_storage::pax_backend::PaxBackend) {
    let storage: Arc<dyn StorageBackend> = Arc::new(b);
    let provider =
        crate::pks_provider::PksTableProvider::new(storage, "gin_rate", Arc::new(entity()));
    ctx.register_table("gin_rate", Arc::new(provider)).unwrap();
}

/// 执行计划后从 metrics 树读出 `gin_candidate_pruning` 的
/// `(pruned, matched)`；指标不存在返回 None。
///
/// 走 `create_physical_plan` + `collect(plan)`：同一 plan 实例先执行再读
/// metrics（`df.collect()` 会另建计划，读到的是未执行的新实例 = 空指标）。
async fn gin_prune_of(ctx: &SessionContext, sql: &str) -> Option<(usize, usize)> {
    let df = ctx.sql(sql).await.unwrap();
    let plan = df.create_physical_plan().await.unwrap();
    // lazy 流式路径的剪枝结算发生在流尽时 → 必须真正消费完
    let _ = datafusion::physical_plan::collect(Arc::clone(&plan), ctx.task_ctx())
        .await
        .unwrap();
    fn walk(plan: &Arc<dyn datafusion::physical_plan::ExecutionPlan>) -> Option<(usize, usize)> {
        if let Some(ms) = plan.metrics() {
            for m in ms.iter() {
                if let MetricValue::PruningMetrics { name, pruning_metrics } = m.value() {
                    if name == "gin_candidate_pruning" {
                        return Some((pruning_metrics.pruned(), pruning_metrics.matched()));
                    }
                }
            }
        }
        plan.children().into_iter().find_map(walk)
    }
    walk(&plan)
}

#[tokio::test]
async fn gin_candidate_pruning_visible_in_metrics() {
    let (b, _d) = backend();
    let ctx = SessionContext::new();
    // 注册 json UDF 面（`@>` 的改写产物 json_contains 就是 provider 识别层
    // 认的形态——见 pushdown_range::InvertedIndexKind::from_udf_name；
    // 裸 SessionContext 不认 `@>`/`?|` 操作符，故此处走函数面等价谓词）。
    crate::context::PksSessionContext::register_custom_functions(&ctx);
    register(&ctx, b);

    // json_contains(data, '{"a":1}') ≡ `@> '{"a":1}'`：必要条件剪掉奇数行
    let (pruned, matched) = gin_prune_of(
        &ctx,
        "SELECT id FROM gin_rate WHERE json_contains(data, '{\"a\":1}')",
    )
    .await
        .expect("含谓词查询应挂 gin_candidate_pruning 指标");
    assert_eq!(pruned + matched, 4096, "参与判定的行 = 全表 4096");
    assert_eq!(matched, 2048, "候选（进下游）= 偶数行 2048");
    assert_eq!(pruned, 2048, "剪掉 = 奇数行 2048");
    assert!(pruned > 0, "真剪了（剪枝率 > 0，不是 0/0 占位）");

    // 无包含谓词 → 不挂该指标（EXPLAIN 不出无意义的 0 行）
    assert!(
        gin_prune_of(&ctx, "SELECT id FROM gin_rate WHERE id > 5")
            .await
            .is_none(),
        "无包含谓词不应挂 GIN 候选率指标"
    );
}

#[tokio::test]
async fn gin_candidate_pruning_zero_when_all_rows_match() {
    let (b, _d) = backend();
    let ctx = SessionContext::new();
    crate::context::PksSessionContext::register_custom_functions(&ctx);
    register(&ctx, b);

    // jsonb_exists_any(data, '["a","b"]') ≡ `?|`：覆盖全键空间 → 无行可剪，
    // 指标在（谓词在场）但剪枝率 = 0
    let (pruned, matched) = gin_prune_of(
        &ctx,
        "SELECT id FROM gin_rate WHERE jsonb_exists_any(data, '[\"a\",\"b\"]')",
    )
    .await
    .expect("含谓词查询应挂 gin_candidate_pruning 指标");
    assert_eq!(pruned, 0, "键空间全覆盖 = 零剪枝");
    assert_eq!(matched, 4096, "全行进下游");
}