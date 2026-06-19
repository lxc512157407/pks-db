/// Schema 自存储 — 内部 "__schema" 命名空间
///
/// B28 修复：使用 bincode 序列化替代 JSON，与 KV 存储格式一致。
/// 向后兼容：反序列化时先尝试 bincode，失败则回退到 JSON。
use crate::entity::entity_def::EntityDef;

/// 实体定义持久化的内部命名空间
pub const SCHEMA_NAMESPACE: &str = "__schema";

/// 序列化实体用于存储到 __schema 命名空间。
/// B28: 使用 bincode 替代 JSON，与 KV 存储格式一致。
pub fn serialize_entity(def: &EntityDef) -> crate::error::PksResult<Vec<u8>> {
    bincode::serialize(def)
        .map_err(|e| crate::error::PksError::Internal(format!("bincode 序列化失败: {}", e)))
}

/// 从 __schema 命名空间反序列化实体。
/// B28: 先尝试 bincode，失败则回退到 JSON（向后兼容旧数据）。
pub fn deserialize_entity(bytes: &[u8]) -> crate::error::PksResult<EntityDef> {
    // 先尝试 bincode 反序列化
    if let Ok(def) = bincode::deserialize::<EntityDef>(bytes) {
        return Ok(def);
    }
    // 回退到 JSON（兼容旧数据）
    serde_json::from_slice(bytes)
        .map_err(|e| crate::error::PksError::Internal(format!("JSON 反序列化失败: {}", e)))
}
