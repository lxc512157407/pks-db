//! 剪枝能力「声明面活活性」端到端探针（2026-10-21）。
//!
//! **动机**：C-2 深化时探计划树发现 GIN 探测从未到达存储层——
//! `json_contains` / `jsonb_exists*` 是 ScalarFunction 形态，
//! `try_push_filter` 解析不出「列 op 字面量」三元组 → `supports_filters_pushdown`
//! 返 `Unsupported` → optimizer 把谓词挡在 `TableScan.filters` 之外。
//! **此前所有 GIN 测试都在存储层/识别层自造夹具，绕过了 pushdown 声明面**，
//! 于是整条链路的真实 SQL 面是死的而测试全绿。
//!
//! 本文件把这类「剪枝能力是否真活着」的验证口径固定下来：
//! **谓词必须从 SQL 进**，经 `supports_filters_pushdown` 声明 → optimizer 下推 →
//! `scan(filters)` → 存储层埋点，任何一段断链都会被本探针抓到。
//!
//! 覆盖两条剪枝链路：
//! - **ZoneMap 列级剪枝**（`build_range_hints` → `col_hints` → 块级 zone map 交空跳块）
//! - **JSON 键 GIN 倒排剪枝**（`build_inverted_index_selections` → `GinProbe`）
//!
//! 判据用**存储层真实计数器**（`zone_map_snapshot` / `gin_prune_snapshot`）而非
//! 计划树形态：计数器为 0 = 该剪枝在 SQL 面上从未生效（死链路），无论计划树
//! 长得多么像对的。

use datafusion::prelude::SessionContext;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use std::collections::HashMap;
use std::sync::Arc;

/// I64 主键 + v（zone map 剪枝面）+ data（GIN 面）。
fn entity() -> EntityDef {
    EntityDef {
        table_name: "prune_probe".into(),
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
                zone_map: true,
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

/// 4096 行落块：`v = id`（与 PK 同序，便于对拍），`data` 偶数行 `{"a":1}`
/// /奇数行 `{"b":1}`（键空间对半分）。
///
/// ⚠️ 夹具纪律：键空间与**真值**必须同时成立。GIN 只做必要条件剪枝（按「键 a
/// 是否存在」），FilterExec 兜底终判。若真值侧不自洽（如写成 `{"a": i}` 再用
/// `{"a":1}` 查），剪枝计数照样漂亮（2048/2048）但真实结果是 0 行——
/// 只断言剪枝计数会漏检，必须同时断言结果行数。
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
        let mut row = HashMap::new();
        row.insert("id".to_string(), serde_json::json!(i));
        row.insert("v".to_string(), serde_json::json!(i));
        row.insert("data".to_string(), data);
        b.insert("prune_probe", i, row).unwrap();
    }
    // 落块是剪枝的前提（未旋转 = 全在热区，无块可剪）。判据用
    // is_globally_pk_sorted——rotate 返回值不是块数，当断言依据会误判。
    b.rotate_hot_to_cold_force("prune_probe").unwrap();
    assert!(
        b.is_globally_pk_sorted("prune_probe"),
        "rotate 后应有落盘块（剪枝前提）"
    );
    (b, dir)
}

fn context(b: pks_storage::pax_backend::PaxBackend) -> SessionContext {
    let ctx = SessionContext::new();
    // `@>` / `?|` 操作符的改写产物 = provider 识别层认的 UDF 形态
    crate::context::PksSessionContext::register_custom_functions(&ctx);
    let storage: Arc<dyn StorageBackend> = Arc::new(b);
    let provider =
        crate::pks_provider::PksTableProvider::new(storage, "prune_probe", Arc::new(entity()));
    ctx.register_table("prune_probe", Arc::new(provider)).unwrap();
    ctx
}

/// 执行 SQL 并返回 `(行数, zone 剪枝计数, gin 剪枝计数)`。
///
/// 三个计数器都在**执行前重置、执行后读取**——快照是全局的，串扰会误判。
async fn probe(ctx: &SessionContext, sql: &str) -> (usize, (u64, u64), (u64, u64)) {
    pks_storage::pax_backend::utils::zone_map_reset();
    pks_storage::pax_backend::utils::gin_prune_reset();
    let df = ctx.sql(sql).await.unwrap();
    let plan = df.create_physical_plan().await.unwrap();
    let batches =
        datafusion::physical_plan::collect(Arc::clone(&plan), ctx.task_ctx())
            .await
            .unwrap();
    let rows: usize = batches.iter().map(|b| b.num_rows()).sum();
    (
        rows,
        pks_storage::pax_backend::utils::zone_map_snapshot(),
        pks_storage::pax_backend::utils::gin_prune_snapshot(),
    )
}

/// ZoneMap 列级剪枝：范围谓词必须真在 SQL 面上跳块。
///
/// 断链症状：`skipped == 0` ——谓词被`Unsupported` 挡在 `TableScan.filters` 外，
/// `build_range_hints` 收不到谓词 → 无 hint → 全块扫（读起来"结果正确"，
/// 因为 FilterExec 兜底，所以极易漏检）。
#[tokio::test]
async fn zone_map_pruning_alive_from_sql_predicate() {
    let (b, _d) = backend();
    let ctx = context(b);

    // 窄窗口（id 0..99）：应剪掉绝大多数块
    let (rows, (checked, skipped), _) =
        probe(&ctx, "SELECT id FROM prune_probe WHERE v >= 0 AND v < 100").await;
    assert_eq!(rows, 100, "窄窗口结果集正确（FilterExec 兜底终判）");
    assert!(checked > 0, "zone 剪枝从未被检查（谓词压根没进 scan）");
    assert!(
        skipped > 0,
        "⚠️zone_map 剪枝在 SQL 面上是死的（checked={checked} skipped={skipped}）——\
谓词多半被 supports_filters_pushdown 挡在 TableScan.filters 外"
    );

    // 宽窗口（覆盖全表）：几乎无可剪，但 checked 仍应 > 0（判据面在跑）
    let (rows, (checked2, _), _) =
        probe(&ctx, "SELECT id FROM prune_probe WHERE v >= 0").await;
    assert_eq!(rows, 4096, "全量窗口结果集正确");
    assert!(checked2 > 0, "全量窗口也应走 zone 检查面");
}

/// JSON 键 GIN 倒排剪枝：包含谓词必须真在 SQL 面上剪行。
///
/// 这是 C-2 断链的回归锚——修复前 `gin_prune_snapshot` 恒 `(0,0)`。
#[tokio::test]
async fn gin_pruning_alive_from_sql_predicate() {
    let (b, _d) = backend();
    let ctx = context(b);

    let (rows, _, (cand, pruned)) =
        probe(
            &ctx,
            "SELECT id FROM prune_probe WHERE json_contains(data, '{\"a\":1}')",
        )
        .await;
    assert_eq!(rows, 2048, "半键命中 = 偶数行 2048");
    assert!(
        cand > 0 && pruned > 0,
        "⚠️GIN 剪枝在 SQL 面上是死的（cand={cand} pruned={pruned}）——\
json_contains 是 ScalarFunction 形态，try_push_filter 解析不出就会返 Unsupported"
    );
    assert_eq!(cand, 4096, "参与判定的行 = 全表");
    assert_eq!(pruned, 2048, "剪掉 = 奇数行 2048");

    // 键空间全覆盖（`|?`）→ 零剪枝，但判据面仍在跑（区分"没剪"与"没接"）
    let (rows, _, (cand2, pruned2)) = probe(
        &ctx,
        "SELECT id FROM prune_probe WHERE jsonb_exists_any(data, '[\"a\",\"b\"]')",
    )
    .await;
    assert_eq!(rows, 4096, "全覆盖 = 全量行");
    assert_eq!(cand2, 4096, "判据面仍在跑");
    assert_eq!(pruned2, 0, "全覆盖 = 零剪枝");
}

/// 负向锚：无剪枝谓词时两类计数器都必须是 0。
///
/// 防「探针自身制造剪枝」——若无谓词也能测出非零计数，说明计数器被别的
/// 查询污染（快照是全局的），本文件的正向断言全部不可信。
#[tokio::test]
async fn no_predicate_means_no_pruning_counters() {
    let (b, _d) = backend();
    let ctx = context(b);

    let (rows, (checked, skipped), (cand, pruned)) =
        probe(&ctx, "SELECT id FROM prune_probe").await;
    assert_eq!(rows, 4096, "全量");
    assert_eq!((checked, skipped), (0, 0), "无谓词不应有 zone 剪枝计数");
    assert_eq!((cand, pruned), (0, 0), "无谓词不应有 GIN 剪枝计数");
}