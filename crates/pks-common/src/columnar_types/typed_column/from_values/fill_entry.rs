use super::*;
impl TypedColumn {
    /// 从 `Vec<ColumnValue>` 构造 `TypedColumn`，自动归一化。
    ///
    /// 归一化规则（写入时类型提升，避免异质列）：
    /// 1. 跳过 Null（由调用方维护 null_bitmap）
    /// 2. String 尝试 parse 成当前候选数值类型，失败则整列提升到 Str
    /// 3. 数值类型按宽度自然 widen（I8 → I16 → I32 → I64 → F64）
    /// 4. 无法协调时统一提升到 Str（保底，不丢数据）
    ///
    /// 返回 `(TypedColumn, Vec<bool> null_bitmap)`
    pub fn from_values(values: &[ColumnValue]) -> (Self, Vec<bool>) {
        let n = values.len();
        let mut null_bitmap = vec![false; n];

        // 空输入默认 I64（最常见的整数列）
        if n == 0 {
            return (TypedColumn::I64(Arc::new(Vec::new())), null_bitmap);
        }

        // 第一遍：确定目标类型（跳过 Null）
        let target = detect_target_type(values);

        // 第二遍：按目标类型填充（分发到对应 typed 填充辅助，主函数仅 dispatch）
        let col = match target {
            TargetType::I4 => Self::fill_i4(values, &mut null_bitmap),
            TargetType::I8 => {
                TypedColumn::I8(Self::fill_scalar(values, &mut null_bitmap, 0, |x| {
                    x.as_i64().unwrap_or(0) as i8
                }))
            }
            TargetType::I16 => {
                TypedColumn::I16(Self::fill_scalar(values, &mut null_bitmap, 0, |x| {
                    x.as_i64().unwrap_or(0) as i16
                }))
            }
            TargetType::I32 => TypedColumn::I32(Arc::new(Self::fill_scalar(
                values,
                &mut null_bitmap,
                0,
                |x| x.as_i64().unwrap_or(0) as i32,
            ))),
            TargetType::I64 => TypedColumn::I64(Arc::new(Self::fill_scalar(
                values,
                &mut null_bitmap,
                0,
                |x| x.as_i64().unwrap_or(0),
            ))),
            TargetType::U8 => {
                TypedColumn::U8(Self::fill_scalar(values, &mut null_bitmap, 0, |x| {
                    x.as_i64().unwrap_or(0) as u8
                }))
            }
            TargetType::U16 => {
                TypedColumn::U16(Self::fill_scalar(values, &mut null_bitmap, 0, |x| {
                    x.as_i64().unwrap_or(0) as u16
                }))
            }
            TargetType::U32 => {
                TypedColumn::U32(Self::fill_scalar(values, &mut null_bitmap, 0, |x| {
                    x.as_i64().unwrap_or(0) as u32
                }))
            }
            TargetType::U64 => Self::fill_u64(values, &mut null_bitmap),
            TargetType::F32 => {
                TypedColumn::F32(Self::fill_scalar(values, &mut null_bitmap, 0.0, |x| {
                    x.as_f64().unwrap_or(0.0) as f32
                }))
            }
            TargetType::F64 => TypedColumn::F64(Arc::new(Self::fill_scalar(
                values,
                &mut null_bitmap,
                0.0,
                |x| x.as_f64().unwrap_or(0.0),
            ))),
            TargetType::Date => Self::fill_date(values, &mut null_bitmap),
            TargetType::Time => Self::fill_time(values, &mut null_bitmap),
            TargetType::Timestamp => Self::fill_timestamp(values, &mut null_bitmap),
            TargetType::Bool => TypedColumn::Bool(Arc::new(Self::fill_scalar(
                values,
                &mut null_bitmap,
                false,
                |x| x.as_bool().unwrap_or(false),
            ))),
            TargetType::Decimal128 => Self::fill_decimal128(values, &mut null_bitmap),
            TargetType::Bytes => Self::fill_bytes(values, &mut null_bitmap),
            TargetType::Json => Self::fill_json(values, &mut null_bitmap),
            TargetType::Str => Self::fill_str(values, &mut null_bitmap),
            TargetType::Uuid => Self::fill_uuid(values, &mut null_bitmap),
            TargetType::IPv4 => Self::fill_ipv4(values, &mut null_bitmap),
            TargetType::IPv6 => Self::fill_ipv6(values, &mut null_bitmap),
            TargetType::MacAddr => Self::fill_macaddr(values, &mut null_bitmap),
            TargetType::Point => Self::fill_point(values, &mut null_bitmap),
            TargetType::Rect => Self::fill_rect(values, &mut null_bitmap),
            TargetType::Vector => Self::fill_vector(values, &mut null_bitmap),
            TargetType::List => Self::fill_list(values, &mut null_bitmap),
            TargetType::Struct => Self::fill_struct(values, &mut null_bitmap),
        };

        (col, null_bitmap)
    }
}
