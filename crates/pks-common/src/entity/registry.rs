/// 实体注册表 — 实例级 API（替代原全局 ENTITY_GRAPH）
///
/// v0.6 变更（Plan 4 P4.R1 收尾）：
/// - 删除全局 `pub static ENTITY_GRAPH`，消除跨实例污染
/// - 所有公共函数改为显式接收 `&DashMap<String, EntityDef>` 参数
/// - 调用方（PksDb / DsqpExecutor）持有自己的 entity_graph 实例
use dashmap::DashMap;

use crate::entity::entity_def::EntityDef;
use crate::entity::graph::RelationGraph;

/// 注册实体定义，同时更新关系图（实例级）。
///
/// 调用方负责持有 `entity_graph` 和 `relation_graph` 的同源实例，
/// 确保同一 PksDb 的 schema 与 JOIN 图保持一致。
///
/// B86: 操作顺序——先 `entity_graph.insert`（DashMap 原子操作，不会失败），
/// 再 `relation_graph.register_entity`。确保 entity_graph 永远先落盘，
/// relation_graph 失败不会导致数据丢失。
pub fn register_entity(
    entity_graph: &DashMap<String, EntityDef>,
    relation_graph: &RelationGraph,
    def: EntityDef,
) {
    // 审计 11 🟠-1：原 insert→get→if let Some 在并发 remove 下 get 返回 None 会导致
    // relation_graph 静默跳过。改用 owned def 直接更新，消除 get 窗口；register/remove
    // 顺序对齐（都 relation_graph 先、entity_graph 后），使分歧方向一致可自愈。
    relation_graph.register_entity(&def);
    entity_graph.insert(def.table_name.clone(), def);
}

/// 根据表名获取实体定义（实例级）。
///
/// 返回 DashMap 的 `Ref`（持有读锁），调用方应在使用完毕后尽快释放，
/// 避免与写操作死锁。需要长生命周期时请显式 `.clone()`。
pub fn get_entity<'g>(
    entity_graph: &'g DashMap<String, EntityDef>,
    table: &str,
) -> Option<dashmap::mapref::one::Ref<'g, String, EntityDef>> {
    entity_graph.get(table)
}

/// 移除实体定义，同时清理关系图（实例级）。
pub fn remove_entity(
    entity_graph: &DashMap<String, EntityDef>,
    relation_graph: &RelationGraph,
    table: &str,
) {
    // 审计 11 🟠-1：与 register_entity 对齐顺序（relation_graph 先）
    relation_graph.remove_table(table);
    entity_graph.remove(table);
}

/// 清空所有实体定义（实例级）。
pub fn clear_entities(entity_graph: &DashMap<String, EntityDef>, relation_graph: &RelationGraph) {
    entity_graph.clear();
    relation_graph.clear();
}

/// 列出所有已注册的实体表名（实例级）。
pub fn list_entities(entity_graph: &DashMap<String, EntityDef>) -> Vec<String> {
    entity_graph.iter().map(|r| r.key().clone()).collect()
}


// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod registry_tests {
    use super::*;
    use crate::entity::EntityDef;
    use std::sync::Arc;
    use dashmap::DashMap;

    fn entity(name: &str) -> EntityDef {
        EntityDef {
            table_name: name.into(),
            ..Default::default()
        }
    }

    #[test]
    fn register_get_remove_cycle() {
        let graph = DashMap::new();
        let rg = Arc::new(RelationGraph::new());
        register_entity(&graph, &rg, entity("users"));
        assert!(get_entity(&graph, "users").is_some());
        assert_eq!(list_entities(&graph), vec!["users".to_string()]);
        remove_entity(&graph, &rg, "users");
        assert!(get_entity(&graph, "users").is_none());
    }

    #[test]
    fn get_missing_none() {
        let graph = DashMap::new();
        let _rg = Arc::new(RelationGraph::new());
        assert!(get_entity(&graph, "ghost").is_none());
    }

    #[test]
    fn remove_missing_noop_no_panic() {
        let graph = DashMap::new();
        let rg = Arc::new(RelationGraph::new());
        remove_entity(&graph, &rg, "ghost"); // 幂等不 panic
        assert!(list_entities(&graph).is_empty());
    }

    #[test]
    fn clear_empties_all() {
        let graph = DashMap::new();
        let rg = Arc::new(RelationGraph::new());
        register_entity(&graph, &rg, entity("a"));
        register_entity(&graph, &rg, entity("b"));
        assert_eq!(list_entities(&graph).len(), 2);
        clear_entities(&graph, &rg);
        assert!(list_entities(&graph).is_empty());
    }

    #[test]
    fn overwrite_same_name_replaces() {
        let graph = DashMap::new();
        let rg = Arc::new(RelationGraph::new());
        register_entity(&graph, &rg, entity("t"));
        register_entity(&graph, &rg, entity("t"));
        assert_eq!(list_entities(&graph).len(), 1, "同名覆盖不重复");
    }
}
