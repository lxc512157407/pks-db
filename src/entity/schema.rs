/// Schema 自存储 — 内部 "__schema" 命名空间
use crate::entity::entity_def::EntityDef;

/// 实体定义持久化的内部命名空间
pub const SCHEMA_NAMESPACE: &str = "__schema";

/// 序列化实体用于存储到 __schema 命名空间。
pub fn serialize_entity(def: &EntityDef) -> crate::error::PksResult<Vec<u8>> {
    Ok(serde_json::to_vec(def)?)
}

/// 从 __schema 命名空间反序列化实体。
pub fn deserialize_entity(bytes: &[u8]) -> crate::error::PksResult<EntityDef> {
    Ok(serde_json::from_slice(bytes)?)
}
