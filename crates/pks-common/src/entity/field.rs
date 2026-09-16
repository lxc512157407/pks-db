/// 字段与类型定义
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FieldType {
    // 原有基础类型
    I64,
    F64,
    String,
    Bool,
    Bytes,
    Json,

    // 🎯 新增：日期时间类型（P0 优先级）
    /// 日期类型（YYYY-MM-DD）
    Date,
    /// 时间类型（HH:MM:SS[.ffffff]；存储为当天微秒整型。2026-09-15
    /// read_csv 时间列提升链——type_detection 语料 TIME 列实锤）
    Time,
    /// 时间戳类型（支持秒级和毫秒级）
    Timestamp,

    // 🎯 新增：精确数值类型（P0 优先级）
    /// 定点数类型（高精度数值，金融场景）
    /// 参数：精度（总位数）和 标度（小数位数）
    #[serde(rename = "decimal")]
    Decimal {
        precision: u8, // 总位数，如 38
        scale: u8,     // 小数位数，如 4
    },

    // 🎯 新增：枚举类型（P1 优先级）
    /// 枚举类型（有限值集合，约束性）
    #[serde(rename = "enum")]
    Enum {
        values: Vec<String>, // 允许的枚举值
    },

    // 🎯 新增：数组类型（P2 优先级）
    /// 数组类型（同类型元素的有序集合）
    #[serde(rename = "array")]
    Array {
        element_type: Box<FieldType>, // 元素类型
        length: Option<usize>,        // 可选的长度限制
    },

    // 🎯 新增：结构体类型（P2 优先级）
    /// 结构体类型（命名字段集合，有 schema 校验）
    #[serde(rename = "struct")]
    Struct {
        fields: Vec<FieldDef>, // 结构体字段定义
    },

    // 🎯 新增：UUID 类型（P3 优先级）
    /// UUID 类型（16 字节原生存储）
    Uuid,

    // 🎯 新增：序列类型（P3 优先级）
    /// 序列类型（自增 ID，声明式）
    Serial,
}

// 手动实现 PartialEq，因为包含 Vec<FieldDef> 的变体
impl PartialEq for FieldType {
    fn eq(&self, other: &Self) -> bool {
        use FieldType::*;
        match (self, other) {
            (I64, I64)
            | (F64, F64)
            | (String, String)
            | (Bool, Bool)
            | (Bytes, Bytes)
            | (Json, Json) => true,
            (Date, Date) | (Timestamp, Timestamp) | (Uuid, Uuid) | (Serial, Serial) => true,
            (
                Decimal {
                    precision: p1,
                    scale: s1,
                },
                Decimal {
                    precision: p2,
                    scale: s2,
                },
            ) => p1 == p2 && s1 == s2,
            (Enum { values: v1 }, Enum { values: v2 }) => {
                v1.len() == v2.len() && v1.iter().zip(v2.iter()).all(|(a, b)| a == b)
            }
            (
                Array {
                    element_type: e1,
                    length: l1,
                },
                Array {
                    element_type: e2,
                    length: l2,
                },
            ) => e1 == e2 && l1 == l2,
            (Struct { fields: f1 }, Struct { fields: f2 }) => {
                // 简化比较：只比较字段数量和名称
                f1.len() == f2.len()
                    && f1
                        .iter()
                        .zip(f2.iter())
                        .all(|(a, b)| a.name == b.name && a.field_type == b.field_type)
            }
            _ => false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FieldDef {
    pub name: String,
    pub field_type: FieldType,
    #[serde(default)]
    pub primary_key: bool,
    #[serde(default)]
    pub nullable: bool,
    /// 脱敏字段：返回时掩码处理（如手机号 138****5678）
    #[serde(default)]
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
    /// 自动向量化：Insert 时自动将该文本字段的值嵌入为向量（存入 $vector）。
    /// 适用于 title / content / description 等文本字段。
    #[serde(default)]
    pub embed: bool,
    /// 字符串字段的最大长度限制（仅对 FieldType::String / Bytes 有意义）。
    /// 设定时，字段映射引擎会检测源数据超长 → LengthTruncation 风险。
    /// None 表示无限制（默认）。
    ///
    /// 禁止加 `skip_serializing_if`：postcard 是非自描述格式，跳过写入会让
    /// 按位置读取的反序列化错位（schema roundtrip 断裂，2026-08 实测）；
    /// 该属性只适用于 JSON 等自描述格式。
    #[serde(default)]
    pub max_length: Option<usize>,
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
            embed: false,
            max_length: None,
        }
    }
}
