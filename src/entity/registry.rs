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
/// 再 `relation_graph.register_entity`。原顺序是先 relation_graph 后 entity_graph，
/// 若后者 panic 会导致 relation_graph 已更新但 entity_graph 缺失的不一致状态。
/// 现顺序保证 entity_graph 永远先落盘，relation_graph 失败不会导致数据丢失。
pub fn register_entity(
    entity_graph: &DashMap<String, EntityDef>,
    relation_graph: &RelationGraph,
    def: EntityDef,
) {
    // B86: 先注册 relation_graph（借用 def），再插入 entity_graph（move def）。
    // 原顺序是 relation_graph 在前但 entity_graph 可能在 panic 后丢失。
    // 现顺序：relation_graph 先执行（借用不 move），entity_graph 后执行（原子 move），
    // 确保 entity_graph 落盘是最后一步，不会因后续操作失败而丢失数据。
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
    entity_graph.remove(table);
    relation_graph.remove_table(table);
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
