use super::*;
impl TypedColumn {
    /// from_values 辅助：通用标量填充（Null→置零并标 null，其余 conv 转换）。
    /// 覆盖 I8/I16/I32/I64/U8/U16/U32/F32/F64/Bool 这些“统一强转”列。
    pub(crate) fn fill_scalar<T: Copy>(
        values: &[ColumnValue],
        null_bitmap: &mut [bool],
        zero: T,
        conv: impl Fn(&ColumnValue) -> T,
    ) -> Vec<T> {
        let mut v = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            if let ColumnValue::Null = x {
                if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                v.push(zero);
            } else {
                v.push(conv(x));
            }
        }
        v
    }

    /// from_values 辅助：I4 nibble 打包（含尾部奇数个补齐）。
    pub(crate) fn fill_i4(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let n = values.len();
        let mut buf = Vec::with_capacity(n / 2 + 1);
        let mut pending: Option<i8> = None;
        for (i, v) in values.iter().enumerate() {
            if let ColumnValue::Null = v {
                if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                // Null 用 0 占位
                pack_i4(&mut buf, &mut pending, 0);
            } else {
                pack_i4(&mut buf, &mut pending, v.as_i64().unwrap_or(0) as i8);
            }
        }
        if let Some(odd) = pending.take() {
            // 尾部奇数个：高 nibble 存值，低 nibble 0
            buf.push((odd << 4) as u8 & 0xF0);
        }
        TypedColumn::I4(I4Buffer::from_packed(buf, n))
    }

    /// from_values 辅助：U64（U64 原值保留，其余强转）。
    pub(crate) fn fill_u64(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            if let ColumnValue::Null = x {
                if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                v.push(0);
            } else if let ColumnValue::U64(u) = x {
                v.push(*u);
            } else {
                v.push(x.as_i64().unwrap_or(0) as u64);
            }
        }
        TypedColumn::U64(Arc::new(v))
    }

    /// from_values 辅助：Decimal128（原值保留，其余数值按列 scale 重标度）。
    ///
    /// scale 语义（BATCH-12）：
    /// - 列 scale = 首个 Decimal128 携带值；混 scale（同列出现不同 scale 的
    ///   Decimal128）违反 typed 列单一 scale 契约 → 整列退化 null 占位
    ///   （对齐 fill_vector 维度不齐先例：不静默填充假数据——scale 是
    ///   Decimal 值语义的一部分，300@scale4 塞进 scale2 列会从 0.0300
    ///   静默变成 3.00）
    /// - 混入整数按列 scale 重标度（3 → scale2 列的 300，保值换表达），
    ///   i128 溢出该行退化 null
    /// - 无整数语义的混入值（F64 等）该行退化 null，不再静默清零
    pub(crate) fn fill_decimal128(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        // 第一遍：定列 scale + 混 scale 检测
        let mut scale: Option<u8> = None;
        let mut mixed_scale = false;
        for x in values.iter() {
            if let ColumnValue::Decimal128(_, s) = x {
                match scale {
                    None => scale = Some(*s),
                    Some(cur) if cur != *s => mixed_scale = true,
                    _ => {}
                }
            }
        }
        let scale = scale.unwrap_or(0);
        if mixed_scale {
            warn!(
                scale,
                n = values.len(),
                "from_values: Decimal128 mixed-scale input violates typed column single-scale contract, whole column null"
            );
            // 全行标 null（含 Null 行——提前返回跳过了第二遍的 Null 标记）
            for i in 0..values.len() {
                if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
            }
            return TypedColumn::Decimal128(Arc::new(vec![0; values.len()]), scale);
        }
        // 第二遍：填充（Decimal 原值保留，整数按列 scale 重标度）
        let mut v = Vec::with_capacity(values.len());
        let factor = 10i128.checked_pow(scale as u32);
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                        *slot = true;
                    }
                    v.push(0);
                }
                ColumnValue::Decimal128(d, _) => v.push(*d),
                // 浮点无精确整数语义：as_i64 会截断取整（F64(1.5)→1，
                // 静默丢小数部分），显式退化 null 而非静默截断
                ColumnValue::F32(_) | ColumnValue::F64(_) => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                        *slot = true;
                    }
                    v.push(0);
                    warn!(row = i, "from_values: float into Decimal128 column has no exact integer semantics, row null");
                }
                other => {
                    let rescaled =
                        factor.and_then(|f| other.as_i64().and_then(|n| i128::from(n).checked_mul(f)));
                    match rescaled {
                        Some(d) => v.push(d),
                        None => {
                            if let Some(slot) = null_bitmap.get_mut(i) {
                                *slot = true;
                            }
                            v.push(0);
                            warn!(
                                row = i,
                                scale,
                                "from_values: Decimal128 rescale failed (overflow or non-integer), row null"
                            );
                        }
                    }
                }
            }
        }
        TypedColumn::Decimal128(Arc::new(v), scale)
    }
}
