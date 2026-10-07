/// Schema 自存储 — 内部 "__schema" 命名空间
///
/// 使用 `pks_codec`（postcard wire format）序列化 EntityDef，与操作层铁律 1 对齐。
/// 项目尚无旧数据包袱，移除原 JSON 回退路径（B28 引入的兼容层）。
use crate::entity::entity_def::EntityDef;
use crate::error::{PksError, PksResult};
use crate::pks_codec;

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
        PksError::Internal(format!("schema deserialization failed: {}", e))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::field::{FieldDef, FieldType};
    use crate::entity::relation::{AccessLevel, RelationDef};
    use std::collections::HashMap;

    fn sample_entity() -> EntityDef {
        EntityDef {
            table_name: "users".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                FieldDef {
                    name: "name".into(),
                    field_type: FieldType::String,
                    nullable: true,
                    ..Default::default()
                },
            ],
            relations: HashMap::from([(
                "orders".into(),
                RelationDef {
                    target_table: "orders".into(),
                    key: "id".into(),
                    target_key: "user_id".into(),
                    access: AccessLevel::Auto,
                },
            )]),
            mode: crate::entity::relation::NamespaceMode::Region,
            cluster_by: Some("id".into()),
            indexes: HashMap::new(),
            checks: HashMap::new(),
            foreign_keys: HashMap::new(),
        }
    }

    #[test]
    fn serialize_deserialize_roundtrip_preserves_entity() {
        let def = sample_entity();
        let bytes = serialize_entity(&def).unwrap();
        assert!(!bytes.is_empty());

        let back = deserialize_entity(&bytes).unwrap();
        assert_eq!(back.table_name, "users");
        assert_eq!(back.fields.len(), 2);
        assert_eq!(back.fields[0].name, "id");
        assert!(back.fields[0].primary_key);
        assert_eq!(back.relations.len(), 1);
        assert_eq!(back.relations["orders"].target_key, "user_id");
    }

    #[test]
    fn roundtrip_preserves_namespace_mode() {
        let mut def = sample_entity();
        def.mode = crate::entity::relation::NamespaceMode::Legacy;
        let bytes = serialize_entity(&def).unwrap();
        let back = deserialize_entity(&bytes).unwrap();
        assert_eq!(back.mode, crate::entity::relation::NamespaceMode::Legacy);
    }

    #[test]
    fn deserialize_corrupt_bytes_fails_with_internal_error() {
        // 合法 postcard 头都过不了的字节流
        let result = deserialize_entity(&[0xFF, 0xFF, 0xFF]);
        match result {
            Err(PksError::Internal(msg)) => {
                assert!(
                    msg.contains("schema deserialization failed"),
                    "错误消息应带前缀，实际: {msg}"
                );
            }
            other => panic!("期望 Internal 错误，实际: {other:?}"),
        }
    }

    #[test]
    fn deserialize_empty_bytes_fails() {
        assert!(deserialize_entity(&[]).is_err());
    }

    #[test]
    fn serialize_is_deterministic() {
        let def = sample_entity();
        let a = serialize_entity(&def).unwrap();
        let b = serialize_entity(&def).unwrap();
        assert_eq!(a, b, "同一实体两次序列化字节应一致（postcard 确定性）");
    }
}
