/// Schema 自存储 — 内部 "__schema" 命名空间
///
/// 使用 `pks_codec`（postcard wire format）序列化 EntityDef，与操作层铁律 1 对齐。
/// 项目尚无旧数据包袱，移除原 JSON 回退路径（B28 引入的兼容层）。
use crate::entity::entity_def::EntityDef;
use crate::error::{PksError, PksResult};
use crate::storage::binary_codec::pks_codec;

/// 实体定义持久化的内部命名空间
pub const SCHEMA_NAMESPACE: &str = "__schema";

/// 序列化实体用于存储到 __schema 命名空间。
///
/// 使用 `pks_codec`（postcard）二进制编码，对应操作层铁律 1。
pub fn serialize_entity(def: &EntityDef) -> PksResult<Vec<u8>> {
    pks_codec::serialize(def)
}

/// 从 __schema 命名空间反序列化实体。
///
/// 走单一 postcard 路径（项目无旧数据，不需要 JSON/bincode 回退）。
pub fn deserialize_entity(bytes: &[u8]) -> PksResult<EntityDef> {
    pks_codec::deserialize(bytes).map_err(|e: PksError| {
        // 增强：在 Internal 包装中暴露根因，便于排查 schema 损坏
        PksError::Internal(format!("schema 反序列化失败: {}", e))
    })
}
