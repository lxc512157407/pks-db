//! ExtendedValue 类型与方法（自 extended_types.rs 1:1 下沉）：enum + impl + Display。

//! 扩展类型系统 - 新增类型的值表示和操作
//!
//! 为新增的类型（Date/Timestamp、Decimal、Enum、Array、Struct、UUID、Serial）
//! 提供值表示、序列化、反序列化和操作逻辑。

use super::super::field::FieldType;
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
        // 1970-01-01 恒为合法日期（None 分支不可达），用 unwrap_or(0) 消除 panic 家族调用
        let days_since_epoch = chrono::NaiveDate::from_ymd_opt(1970, 1, 1)
            .map(|epoch| (naive - epoch).num_days())
            .unwrap_or(0) as i32;
        Ok(ExtendedValue::Date(days_since_epoch))
    }

    /// ISO 日期串 "YYYY-MM-DD" → 自纪元天数（Arrow Date32 同构）。
    /// 写路径类型边界转换：schema 为 Date 的列收到字符串字面量（SQL INSERT 的
    /// `'2019-01-02'` 经 JSON 到 CompactValue::SmallStr）时转成 days 存储；
    /// 非法格式返回 None（调用方标 null 位，不静默清零——与 Decimal 列脏值同语义）。
    pub fn iso_date_to_days(s: &str) -> Option<i32> {
        let d = chrono::NaiveDate::parse_from_str(s.trim(), "%Y-%m-%d").ok()?;
        chrono::NaiveDate::from_ymd_opt(1970, 1, 1).map(|e| (d - e).num_days() as i32)
    }

    /// ISO 时间戳串 "YYYY-MM-DD[ T]HH:MM:SS" → 自纪元秒数。
    /// 与 [iso_date_to_days] 同一写路径边界（Timestamp 列收字符串字面量）。
    /// 无时区后缀按 UTC 解析；非法格式返回 None。
    pub fn iso_ts_to_secs(s: &str) -> Option<i64> {
        let t = s.trim();
        // 三种形态依次尝试：空格分隔 / ISO T 分隔 / 纯日期（DATE 隐式转 TIMESTAMP 取零点）
        let naive = chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%d %H:%M:%S")
            .or_else(|_| chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S"))
            .ok()
            .or_else(|| {
                chrono::NaiveDate::parse_from_str(t, "%Y-%m-%d")
                    .ok()
                    .and_then(|d| d.and_hms_opt(0, 0, 0))
            })?;
        Some(naive.and_utc().timestamp())
    }

    /// ISO 时间戳串 "YYYY-MM-DD[ T]HH:MM:SS[.ffffff]" → 自纪元**微秒**数
    /// （plan54 D4 配套，2026-09-22：亚秒字面量不再丢失；与 [iso_ts_to_secs]
    /// 同一写路径边界，格式集相同。无时区后缀按 UTC 解析；非法格式 None）。
    pub fn iso_ts_to_micros(s: &str) -> Option<i64> {
        let t = s.trim();
        let naive = chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%d %H:%M:%S%.f")
            .or_else(|_| chrono::NaiveDateTime::parse_from_str(t, "%Y-%m-%dT%H:%M:%S%.f"))
            .ok()
            .or_else(|| {
                chrono::NaiveDate::parse_from_str(t, "%Y-%m-%d")
                    .ok()
                    .and_then(|d| d.and_hms_opt(0, 0, 0))
            })?;
        Some(naive.and_utc().timestamp_micros())
    }

    /// 时间串 "HH:MM[:SS[.ffffff]]"（兼容 12 小时 `HH:MM:SS AM/PM`）→ 当天
    /// 微秒。Time 列写路径边界转换（schema 为 Time 的列收字符串字面量）与
    /// read_csv 时间列提升共用（2026-09-15 type_detection TIME 实锤）。
    /// 非法格式返回 None（调用方标 null 位，与 Date/Timestamp 列脏值同语义）。
    pub fn time_str_to_us(s: &str) -> Option<i64> {
        let t = s.trim();
        let naive = chrono::NaiveTime::parse_from_str(t, "%H:%M:%S%.f")
            .or_else(|_| chrono::NaiveTime::parse_from_str(t, "%H:%M"))
            .or_else(|_| chrono::NaiveTime::parse_from_str(t, "%I:%M:%S %p"))
            .or_else(|_| chrono::NaiveTime::parse_from_str(t, "%I:%M %p"))
            .ok()?;
        use chrono::Timelike as _;
        Some(naive.num_seconds_from_midnight() as i64 * 1_000_000 + naive.nanosecond() as i64 / 1_000)
    }

    /// 创建时间戳值（当前时间戳）
    pub fn timestamp_now() -> Self {
        use std::time::{SystemTime, UNIX_EPOCH};
        let duration = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        ExtendedValue::Timestamp(duration.as_secs() as i64)
    }

    /// 确定性时间默认表达式求值（plan60 G-07，2026-10-02）。
    ///
    /// `FieldDef.default_expr`（规范形：`CURRENT_TIMESTAMP` / `CURRENT_DATE` /
    /// `CURRENT_TIME` / `NOW`）在 INSERT 缺列填充时刻调用——SQL 标准要求函数
    /// 默认值按行插入时刻求值。输出为对应 ISO 字符串（写路径经
    /// `iso_ts_to_secs` / `iso_date_to_days` / `time_str_to_us` 同链解析，
    /// 与普通 INSERT 字符串字面量完全同构，无需新增编码分支）。
    /// 未知表达式返回 None（调用方按"无默认"走 NOT NULL 校验）。
    pub fn eval_default_expr(expr: &str) -> Option<serde_json::Value> {
        let now = chrono::Utc::now().naive_utc();
        match expr.trim().to_ascii_uppercase().as_str() {
            "CURRENT_TIMESTAMP" | "NOW" => {
                Some(serde_json::json!(now.format("%Y-%m-%d %H:%M:%S").to_string()))
            }
            "CURRENT_DATE" => Some(serde_json::json!(now.format("%Y-%m-%d").to_string())),
            "CURRENT_TIME" => Some(serde_json::json!(now.format("%H:%M:%S").to_string())),
            _ => None,
        }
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
        if matches!(bytes.first(), Some(b'+') | Some(b'-')) {
            i += 1;
        }
        let int_start = i;
        while bytes.get(i).is_some_and(|b| b.is_ascii_digit()) {
            i += 1;
        }
        if i == int_start {
            return false;
        } // 缺整数数字：""/"-"/"."/"+" 均拒
        if i < bytes.len() {
            if bytes.get(i).copied() != Some(b'.') {
                return false;
            } // 整数后非点：1-2/1a
            i += 1;
            let frac_start = i;
            while bytes.get(i).is_some_and(|b| b.is_ascii_digit()) {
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
            // len==32 已校验，切片恒在界内；get 双保险消除 panic 家族调用
            let Some(byte_str) = hex_str.get(i * 2..i * 2 + 2) else {
                return Err(format!("Invalid UUID length: {}", hex_str.len()));
            };
            let v = u8::from_str_radix(byte_str, 16)
                .map_err(|e| format!("Invalid UUID byte: {}", e))?;
            // i<16 恒在数组界内，get_mut 双保险消除 panic 家族索引
            if let Some(slot) = bytes.get_mut(i) {
                *slot = v;
            }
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
                // epoch 兜底 1970-01-01（None 分支不可达），失败时原样回退 epoch+days
                let date = chrono::NaiveDate::from_ymd_opt(1970, 1, 1)
                    .unwrap_or_default()
                    .checked_add_signed(chrono::Duration::days(*days as i64))
                    .unwrap_or_default();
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
            ExtendedValue::Enum(_) => FieldType::Enum {
                values: vec![],
                is_set: false,
            }, // 需要外部提供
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
