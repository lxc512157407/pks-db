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
}

impl Default for EntityDef {
    fn default() -> Self {
        Self {
            table_name: String::new(),
            fields: Vec::new(),
            relations: HashMap::new(),
            mode: NamespaceMode::Region,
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
