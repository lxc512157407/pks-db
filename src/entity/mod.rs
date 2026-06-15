//! Entity 定义、关系图（邻接表 + BFS）、Schema 自存储。
//!
//! v0.5 变更：
//! - FieldDef 新增 `indexed`, `zone_map` 属性，用于 DSQP 字段索引 / Zone Map 剪枝
//! - EntityDef 新增 `mode`（region / legacy），用于 Region 分区策略
//! - RelationGraph: 邻接表 + 按需 BFS（替代 Floyd-Warshall）
//! - Schema 自存储: entity 定义持久化到 `__schema` 命名空间

pub mod entity_def;
pub mod field;
pub mod graph;
pub mod registry;
pub mod relation;
pub mod schema;

// 重新导出所有公共类型和函数，保持外部 crate::entity::* 引用兼容
pub use entity_def::EntityDef;
pub use field::{FieldDef, FieldType};
pub use graph::{
    find_join_path, find_join_paths, JoinHop, RelationEdge, RelationGraph, RELATION_GRAPH,
};
pub use registry::{
    clear_entities, get_entity, list_entities, register_entity, remove_entity, ENTITY_GRAPH,
};
pub use relation::{AccessLevel, NamespaceMode, RelationDef};
pub use schema::{deserialize_entity, serialize_entity, SCHEMA_NAMESPACE};

#[cfg(test)]
mod tests;
