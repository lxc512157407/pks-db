//! TypeConverter（自 extended_types.rs 1:1 下沉）：扩展类型 ⇄ CompactValue 转换。

//! 扩展类型系统 - 新增类型的值表示和操作
//!
//! 为新增的类型（Date/Timestamp、Decimal、Enum、Array、Struct、UUID、Serial）
//! 提供值表示、序列化、反序列化和操作逻辑。

use super::value::ExtendedValue;
use super::super::field::FieldType;
use serde::{Deserialize, Serialize};
use std::fmt;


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
        // 长度已校验，get() 双保险
        let y = *parts.get(0).unwrap_or(&"1970");
        let m = *parts.get(1).unwrap_or(&"1");
        let d = *parts.get(2).unwrap_or(&"1");

        let year: i32 = y.parse().map_err(|_| format!("Invalid year: {y}"))?;
        let month: u32 = m.parse().map_err(|_| format!("Invalid month: {m}"))?;
        let day: u32 = d.parse().map_err(|_| format!("Invalid day: {d}"))?;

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
                let date = chrono::NaiveDate::from_ymd_opt(1970, 1, 1)
                    .unwrap_or_default()
                    .checked_add_signed(chrono::Duration::days(*days as i64))
                    .unwrap_or_default();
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
