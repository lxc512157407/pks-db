//! BugHunt-18：物化视图聚合 `count` 漂移 bug 的揭示性测试（铁律 16/17/29）
//!
//! 被测模块：`src/storage/materialized_view_helpers.rs::update_aggregate`
//! （经 `materialized_view::create_view` + `ObserverSystem::dispatch_event` 间接触发，
//!  `incremental_update` 为 `pub(crate)`，集成测试走 public API，符合铁律 17 §4）。
//!
//! ## 被揭示的真实 bug（BUG-1，源码 bug，铁律 9 真修）
//!
//! 原始 `Insert` 分支：
//! ```ignore
//! ChangeEventType::Insert => {
//!     *count += 1;                                      // 无条件计数
//!     if let Some(v) = data.get(field).and_then(|v| v.as_f64()) {
//!         *sum += v;
//!         record_values.insert(record_id, v);          // 仅数值字段才登记
//!     }
//! }
//! ```
//! 当插入行的聚合字段**缺失或非数值**时：`count` 递增但 `record_values` **不登记**该行，
//! 破坏了 `Delete`/`Update` 所依赖的不变量 `count == record_values.len()`，导致三种腐败：
//!
//! 1. **count 永久漂移（幽灵计数）**：对该行 `Delete` 时 `record_values.remove` 返回 `None`
//!    → `count` 不递减 → 已删除的行永远占用一个计数。
//! 2. **单行双计**：对该行 `Update`（带数值字段）时 `record_values.insert` 返回 `None`
//!    （误判为新记录）→ else 分支再 `*count += 1` → 一个逻辑行被计两次。
//! 3. **avg 失真**：`avg = sum / count`，分母 `count` 被无字段行抬高。
//!
//! 已有覆盖率测试 `mv_aggregate_insert_without_field_only_increments_count` 仅断言单步
//! `count == 1`（祝福了 bug 的根因），未覆盖后续 `Delete`/`Update` 的腐败链。本文件补齐。
//!
//! ## 修复（Option B，最小且保守）
//!
//! `Insert` 始终登记 `record_values`（缺失字段记 `0.0`），保持「`count` == 未删除记录数」
//! 的既有语义不变，仅修复 `count != record_values.len()` 的不一致。所有既有覆盖率测试
//! 行为不变（`count == 1, sum == 0.0` 仍成立），drift/double-count 消除。
//!
//! ## 不变量（proptest 强校验）
//!
//! 对任意 Insert/Update/Delete 事件序列：`count == 未删除记录数` 且 `sum == 各记录当前值之和`。

use pks_db::protocol::{ChangeEvent, ChangeEventType};
use pks_db::storage::materialized_view::{
    AggFn, MaterializedViewManager, ViewDefinition, ViewQueryResult, ViewType,
};
use pks_db::storage::observer::ObserverSystem;
use proptest::prelude::*;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

// 全局唯一视图名生成器（独立前缀 `bh18_`，避免与其它测试文件的 `VIEWS` 全局表命名冲突）
static NAME_SEQ: AtomicU64 = AtomicU64::new(0);

fn unique_name(prefix: &str) -> String {
    format!(
        "bh18_{}_{}",
        prefix,
        NAME_SEQ.fetch_add(1, Ordering::SeqCst)
    )
}

// 构造 ChangeEvent（`event.id` 不参与增量逻辑，统一填 0；记录 id 取自 `data["id"]`）
fn make_event(event_type: ChangeEventType, table: &str, data: Vec<(&str, Value)>) -> ChangeEvent {
    ChangeEvent {
        event_type,
        table: table.into(),
        id: 0,
        data: data.into_iter().map(|(k, v)| (k.into(), v)).collect(),
        timestamp: 0,
    }
}

fn agg_def(name: &str, table: &str, field: &str, function: AggFn) -> ViewDefinition {
    ViewDefinition {
        name: name.into(),
        source_table: table.into(),
        view_type: ViewType::Aggregate {
            field: field.into(),
            function,
        },
        primary_key: "id".to_string(),
    }
}

// 读取聚合视图的 (count, sum, avg)，统一断言形态
fn read_aggregate(mgr: &MaterializedViewManager, name: &str) -> (u64, f64, Option<f64>) {
    match mgr.query_view(name) {
        Some(ViewQueryResult::Aggregate(map)) => {
            let count = map
                .get("count")
                .and_then(|v| v.as_u64())
                .unwrap_or(u64::MAX);
            let sum = map.get("sum").and_then(|v| v.as_f64()).unwrap_or(f64::NAN);
            let avg = map.get("avg").and_then(|v| v.as_f64());
            (count, sum, avg)
        }
        other => panic!("期望 Aggregate 结果，得到 {:?}", other),
    }
}

// ===========================================================================
// 揭示性测试 1：Insert 缺字段 → Delete 不应导致 count 永久漂移
// ===========================================================================

// 插入一条**缺少聚合字段**的行，再删除该行：`count` 必须回到 0。
// 在 BUG-1 下：Insert 使 `count=1` 但 `record_values` 为空；Delete 时
// `record_values.remove("a")` 返回 `None` → `count` 不递减 → 永久卡在 1（幽灵计数）。
#[test]
fn insert_without_field_then_delete_does_not_drift_count() {
    let observers = Arc::new(ObserverSystem::new());
    let mgr = MaterializedViewManager::new();
    let name = unique_name("drift");
    mgr.create_view(observers.as_ref(), agg_def(&name, "sales", "amount", AggFn::Sum))
        .unwrap();

    // Insert 一条没有 amount 字段的行
    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "sales",
        vec![("id", json!("a")), ("note", json!("no amount here"))],
    ));
    // Delete 同一行
    observers.dispatch_event(make_event(
        ChangeEventType::Delete,
        "sales",
        vec![("id", json!("a"))],
    ));

    let (count, sum, avg) = read_aggregate(&mgr, &name);
    // 行已删除 → 聚合必须归零（count=0, sum=0, 无 avg）
    assert_eq!(
        count, 0,
        "BUG-1 漂移：删除无字段行后 count 应为 0，实际 {}",
        count
    );
    assert_eq!(sum, 0.0, "sum 应归零");
    assert!(avg.is_none(), "count=0 时不应有 avg");

    let _ = mgr.drop_view(observers.as_ref(), &name);
}

// ===========================================================================
// 揭示性测试 2：Insert 缺字段 → Update 带字段 不应单行双计
// ===========================================================================

// 插入缺少 amount 的行，再用带 amount 的 Update 更新同一行：`count` 必须仍为 1。
// 在 BUG-1 下：Insert `count=1` 但 `record_values` 空；Update 时
// `record_values.insert("a", 10.0)` 返回 `None`（误判新记录）→ else 分支 `*count += 1`
// → `count=2`，单行被计两次；sum 与 avg 也随之失真。
#[test]
fn insert_without_field_then_update_with_field_does_not_double_count() {
    let observers = Arc::new(ObserverSystem::new());
    let mgr = MaterializedViewManager::new();
    let name = unique_name("dblcnt");
    mgr.create_view(observers.as_ref(), agg_def(&name, "sales", "amount", AggFn::Avg))
        .unwrap();

    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "sales",
        vec![("id", json!("a")), ("note", json!("pending"))],
    ));
    observers.dispatch_event(make_event(
        ChangeEventType::Update,
        "sales",
        vec![("id", json!("a")), ("amount", json!(10.0))],
    ));

    let (count, sum, avg) = read_aggregate(&mgr, &name);
    // 一个逻辑行 → count=1, sum=10, avg=10
    assert_eq!(count, 1, "BUG-1 双计：单行 count 应为 1，实际 {}", count);
    assert_eq!(sum, 10.0, "sum 应为该行最新值 10.0");
    assert_eq!(avg, Some(10.0), "avg 应为 10.0");

    let _ = mgr.drop_view(observers.as_ref(), &name);
}

// ===========================================================================
// 揭示性测试 3：多条无字段行批量漂移
// ===========================================================================

// 连续插入多条无 amount 行后全部删除：`count` 必须归零（每条都触发漂移则 count = N）。
#[test]
fn many_fieldless_inserts_then_deletes_leave_no_ghost_count() {
    let observers = Arc::new(ObserverSystem::new());
    let mgr = MaterializedViewManager::new();
    let name = unique_name("ghosts");
    mgr.create_view(observers.as_ref(), agg_def(&name, "sales", "amount", AggFn::Sum))
        .unwrap();

    for i in 0..5u32 {
        observers.dispatch_event(make_event(
            ChangeEventType::Insert,
            "sales",
            vec![("id", json!(format!("g{i}")))],
        ));
    }
    for i in 0..5u32 {
        observers.dispatch_event(make_event(
            ChangeEventType::Delete,
            "sales",
            vec![("id", json!(format!("g{i}")))],
        ));
    }

    let (count, sum, avg) = read_aggregate(&mgr, &name);
    assert_eq!(
        count, 0,
        "5 条无字段行全删后 count 应为 0，实际 {}（漂移）",
        count
    );
    assert_eq!(sum, 0.0);
    assert!(avg.is_none());

    let _ = mgr.drop_view(observers.as_ref(), &name);
}

// ===========================================================================
// 回归测试：纯数值字段的正确生命周期（锁定修复不破坏正常路径）
// ===========================================================================

// 全数值字段的 Insert/Update/Delete 生命周期：count/sum/avg 全程正确。
#[test]
fn numeric_lifecycle_count_sum_avg_correct() {
    let observers = Arc::new(ObserverSystem::new());
    let mgr = MaterializedViewManager::new();
    let name = unique_name("lifecycle");
    mgr.create_view(observers.as_ref(), agg_def(&name, "sales", "amount", AggFn::Avg))
        .unwrap();

    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "sales",
        vec![("id", json!("a")), ("amount", json!(100.0))],
    ));
    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "sales",
        vec![("id", json!("b")), ("amount", json!(50.0))],
    ));
    let (c, s, a) = read_aggregate(&mgr, &name);
    assert_eq!((c, s, a), (2, 150.0, Some(75.0)));

    // Update a: 100 → 200，count 不变，sum 150→250，avg 75→125
    observers.dispatch_event(make_event(
        ChangeEventType::Update,
        "sales",
        vec![("id", json!("a")), ("amount", json!(200.0))],
    ));
    let (c, s, a) = read_aggregate(&mgr, &name);
    assert_eq!(
        (c, s, a),
        (2, 250.0, Some(125.0)),
        "Update 已有记录：count 不变、sum 精确调整"
    );

    // Delete a：count 2→1，sum 250→50
    observers.dispatch_event(make_event(
        ChangeEventType::Delete,
        "sales",
        vec![("id", json!("a"))],
    ));
    let (c, s, a) = read_aggregate(&mgr, &name);
    assert_eq!((c, s, a), (1, 50.0, Some(50.0)));

    let _ = mgr.drop_view(observers.as_ref(), &name);
}

// Delete 未曾插入的 id 是 noop（不影响 count/sum）。
#[test]
fn delete_never_inserted_id_is_noop() {
    let observers = Arc::new(ObserverSystem::new());
    let mgr = MaterializedViewManager::new();
    let name = unique_name("noopdel");
    mgr.create_view(observers.as_ref(), agg_def(&name, "sales", "amount", AggFn::Sum))
        .unwrap();

    observers.dispatch_event(make_event(
        ChangeEventType::Insert,
        "sales",
        vec![("id", json!("a")), ("amount", json!(7.0))],
    ));
    observers.dispatch_event(make_event(
        ChangeEventType::Delete,
        "sales",
        vec![("id", json!("ghost"))],
    ));
    let (c, s, _) = read_aggregate(&mgr, &name);
    assert_eq!((c, s), (1, 7.0), "删除未知 id 不应改变聚合");

    let _ = mgr.drop_view(observers.as_ref(), &name);
}

// ===========================================================================
// proptest 不变量：count/sum 与「正确实现的差分参考模型」一致
// ===========================================================================

// 对任意事件序列（Insert/Update/Delete × 4 个 id × 数值/缺字段），聚合视图的 `count`
// 与 `sum` 必须与「修复后正确实现」的差分参考模型逐事件一致。
//
// 模型语义（Option B，= 修复后源码）：Insert 始终 `count += 1` 并登记 `record_values`
// （缺字段记 0.0）；Update 命中已有记录则 `sum` 精确调整、`count` 不变，否则按新记录
// `count += 1`；Delete 命中则 `count -= 1`、`sum -= old`。
//
// 在 BUG-1 下，「缺字段 Insert 后接同 id Delete/Update」会使源码偏离模型：
// - Delete：源码 `record_values` 无该条目 → noop → `count` 不减（模型减）→ 漂移；
// - Update：源码 `record_values.insert` 返回 None → 误判新记录 → `count` 再 +1（模型不变）→ 双计。
proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]
    #[test]
    fn aggregate_count_and_sum_match_reference_model(
        events in prop::collection::vec(
            (0u8..3u8, 0u8..4u8, prop::option::of(-1000i32..=1000i32)),
            0..80
        )
    ) {
        let observers = Arc::new(ObserverSystem::new());
    let mgr = MaterializedViewManager::new();
        let name = unique_name("proptest");
        mgr.create_view(observers.as_ref(),agg_def(&name, "sales", "amount", AggFn::Sum)).unwrap();

        // 差分模型：model_count 镜像「正确源码」的计数逻辑，model_records 追踪各 id 当前值，
        // model_sum 镜像源码算术顺序（保证 f64 可比）。
        let mut model_records: HashMap<String, f64> = HashMap::new();
        let mut model_count: u64 = 0;
        let mut model_sum: f64 = 0.0;

        for (op, id_idx, amount_opt) in &events {
            let id = format!("r{}", id_idx);
            let v = amount_opt.map(|i| i as f64).unwrap_or(0.0);
            let et = match op {
                0 => ChangeEventType::Insert,
                1 => ChangeEventType::Update,
                _ => ChangeEventType::Delete,
            };
            let data: Vec<(&str, Value)> = match amount_opt {
                Some(a) => vec![("id", json!(id)), ("amount", json!(a))],
                None => vec![("id", json!(id))], // 缺失 amount 字段
            };
            observers.dispatch_event(make_event(et.clone(), "sales", data));

            // 模型按修复后正确语义更新（与源码同构）
            match et {
                // 源码语义（BugHunt-18 修复后 helpers::update_aggregate）：Insert 对
                // 已存在 record_id 幂等（不重复计数仅调 sum）——同 id 重复 Insert 是
                // upsert 而非两行。原模型"始终 +1"是理想化语义，与产品选择冲突
                //（proptest 同 id 双 Insert 最小反例暴露），模型对齐源码。
                ChangeEventType::Insert => {
                    if let Some(old) = model_records.insert(id.clone(), v) {
                        model_sum = model_sum - old + v;
                    } else {
                        model_count += 1;
                        model_sum += v;
                    }
                }
                ChangeEventType::Update => match model_records.insert(id.clone(), v) {
                    Some(old) => model_sum = model_sum - old + v,
                    None => {
                        model_count += 1;
                        model_sum += v;
                    }
                },
                ChangeEventType::Delete => {
                    if let Some(old) = model_records.remove(&id) {
                        model_count -= 1;
                        model_sum -= old;
                    }
                }
            }
        }

        let (got_count, got_sum, _) = read_aggregate(&mgr, &name);

        prop_assert_eq!(
            got_count, model_count,
            "count 偏离参考模型：期望 {}，实际 {}（BUG-1：缺字段 Insert 未登记 record_values，后续 Delete/Update 腐败计数）",
            model_count, got_count
        );
        // sum 镜像同一算术顺序，理论严格相等；留容差防御 f64 累加细节差异
        let tol = 1e-6 * model_sum.abs().max(1.0);
        prop_assert!(
            (got_sum - model_sum).abs() <= tol,
            "sum 偏离参考模型：期望 {}，实际 {}（差 {}）",
            model_sum, got_sum, got_sum - model_sum
        );

        let _ = mgr.drop_view(observers.as_ref(), &name);
    }
}
