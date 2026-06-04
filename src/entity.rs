/// 实体定义与关系图谱
use dashmap::DashMap;
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldDef {
    pub name: String,
    pub field_type: FieldType,
    pub primary_key: bool,
    pub nullable: bool,
    pub sensitive: bool,
    pub default: Option<serde_json::Value>,
}

impl Default for FieldDef {
    fn default() -> Self {
        Self { name: String::new(), field_type: FieldType::String, primary_key: false, nullable: true, sensitive: false, default: None }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    I64, F64, String, Bool, Bytes, Json,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RelationDef {
    pub target_table: String,
    pub key: String,
    pub target_key: String,
    pub access: AccessLevel,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum AccessLevel { Auto, Explicit, Private }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EntityDef {
    pub table_name: String,
    pub fields: Vec<FieldDef>,
    pub relations: HashMap<String, RelationDef>,
}

impl Default for EntityDef {
    fn default() -> Self {
        Self { table_name: String::new(), fields: Vec::new(), relations: HashMap::new() }
    }
}

impl EntityDef {
    pub fn primary_key(&self) -> Option<&FieldDef> { self.fields.iter().find(|f| f.primary_key) }
    pub fn find_field(&self, name: &str) -> Option<&FieldDef> { self.fields.iter().find(|f| f.name == name) }

    pub fn validate_fields(&self, fields: &[String]) -> crate::error::PksResult<()> {
        for f in fields {
            if self.find_field(f).is_none() {
                return Err(crate::error::PksError::FieldNotFound(f.clone()));
            }
        }
        Ok(())
    }
}

pub static ENTITY_GRAPH: Lazy<DashMap<String, EntityDef>> = Lazy::new(DashMap::new);

pub fn register_entity(def: EntityDef) { ENTITY_GRAPH.insert(def.table_name.clone(), def); }
pub fn get_entity(table: &str) -> Option<dashmap::mapref::one::Ref<'_, String, EntityDef>> { ENTITY_GRAPH.get(table) }
pub fn remove_entity(table: &str) { ENTITY_GRAPH.remove(table); }
pub fn list_entities() -> Vec<String> { ENTITY_GRAPH.iter().map(|r| r.key().clone()).collect() }
