//! 列值契约类型（Plan34：自 src/storage/columnar_store/types.rs 下沉）
//!
//! 定位：跨 crate 共享的单值类型（graph_store 顶点/边属性、协议层 DSQP/JSON
//! 交互、SQL 参数绑定）。物理列存（TypedColumn/VarLenBuffer 等）仍留
//! columnar_store，不随本类型下沉。
//! 铁律：只放纯数据类型及自包含方法（serde derive、getter），不放跨域逻辑。

use serde::{Deserialize, Serialize};

/// 列值类型（31 变体，含 Null）
///
/// 用途：DSQP/JSON 协议交互、SQL 参数绑定、单值内存计算。
/// 物理存储不直接用这个 enum，而是经过 `TypedColumn::from_values` 归一化后
/// 存入 `TypedColumn`（连续 typed buffer；Xml/Wkb/List/Struct 归一化到
/// Str/Bytes/Vector 等物理形态，变体数与 TypedColumn 不必相等）。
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
    // ── 向量（batch-3，AI 原生；dim 由列 schema 权威表达）──
    Vector(Box<[f32]>),
    // ── 嵌套（batch-4，§4.3.4/4.3.5——递归形态，深度上限 32 帧层校验）──
    /// 变长列表（每行子值数可变；子值递归 ColumnValue）
    List(Vec<ColumnValue>),
    /// 结构体行（字段名+值序偶；字段序稳定）
    Struct(Vec<(String, ColumnValue)>),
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
            ColumnValue::I64(v) => Some(*v),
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
            | ColumnValue::Vector(_)
            | ColumnValue::List(_)
            | ColumnValue::Struct(_)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// as_i64：全部数值/时间/Bool 变体
    #[test]
    fn as_i64_numeric_family() {
        assert_eq!(ColumnValue::I4(-5).as_i64(), Some(-5));
        assert_eq!(ColumnValue::I8(7).as_i64(), Some(7));
        assert_eq!(ColumnValue::I16(1000).as_i64(), Some(1000));
        assert_eq!(ColumnValue::I32(100_000).as_i64(), Some(100_000));
        assert_eq!(ColumnValue::I64(i64::MIN).as_i64(), Some(i64::MIN));
        assert_eq!(ColumnValue::U8(255).as_i64(), Some(255));
        assert_eq!(ColumnValue::U16(65535).as_i64(), Some(65535));
        assert_eq!(ColumnValue::U32(u32::MAX).as_i64(), Some(u32::MAX as i64));
        assert_eq!(ColumnValue::Bool(true).as_i64(), Some(1));
        assert_eq!(ColumnValue::Date(19_000).as_i64(), Some(19_000));
        assert_eq!(ColumnValue::Time(86_400_000_000_000).as_i64(), Some(86_400_000_000_000));
        assert_eq!(ColumnValue::Timestamp(1_700_000_000_000_000).as_i64(), Some(1_700_000_000_000_000));
    }

    /// as_i64：U64 超 i64 上限返回 None（防截断）
    #[test]
    fn as_i64_u64_overflow_is_none() {
        assert_eq!(ColumnValue::U64(u64::MAX).as_i64(), None);
        assert_eq!(ColumnValue::U64(i64::MAX as u64).as_i64(), Some(i64::MAX));
    }

    /// as_i64：Decimal128 范围内/外
    #[test]
    fn as_i64_decimal128_range() {
        assert_eq!(ColumnValue::Decimal128(123, 2).as_i64(), Some(123));
        assert_eq!(ColumnValue::Decimal128(i128::MAX, 0).as_i64(), None);
        assert_eq!(ColumnValue::Decimal128(i128::MIN, 0).as_i64(), None);
    }

    /// as_i64：Str 可解析/不可解析；几何/网络/Null 一律 None
    #[test]
    fn as_i64_string_and_unsupported() {
        assert_eq!(ColumnValue::Str("42".into()).as_i64(), Some(42));
        assert_eq!(ColumnValue::Str("-7".into()).as_i64(), Some(-7));
        assert_eq!(ColumnValue::Str("abc".into()).as_i64(), None);
        assert_eq!(ColumnValue::Str("3.14".into()).as_i64(), None, "浮点串不是合法 i64");
        assert_eq!(ColumnValue::Null.as_i64(), None);
        assert_eq!(ColumnValue::Uuid(1).as_i64(), None);
        assert_eq!(ColumnValue::Point(1.0, 2.0).as_i64(), None);
    }

    /// as_f64：Str 浮点串直接 parse（修复回归："3.14" 不得变 0.0）
    #[test]
    fn as_f64_string_float_parse() {
        assert_eq!(ColumnValue::Str("3.14".into()).as_f64(), Some(3.14));
        assert_eq!(ColumnValue::Str("1e3".into()).as_f64(), Some(1000.0));
        assert_eq!(ColumnValue::Str("not_a_num".into()).as_f64(), None);
    }

    /// as_f64：Decimal128 感知 scale（unscaled 25000 scale=2 → 250.0）
    #[test]
    fn as_f64_decimal128_respects_scale() {
        assert_eq!(ColumnValue::Decimal128(25_000, 2).as_f64(), Some(250.0));
        assert_eq!(ColumnValue::Decimal128(-1234, 3).as_f64(), Some(-1.234));
    }

    /// as_f64：整型 widen + 浮点直通
    #[test]
    fn as_f64_widening() {
        assert_eq!(ColumnValue::I32(7).as_f64(), Some(7.0));
        assert_eq!(ColumnValue::F64(0.5).as_f64(), Some(0.5));
        assert_eq!(ColumnValue::F32(1.5).as_f64(), Some(1.5));
        assert_eq!(ColumnValue::Bool(true).as_f64(), Some(1.0));
    }

    /// as_str / as_bool / as_bytes 通道正确性
    #[test]
    fn typed_getters_route_correctly() {
        assert_eq!(ColumnValue::Str("hi".into()).as_str(), Some("hi"));
        assert_eq!(ColumnValue::Xml("<a/>".into()).as_str(), Some("<a/>"));
        assert_eq!(ColumnValue::I32(1).as_str(), None);

        assert_eq!(ColumnValue::Bool(false).as_bool(), Some(false));
        assert_eq!(ColumnValue::I64(1).as_bool(), None);

        let b = ColumnValue::Bytes(vec![1, 2]);
        assert_eq!(b.as_bytes(), Some(&[1u8, 2][..]));
        let j = ColumnValue::Json(b"{}".to_vec());
        assert_eq!(j.as_bytes(), Some(&b"{}"[..]));
        let w = ColumnValue::Wkb(vec![0]);
        assert!(w.as_bytes().is_some());
        assert!(ColumnValue::Str("x".into()).as_bytes().is_none());
    }

    /// is_null / is_numeric 分类
    #[test]
    fn null_and_numeric_classification() {
        assert!(ColumnValue::Null.is_null());
        assert!(!ColumnValue::Str(String::new()).is_null());

        for v in [
            ColumnValue::I4(1),
            ColumnValue::U64(1),
            ColumnValue::F32(0.0),
            ColumnValue::F64(0.0),
            ColumnValue::Date(0),
            ColumnValue::Time(0),
            ColumnValue::Timestamp(0),
            ColumnValue::Decimal128(1, 0),
        ] {
            assert!(v.is_numeric(), "{:?} 应为数值", v);
        }
        for v in [
            ColumnValue::Bool(true),
            ColumnValue::Str("1".into()),
            ColumnValue::Bytes(vec![]),
            ColumnValue::Point(0.0, 0.0),
            ColumnValue::Null,
        ] {
            assert!(!v.is_numeric(), "{:?} 不应为数值", v);
        }
    }

    /// serde 往返：代表变体保真
    #[test]
    fn serde_roundtrip_representative_variants() {
        for v in [
            ColumnValue::I64(-9),
            ColumnValue::U64(u64::MAX),
            ColumnValue::F64(2.5),
            ColumnValue::Timestamp(123),
            ColumnValue::Bool(true),
            ColumnValue::Str("文本".into()),
            ColumnValue::Bytes(vec![1, 2, 3]),
            ColumnValue::Decimal128(-105, 2),
            ColumnValue::Uuid(42),
            ColumnValue::IPv4(0x7F000001),
            ColumnValue::Point(1.5, 2.5),
            ColumnValue::Rect(0.0, 0.0, 1.0, 1.0),
            ColumnValue::Null,
        ] {
            let s = serde_json::to_string(&v).unwrap();
            let back: ColumnValue = serde_json::from_str(&s).unwrap();
            assert_eq!(back, v, "serde 往返失真: {s}");
        }
    }
}
