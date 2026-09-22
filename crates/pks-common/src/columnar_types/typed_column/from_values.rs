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
            TargetType::Vector => Self::fill_vector(values, &mut null_bitmap),
            TargetType::List => Self::fill_list(values, &mut null_bitmap),
            TargetType::Struct => Self::fill_struct(values, &mut null_bitmap),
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
    fn fill_decimal128(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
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
                "from_values: Decimal128 混 scale 输入（typed 列单一 scale 契约被违反），整列退化 null"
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
                    warn!(row = i, "from_values: 浮点混入 Decimal128 列（无精确整数语义），该行退化 null");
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
                                "from_values: Decimal128 混入值重标度失败（溢出或无整数语义），该行退化 null"
                            );
                        }
                    }
                }
            }
        }
        TypedColumn::Decimal128(Arc::new(v), scale)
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
                // batch-3：向量 → JSON 数组文本（Str 列兜底同 Display 口径）
                ColumnValue::Vector(vec) => {
                    let items: Vec<String> = vec.iter().map(|f| format!("{f}")).collect();
                    v.push_string(format!("[{}]", items.join(",")));
                }
                // batch-4：嵌套 → Debug 文本（Str 列兜底；语义出口走专用 JSON 路径）
                ColumnValue::List(vals) => v.push_string(format!("{vals:?}")),
                ColumnValue::Struct(fields) => v.push_string(format!("{fields:?}")),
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

    /// from_values 辅助：Vector（batch-3）。定维校验：非 null 行维度不齐
    /// → 全列回落 null 占位（不静默填充假数据——维度是 ANN 语义的一部分）；
    /// 全 null 列允许（空向量集）。
    fn fill_vector(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut rows: Vec<Box<[f32]>> = Vec::with_capacity(values.len());
        let mut dim: Option<usize> = None;
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                        *slot = true;
                    }
                    rows.push(Box::from([] as [f32; 0]));
                }
                ColumnValue::Vector(v) => {
                    match dim {
                        None => dim = Some(v.len()),
                        Some(d) if d != v.len() => {
                            // 维度不齐：整列退化 null（响亮失败留给上游 schema 校验）
                            for (j, y) in values.iter().enumerate() {
                                if !matches!(y, ColumnValue::Null)
                                    && let Some(slot) = null_bitmap.get_mut(j)
                                {
                                    *slot = true;
                                }
                            }
                            rows.clear();
                            rows.extend(
                                std::iter::repeat(Box::from([] as [f32; 0])).take(values.len()),
                            );
                            return TypedColumn::Vector(Arc::new(rows));
                        }
                        _ => {}
                    }
                    rows.push(v.clone());
                }
                _ => {
                    // 非向量值混入 → 该行置 null
                    if let Some(slot) = null_bitmap.get_mut(i) {
                        *slot = true;
                    }
                    rows.push(Box::from([] as [f32; 0]));
                }
            }
        }
        TypedColumn::Vector(Arc::new(rows))
    }

    /// from_values 辅助：List（batch-4，§4.3.4）。行 = 子值数组；
    /// ColumnValue::Null 行级 null（null_bitmap），空数组 = 空列表（合法态）；
    /// 其他变体值混入 → 单元素列表（宽进；上游 schema 负责窄出）
    fn fill_list(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut rows: Vec<Vec<ColumnValue>> = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                        *slot = true;
                    }
                    rows.push(Vec::new());
                }
                ColumnValue::List(vals) => rows.push(vals.clone()),
                other => rows.push(vec![other.clone()]),
            }
        }
        TypedColumn::List(Arc::new(rows))
    }

    /// from_values 辅助：Struct（batch-4，§4.3.5）。行 = (名, 值) 序偶；
    /// 字段名同构不在此校验（写入方/schema 责任——帧写侧 data_count 校验兜底）
    fn fill_struct(values: &[ColumnValue], null_bitmap: &mut [bool]) -> TypedColumn {
        let mut rows: Vec<Vec<(String, ColumnValue)>> = Vec::with_capacity(values.len());
        for (i, x) in values.iter().enumerate() {
            match x {
                ColumnValue::Null => {
                    if let Some(slot) = null_bitmap.get_mut(i) {
                        *slot = true;
                    }
                    rows.push(Vec::new());
                }
                ColumnValue::Struct(fields) => rows.push(fields.clone()),
                other => rows.push(vec![("value".to_string(), other.clone())]),
            }
        }
        TypedColumn::Struct(Arc::new(rows))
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

/// fill_* 家族全覆盖（R15 覆盖率实测：from_values.rs 仅 23.59%——dispatch
/// 测试只到 I64/F64/Str 三臂，其余 15 个 fill_* 零覆盖）
#[cfg(test)]
mod from_values_fill_family_tests {
    use super::*;
    use crate::column_value::ColumnValue as CV;

    // ── 统一强转标量族（fill_scalar 各 dispatch 臂）─────────────

    #[test]
    fn i8_dispatch_with_null() {
        let vals = vec![CV::I8(1), CV::Null, CV::I8(3)];
        let (col, nulls) = TypedColumn::from_values(&vals);
        match col {
            TypedColumn::I8(v) => assert_eq!(v.as_slice(), &[1, 0, 3]),
            other => panic!("期望 I8 列，实际 {other:?}"),
        }
        assert!(!nulls[0] && nulls[1] && !nulls[2]);
    }

    #[test]
    fn i16_i32_u8_u16_u32_dispatch() {
        let (col, _) = TypedColumn::from_values(&[CV::I16(300)]);
        assert!(matches!(col, TypedColumn::I16(ref v) if v[0] == 300));
        let (col, _) = TypedColumn::from_values(&[CV::I32(70_000)]);
        assert!(matches!(col, TypedColumn::I32(ref v) if v[0] == 70_000));
        let (col, _) = TypedColumn::from_values(&[CV::U8(255)]);
        assert!(matches!(col, TypedColumn::U8(ref v) if v[0] == 255));
        let (col, _) = TypedColumn::from_values(&[CV::U16(65_000)]);
        assert!(matches!(col, TypedColumn::U16(ref v) if v[0] == 65_000));
        let (col, _) = TypedColumn::from_values(&[CV::U32(4_000_000_000)]);
        assert!(matches!(col, TypedColumn::U32(ref v) if v[0] == 4_000_000_000));
    }

    #[test]
    fn f32_dispatch_with_null_zero_fill() {
        let vals = vec![CV::F32(1.5), CV::Null, CV::F32(-2.5)];
        let (col, nulls) = TypedColumn::from_values(&vals);
        match col {
            TypedColumn::F32(v) => assert_eq!(v.as_slice(), &[1.5, 0.0, -2.5]),
            other => panic!("期望 F32 列，实际 {other:?}"),
        }
        assert!(nulls[1]);
    }

    #[test]
    fn bool_dispatch_with_null() {
        let vals = vec![CV::Bool(true), CV::Null, CV::Bool(false)];
        let (col, nulls) = TypedColumn::from_values(&vals);
        match col {
            TypedColumn::Bool(v) => assert_eq!(v.as_slice(), &[true, false, false]),
            other => panic!("期望 Bool 列，实际 {other:?}"),
        }
        assert!(nulls[1]);
    }

    #[test]
    fn u64_keeps_u64_coerces_i64_and_null() {
        let vals = vec![CV::U64(9), CV::I64(2), CV::Null];
        let (col, nulls) = TypedColumn::from_values(&vals);
        match col {
            TypedColumn::U64(v) => assert_eq!(v.as_slice(), &[9, 2, 0]),
            other => panic!("期望 U64 列，实际 {other:?}"),
        }
        assert!(nulls[2]);
    }

    // ── I4 nibble 打包（偶数位=高 nibble，奇数尾=零低 nibble）────

    #[test]
    fn i4_even_count_packs_pairs() {
        let vals = vec![CV::I4(1), CV::I4(2), CV::I4(3), CV::I4(-4)];
        let (col, nulls) = TypedColumn::from_values(&vals);
        match col {
            TypedColumn::I4(buf) => {
                assert_eq!(buf.len(), 4);
                // -4 & 0xF = 0xC
                assert_eq!(buf.buf(), &[0x12, 0x3C]);
            }
            other => panic!("期望 I4 列，实际 {other:?}"),
        }
        assert!(nulls.iter().all(|&n| !n));
    }

    #[test]
    fn i4_odd_tail_zeroes_low_nibble() {
        let vals = vec![CV::I4(7), CV::I4(-8), CV::I4(5)];
        let (col, _) = TypedColumn::from_values(&vals);
        match col {
            TypedColumn::I4(buf) => {
                assert_eq!(buf.len(), 3);
                // (7&0xF)<<4 | (-8&0xF=8) = 0x78；尾 (5<<4)&0xF0 = 0x50
                assert_eq!(buf.buf(), &[0x78, 0x50]);
            }
            other => panic!("期望 I4 列，实际 {other:?}"),
        }
    }

    #[test]
    fn i4_null_packs_zero_placeholder() {
        let vals = vec![CV::I4(1), CV::Null, CV::I4(3)];
        let (col, nulls) = TypedColumn::from_values(&vals);
        match col {
            TypedColumn::I4(buf) => assert_eq!(buf.buf(), &[0x10, 0x30]),
            other => panic!("期望 I4 列，实际 {other:?}"),
        }
        assert!(nulls[1], "Null 必须标位图");
    }

    // ── 时间族：原值保留 + 强转 + Null 置零 ─────────────────────

    #[test]
    fn date_pure_keeps_and_null_zeroes() {
        let vals = vec![CV::Date(100), CV::Null, CV::Date(300)];
        let (col, nulls) = TypedColumn::from_values(&vals);
        match col {
            TypedColumn::Date(v) => assert_eq!(v.as_slice(), &[100, 0, 300]),
            other => panic!("期望 Date 列，实际 {other:?}"),
        }
        assert!(nulls[1]);
    }

    #[test]
    fn time_keeps_and_coerces_i64() {
        // Time(rank 7) > I64(rank 6)：混入 I64 走 fill_time 的强转臂
        let vals = vec![CV::Time(1), CV::I64(2)];
        let (col, _) = TypedColumn::from_values(&vals);
        match col {
            TypedColumn::Time(v) => assert_eq!(v.as_slice(), &[1, 2]),
            other => panic!("期望 Time 列，实际 {other:?}"),
        }
    }

    #[test]
    fn timestamp_keeps_and_null_zeroes() {
        let vals = vec![CV::Timestamp(5), CV::Null];
        let (col, nulls) = TypedColumn::from_values(&vals);
        match col {
            TypedColumn::Timestamp(v) => assert_eq!(v.as_slice(), &[5, 0]),
            other => panic!("期望 Timestamp 列，实际 {other:?}"),
        }
        assert!(nulls[1]);
    }

    // ── Decimal128：单一 scale 契约（BATCH-12：混 scale 退化 / 整数重标度）──

    #[test]
    fn decimal_uniform_scale_kept_verbatim() {
        // 单一 scale：原值保留（正常路径）
        let vals = vec![CV::Null, CV::Decimal128(250, 2), CV::Decimal128(300, 2)];
        let (col, nulls) = TypedColumn::from_values(&vals);
        match col {
            TypedColumn::Decimal128(v, scale) => {
                assert_eq!(v.as_slice(), &[0, 250, 300]);
                assert_eq!(scale, 2, "列 scale 取 Decimal128 携带值");
            }
            other => panic!("期望 Decimal128 列，实际 {other:?}"),
        }
        assert!(nulls[0]);
        assert!(!nulls[1] && !nulls[2]);
    }

    #[test]
    fn decimal_mixed_scale_degrades_to_null() {
        // 混 scale（250@2 与 300@4）违反单一 scale 契约 → 整列退化 null，
        // 不静默把 0.0300 塞成 3.00（对齐 fill_vector 维度不齐先例）
        let vals = vec![CV::Null, CV::Decimal128(250, 2), CV::Decimal128(300, 4)];
        let (col, nulls) = TypedColumn::from_values(&vals);
        match col {
            TypedColumn::Decimal128(v, scale) => {
                assert_eq!(v.as_slice(), &[0, 0, 0], "混 scale 整列退化 null 占位");
                assert_eq!(scale, 2, "退化列 scale 保持首个携带值");
            }
            other => panic!("期望 Decimal128 列，实际 {other:?}"),
        }
        assert!(nulls.iter().all(|n| *n), "全部行标记 null");
    }

    #[test]
    fn decimal_rescales_mixed_int() {
        // Decimal128(rank 15) > I64(rank 6)：混入 I64 按列 scale 重标度——
        // 整数 3 在 scale2 列是 300（3.00），不是裸 3（0.03）
        let vals = vec![CV::Decimal128(250, 2), CV::I64(3)];
        let (col, _) = TypedColumn::from_values(&vals);
        match col {
            TypedColumn::Decimal128(v, scale) => {
                assert_eq!(v.as_slice(), &[250, 300]);
                assert_eq!(scale, 2);
            }
            other => panic!("期望 Decimal128 列，实际 {other:?}"),
        }
    }

    #[test]
    fn decimal_rescale_overflow_degrades_row() {
        // i64::MAX × 10^38 溢 i128 → 溢出行退化 null，Decimal 行保留
        let vals = vec![CV::Decimal128(1, 38), CV::I64(i64::MAX)];
        let (col, nulls) = TypedColumn::from_values(&vals);
        match col {
            TypedColumn::Decimal128(v, _) => {
                assert_eq!(v.as_slice(), &[1, 0]);
            }
            other => panic!("期望 Decimal128 列，实际 {other:?}"),
        }
        assert!(!nulls[0]);
        assert!(nulls[1], "重标度溢出行退化 null");
    }

    #[test]
    fn decimal_mixed_f64_degrades_row() {
        // F64 无整数语义：不再静默清零，该行退化 null
        let vals = vec![CV::Decimal128(250, 2), CV::F64(1.5)];
        let (col, nulls) = TypedColumn::from_values(&vals);
        match col {
            TypedColumn::Decimal128(v, _) => {
                assert_eq!(v.as_slice(), &[250, 0]);
            }
            other => panic!("期望 Decimal128 列，实际 {other:?}"),
        }
        assert!(!nulls[0]);
        assert!(nulls[1], "无整数语义混入行退化 null");
    }

    // ── 变长族：Bytes/Json/Str 路径 ─────────────────────────────

    #[test]
    fn bytes_keeps_bytes_and_wkb() {
        let vals = vec![CV::Bytes(b"ab".to_vec()), CV::Null, CV::Wkb(b"wu".to_vec())];
        let (col, nulls) = TypedColumn::from_values(&vals);
        match col {
            TypedColumn::Bytes(vb) => {
                assert_eq!(vb.get(0), Some(&b"ab"[..]));
                assert_eq!(vb.get(1), Some(&[][..]), "Null 空占位保持 offsets 对齐");
                assert_eq!(vb.get(2), Some(&b"wu"[..]));
            }
            other => panic!("期望 Bytes 列，实际 {other:?}"),
        }
        assert!(nulls[1]);
    }

    #[test]
    fn json_keeps_json_bytes_str_and_null() {
        // Json(rank 24) 最高：Bytes/Str 混入都归 fill_json
        let vals = vec![
            CV::Json(b"{}".to_vec()),
            CV::Bytes(b"x".to_vec()),
            CV::Str("hi".into()),
            CV::Null,
        ];
        let (col, nulls) = TypedColumn::from_values(&vals);
        match col {
            TypedColumn::Json(vb) => {
                assert_eq!(vb.get(0), Some(&b"{}"[..]));
                assert_eq!(vb.get(1), Some(&b"x"[..]));
                assert_eq!(vb.get(2), Some(&b"hi"[..]));
                assert_eq!(vb.get(3), Some(&[][..]));
            }
            other => panic!("期望 Json 列，实际 {other:?}"),
        }
        assert!(nulls[3]);
    }

    #[test]
    fn str_numeric_tostring_with_null() {
        let vals = vec![CV::I64(42), CV::Null, CV::Str("x".into())];
        let (col, nulls) = TypedColumn::from_values(&vals);
        match col {
            TypedColumn::Str(vb) => {
                assert_eq!(vb.get_str(0), Some("42"));
                assert_eq!(vb.get_str(1), Some(""));
                assert_eq!(vb.get_str(2), Some("x"));
            }
            other => panic!("期望 Str 列，实际 {other:?}"),
        }
        assert!(nulls[1]);
    }

    #[test]
    fn numeric_string_sniffed_to_i64() {
        // "42" parse 成功 → 整列检测 I64，不走 Str 路径（DSQP §7.1 同源语义）
        let vals = vec![CV::Str("42".into()), CV::Str("-7".into())];
        let (col, _) = TypedColumn::from_values(&vals);
        match col {
            TypedColumn::I64(v) => assert_eq!(v.as_slice(), &[42, -7]),
            other => panic!("数字字符串列应嗅探为 I64，实际 {other:?}"),
        }
    }

    #[test]
    fn str_family_tostring_matrix() {
        // Str(rank 22) 高于全部数值/时间/标识符/几何 rank：
        // 每种类型与"非数字 Str"混列 → fill_str 的显式 to_string 臂逐个击破
        let cases: Vec<(CV, &str)> = vec![
            (CV::I4(1), "1"),
            (CV::I8(2), "2"),
            (CV::I16(3), "3"),
            (CV::I32(4), "4"),
            (CV::I64(5), "5"),
            (CV::U8(6), "6"),
            (CV::U16(7), "7"),
            (CV::U32(8), "8"),
            (CV::U64(9), "9"),
            (CV::F32(1.5), "1.5"),
            (CV::F64(2.5), "2.5"),
            (CV::Bool(true), "true"),
            (CV::Date(100), "100"),
            (CV::Time(200), "200"),
            (CV::Timestamp(300), "300"),
            (CV::Decimal128(250, 2), "250"),
            (CV::Uuid(7), "7"),
            (CV::IPv4(8), "8"),
            (CV::IPv6(9), "9"),
            (CV::MacAddr(10), "10"),
            (CV::Xml("<a/>".into()), "<a/>"),
            (CV::Point(1.5, 2.5), "1.5,2.5"),
            (CV::Rect(0.0, 0.0, 1.0, 1.0), "0,0,1,1"),
        ];
        for (val, expected) in cases {
            let vals = vec![val, CV::Str("s".into())];
            let (col, _) = TypedColumn::from_values(&vals);
            match &col {
                TypedColumn::Str(vb) => assert_eq!(
                    vb.get_str(0),
                    Some(expected),
                    "类型 {} 的 Str 化结果",
                    expected
                ),
                other => panic!("期望 Str 列（配对非数字 Str 压制 rank），实际 {other:?}"),
            }
        }
    }

    // ── 标识符/网络/几何：原值保留 + Null/异类置零 ───────────────

    #[test]
    fn uuid_keeps_and_zero_fills() {
        // Uuid(16) > I64(6)：混入 I64 走 fill_uuid 的置零臂
        let vals = vec![CV::Uuid(9), CV::Null, CV::I64(5)];
        let (col, nulls) = TypedColumn::from_values(&vals);
        match col {
            TypedColumn::Uuid(v) => assert_eq!(v.as_slice(), &[9, 0, 0]),
            other => panic!("期望 Uuid 列，实际 {other:?}"),
        }
        assert!(nulls[1]);
    }

    #[test]
    fn net_types_keeps_and_null_zeroes() {
        let (col, nulls) = TypedColumn::from_values(&[CV::IPv4(1), CV::Null]);
        assert!(matches!(col, TypedColumn::IPv4(ref v) if v.as_slice() == &[1, 0]));
        assert!(nulls[1]);

        let (col, nulls) = TypedColumn::from_values(&[CV::IPv6(2), CV::Null]);
        assert!(matches!(col, TypedColumn::IPv6(ref v) if v.as_slice() == &[2, 0]));
        assert!(nulls[1]);

        let (col, nulls) = TypedColumn::from_values(&[CV::MacAddr(3), CV::Null]);
        assert!(matches!(col, TypedColumn::MacAddr(ref v) if v.as_slice() == &[3, 0]));
        assert!(nulls[1]);
    }

    #[test]
    fn point_keeps_null_and_zero_fills() {
        let vals = vec![CV::Point(1.0, 2.0), CV::Null, CV::I64(9)];
        let (col, nulls) = TypedColumn::from_values(&vals);
        match col {
            TypedColumn::Point(v) => {
                assert_eq!(v.as_slice(), &[[1.0, 2.0], [0.0, 0.0], [0.0, 0.0]]);
            }
            other => panic!("期望 Point 列，实际 {other:?}"),
        }
        assert!(nulls[1]);
    }

    #[test]
    fn rect_keeps_and_null_zeroes() {
        let vals = vec![CV::Rect(0.0, 0.0, 1.0, 1.0), CV::Null];
        let (col, nulls) = TypedColumn::from_values(&vals);
        match col {
            TypedColumn::Rect(v) => {
                assert_eq!(v.as_slice(), &[[0.0, 0.0, 1.0, 1.0], [0.0, 0.0, 0.0, 0.0]]);
            }
            other => panic!("期望 Rect 列，实际 {other:?}"),
        }
        assert!(nulls[1]);
    }
}
