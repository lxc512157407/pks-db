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
    /// 脱敏字段：返回时掩码处理（如手机号 138****5678）
    pub sensitive: bool,
    /// 隐藏字段：完全不回显（如密码、token）
    #[serde(default)]
    pub hidden: bool,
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
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
        }
    }
}
