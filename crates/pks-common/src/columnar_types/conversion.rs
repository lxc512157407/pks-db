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
            TargetType::Vector => 22,
            TargetType::List => 23,
            TargetType::Struct => 24,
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
            ColumnValue::Vector(..) => TargetType::Vector,
            ColumnValue::List(..) => TargetType::List,
            ColumnValue::Struct(..) => TargetType::Struct,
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

#[cfg(test)]
mod tests {
    use super::*;

    fn detect(values: Vec<ColumnValue>) -> TargetType {
        detect_target_type(&values)
    }

    // ── 空输入 / 全 Null ────────────────────────────────────────

    #[test]
    fn empty_input_defaults_to_i64() {
        assert_eq!(detect(vec![]), TargetType::I64, "空列默认 I64（最常见整数列）");
    }

    #[test]
    fn all_null_input_defaults_to_i64() {
        assert_eq!(detect(vec![ColumnValue::Null, ColumnValue::Null]), TargetType::I64);
    }

    #[test]
    fn null_is_skipped_not_promoting() {
        // Null 不得把列类型抬到任何宽度
        assert_eq!(detect(vec![ColumnValue::Null, ColumnValue::I4(3)]), TargetType::I4);
    }

    // ── 单值直推 ────────────────────────────────────────────────

    #[test]
    fn single_value_direct_mapping() {
        assert_eq!(detect(vec![ColumnValue::Bool(true)]), TargetType::Bool);
        assert_eq!(detect(vec![ColumnValue::I4(1)]), TargetType::I4);
        assert_eq!(detect(vec![ColumnValue::I8(1)]), TargetType::I8);
        assert_eq!(detect(vec![ColumnValue::I16(1)]), TargetType::I16);
        assert_eq!(detect(vec![ColumnValue::I32(1)]), TargetType::I32);
        assert_eq!(detect(vec![ColumnValue::Date(10)]), TargetType::Date);
        assert_eq!(detect(vec![ColumnValue::I64(1)]), TargetType::I64);
        assert_eq!(detect(vec![ColumnValue::Time(1)]), TargetType::Time);
        assert_eq!(detect(vec![ColumnValue::Timestamp(1)]), TargetType::Timestamp);
        assert_eq!(detect(vec![ColumnValue::U8(1)]), TargetType::U8);
        assert_eq!(detect(vec![ColumnValue::U16(1)]), TargetType::U16);
        assert_eq!(detect(vec![ColumnValue::U32(1)]), TargetType::U32);
        assert_eq!(detect(vec![ColumnValue::U64(1)]), TargetType::U64);
        assert_eq!(detect(vec![ColumnValue::F32(1.0)]), TargetType::F32);
        assert_eq!(detect(vec![ColumnValue::F64(1.0)]), TargetType::F64);
        assert_eq!(detect(vec![ColumnValue::Decimal128(1, 0)]), TargetType::Decimal128);
        assert_eq!(detect(vec![ColumnValue::Bytes(vec![1])]), TargetType::Bytes);
        assert_eq!(detect(vec![ColumnValue::Json(vec![b'{', b'}'])]), TargetType::Json);
        assert_eq!(detect(vec![ColumnValue::Uuid(42)]), TargetType::Uuid);
        assert_eq!(detect(vec![ColumnValue::IPv4(1)]), TargetType::IPv4);
        assert_eq!(detect(vec![ColumnValue::IPv6(1)]), TargetType::IPv6);
        assert_eq!(detect(vec![ColumnValue::MacAddr(1)]), TargetType::MacAddr);
        assert_eq!(detect(vec![ColumnValue::Str("x".into())]), TargetType::Str);
    }

    // ── 提升链（rank 单调升）────────────────────────────────────

    #[test]
    fn promotion_i4_to_i64_to_f64() {
        assert_eq!(detect(vec![ColumnValue::I4(1), ColumnValue::I64(2)]), TargetType::I64);
        assert_eq!(
            detect(vec![ColumnValue::I4(1), ColumnValue::I64(2), ColumnValue::F64(3.0)]),
            TargetType::F64
        );
    }

    #[test]
    fn promotion_order_independent() {
        let a = detect(vec![ColumnValue::I4(1), ColumnValue::F64(1.0)]);
        let b = detect(vec![ColumnValue::F64(1.0), ColumnValue::I4(1)]);
        assert_eq!(a, b, "检测必须与输入顺序无关");
        assert_eq!(a, TargetType::F64);
    }

    #[test]
    fn u64_wider_than_f64_rank_so_promotes() {
        // rank: U64(12) > F64(14)? 不——F64 rank 14 > U64 12；F64 在后保持 F64
        assert_eq!(detect(vec![ColumnValue::U64(1), ColumnValue::F64(1.0)]), TargetType::F64);
        // U64 在后：rank U64(12) < F64(14)，不回退
        assert_eq!(detect(vec![ColumnValue::F64(1.0), ColumnValue::U64(1)]), TargetType::F64);
    }

    #[test]
    fn time_family_mixes_promote_to_timestamp() {
        // Date(5) < Timestamp(8)：混入时间戳提升
        assert_eq!(
            detect(vec![ColumnValue::Date(1), ColumnValue::Timestamp(2)]),
            TargetType::Timestamp
        );
    }

    #[test]
    fn decimal_promotes_over_ints() {
        assert_eq!(
            detect(vec![ColumnValue::I64(1), ColumnValue::Decimal128(250, 2)]),
            TargetType::Decimal128
        );
    }

    // ── Str 数字嗅探 ────────────────────────────────────────────

    #[test]
    fn numeric_string_with_int_first_promotes_no_further_than_i64() {
        // "42" parse i64 成功 → I64 候选；I64 rank 6 > I4 rank 1
        assert_eq!(
            detect(vec![ColumnValue::I4(1), ColumnValue::Str("42".into())]),
            TargetType::I64
        );
    }

    #[test]
    fn float_string_promotes_to_f64() {
        assert_eq!(detect(vec![ColumnValue::Str("2.5".into())]), TargetType::F64);
    }

    #[test]
    fn non_numeric_string_wins_over_numbers() {
        // 混入非数字字符串 → Str 保底（rank 22 高于全部数值）
        assert_eq!(
            detect(vec![ColumnValue::I64(1), ColumnValue::Str("abc".into())]),
            TargetType::Str
        );
    }

    #[test]
    fn str_rank_below_bytes_and_json() {
        assert_eq!(
            detect(vec![ColumnValue::Str("x".into()), ColumnValue::Bytes(vec![1])]),
            TargetType::Bytes
        );
        assert_eq!(
            detect(vec![ColumnValue::Str("x".into()), ColumnValue::Json(vec![])]),
            TargetType::Json
        );
    }

    // ── 特殊定长类型互斥 ────────────────────────────────────────

    #[test]
    fn same_special_type_stays_special() {
        assert_eq!(
            detect(vec![ColumnValue::Uuid(1), ColumnValue::Uuid(2)]),
            TargetType::Uuid
        );
    }

    #[test]
    fn different_special_types_fall_back_to_str() {
        assert_eq!(
            detect(vec![ColumnValue::Uuid(1), ColumnValue::IPv4(2)]),
            TargetType::Str,
            "两种特殊定长类型混合必须 Str 保底"
        );
        assert_eq!(
            detect(vec![ColumnValue::Point(1.0, 2.0), ColumnValue::Rect(0.0, 0.0, 1.0, 1.0)]),
            TargetType::Str
        );
    }

    #[test]
    fn special_then_higher_rank_still_promotes() {
        // Bytes rank 23 > Uuid rank 16 → Bytes
        assert_eq!(
            detect(vec![ColumnValue::Uuid(1), ColumnValue::Bytes(vec![1])]),
            TargetType::Bytes
        );
    }

    // ── 语义标记变体物理归一化 ──────────────────────────────────

    #[test]
    fn xml_maps_to_str() {
        assert_eq!(detect(vec![ColumnValue::Xml("<a/>".into())]), TargetType::Str);
    }

    #[test]
    fn wkb_maps_to_bytes() {
        assert_eq!(detect(vec![ColumnValue::Wkb(vec![1, 2])]), TargetType::Bytes);
    }
}
