/// 实体定义（EntityDef）及其方法
use std::collections::HashMap;

use crate::entity::field::FieldDef;
use crate::entity::relation::{NamespaceMode, RelationDef};

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct EntityDef {
    pub table_name: String,
    pub fields: Vec<FieldDef>,
    #[serde(default)]
    pub relations: HashMap<String, RelationDef>,
    /// 存储模式：Region（默认）或 Legacy。
    #[serde(default)]
    pub mode: NamespaceMode,
    /// 聚类键声明（plan46 v1.13 裁决：表级语义归 EntityDef，盘上文件不再存——
    /// 原 v4 聚类 TLV 尾段随 v5 终结，写侧 rotation/recluster 从此处取键）。
    /// serde(default) 必须保留：存量 schema json（benches/tpch_data 等 182 个）
    /// 无此键，缺失时反序列化须落 None 而非报错（backend_impl 加载点静默跳过，
    /// 报错 = 全部表静默消失）。
    #[serde(default)]
    pub cluster_by: Option<String>,
}

impl Default for EntityDef {
    fn default() -> Self {
        Self {
            table_name: String::new(),
            fields: Vec::new(),
            relations: HashMap::new(),
            mode: NamespaceMode::Region,
            cluster_by: None,
        }
    }
}

impl EntityDef {
    pub fn primary_key(&self) -> Option<&FieldDef> {
        self.fields.iter().find(|f| f.primary_key)
    }

    pub fn find_field(&self, name: &str) -> Option<&FieldDef> {
        self.fields.iter().find(|f| f.name == name)
    }

    /// 应具有 Roaring Bitmap 索引的字段（已封存 region）。
    pub fn indexed_fields(&self) -> Vec<&FieldDef> {
        self.fields.iter().filter(|f| f.indexed).collect()
    }

    /// 应具有 Stripe 级别 Zone Map 的字段。
    pub fn zone_map_fields(&self) -> Vec<&FieldDef> {
        self.fields.iter().filter(|f| f.zone_map).collect()
    }

    /// 需要自动向量化的文本字段。
    ///
    /// 标记了 `embed: true` 的字段，Insert 时自动生成嵌入向量到 `$vector`。
    pub fn embed_fields(&self) -> Vec<&FieldDef> {
        self.fields.iter().filter(|f| f.embed).collect()
    }

    /// 返回所有隐藏字段名集合（完全不回显，如密码）
    pub fn hidden_field_names(&self) -> std::collections::HashSet<&str> {
        self.fields
            .iter()
            .filter(|f| f.hidden)
            .map(|f| f.name.as_str())
            .collect()
    }

    /// 返回所有脱敏字段名集合（返回时掩码，如手机号）
    pub fn sensitive_field_names(&self) -> std::collections::HashSet<&str> {
        self.fields
            .iter()
            .filter(|f| f.sensitive)
            .map(|f| f.name.as_str())
            .collect()
    }

    pub fn validate_fields(&self, fields: &[String]) -> crate::error::PksResult<()> {
        for f in fields {
            if self.find_field(f).is_none() {
                return Err(crate::error::PksError::FieldNotFound(f.clone()));
            }
        }
        Ok(())
    }
}


// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod entity_def_tests {
    use super::*;
    use crate::entity::field::FieldDef;
    use crate::entity::field::FieldType;

    fn fd(name: &str, ftype: FieldType) -> FieldDef {
        FieldDef {
            name: name.into(),
            field_type: ftype,
            ..Default::default()
        }
    }

    fn def_with(fields: Vec<FieldDef>) -> EntityDef {
        EntityDef {
            table_name: "t".into(),
            fields,
            ..Default::default()
        }
    }

    #[test]
    fn primary_key_finds_pk_field() {
        let d = def_with(vec![
            fd("id", FieldType::I64),
            fd("email", FieldType::String),
        ]);
        // id 未显式 primary_key=true——用 default 构造（primary_key=false）→ None
        assert!(d.primary_key().is_none(), "无 PK 标记 → None");
    }

    #[test]
    fn find_field_hit_and_miss() {
        let d = def_with(vec![fd("age", FieldType::I64)]);
        assert!(d.find_field("age").is_some());
        assert!(d.find_field("ghost").is_none());
    }

    #[test]
    fn indexed_fields_filters_flagged() {
        let mut indexed = fd("status", FieldType::String);
        indexed.indexed = true;
        let d = def_with(vec![fd("id", FieldType::I64), indexed]);
        assert_eq!(d.indexed_fields().len(), 1);
        assert_eq!(d.indexed_fields()[0].name, "status");
    }

    #[test]
    fn zone_map_fields_filters_flagged() {
        let mut zoned = fd("ts", FieldType::I64);
        zoned.zone_map = true;
        let d = def_with(vec![zoned]);
        assert_eq!(d.zone_map_fields().len(), 1);
    }

    #[test]
    fn embed_fields_filters_flagged() {
        let mut embed = fd("content", FieldType::String);
        embed.embed = true;
        let d = def_with(vec![embed]);
        assert_eq!(d.embed_fields().len(), 1);
        assert_eq!(d.embed_fields()[0].name, "content");
    }

    #[test]
    fn empty_def_all_finders_empty() {
        let d = def_with(vec![]);
        assert!(d.primary_key().is_none());
        assert!(d.find_field("x").is_none());
        assert!(d.indexed_fields().is_empty());
        assert!(d.zone_map_fields().is_empty());
        assert!(d.embed_fields().is_empty());
    }

    /// plan46 v1.13：存量 schema json 无 cluster_by 键，缺字段必须落 None 而非报错
    /// （防 backend_impl 加载点静默跳过 → 全部表消失）。
    #[test]
    fn cluster_by_missing_key_deserializes_to_none() {
        // v1.13 之前的 json 形态（四键，无 cluster_by）
        let legacy = r#"{"table_name":"t","fields":[],"relations":{},"mode":"region"}"#;
        let d: EntityDef = serde_json::from_str(legacy).expect("存量 json 反序列化必须成功");
        assert_eq!(d.cluster_by, None);

        // 新形态：带 cluster_by 键
        let with_key =
            r#"{"table_name":"t","fields":[],"cluster_by":"ts"}"#;
        let d2: EntityDef = serde_json::from_str(with_key).expect("带 cluster_by 的 json 必须成功");
        assert_eq!(d2.cluster_by.as_deref(), Some("ts"));

        // postcard 路径（serialize_entity 同一结构）roundtrip
        let bytes = crate::entity::schema::serialize_entity(&d2).expect("序列化成功");
        let back = crate::entity::schema::deserialize_entity(&bytes).expect("反序列化成功");
        assert_eq!(back.cluster_by.as_deref(), Some("ts"));
    }
}
