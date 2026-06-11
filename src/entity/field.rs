/// 字段与类型定义
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    I64,
    F64,
    String,
    Bool,
    Bytes,
    Json,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldDef {
    pub name: String,
    pub field_type: FieldType,
    pub primary_key: bool,
    pub nullable: bool,
    pub sensitive: bool,
    pub default: Option<serde_json::Value>,
    /// 为该字段构建 Roaring Bitmap 字段索引（仅限已封存 region）。
    /// 仅对高选择性字段有意义（status, type, category）。
    #[serde(default)]
    pub indexed: bool,
    /// 为该字段构建 Stripe 级别 Zone Map（min/max）。
    /// 仅对有序字段有意义（timestamp, 自增ID, 枚举）。
    #[serde(default)]
    pub zone_map: bool,
}

impl Default for FieldDef {
    fn default() -> Self {
        Self {
            name: String::new(),
            field_type: FieldType::String,
            primary_key: false,
            nullable: true,
            sensitive: false,
            default: None,
            indexed: false,
            zone_map: false,
        }
    }
}
