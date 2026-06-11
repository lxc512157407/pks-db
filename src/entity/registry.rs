/// 全局实体注册表
use dashmap::DashMap;
use once_cell::sync::Lazy;

use crate::entity::entity_def::EntityDef;
use crate::entity::graph::RELATION_GRAPH;

/// 全局实体注册表
pub static ENTITY_GRAPH: Lazy<DashMap<String, EntityDef>> = Lazy::new(DashMap::new);

/// 注册实体定义，同时更新关系图
pub fn register_entity(def: EntityDef) {
    RELATION_GRAPH.register_entity(&def);
    ENTITY_GRAPH.insert(def.table_name.clone(), def);
}

/// 根据表名获取实体定义
pub fn get_entity(table: &str) -> Option<dashmap::mapref::one::Ref<'_, String, EntityDef>> {
    ENTITY_GRAPH.get(table)
}

/// 移除实体定义，同时清理关系图
pub fn remove_entity(table: &str) {
    ENTITY_GRAPH.remove(table);
    RELATION_GRAPH.remove_table(table);
}

/// 清空所有实体定义（测试用）
pub fn clear_entities() {
    ENTITY_GRAPH.clear();
    RELATION_GRAPH.clear();
}

/// 列出所有已注册的实体表名
pub fn list_entities() -> Vec<String> {
    ENTITY_GRAPH.iter().map(|r| r.key().clone()).collect()
}
