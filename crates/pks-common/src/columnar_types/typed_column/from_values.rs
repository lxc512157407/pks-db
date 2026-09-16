//! TypedColumn::from_values 构造族（自 typed_column.rs 平移，第二十一拆）。
//!
//! 从 `Vec<ColumnValue>` 归一化为单一 typed buffer 的 fill_* 全家族。

use super::VarLenBuffer;
use super::super::column_type::ColumnType;
use super::super::conversion::detect_target_type;
use super::super::i4_buffer::I4Buffer;
use crate::column_value::ColumnValue;
use std::sync::Arc;
use tracing::warn;

use super::TypedColumn;
use super::TargetType;
use super::pack_i4;

impl TypedColumn {
    // ──────────────────────────────────────────────────────────────
    // from_values：从 Vec<ColumnValue> 归一化为单一 typed buffer
    // ──────────────────────────────────────────────────────────────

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
        };

        (col, null_bitmap)
    }

    /// from_values 辅助：通用标量填充（Null→置零并标 null，其余 conv 转换）。
    /// 覆盖 I8/I16/I32/I64/U8/U16/U32/F32/F64/Bool 这些“统一强转”列。
    fn fill_scalar<T: Copy>(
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
    fn fill_i4(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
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
    fn fill_u64(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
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

    /// from_values 辅助：Date（原值保留，其余强转）。
    fn fill_date(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push(0);
                }
                ColumnValue::Date(d) => v.push(*d),
                _ => v.push(x.as_i64().unwrap_or(0) as i32),
            }
        }
        TypedColumn::Date(Arc::new(v))
    }

    /// from_values 辅助：Time（原值保留，其余强转）。
    fn fill_time(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            if let ColumnValue::Null = x {
                if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                v.push(0);
            } else if let ColumnValue::Time(t) = x {
                v.push(*t);
            } else {
                v.push(x.as_i64().unwrap_or(0));
            }
        }
        TypedColumn::Time(Arc::new(v))
    }

    /// from_values 辅助：Timestamp（原值保留，其余强转）。
    fn fill_timestamp(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            if let ColumnValue::Null = x {
                if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                v.push(0);
            } else if let ColumnValue::Timestamp(t) = x {
                v.push(*t);
            } else {
                v.push(x.as_i64().unwrap_or(0));
            }
        }
        TypedColumn::Timestamp(Arc::new(v))
    }

    /// from_values 辅助：Decimal128（原值保留，其余强转）。
    fn fill_decimal128(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = Vec::with_capacity(values.len());
        // scale 取列内首个 Decimal128 携带的值（typed 列单一 scale 语义；
        // 混入其他数值类型时无法携带 scale，保持 0）
        let mut scale: Option<u8> = None;
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push(0);
                }
                ColumnValue::Decimal128(d, s) => {
                    v.push(*d);
                    if scale.is_none() {
                        scale = Some(*s);
                    }
                }
                _ => v.push(x.as_i64().unwrap_or(0) as i128),
            }
        }
        TypedColumn::Decimal128(Arc::new(v), scale.unwrap_or(0))
    }

    /// from_values 辅助：Bytes（Bytes/Json/Wkb 保留，其余 str→bytes）。
    fn fill_bytes(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = VarLenBuffer::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push(&[]); // 空占位，保持 offsets 对齐
                }
                ColumnValue::Bytes(b) => v.push(b),
                ColumnValue::Json(b) => v.push(b),
                ColumnValue::Wkb(b) => v.push(b),
                _ => v.push(x.as_str().map(|s| s.as_bytes()).unwrap_or(&[])),
            }
        }
        TypedColumn::Bytes(v)
    }

    /// from_values 辅助：Json（Json/Bytes/Str 保留，其余空占位）。
    fn fill_json(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = VarLenBuffer::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push(&[]); // 空占位
                }
                ColumnValue::Json(b) => v.push(b),
                ColumnValue::Bytes(b) => v.push(b),
                ColumnValue::Str(s) => v.push(s.as_bytes()),
                _ => v.push(&[]), // 空占位
            }
        }
        TypedColumn::Json(v)
    }

    /// from_values 辅助：Str（数值/时间/布尔/标识符显式 to_string；二进制静默置 null）。
    fn fill_str(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = VarLenBuffer::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push(&[]); // 空占位
                }
                ColumnValue::Str(s) => v.push(s.as_bytes()),
                ColumnValue::Xml(s) => v.push(s.as_bytes()),
                // 数值/时间/布尔/标识符：显式 to_string（I64+Str 混合归一化路径依赖此）
                ColumnValue::I4(x) => v.push_string(x.to_string()),
                ColumnValue::I8(x) => v.push_string(x.to_string()),
                ColumnValue::I16(x) => v.push_string(x.to_string()),
                ColumnValue::I32(x) => v.push_string(x.to_string()),
                ColumnValue::I64(x) => v.push_string(x.to_string()),
                ColumnValue::U8(x) => v.push_string(x.to_string()),
                ColumnValue::U16(x) => v.push_string(x.to_string()),
                ColumnValue::U32(x) => v.push_string(x.to_string()),
                ColumnValue::U64(x) => v.push_string(x.to_string()),
                ColumnValue::F32(x) => v.push_string(x.to_string()),
                ColumnValue::F64(x) => v.push_string(x.to_string()),
                ColumnValue::Bool(x) => v.push_string(x.to_string()),
                ColumnValue::Date(x) => v.push_string(x.to_string()),
                ColumnValue::Time(x) => v.push_string(x.to_string()),
                ColumnValue::Timestamp(x) => v.push_string(x.to_string()),
                ColumnValue::Decimal128(x, _) => v.push_string(x.to_string()),
                ColumnValue::Uuid(x) => v.push_string(x.to_string()),
                ColumnValue::IPv4(x) => v.push_string(x.to_string()),
                ColumnValue::IPv6(x) => v.push_string(x.to_string()),
                ColumnValue::MacAddr(x) => v.push_string(x.to_string()),
                // 几何：坐标逗号拼接
                ColumnValue::Point(a, b) => {
                    let mut s = String::new();
                    use std::fmt::Write;
                    let _ = write!(s, "{a},{b}");
                    v.push_string(s);
                }
                ColumnValue::Rect(a, b, c, d) => {
                    let mut s = String::new();
                    use std::fmt::Write;
                    let _ = write!(s, "{a},{b},{c},{d}");
                    v.push_string(s);
                }
                // 二进制类型无法无损转 Str：标记 null + 空串
                ColumnValue::Bytes(b) => {
                    warn!(
                        "B119: ColumnValue::Bytes silently nulled on the TargetType::Str path (length={})",
                        b.len()
                    );
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push(&[]); // 空占位
                }
                ColumnValue::Json(j) => {
                    warn!(
                        "B119: ColumnValue::Json silently nulled on the TargetType::Str path (length={})",
                        j.len()
                    );
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push(&[]); // 空占位
                }
                ColumnValue::Wkb(w) => {
                    warn!(
                        "B119: ColumnValue::Wkb silently nulled on the TargetType::Str path (length={})",
                        w.len()
                    );
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push(&[]); // 空占位
                }
            }
        }
        TypedColumn::Str(Arc::new(v))
    }

    /// from_values 辅助：Uuid（原值保留，其余 0）。
    fn fill_uuid(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push(0);
                }
                ColumnValue::Uuid(u) => v.push(*u),
                _ => v.push(0),
            }
        }
        TypedColumn::Uuid(v)
    }

    /// from_values 辅助：IPv4（原值保留，其余 0）。
    fn fill_ipv4(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push(0);
                }
                ColumnValue::IPv4(ip) => v.push(*ip),
                _ => v.push(0),
            }
        }
        TypedColumn::IPv4(v)
    }

    /// from_values 辅助：IPv6（原值保留，其余 0）。
    fn fill_ipv6(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push(0);
                }
                ColumnValue::IPv6(ip) => v.push(*ip),
                _ => v.push(0),
            }
        }
        TypedColumn::IPv6(v)
    }

    /// from_values 辅助：MacAddr（原值保留，其余 0）。
    fn fill_macaddr(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push(0);
                }
                ColumnValue::MacAddr(mac) => v.push(*mac),
                _ => v.push(0),
            }
        }
        TypedColumn::MacAddr(v)
    }

    /// from_values 辅助：Point（原值保留，其余零坐标）。
    fn fill_point(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push([0.0, 0.0]);
                }
                ColumnValue::Point(lng, lat) => v.push([*lng, *lat]),
                _ => v.push([0.0, 0.0]),
            }
        }
        TypedColumn::Point(v)
    }

    /// from_values 辅助：Rect（原值保留，其余零坐标）。
    fn fill_rect(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut v = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                    *slot = true;
                }
                    v.push([0.0, 0.0, 0.0, 0.0]);
                }
                ColumnValue::Rect(xmin, ymin, xmax, ymax) => {
                    v.push([*xmin, *ymin, *xmax, *ymax]);
                }
                _ => v.push([0.0, 0.0, 0.0, 0.0]),
            }
        }
        TypedColumn::Rect(v)
    }
}

#[cfg(test)]
mod from_values_dispatch_tests {
    use super::*;
    use crate::column_value::ColumnValue as CV;

    #[test]
    fn empty_defaults_to_i64() {
        let (col, nulls) = TypedColumn::from_values(&[]);
        assert!(matches!(col, TypedColumn::I64(_)), "空输入默认 I64");
        assert!(nulls.is_empty());
    }

    #[test]
    fn all_null_marks_bitmap() {
        let (col, nulls) = TypedColumn::from_values(&[CV::Null, CV::Null]);
        assert!(nulls.iter().all(|&n| n), "全 null 位图全标");
        let _ = col;
    }

    #[test]
    fn i64_narrow_values_dispatch() {
        let vals: Vec<CV> = (0..5i64).map(CV::I64).collect();
        let (col, nulls) = TypedColumn::from_values(&vals);
        assert!(matches!(col, TypedColumn::I64(_)), "i64 值落 I64 列");
        assert!(nulls.iter().all(|&n| !n));
    }

    #[test]
    fn f64_values_dispatch_f64() {
        let vals = vec![CV::F64(1.5), CV::F64(2.5)];
        let (col, _) = TypedColumn::from_values(&vals);
        assert!(
            matches!(col, TypedColumn::F64(_)),
            "f64 值落 F64 列"
        );
    }

    #[test]
    fn strings_dispatch_varlen() {
        let vals = vec![CV::Str("a".into()), CV::Str("bb".into())];
        let (col, _) = TypedColumn::from_values(&vals);
        // 字符串 → 非 I64/F64（Str 或 VarLen 形态——宽断言锁"非数值列"）
        assert!(!matches!(col, TypedColumn::I64(_)));
        assert!(!matches!(col, TypedColumn::F64(_)));
    }

    #[test]
    fn mixed_int_and_null_keeps_int_with_nulls() {
        let vals = vec![CV::I64(1), CV::Null, CV::I64(3)];
        let (col, nulls) = TypedColumn::from_values(&vals);
        assert!(matches!(col, TypedColumn::I64(_)), "null 不抬升类型");
        assert!(!nulls[0] && nulls[1] && !nulls[2], "中位 null 标记");
    }

    #[test]
    fn mixed_int_float_promotes() {
        let vals = vec![CV::I64(1), CV::F64(2.5)];
        let (col, _) = TypedColumn::from_values(&vals);
        assert!(
            matches!(col, TypedColumn::F64(_)),
            "int+float 混合抬升 F64"
        );
    }
}
