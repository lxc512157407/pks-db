use super::*;
/// pending 非空时（未 finalize 的边缘路径）回退到旧 get+column_value_to_compact。
#[inline]
pub fn column_get_compact(col: &ColumnBlock, offset: usize) -> CompactValue {
    if offset >= col.row_count {
        return CompactValue::Null;
    }
    // null 标记优先
    if col.null_bitmap.get(offset).copied().unwrap_or(false) {
        return CompactValue::Null;
    }
    // 未 finalize 的边缘路径：回退
    if !col.pending.is_empty() {
        return col
            .get(offset)
            .map(|v| super::utils::column_value_to_compact(&v))
            .unwrap_or(CompactValue::Null);
    }
    // 主路径：typed buffer 下标直达
    typed_get_compact(&col.data, offset)
}

/// TypedColumn 下标 → CompactValue（28 变体 → 10 变体，一次 match；
/// 产出侧含 plan28 Decimal128 与 batch-3 Vector 原生承载）
#[inline]
pub(crate) fn typed_get_compact(data: &TypedColumn, row: usize) -> CompactValue {
    match data {
        // 整数（有符号）→ I64
        TypedColumn::I4(i4) => {
            if row >= i4.len() {
                return CompactValue::Null;
            }
            let buf = i4.buf();
            let byte_idx = row / 2;
            let packed = buf[byte_idx];
            let nibble = if row.is_multiple_of(2) {
                (packed >> 4) & 0x0F
            } else {
                packed & 0x0F
            };
            let signed = if nibble >= 8 {
                (nibble as i8) - 16
            } else {
                nibble as i8
            };
            CompactValue::I64(signed as i64)
        }
        TypedColumn::I8(v) => v
            .get(row)
            .map(|&x| CompactValue::I64(x as i64))
            .unwrap_or(CompactValue::Null),
        TypedColumn::I16(v) => v
            .get(row)
            .map(|&x| CompactValue::I64(x as i64))
            .unwrap_or(CompactValue::Null),
        TypedColumn::I32(v) => v
            .get(row)
            .map(|&x| CompactValue::I64(x as i64))
            .unwrap_or(CompactValue::Null),
        TypedColumn::I64(v) => v
            .get(row)
            .copied()
            .map(CompactValue::I64)
            .unwrap_or(CompactValue::Null),
        // 整数（无符号）→ U64
        TypedColumn::U8(v) => v
            .get(row)
            .map(|&x| CompactValue::U64(x as u64))
            .unwrap_or(CompactValue::Null),
        TypedColumn::U16(v) => v
            .get(row)
            .map(|&x| CompactValue::U64(x as u64))
            .unwrap_or(CompactValue::Null),
        TypedColumn::U32(v) => v
            .get(row)
            .map(|&x| CompactValue::U64(x as u64))
            .unwrap_or(CompactValue::Null),
        TypedColumn::U64(v) => v
            .get(row)
            .copied()
            .map(CompactValue::U64)
            .unwrap_or(CompactValue::Null),
        // 浮点 → F64（F32 widen）
        TypedColumn::F32(v) => v
            .get(row)
            .map(|&x| CompactValue::F64(x as f64))
            .unwrap_or(CompactValue::Null),
        TypedColumn::F64(v) => v
            .get(row)
            .copied()
            .map(CompactValue::F64)
            .unwrap_or(CompactValue::Null),
        // 时间（物理整数）→ I64
        TypedColumn::Date(v) => v
            .get(row)
            .map(|&x| CompactValue::I64(x as i64))
            .unwrap_or(CompactValue::Null),
        TypedColumn::Time(v) => v
            .get(row)
            .copied()
            .map(CompactValue::I64)
            .unwrap_or(CompactValue::Null),
        TypedColumn::Timestamp(v) => v
            .get(row)
            .copied()
            .map(CompactValue::I64)
            .unwrap_or(CompactValue::Null),
        // Bool
        TypedColumn::Bool(v) => v
            .get(row)
            .copied()
            .map(CompactValue::Bool)
            .unwrap_or(CompactValue::Null),
        // Str → SmallStr/String（复用现有优化逻辑）
        TypedColumn::Str(v) => match v.get_str(row) {
            Some(s) => str_to_compact(s),
            None => CompactValue::Null,
        },
        // Bytes → String(hex)
        TypedColumn::Bytes(v) => v
            .get(row)
            .map(|b| str_to_compact(&hex_encode(b)))
            .unwrap_or(CompactValue::Null),
        // Json → 解析失败回退 String
        TypedColumn::Json(v) => match v.get(row) {
            Some(b) => serde_json::from_slice::<Value>(b)
                .map(CompactValue::Json)
                .unwrap_or_else(|_| str_to_compact(String::from_utf8_lossy(b).as_ref())),
            None => CompactValue::Null,
        },
        // 定点数 → Decimal128(i128, scale)。plan28 DSQP 补齐：
        // 行路径 scan 物化为数值变体，eval_filter_op/聚合/排序按数值语义消费；
        // buffer 落盘（encode_v3_value）与 gRPC（compact_value_to_json）统一编码为
        // canonical 字符串（"1.01"），与改造前 Str 列线格式一致。
        TypedColumn::Decimal128(v, scale) => v
            .get(row)
            .map_or(CompactValue::Null, |&x| CompactValue::Decimal128(x, *scale)),
        // 标识符 / 网络 → String
        TypedColumn::Uuid(v) => v
            .get(row)
            .map(|&x| str_to_compact(&format!("{:032x}", x)))
            .unwrap_or(CompactValue::Null),
        TypedColumn::IPv4(v) => v
            .get(row)
            .map(|&x| str_to_compact(&format!("{}", x)))
            .unwrap_or(CompactValue::Null),
        TypedColumn::IPv6(v) => v
            .get(row)
            .map(|&x| str_to_compact(&format!("{:032x}", x)))
            .unwrap_or(CompactValue::Null),
        TypedColumn::MacAddr(v) => v
            .get(row)
            .map(|&x| str_to_compact(&format!("{:012x}", x)))
            .unwrap_or(CompactValue::Null),
        // 几何 → String
        TypedColumn::Point(v) => v
            .get(row)
            .map(|p| str_to_compact(&format!("{},{}", p[0], p[1])))
            .unwrap_or(CompactValue::Null),
        TypedColumn::Rect(v) => v
            .get(row)
            .map(|r| str_to_compact(&format!("{},{},{},{}", r[0], r[1], r[2], r[3])))
            .unwrap_or(CompactValue::Null),
        // batch-3：向量直读（CompactValue::Vector 原生承载——不再经 JSON 字符串）
        TypedColumn::Vector(v) => v
            .get(row)
            .map(|vec| CompactValue::Vector(vec.clone()))
            .unwrap_or(CompactValue::Null),
        // batch-4：嵌套直读（CompactValue 无嵌套变体——Json 文本中转，
        // 帧层 roundtrip 由 enc 13/14 承担；通用行读消费 JSON）
        TypedColumn::List(v) => v
            .get(row)
            .map(|vals| CompactValue::Json(serde_json::Value::String(format!("{vals:?}"))))
            .unwrap_or(CompactValue::Null),
        TypedColumn::Struct(v) => v
            .get(row)
            .map(|fields| CompactValue::Json(serde_json::Value::String(format!("{fields:?}"))))
            .unwrap_or(CompactValue::Null),
    }
}

// ========================================================================
// 第十四批洼地清偿：typed_get_compact 28 变体直读矩阵。
// ========================================================================
#[cfg(test)]
mod r25_typed_get_compact_matrix_tests {
    use super::*;
    use crate::columnar_store::ColumnValue;

    fn compact_of(vals: Vec<ColumnValue>, row: usize) -> CompactValue {
        let col = ColumnBlock::from_values(vals);
        typed_get_compact(&col.data, row)
    }

    /// 未 finalize 的 pending 回退臂（28-31）+ typed OOB → Null。
    #[test]
    fn r25_pending_fallback_and_oob() {
        let mut col = ColumnBlock::new();
        col.push(ColumnValue::I64(42));
        assert!(matches!(column_get_compact(&col, 0), CompactValue::I64(42)));
        let done = ColumnBlock::from_values(vec![ColumnValue::I64(1)]);
        assert!(matches!(
            typed_get_compact(&done.data, 9),
            CompactValue::Null
        ));
    }

    /// I4 nibble：负数符号扩展 + 奇偶 lane + OOB Null。
    #[test]
    fn r25_i4_nibble() {
        let vals = vec![ColumnValue::I4(-8), ColumnValue::I4(7), ColumnValue::I4(-1)];
        assert!(matches!(compact_of(vals.clone(), 0), CompactValue::I64(-8)));
        assert!(matches!(compact_of(vals.clone(), 1), CompactValue::I64(7)));
        assert!(matches!(compact_of(vals.clone(), 2), CompactValue::I64(-1)));
        assert!(matches!(compact_of(vals, 9), CompactValue::Null));
    }

    /// 时间/布尔/日期族臂（OOB 均落 Null）。
    #[test]
    fn r25_time_bool_int_arms() {
        assert!(matches!(
            compact_of(vec![ColumnValue::Time(7)], 0),
            CompactValue::I64(7)
        ));
        assert!(matches!(
            compact_of(vec![ColumnValue::Timestamp(9)], 0),
            CompactValue::I64(9)
        ));
        assert!(matches!(
            compact_of(vec![ColumnValue::Bool(true)], 0),
            CompactValue::Bool(true)
        ));
        assert!(matches!(
            compact_of(vec![ColumnValue::Bool(true)], 5),
            CompactValue::Null
        ));
        assert!(matches!(
            compact_of(vec![ColumnValue::Date(100)], 0),
            CompactValue::I64(100)
        ));
    }

    /// 变长族：Str / Bytes hex / Json 双形态（合法解析 + 解析失败回退串）。
    #[test]
    fn r25_varlen_arms() {
        let s = compact_of(vec![ColumnValue::Str("x".into())], 0);
        assert!(matches!(
            s,
            CompactValue::SmallStr(_) | CompactValue::String(_)
        ));
        let b = compact_of(vec![ColumnValue::Bytes(vec![1, 2])], 0);
        assert!(matches!(
            b,
            CompactValue::SmallStr(_) | CompactValue::String(_)
        ));
        let j = compact_of(vec![ColumnValue::Json(br#"{"k":1}"#.to_vec())], 0);
        assert!(matches!(j, CompactValue::Json(_)));
        let bad = compact_of(vec![ColumnValue::Json(b"{nope".to_vec())], 0);
        assert!(matches!(
            bad,
            CompactValue::SmallStr(_) | CompactValue::String(_)
        ));
        assert!(matches!(
            compact_of(vec![ColumnValue::Str("x".into())], 4),
            CompactValue::Null
        ));
    }

    /// 标识/网络/几何族 → 字符串化 + Decimal128 原生数值变体。
    #[test]
    fn r25_identity_and_geo_arms() {
        for vals in [
            vec![ColumnValue::Uuid(0x0102)],
            vec![ColumnValue::IPv4(0x7F00_0001)],
            vec![ColumnValue::IPv6(1)],
            vec![ColumnValue::MacAddr(0xAABBCCDDEEFF)],
            vec![ColumnValue::Point(1.0, 2.0)],
            vec![ColumnValue::Rect(0.0, 0.0, 3.0, 4.0)],
        ] {
            let c = compact_of(vals, 0);
            assert!(
                matches!(c, CompactValue::SmallStr(_) | CompactValue::String(_)),
                "标识/几何应字符串化"
            );
        }
        assert!(matches!(
            compact_of(vec![ColumnValue::Decimal128(250, 2)], 0),
            CompactValue::Decimal128(250, 2)
        ));
    }
}
