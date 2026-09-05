use super::typed_column::TargetType;
use crate::column_value::ColumnValue;

impl TargetType {
    /// 类型 rank：用于归一化时的宽度比较（小→大）
    /// 规则：Bool < I4 < 有符号整数 < 无符号整数 < 浮点 < 定点 < 时间 < Str < Bytes < Json
    fn rank(&self) -> u8 {
        match self {
            TargetType::Bool => 0,
            TargetType::I4 => 1,
            TargetType::I8 => 2,
            TargetType::I16 => 3,
            TargetType::I32 => 4,
            TargetType::Date => 5, // i32 但语义独立
            TargetType::I64 => 6,
            TargetType::Time => 7,
            TargetType::Timestamp => 8,
            TargetType::U8 => 9,
            TargetType::U16 => 10,
            TargetType::U32 => 11,
            TargetType::U64 => 12,
            TargetType::F32 => 13,
            TargetType::F64 => 14,
            TargetType::Decimal128 => 15,
            // ── 标识符/网络/几何（特殊定长类型，互斥：不同类混合 → Str）──
            TargetType::Uuid => 16,
            TargetType::IPv4 => 17,
            TargetType::IPv6 => 18,
            TargetType::MacAddr => 19,
            TargetType::Point => 20,
            TargetType::Rect => 21,
            // ── 变长保底 ──
            TargetType::Str => 22,
            TargetType::Bytes => 23,
            TargetType::Json => 24,
        }
    }
}

/// 扫描一遍确定目标类型
///
/// 规则：
/// - 遇到更高 rank 的类型，提升
/// - 遇到 String 时尝试 parse 数值：能 parse 且当前是数值，保持；不能则提升到 Str
/// - 时间类型（Date/Time/Timestamp）若混入，提升到 Timestamp（最通用）
pub(super) fn detect_target_type(values: &[ColumnValue]) -> TargetType {
    let mut current: Option<TargetType> = None; // 第一个非 Null 值初始化

    for v in values {
        if let ColumnValue::Null = v {
            continue;
        }
        let candidate = match v {
            ColumnValue::Bool(_) => TargetType::Bool,
            ColumnValue::I4(_) => TargetType::I4,
            ColumnValue::I8(_) => TargetType::I8,
            ColumnValue::I16(_) => TargetType::I16,
            ColumnValue::I32(_) => TargetType::I32,
            ColumnValue::Date(_) => TargetType::Date,
            ColumnValue::I64(_) => TargetType::I64,
            ColumnValue::Time(_) => TargetType::Time,
            ColumnValue::Timestamp(_) => TargetType::Timestamp,
            ColumnValue::U8(_) => TargetType::U8,
            ColumnValue::U16(_) => TargetType::U16,
            ColumnValue::U32(_) => TargetType::U32,
            ColumnValue::U64(_) => TargetType::U64,
            ColumnValue::F32(_) => TargetType::F32,
            ColumnValue::F64(_) => TargetType::F64,
            ColumnValue::Decimal128(_, _) => TargetType::Decimal128,
            ColumnValue::Bytes(_) => TargetType::Bytes,
            ColumnValue::Json(_) => TargetType::Json,
            ColumnValue::Str(s) => {
                // String 尝试 parse 数值；失败则直接 Str
                if s.parse::<i64>().is_ok() {
                    TargetType::I64
                } else if s.parse::<f64>().is_ok() {
                    TargetType::F64
                } else {
                    TargetType::Str
                }
            }
            // ── 标识符与网络（定长，独立 TargetType）──
            ColumnValue::Uuid(_) => TargetType::Uuid,
            ColumnValue::IPv4(_) => TargetType::IPv4,
            ColumnValue::IPv6(_) => TargetType::IPv6,
            ColumnValue::MacAddr(_) => TargetType::MacAddr,
            // ── 几何（定长，独立 TargetType）──
            ColumnValue::Point(..) => TargetType::Point,
            ColumnValue::Rect(..) => TargetType::Rect,
            // ── 变长语义标记（物理归一化到 Str/Bytes）──
            ColumnValue::Xml(_) => TargetType::Str,
            ColumnValue::Wkb(_) => TargetType::Bytes,
            ColumnValue::Null => unreachable!(),
        };

        match &mut current {
            None => current = Some(candidate),
            Some(cur) => {
                if candidate.rank() > cur.rank() {
                    // 特殊定长类型互斥：两种不同特殊类型混合 → Str 保底
                    if is_special_type(*cur) && is_special_type(candidate) && *cur != candidate {
                        *cur = TargetType::Str;
                    } else {
                        *cur = candidate;
                    }
                }
            }
        }
    }

    // 全 Null 或空输入：默认 I64（最常见的整数列）
    current.unwrap_or(TargetType::I64)
}

/// 判断 TargetType 是否为特殊定长类型（标识符/网络/几何）
///
/// 这些类型之间互斥：两种不同特殊类型混合时统一提升到 Str。
fn is_special_type(t: TargetType) -> bool {
    matches!(
        t,
        TargetType::Uuid
            | TargetType::IPv4
            | TargetType::IPv6
            | TargetType::MacAddr
            | TargetType::Point
            | TargetType::Rect
    )
}
