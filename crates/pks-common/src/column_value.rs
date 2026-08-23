//! 列值契约类型（Plan34：自 src/storage/columnar_store/types.rs 下沉）
//!
//! 定位：跨 crate 共享的单值类型（graph_store 顶点/边属性、协议层 DSQP/JSON
//! 交互、SQL 参数绑定）。物理列存（TypedColumn/VarLenBuffer 等）仍留
//! columnar_store，不随本类型下沉。
//! 铁律：只放纯数据类型及自包含方法（serde derive、getter），不放跨域逻辑。

use serde::{Deserialize, Serialize};

/// 列值类型（28 变体，含 Null）
///
/// 用途：DSQP/JSON 协议交互、SQL 参数绑定、单值内存计算。
/// 物理存储不直接用这个 enum，而是经过 `TypedColumn::from_values` 归一化后
/// 存入 `TypedColumn`（连续 typed buffer）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ColumnValue {
    // ── 整数（有符号）──
    /// 半字节整数（-8 ~ 7），单值用 i8 承载，物理存储由 TypedColumn::I4 打包
    I4(i8),
    I8(i8),
    I16(i16),
    I32(i32),
    I64(i64),
    // ── 整数（无符号）──
    U8(u8),
    U16(u16),
    U32(u32),
    U64(u64),
    // ── 浮点 ──
    F32(f32),
    F64(f64),
    // ── 时间（物理为整数，语义层格式化；统一 UTC 存储，禁止本地时区）──
    /// 日期：自 epoch 以来的天数（i32）
    Date(i32),
    /// 时间：自午夜以来的纳秒数（i64）
    Time(i64),
    /// 时间戳：自 epoch 以来的微秒数（i64，UTC）
    Timestamp(i64),
    // ── 其他 ──
    Bool(bool),
    Str(String),
    Bytes(Vec<u8>),
    /// 二进制 JSON（JSONB 格式），物理同 Bytes，语义层走 simd-json 解析
    Json(Vec<u8>),
    /// 128 位定点数（scale 由值本身携带）
    Decimal128(i128, u8),
    // ── 标识符与网络（定长二进制，SIMD 友好）──
    /// UUID（128 位，裸 u128 承载；u64×2 比较，哈希友好）
    Uuid(u128),
    /// IPv4 地址（u32，点分格式只在语义层转换）
    IPv4(u32),
    /// IPv6 地址（u128，裸整数承载）
    IPv6(u128),
    /// MAC 地址（u64，低 48 位有效，高 16 位为 0）
    MacAddr(u64),
    // ── 几何（LBS 场景，配套 R-Tree 插件）──
    /// 二维点 (lng, lat)，双 f64 紧排，AVX2 一次 load 2 点
    Point(f64, f64),
    /// 矩形 MBR (xmin, ymin, xmax, ymax)，R-Tree 节点原生类型
    Rect(f64, f64, f64, f64),
    // ── 变长语义标记（物理归一化到 Str/Bytes，不新增 TypedColumn 变体）──
    /// XML 文档（物理同 Str，XPath 优化属应用层）
    Xml(String),
    /// WKB 几何（Well-Known Binary，物理同 Bytes，Polygon/Path 等变长几何）
    Wkb(Vec<u8>),
    // ── 空值 ──
    Null,
}

impl ColumnValue {
    /// 尝试转为 i64（数值类型 sign/zero-extend；String 尝试 parse；其他返回 None）
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            ColumnValue::I4(v) => Some(*v as i64),
            ColumnValue::I8(v) => Some(*v as i64),
            ColumnValue::I16(v) => Some(*v as i64),
            ColumnValue::I32(v) => Some(*v as i64),
            ColumnValue::I64(v) => Some(*v as i64),
            ColumnValue::U8(v) => Some(*v as i64),
            ColumnValue::U16(v) => Some(*v as i64),
            ColumnValue::U32(v) => Some(*v as i64),
            ColumnValue::U64(v) => {
                if *v <= i64::MAX as u64 {
                    Some(*v as i64)
                } else {
                    None
                }
            }
            ColumnValue::Date(days) => Some(*days as i64),
            ColumnValue::Time(ns) => Some(*ns),
            ColumnValue::Timestamp(us) => Some(*us),
            ColumnValue::Bool(b) => Some(*b as i64),
            ColumnValue::F32(v) => Some(*v as i64),
            ColumnValue::F64(v) => Some(*v as i64),
            ColumnValue::Decimal128(v, _) => {
                if *v <= i64::MAX as i128 && *v >= i64::MIN as i128 {
                    Some(*v as i64)
                } else {
                    None
                }
            }
            ColumnValue::Str(s) => s.parse::<i64>().ok(),
            ColumnValue::Bytes(_)
            | ColumnValue::Json(_)
            | ColumnValue::Xml(_)
            | ColumnValue::Wkb(_)
            | ColumnValue::Uuid(_)
            | ColumnValue::IPv4(_)
            | ColumnValue::IPv6(_)
            | ColumnValue::MacAddr(_)
            | ColumnValue::Point(..)
            | ColumnValue::Rect(..)
            | ColumnValue::Null => None,
        }
    }

    /// 尝试转为 f64（数值类型 widen；String 尝试 parse；其他返回 None）
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            ColumnValue::F32(v) => Some(*v as f64),
            ColumnValue::F64(v) => Some(*v),
            // Decimal128 感知 scale：裸 unscaled i128 直接转 f64 会放大 10^scale 倍，
            // zone map 剪枝（may_contain 的 as_numeric 路径）拿它对查询探针比较
            // 会整块假阴性（"250.00" 探针 250.0 vs unscaled 25000.0 → 误剪）。
            ColumnValue::Decimal128(v, scale) => Some(*v as f64 / 10_f64.powi(*scale as i32)),
            // 修复：Str 必须直接 parse::<f64>()，不能走 as_i64() → parse::<i64>()
            // 原因：detect_target_type 把 "3.14" 识别为 F64 列后，fill 阶段调用
            // as_f64()，若走 as_i64() 会 parse::<i64>() 失败 → None → unwrap_or(0.0)
            // → 数据静默丢失（"3.14" 变 0.0）。
            ColumnValue::Str(s) => s.parse::<f64>().ok(),
            _ => self.as_i64().map(|i| i as f64),
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            ColumnValue::Str(v) => Some(v),
            ColumnValue::Xml(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            ColumnValue::Bool(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            ColumnValue::Bytes(v) => Some(v),
            ColumnValue::Json(v) => Some(v),
            ColumnValue::Wkb(v) => Some(v),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, ColumnValue::Null)
    }

    /// 是否为数值类（整数 / 浮点 / 定点 / 时间戳底层）
    pub fn is_numeric(&self) -> bool {
        matches!(
            self,
            ColumnValue::I4(_)
                | ColumnValue::I8(_)
                | ColumnValue::I16(_)
                | ColumnValue::I32(_)
                | ColumnValue::I64(_)
                | ColumnValue::U8(_)
                | ColumnValue::U16(_)
                | ColumnValue::U32(_)
                | ColumnValue::U64(_)
                | ColumnValue::F32(_)
                | ColumnValue::F64(_)
                | ColumnValue::Date(_)
                | ColumnValue::Time(_)
                | ColumnValue::Timestamp(_)
                | ColumnValue::Decimal128(_, _)
        )
    }
}
