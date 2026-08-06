//! 扩展类型系统 - 新增类型的值表示和操作
//!
//! 为新增的类型（Date/Timestamp、Decimal、Enum、Array、Struct、UUID、Serial）
//! 提供值表示、序列化、反序列化和操作逻辑。

use super::field::FieldType;
use serde::{Deserialize, Serialize};
use std::fmt;

/// 扩展值类型 - 支持所有新类型
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ExtendedValue {
    // 原有基础类型
    I64(i64),
    F64(f64),
    String(String),
    Bool(bool),
    Bytes(Vec<u8>),
    Json(serde_json::Value),

    // 🎯 新增：日期时间类型（P0 优先级）
    /// 日期类型（YYYY-MM-DD）
    Date(i32), // 存储为自 1970-01-01 的天数
    /// 时间戳类型（秒级精度）
    Timestamp(i64),
    /// 时间戳类型（毫秒级精度）
    TimestampMs(i64),

    // 🎯 新增：精确数值类型（P0 优先级）
    /// 定点数类型（高精度数值，金融场景）
    /// 存储为：符号位 + 精度 + 数值字符串
    Decimal {
        precision: u8,
        scale: u8,
        value: String, // 存储为字符串以保证精度
    },

    // 🎯 新增：枚举类型（P1 优先级）
    /// 枚举值
    Enum(String),

    // 🎯 新增：数组类型（P2 优先级）
    /// 数组值
    Array(Vec<ExtendedValue>),

    // 🎯 新增：结构体类型（P2 优先级）
    /// 结构体值（键值对）
    Struct(Vec<(String, ExtendedValue)>),

    // 🎯 新增：UUID 类型（P3 优先级）
    /// UUID 值（16 字节）
    Uuid([u8; 16]),

    // 🎯 新增：序列类型（P3 优先级）
    /// 序列值（自增 ID）
    Serial(i64),
}

impl ExtendedValue {
    /// 创建日期值（YYYY-MM-DD 格式）
    pub fn date(year: i32, month: u32, day: u32) -> Result<Self, String> {
        // 审计 11 🟠-2：原「每月30天+无闰年」手算错误。改用 chrono 格里高利历转换
        let naive = chrono::NaiveDate::from_ymd_opt(year, month, day)
            .ok_or_else(|| format!("Invalid date: {}-{:02}-{:02}", year, month, day))?;
        let epoch = chrono::NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
        let days_since_epoch = (naive - epoch).num_days() as i32;
        Ok(ExtendedValue::Date(days_since_epoch))
    }

    /// 日期转天数（与 chrono 对齐的内部辅助）
    fn days_since_epoch(year: i32, month: u32, day: u32) -> i32 {
        let date = match chrono::NaiveDate::from_ymd_opt(year, month, day) {
            Some(d) => d,
            None => return 0,
        };
        let epoch = chrono::NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
        (date - epoch).num_days() as i32
    }

    /// 创建时间戳值（当前时间戳）
    pub fn timestamp_now() -> Self {
        use std::time::{SystemTime, UNIX_EPOCH};
        let duration = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        ExtendedValue::Timestamp(duration.as_secs() as i64)
    }

    /// 创建 Decimal 值
    pub fn decimal(precision: u8, scale: u8, value: &str) -> Result<Self, String> {
        // 验证精度设置
        if precision == 0 || precision > 38 {
            return Err(format!("Invalid precision: {}, must be 1-38", precision));
        }
        if scale >= precision {
            return Err(format!("Invalid scale: {}, must be < precision", scale));
        }

        // 验证数值格式
        if !Self::is_valid_decimal(value, scale) {
            return Err(format!(
                "Invalid decimal value: {} for scale {}",
                value, scale
            ));
        }

        Ok(ExtendedValue::Decimal {
            precision,
            scale,
            value: value.to_string(),
        })
    }

    /// 验证 decimal 字符串是否有效
    fn is_valid_decimal(value: &str, scale: u8) -> bool {
        // 审计 11 🟠-3：原 split('.')+逐字符校验接受空串/单点/1-2/--。改用状态机强制 [+-]?\d+(\.\d+)?
        let bytes = value.as_bytes();
        if bytes.is_empty() {
            return false;
        }
        let mut i = 0;
        if bytes[0] == b'+' || bytes[0] == b'-' {
            i += 1;
        }
        let int_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == int_start {
            return false;
        } // 缺整数数字：""/"-"/"."/"+" 均拒
        if i < bytes.len() {
            if bytes[i] != b'.' {
                return false;
            } // 整数后非点：1-2/1a
            i += 1;
            let frac_start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            if i == frac_start {
                return false;
            } // 点后无数字：1.
            if (i - frac_start) > scale as usize {
                return false;
            }
        }
        i == bytes.len() // 必须消费完整串（拒 1.2.3/1.2x）
    }

    /// 创建 UUID 值
    pub fn uuid(uuid_str: &str) -> Result<Self, String> {
        // 解析 UUID 字符串格式 "xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx"
        let bytes = Self::parse_uuid(uuid_str)?;
        Ok(ExtendedValue::Uuid(bytes))
    }

    /// 解析 UUID 字符串
    fn parse_uuid(uuid_str: &str) -> Result<[u8; 16], String> {
        let hex_str: String = uuid_str.chars().filter(|c| *c != '-').collect();

        if hex_str.len() != 32 {
            return Err(format!("Invalid UUID length: {}", hex_str.len()));
        }

        let mut bytes = [0u8; 16];
        for i in 0..16 {
            let byte_str = &hex_str[i * 2..i * 2 + 2];
            bytes[i] = u8::from_str_radix(byte_str, 16)
                .map_err(|e| format!("Invalid UUID byte: {}", e))?;
        }

        Ok(bytes)
    }

    /// 格式化为字符串（用于显示和调试）
    pub fn to_display_string(&self) -> String {
        match self {
            ExtendedValue::I64(v) => v.to_string(),
            ExtendedValue::F64(v) => v.to_string(),
            ExtendedValue::String(v) => v.clone(),
            ExtendedValue::Bool(v) => v.to_string(),
            ExtendedValue::Date(days) => {
                // 审计 11 🟠-2：原 days/365 手算会还原出不存在的日期，改用 chrono 反推
                let epoch = chrono::NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
                let date = epoch + chrono::Duration::days(*days as i64);
                format!("{}", date.format("%Y-%m-%d"))
            }
            ExtendedValue::Timestamp(secs) => {
                use std::time::{Duration, UNIX_EPOCH};
                if *secs < 0 {
                    return format!("Invalid negative timestamp: {} seconds", secs);
                }
                let datetime = UNIX_EPOCH + Duration::from_secs(*secs as u64);
                format!("{:?}", datetime) // 简化格式
            }
            ExtendedValue::TimestampMs(ms) => {
                use std::time::{Duration, UNIX_EPOCH};
                if *ms < 0 {
                    return format!("Invalid negative timestamp: {} milliseconds", ms);
                }
                let datetime = UNIX_EPOCH + Duration::from_millis(*ms as u64);
                format!("{:?}", datetime) // 简化格式
            }
            ExtendedValue::Decimal {
                precision: _,
                scale: _,
                value,
            } => value.clone(),
            ExtendedValue::Enum(v) => v.clone(),
            ExtendedValue::Array(arr) => {
                let inner: Vec<String> = arr.iter().map(|v| v.to_display_string()).collect();
                format!("[{}]", inner.join(", "))
            }
            ExtendedValue::Struct(fields) => {
                let inner: Vec<String> = fields
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k, v.to_display_string()))
                    .collect();
                format!("{{{}}}", inner.join(", "))
            }
            ExtendedValue::Uuid(bytes) => {
                // 标准 UUID 格式 8-4-4-4-12 hex = 4-2-2-2-6 字节分组（共 16 字节）。
                // 直接按 4-2-2-2-6 索引 bytes（原 chunks(4) 切分错误致 groups[4] 越界）。
                if bytes.len() < 16 {
                    return format!("<uuid: {} bytes>", bytes.len());
                }
                format!(
                    "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
                    bytes[0],
                    bytes[1],
                    bytes[2],
                    bytes[3],
                    bytes[4],
                    bytes[5],
                    bytes[6],
                    bytes[7],
                    bytes[8],
                    bytes[9],
                    bytes[10],
                    bytes[11],
                    bytes[12],
                    bytes[13],
                    bytes[14],
                    bytes[15]
                )
            }
            ExtendedValue::Serial(v) => v.to_string(),
            ExtendedValue::Bytes(bytes) => format!("<{} bytes>", bytes.len()),
            ExtendedValue::Json(value) => serde_json::to_string_pretty(value).unwrap_or_default(),
        }
    }

    /// 获取类型信息
    pub fn get_type(&self) -> FieldType {
        match self {
            ExtendedValue::I64(_) => FieldType::I64,
            ExtendedValue::F64(_) => FieldType::F64,
            ExtendedValue::String(_) => FieldType::String,
            ExtendedValue::Bool(_) => FieldType::Bool,
            ExtendedValue::Bytes(_) => FieldType::Bytes,
            ExtendedValue::Json(_) => FieldType::Json,
            ExtendedValue::Date(_) => FieldType::Date,
            ExtendedValue::Timestamp(_) | ExtendedValue::TimestampMs(_) => FieldType::Timestamp,
            ExtendedValue::Decimal {
                precision, scale, ..
            } => FieldType::Decimal {
                precision: *precision,
                scale: *scale,
            },
            ExtendedValue::Enum(_) => FieldType::Enum { values: vec![] }, // 需要外部提供
            ExtendedValue::Array(_) => FieldType::Array {
                element_type: Box::new(FieldType::String), // 默认
                length: None,
            },
            ExtendedValue::Struct(_) => FieldType::Struct { fields: vec![] }, // 需要外部提供
            ExtendedValue::Uuid(_) => FieldType::Uuid,
            ExtendedValue::Serial(_) => FieldType::Serial,
        }
    }
}

impl fmt::Display for ExtendedValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_display_string())
    }
}

/// 类型转换工具
pub struct TypeConverter;

impl TypeConverter {
    /// 从 serde_json::Value 转换为 ExtendedValue
    pub fn from_json_value(
        value: &serde_json::Value,
        target_type: &FieldType,
    ) -> Result<ExtendedValue, String> {
        match (value, target_type) {
            // 原有基础类型的转换
            (serde_json::Value::Number(n), FieldType::I64) => {
                Ok(ExtendedValue::I64(n.as_i64().unwrap_or(0)))
            }
            (serde_json::Value::Number(n), FieldType::F64) => {
                Ok(ExtendedValue::F64(n.as_f64().unwrap_or(0.0)))
            }
            (serde_json::Value::String(s), FieldType::String) => {
                Ok(ExtendedValue::String(s.clone()))
            }
            (serde_json::Value::Bool(b), FieldType::Bool) => Ok(ExtendedValue::Bool(*b)),

            // 🎯 新增：日期时间类型转换
            (serde_json::Value::String(s), FieldType::Date) => {
                // 尝试解析 YYYY-MM-DD 格式
                Self::parse_date_string(s)
            }
            (serde_json::Value::Number(n), FieldType::Timestamp) => {
                Ok(ExtendedValue::Timestamp(n.as_i64().unwrap_or(0)))
            }
            (serde_json::Value::String(s), FieldType::Decimal { precision, scale }) => {
                ExtendedValue::decimal(*precision, *scale, s)
            }
            (serde_json::Value::String(s), FieldType::Enum { .. }) => {
                Ok(ExtendedValue::Enum(s.clone()))
            }
            (serde_json::Value::Array(arr), FieldType::Array { .. }) => {
                let converted: Result<Vec<_>, _> = arr
                    .iter()
                    .map(|v| Self::from_json_value(v, &FieldType::String))
                    .collect();
                Ok(ExtendedValue::Array(converted.map_err(|e| e.to_string())?))
            }
            (serde_json::Value::Object(obj), FieldType::Struct { .. }) => {
                let converted: Result<Vec<(String, ExtendedValue)>, String> = obj
                    .iter()
                    .map(|(k, v)| Ok((k.clone(), Self::from_json_value(v, &FieldType::String)?)))
                    .collect();
                Ok(ExtendedValue::Struct(converted.map_err(|e| e.to_string())?))
            }
            (serde_json::Value::String(s), FieldType::Uuid) => ExtendedValue::uuid(s),
            (serde_json::Value::Number(n), FieldType::Serial) => {
                Ok(ExtendedValue::Serial(n.as_i64().unwrap_or(0)))
            }

            // 默认情况
            _ => Ok(ExtendedValue::Json(value.clone())),
        }
    }

    /// 解析日期字符串（YYYY-MM-DD 格式）
    fn parse_date_string(s: &str) -> Result<ExtendedValue, String> {
        let parts: Vec<&str> = s.split('-').collect();
        if parts.len() != 3 {
            return Err(format!("Invalid date format: {}, expected YYYY-MM-DD", s));
        }

        let year: i32 = parts[0]
            .parse()
            .map_err(|_| format!("Invalid year: {}", parts[0]))?;
        let month: u32 = parts[1]
            .parse()
            .map_err(|_| format!("Invalid month: {}", parts[1]))?;
        let day: u32 = parts[2]
            .parse()
            .map_err(|_| format!("Invalid day: {}", parts[2]))?;

        ExtendedValue::date(year, month, day)
    }

    /// 转换为 serde_json::Value
    pub fn to_json_value(value: &ExtendedValue) -> serde_json::Value {
        match value {
            ExtendedValue::I64(v) => serde_json::json!(v),
            ExtendedValue::F64(v) => serde_json::json!(v),
            ExtendedValue::String(v) => serde_json::json!(v),
            ExtendedValue::Bool(v) => serde_json::json!(v),
            ExtendedValue::Date(days) => {
                // 审计 11 🟠-2：与 to_display_string 同源 chrono 反推，保证 date→days→date 往返一致
                let epoch = chrono::NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
                let date = epoch + chrono::Duration::days(*days as i64);
                serde_json::json!(date.format("%Y-%m-%d").to_string())
            }
            ExtendedValue::Timestamp(secs) => {
                serde_json::json!(secs)
            }
            ExtendedValue::TimestampMs(ms) => {
                serde_json::json!(ms)
            }
            ExtendedValue::Decimal { value, .. } => {
                // 尝试解析为 f64，失败则返回字符串
                if let Ok(f) = value.parse::<f64>() {
                    serde_json::json!(f)
                } else {
                    serde_json::json!(value)
                }
            }
            ExtendedValue::Enum(v) => serde_json::json!(v),
            ExtendedValue::Array(arr) => {
                let converted: Vec<serde_json::Value> =
                    arr.iter().map(Self::to_json_value).collect();
                serde_json::json!(converted)
            }
            ExtendedValue::Struct(fields) => {
                let converted: serde_json::Map<String, serde_json::Value> = fields
                    .iter()
                    .map(|(k, v)| (k.clone(), Self::to_json_value(v)))
                    .collect();
                serde_json::json!(converted)
            }
            ExtendedValue::Uuid(bytes) => {
                // 转换为 UUID 字符串
                let extended_val = ExtendedValue::Uuid(*bytes);
                serde_json::json!(extended_val.to_display_string())
            }
            ExtendedValue::Serial(v) => serde_json::json!(v),
            ExtendedValue::Bytes(bytes) => {
                // 转换为十六进制编码的字符串（避免base64依赖）
                let hex_string: String = bytes.iter().map(|b| format!("{:02x}", b)).collect();
                serde_json::json!(hex_string)
            }
            ExtendedValue::Json(value) => value.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_date_creation() {
        let date = ExtendedValue::date(2024, 7, 11).unwrap();
        assert!(matches!(date, ExtendedValue::Date(_)));

        let display = date.to_display_string();
        println!("Date display: {}", display);
        assert!(display.contains("2024"));
    }

    #[test]
    fn test_timestamp_now() {
        let ts = ExtendedValue::timestamp_now();
        assert!(matches!(ts, ExtendedValue::Timestamp(_)));

        if let ExtendedValue::Timestamp(secs) = ts {
            assert!(secs > 1700000000); // 2023年以后的时间戳
        }
    }

    #[test]
    fn test_decimal_creation() {
        let decimal = ExtendedValue::decimal(10, 2, "123.45").unwrap();
        assert!(matches!(decimal, ExtendedValue::Decimal { .. }));

        if let ExtendedValue::Decimal {
            precision,
            scale,
            value,
        } = decimal
        {
            assert_eq!(precision, 10);
            assert_eq!(scale, 2);
            assert_eq!(value, "123.45");
        }
    }

    #[test]
    fn test_uuid_parsing() {
        let uuid_str = "550e8400-e29b-41d4-a716-446655440000";
        let uuid = ExtendedValue::uuid(uuid_str).unwrap();
        assert!(matches!(uuid, ExtendedValue::Uuid(_)));

        let display = uuid.to_display_string();
        assert!(display.contains("550e8400"));
    }

    #[test]
    fn test_array_creation() {
        let arr = ExtendedValue::Array(vec![
            ExtendedValue::I64(1),
            ExtendedValue::I64(2),
            ExtendedValue::I64(3),
        ]);

        let display = arr.to_display_string();
        assert!(display.contains("1"));
        assert!(display.contains("2"));
        assert!(display.contains("3"));
    }

    #[test]
    fn test_type_converter() {
        let json_value = serde_json::json!("2024-07-11");
        let extended = TypeConverter::from_json_value(&json_value, &FieldType::Date).unwrap();
        assert!(matches!(extended, ExtendedValue::Date(_)));

        let back = TypeConverter::to_json_value(&extended);
        assert!(matches!(back, serde_json::Value::String(_)));
    }
}
