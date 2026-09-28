//! 查询计划 insta 快照测试（task #3：insta 扩面到查询计划模块）。
//!
//! 本文件把 `QueryPlanner::plan()` 的输出 `QueryPlan` 序列化为稳定 JSON 快照，
//! 锁定"请求 → 执行计划"的编译语义。任何会改变计划形状的计划器改动（fast_path
//! 判定、join_hops 推导、字段索引识别、fingerprint 公式）都会被本快照捕获，
//! 防止悄然回归——这正是原"诚实差距清单"里 insta 仅覆盖编解码面的长尾补强。
//!
//! 注意：`candidate_regions` 在 `region_mgr=None` 时恒为空（见 planner_core.rs
//! `prune_regions`），故快照与运行环境无关、完全确定性。

#![cfg(test)]

use crate::cache::PlanCache;
use crate::entity::{EntityDef, RelationGraph};
use crate::planner::{QueryPlan, QueryPlanner};
use crate::protocol::DsqpRequest;
use dashmap::DashMap;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn make_planner() -> QueryPlanner {
    // 每次新建独立 PlanCache，确保 plan() 走 miss 分支重新构建（不命中缓存）。
    let plan_cache = Arc::new(PlanCache::<serde_json::Value>::new(1024));
    let entity_graph: Arc<DashMap<String, EntityDef>> = Arc::new(DashMap::new());
    let relation_graph: Arc<RelationGraph> = Arc::new(RelationGraph::new());
    QueryPlanner::new(plan_cache, entity_graph, relation_graph)
}

fn select(table: &str, filters: HashMap<String, serde_json::Value>) -> DsqpRequest {
    DsqpRequest {
        table: table.to_string(),
        filters,
        ..Default::default() // operation 默认 = Select
    }
}

fn snapshot_plan(plan: &QueryPlan) -> String {
    // QueryPlan: Serialize + Debug 派生 → 稳定可读快照。
    serde_json::to_string_pretty(plan).expect("QueryPlan serializes")
}

#[test]
fn plan_single_table_equality_is_fast_path() {
    let planner = make_planner();
    // 正确的 filter 形状：按表名键控，值为字段条件对象。
    let mut filters = HashMap::new();
    filters.insert("users".to_string(), json!({ "id": 42 }));
    let plan = planner.plan(&select("users", filters), None);
    insta::assert_snapshot!("plan_single_table_equality", snapshot_plan(&plan));
}

#[test]
fn plan_single_table_disjunction_is_not_fast_path() {
    let planner = make_planner();
    // "$or" 复合条件 → is_fast_path 返回 false（planner_core.rs）。
    let mut filters = HashMap::new();
    filters.insert(
        "users".to_string(),
        json!({ "id": { "$or": [ { "eq": 1 }, { "eq": 2 } ] } }),
    );
    let plan = planner.plan(&select("users", filters), None);
    insta::assert_snapshot!("plan_single_table_disjunction", snapshot_plan(&plan));
}
