//! Entity 定义、关系图（邻接表 + BFS）、Schema 自存储。
//!
//! v0.5 变更：
//! - FieldDef 新增 `indexed`, `zone_map` 属性，用于 DSQP 字段索引 / Zone Map 剪枝
//! - EntityDef 新增 `mode`（region / legacy），用于 Region 分区策略
//! - RelationGraph: 邻接表 + 按需 BFS（替代 Floyd-Warshall）
//! - Schema 自存储: entity 定义持久化到 `__schema` 命名空间
//!
//! 🎯 新增类型系统（Phase 3）：
//! - 扩展 FieldType 枚举：Date/Timestamp、Decimal、Enum、Array、Struct、UUID、Serial
//! - 扩展值表示：ExtendedValue 和类型转换工具
//! - 完善类型校验、序列化、反序列化逻辑

pub mod entity_def;
pub mod extended_types;
pub mod field;
pub mod graph;
pub mod registry;
pub mod relation;
pub mod schema;

// 重新导出所有公共类型和函数，保持外部 crate::entity::* 引用兼容
pub use entity_def::EntityDef;
pub use entity_def::IndexKeyPart;
pub use entity_def::IndexMeta;
// SQL 约束（CHECK / FOREIGN KEY / 引用动作）类型导出
pub use entity_def::CheckConstraint;
pub use entity_def::ForeignKeyConstraint;
pub use entity_def::FkMatchKind;
pub use entity_def::ReferentialAction;
pub use field::{FieldDef, FieldType};
pub use graph::{JoinHop, RelationEdge, RelationGraph, find_join_path, find_join_paths};
pub use registry::{clear_entities, get_entity, list_entities, register_entity, remove_entity};
pub use relation::{AccessLevel, NamespaceMode, RelationDef};
pub use schema::{SCHEMA_NAMESPACE, deserialize_entity, serialize_entity};

// 🎯 新增：扩展类型系统导出
pub use extended_types::{ExtendedValue, TypeConverter};

#[cfg(test)]
mod entity_boundary_tests;

#[cfg(test)]
mod entity_field_tests;

#[cfg(test)]
mod entity_graph_bug_verification_tests;

#[cfg(test)]

#[cfg(test)]
mod entity_relation_tests;

// ── 断链测试接回（CR-2026-09-06-OrphanResurrection）──

#[cfg(test)]
#[path = "entity_comprehensive_execution_tests.rs"]
mod entity_comprehensive_execution_tests;
#[cfg(test)]
#[path = "entity_graph_boundary_tests.rs"]
mod entity_graph_boundary_tests;
