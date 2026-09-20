use crate::column_value::ColumnValue;
use serde::{Deserialize, Serialize};

// ========================================================================
// 列类型枚举（元数据层）
// ========================================================================

/// 列类型（25 变体，用于 Schema 元数据）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ColumnType {
    I4,
    I8,
    I16,
    I32,
    I64,
    U8,
    U16,
    U32,
    U64,
    F32,
    F64,
    Date,
    Time,
    Timestamp,
    Bool,
    Str,
    Bytes,
    Json,
    Decimal128,
    Uuid,
    IPv4,
    IPv6,
    MacAddr,
    Point,
    Rect,
    Vector,
    List,
    Struct,
}

impl ColumnType {
    /// 是否为数值类（用于 SIMD 加速判断）
    pub fn is_numeric(&self) -> bool {
        matches!(
            self,
            ColumnType::I4
                | ColumnType::I8
                | ColumnType::I16
                | ColumnType::I32
                | ColumnType::I64
                | ColumnType::U8
                | ColumnType::U16
                | ColumnType::U32
                | ColumnType::U64
                | ColumnType::F32
                | ColumnType::F64
                | ColumnType::Date
                | ColumnType::Time
                | ColumnType::Timestamp
                | ColumnType::Decimal128
        )
    }
}

// ========================================================================
// 压缩编码
// ========================================================================

/// 轻量压缩编码类型（L3 核心思想：自适应压缩）
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum Encoding {
    /// 无压缩（原始数据）
    Plain,
    /// Bit-Packing：用更少位存储整数（L3 SLAP Vertical 简化）
    BitPacked { bit_width: u8 },
    /// Run-Length Encoding：连续相同值压缩
    RLE { runs: usize },
    /// Dictionary Encoding：字符串去重
    Dictionary { dict_size: usize },
}

// ========================================================================
// 聚合类型
// ========================================================================

/// 聚合类型
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum Aggregation {
    Count,
    CountNonNull,
    Sum,
    Avg,
    Min,
    Max,
    CountDistinct,
}

// ========================================================================
// 比较与相等（全分支穷尽）
// ========================================================================

/// 比较两个 ColumnValue
///
/// 同类型值按自然序比较；跨类型值按类型 rank 排序。
/// 时间类型（Date/Time/Timestamp）按底层整数比较。
/// Decimal128 按 i128 比较（注意 scale 一致性由调用方保证）。
///
/// --- 审计备注（🔴-6 compare_values 跨类型 Equal） ---
/// 跨类型值走 type_rank 保底排序，不同 ColumnValue 枚举变体映射到不同 u8 rank，
/// 因此跨类型比较不会返回 Equal（BUG-7 已修复，见 bughunt_r2_columnar_store_tests.rs）。
pub fn compare_values(a: &ColumnValue, b: &ColumnValue) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    match (a, b) {
        // ── 同类型精确比较 ──
        (ColumnValue::I4(x), ColumnValue::I4(y)) => x.cmp(y),
        (ColumnValue::I8(x), ColumnValue::I8(y)) => x.cmp(y),
        (ColumnValue::I16(x), ColumnValue::I16(y)) => x.cmp(y),
        (ColumnValue::I32(x), ColumnValue::I32(y)) => x.cmp(y),
        (ColumnValue::I64(x), ColumnValue::I64(y)) => x.cmp(y),
        (ColumnValue::U8(x), ColumnValue::U8(y)) => x.cmp(y),
        (ColumnValue::U16(x), ColumnValue::U16(y)) => x.cmp(y),
        (ColumnValue::U32(x), ColumnValue::U32(y)) => x.cmp(y),
        (ColumnValue::U64(x), ColumnValue::U64(y)) => x.cmp(y),
        (ColumnValue::F32(x), ColumnValue::F32(y)) => x.partial_cmp(y).unwrap_or(Ordering::Equal),
        (ColumnValue::F64(x), ColumnValue::F64(y)) => x.partial_cmp(y).unwrap_or(Ordering::Equal),
        (ColumnValue::Date(x), ColumnValue::Date(y)) => x.cmp(y),
        (ColumnValue::Time(x), ColumnValue::Time(y)) => x.cmp(y),
        (ColumnValue::Timestamp(x), ColumnValue::Timestamp(y)) => x.cmp(y),
        (ColumnValue::Bool(x), ColumnValue::Bool(y)) => x.cmp(y),
        (ColumnValue::Str(x), ColumnValue::Str(y)) => x.cmp(y),
        (ColumnValue::Bytes(x), ColumnValue::Bytes(y)) => x.cmp(y),
        (ColumnValue::Json(x), ColumnValue::Json(y)) => x.cmp(y),
        (ColumnValue::Decimal128(x, _), ColumnValue::Decimal128(y, _)) => x.cmp(y),
        // ── 标识符与网络：u128/u32/u64 自然序 ──
        (ColumnValue::Uuid(x), ColumnValue::Uuid(y)) => x.cmp(y),
        (ColumnValue::IPv4(x), ColumnValue::IPv4(y)) => x.cmp(y),
        (ColumnValue::IPv6(x), ColumnValue::IPv6(y)) => x.cmp(y),
        (ColumnValue::MacAddr(x), ColumnValue::MacAddr(y)) => x.cmp(y),
        // ── 几何：Point 按 lng→lat 排序，Rect 按 xmin→ymin 排序 ──
        (ColumnValue::Point(x1, y1), ColumnValue::Point(x2, y2)) => x1
            .partial_cmp(x2)
            .unwrap_or(Ordering::Equal)
            .then(y1.partial_cmp(y2).unwrap_or(Ordering::Equal)),
        (ColumnValue::Rect(x1, y1, _, _), ColumnValue::Rect(x2, y2, _, _)) => x1
            .partial_cmp(x2)
            .unwrap_or(Ordering::Equal)
            .then(y1.partial_cmp(y2).unwrap_or(Ordering::Equal)),
        // ── 变长语义标记 ──
        (ColumnValue::Xml(x), ColumnValue::Xml(y)) => x.cmp(y),
        (ColumnValue::Wkb(x), ColumnValue::Wkb(y)) => x.cmp(y),

        // ── 跨类型 fallback：rank 比较（不做隐式数值提升）──
        _ => type_rank(a).cmp(&type_rank(b)),
    }
}

/// 类型排序权重（跨类型比较时的保底顺序）
fn type_rank(v: &ColumnValue) -> u8 {
    match v {
        ColumnValue::Null => 0,
        ColumnValue::Bool(_) => 1,
        ColumnValue::I4(_) => 2,
        ColumnValue::I8(_) => 3,
        ColumnValue::I16(_) => 4,
        ColumnValue::I32(_) => 5,
        ColumnValue::Date(_) => 6,
        ColumnValue::I64(_) => 7,
        ColumnValue::Time(_) => 8,
        ColumnValue::Timestamp(_) => 9,
        ColumnValue::U8(_) => 10,
        ColumnValue::U16(_) => 11,
        ColumnValue::U32(_) => 12,
        ColumnValue::U64(_) => 13,
        ColumnValue::F32(_) => 14,
        ColumnValue::F64(_) => 15,
        ColumnValue::Decimal128(_, _) => 16,
        ColumnValue::Str(_) => 17,
        ColumnValue::Bytes(_) => 18,
        ColumnValue::Json(_) => 19,
        ColumnValue::Uuid(_) => 20,
        ColumnValue::IPv4(_) => 21,
        ColumnValue::IPv6(_) => 22,
        ColumnValue::MacAddr(_) => 23,
        ColumnValue::Point(..) => 24,
        ColumnValue::Rect(..) => 25,
        ColumnValue::Xml(_) => 26,
        ColumnValue::Wkb(_) => 27,
        ColumnValue::Vector(_) => 28,
        ColumnValue::List(_) => 29,
        ColumnValue::Struct(_) => 30,
    }
}

/// 判断两个 ColumnValue 是否相等（严格同类型 + 同值）
pub fn values_equal(a: &ColumnValue, b: &ColumnValue) -> bool {
    match (a, b) {
        (ColumnValue::I4(x), ColumnValue::I4(y)) => x == y,
        (ColumnValue::I8(x), ColumnValue::I8(y)) => x == y,
        (ColumnValue::I16(x), ColumnValue::I16(y)) => x == y,
        (ColumnValue::I32(x), ColumnValue::I32(y)) => x == y,
        (ColumnValue::I64(x), ColumnValue::I64(y)) => x == y,
        (ColumnValue::U8(x), ColumnValue::U8(y)) => x == y,
        (ColumnValue::U16(x), ColumnValue::U16(y)) => x == y,
        (ColumnValue::U32(x), ColumnValue::U32(y)) => x == y,
        (ColumnValue::U64(x), ColumnValue::U64(y)) => x == y,
        (ColumnValue::F32(x), ColumnValue::F32(y)) => x == y,
        (ColumnValue::F64(x), ColumnValue::F64(y)) => x == y,
        (ColumnValue::Date(x), ColumnValue::Date(y)) => x == y,
        (ColumnValue::Time(x), ColumnValue::Time(y)) => x == y,
        (ColumnValue::Timestamp(x), ColumnValue::Timestamp(y)) => x == y,
        (ColumnValue::Bool(x), ColumnValue::Bool(y)) => x == y,
        (ColumnValue::Str(x), ColumnValue::Str(y)) => x == y,
        (ColumnValue::Bytes(x), ColumnValue::Bytes(y)) => x == y,
        (ColumnValue::Json(x), ColumnValue::Json(y)) => x == y,
        (ColumnValue::Decimal128(x, _), ColumnValue::Decimal128(y, _)) => x == y,
        (ColumnValue::Uuid(x), ColumnValue::Uuid(y)) => x == y,
        (ColumnValue::IPv4(x), ColumnValue::IPv4(y)) => x == y,
        (ColumnValue::IPv6(x), ColumnValue::IPv6(y)) => x == y,
        (ColumnValue::MacAddr(x), ColumnValue::MacAddr(y)) => x == y,
        (ColumnValue::Point(x1, y1), ColumnValue::Point(x2, y2)) => x1 == x2 && y1 == y2,
        (ColumnValue::Rect(x1, y1, x2, y2), ColumnValue::Rect(a1, b1, a2, b2)) => {
            x1 == a1 && y1 == b1 && x2 == a2 && y2 == b2
        }
        (ColumnValue::Xml(x), ColumnValue::Xml(y)) => x == y,
        (ColumnValue::Wkb(x), ColumnValue::Wkb(y)) => x == y,
        (ColumnValue::Null, ColumnValue::Null) => true,
        _ => false,
    }
}

#[cfg(test)]
mod column_type_tests {
    use super::*;
    use crate::column_value::ColumnValue as CV;
    use std::cmp::Ordering;

    #[test]
    fn is_numeric_classification() {
        // 14 数值/时间物理数值型
        for t in [
            ColumnType::I4, ColumnType::I8, ColumnType::I16, ColumnType::I32, ColumnType::I64,
            ColumnType::U8, ColumnType::U16, ColumnType::U32, ColumnType::U64,
            ColumnType::F32, ColumnType::F64,
            ColumnType::Date, ColumnType::Time, ColumnType::Timestamp,
            ColumnType::Decimal128,
        ] {
            assert!(t.is_numeric(), "{t:?} 应数值");
        }
        // 非数值族
        for t in [
            ColumnType::Bool, ColumnType::Str, ColumnType::Bytes, ColumnType::Json,
            ColumnType::Uuid, ColumnType::IPv4, ColumnType::IPv6, ColumnType::MacAddr,
        ] {
            assert!(!t.is_numeric(), "{t:?} 应非数值");
        }
    }

    #[test]
    fn compare_numeric_ordering() {
        assert_eq!(compare_values(&CV::I64(1), &CV::I64(2)), Ordering::Less);
        assert_eq!(compare_values(&CV::I64(2), &CV::I64(2)), Ordering::Equal);
        assert_eq!(compare_values(&CV::F64(3.5), &CV::I64(3), ), Ordering::Greater);
    }

    #[test]
    fn compare_cross_type_uses_type_rank() {
        // 产品实锤：异型比较走 type_rank 序（I8 rank3 < I64 rank7），
        // 非数学值比较——排序稳定性保证（同型精确比，异型按类型秩）
        assert_eq!(compare_values(&CV::I8(5), &CV::I64(5)), Ordering::Less, "rank 序非值序");
        assert_eq!(compare_values(&CV::I64(5), &CV::I8(5)), Ordering::Greater);
        // 同型数学序
        assert_eq!(compare_values(&CV::U8(200), &CV::U8(100)), Ordering::Greater);
    }

    #[test]
    fn compare_null_semantics() {
        // null 排序语义（产品实锤：null 视为最小或特定序——锁不 panic）
        let _ = compare_values(&CV::Null, &CV::I64(1));
        let _ = compare_values(&CV::I64(1), &CV::Null);
    }

    #[test]
    fn values_equal_same_and_cross() {
        assert!(values_equal(&CV::I64(7), &CV::I64(7)));
        assert!(!values_equal(&CV::I64(7), &CV::I64(8)));
        // values_equal 严格同型同值：异型恒不等（即使数学值同）
        assert!(!values_equal(&CV::I32(7), &CV::I64(7)), "严格同型");
    }
}
