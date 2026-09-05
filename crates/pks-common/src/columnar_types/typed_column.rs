use super::VarLenBuffer;
use super::column_type::ColumnType;
use super::conversion::detect_target_type;
use super::i4_buffer::I4Buffer;
use crate::column_value::ColumnValue;
use std::sync::Arc;
use tracing::warn;
/// 列存储类型（25 变体，不含 Null）
///
/// 每个变体是一个连续的 typed buffer（`Vec<T>`），物理内存连续、同质、SIMD 友好。
/// Null 由 `ColumnBlock.null_bitmap` 单独管理，不污染 typed buffer。
///
/// 构造方式：`TypedColumn::from_values(Vec<ColumnValue>)` 自动归一化。
/// 禁止手动构造异质列（from_values 保证单变体）。
///
/// plan32 G1：读多写少的"Arrow 同构"变体（I64/I32/Date/Time/Timestamp/U64/F64/
/// Bool/Decimal128/Str）内部 Vec 包 `Arc`——块列 buffer 可被 scan 零拷贝共享
/// （clone Arc = 指针拷贝），写侧走 pending→finalize 整值替换（本类型无原地
/// 写点，无需 make_mut）。窄整数/Bytes/Json 等不参与共享的变体保持裸 Vec。
#[derive(Debug, Clone)]
pub enum TypedColumn {
    // ── 整数（有符号）──
    /// 半字节打包（每字节存 2 个值，范围 -8~7）；行号 i 的值在 buf[i/2] 的高/低 nibble
    I4(I4Buffer),
    I8(Vec<i8>),
    I16(Vec<i16>),
    I32(Arc<Vec<i32>>),
    I64(Arc<Vec<i64>>),
    // ── 整数（无符号）──
    U8(Vec<u8>),
    U16(Vec<u16>),
    U32(Vec<u32>),
    U64(Arc<Vec<u64>>),
    // ── 浮点 ──
    F32(Vec<f32>),
    F64(Arc<Vec<f64>>),
    // ── 时间（物理为整数，SIMD 完全兼容）──
    Date(Arc<Vec<i32>>),
    Time(Arc<Vec<i64>>),
    Timestamp(Arc<Vec<i64>>),
    // ── 其他 ──
    Bool(Arc<Vec<bool>>),
    /// 变长字符串列（Arrow UTF-8 布局：字节连续 + offsets 索引）
    Str(Arc<VarLenBuffer>),
    /// 变长二进制列（Arrow Binary 布局）
    Bytes(VarLenBuffer),
    /// JSON 列（Arrow Binary 布局，存序列化字节）
    Json(VarLenBuffer),
    /// 128 位定点数（scale 由列 schema 携带，此处只存裸 i128）
    Decimal128(Arc<Vec<i128>>, u8),
    // ── 标识符与网络（定长二进制）──
    /// UUID（连续 u128，128 位比较可拆为 u64×2）
    Uuid(Vec<u128>),
    /// IPv4（连续 u32）
    IPv4(Vec<u32>),
    /// IPv6（连续 u128）
    IPv6(Vec<u128>),
    /// MAC 地址（连续 u64，低 48 位有效）
    MacAddr(Vec<u64>),
    // ── 几何（LBS 场景，配套 R-Tree 插件）──
    /// 二维点 [lng, lat]，连续排列 AVX2 友好
    Point(Vec<[f64; 2]>),
    /// 矩形 MBR [xmin, ymin, xmax, ymax]，R-Tree 节点
    Rect(Vec<[f64; 4]>),
}

impl TypedColumn {
    /// 行数
    pub fn len(&self) -> usize {
        match self {
            TypedColumn::I4(i4) => i4.len(),
            TypedColumn::I8(v) => v.len(),
            TypedColumn::I16(v) => v.len(),
            TypedColumn::I32(v) => v.len(),
            TypedColumn::I64(v) => v.len(),
            TypedColumn::U8(v) => v.len(),
            TypedColumn::U16(v) => v.len(),
            TypedColumn::U32(v) => v.len(),
            TypedColumn::U64(v) => v.len(),
            TypedColumn::F32(v) => v.len(),
            TypedColumn::F64(v) => v.len(),
            TypedColumn::Date(v) => v.len(),
            TypedColumn::Time(v) => v.len(),
            TypedColumn::Timestamp(v) => v.len(),
            TypedColumn::Bool(v) => v.len(),
            TypedColumn::Str(v) => v.len(),
            TypedColumn::Bytes(v) => v.len(),
            TypedColumn::Json(v) => v.len(),
            TypedColumn::Decimal128(v, _) => v.len(),
            TypedColumn::Uuid(v) => v.len(),
            TypedColumn::IPv4(v) => v.len(),
            TypedColumn::IPv6(v) => v.len(),
            TypedColumn::MacAddr(v) => v.len(),
            TypedColumn::Point(v) => v.len(),
            TypedColumn::Rect(v) => v.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 获取第 row 行的值（零拷贝返回 ColumnValue 视图）
    ///
    /// I4 会解包 nibble；其他变体直接 Vec 索引。
    pub fn get(&self, row: usize) -> Option<ColumnValue> {
        match self {
            TypedColumn::I4(i4) => {
                // 审计20 🟠-3: 用逻辑行数 i4.len 作上界，消除 padding 幻影值
                if row >= i4.len {
                    return None;
                }
                let buf = &i4.buf;
                let byte_idx = row / 2;
                let packed = buf[byte_idx];
                let nibble = if row.is_multiple_of(2) {
                    (packed >> 4) & 0x0F
                } else {
                    packed & 0x0F
                };
                // 半字节有符号扩展：-8 ~ 7
                let signed = if nibble >= 8 {
                    (nibble as i8) - 16
                } else {
                    nibble as i8
                };
                Some(ColumnValue::I4(signed))
            }
            TypedColumn::I8(v) => v.get(row).copied().map(ColumnValue::I8),
            TypedColumn::I16(v) => v.get(row).copied().map(ColumnValue::I16),
            TypedColumn::I32(v) => v.get(row).copied().map(ColumnValue::I32),
            TypedColumn::I64(v) => v.get(row).copied().map(ColumnValue::I64),
            TypedColumn::U8(v) => v.get(row).copied().map(ColumnValue::U8),
            TypedColumn::U16(v) => v.get(row).copied().map(ColumnValue::U16),
            TypedColumn::U32(v) => v.get(row).copied().map(ColumnValue::U32),
            TypedColumn::U64(v) => v.get(row).copied().map(ColumnValue::U64),
            TypedColumn::F32(v) => v.get(row).copied().map(ColumnValue::F32),
            TypedColumn::F64(v) => v.get(row).copied().map(ColumnValue::F64),
            TypedColumn::Date(v) => v.get(row).copied().map(ColumnValue::Date),
            TypedColumn::Time(v) => v.get(row).copied().map(ColumnValue::Time),
            TypedColumn::Timestamp(v) => v.get(row).copied().map(ColumnValue::Timestamp),
            TypedColumn::Bool(v) => v.get(row).copied().map(ColumnValue::Bool),
            TypedColumn::Str(v) => v.get_str(row).map(|s| ColumnValue::Str(s.to_string())),
            TypedColumn::Bytes(v) => v.get(row).map(|b| ColumnValue::Bytes(b.to_vec())),
            TypedColumn::Json(v) => v.get(row).map(|b| ColumnValue::Json(b.to_vec())),
            TypedColumn::Decimal128(v, scale) => v
                .get(row)
                .copied()
                .map(|x| ColumnValue::Decimal128(x, *scale)),
            TypedColumn::Uuid(v) => v.get(row).copied().map(ColumnValue::Uuid),
            TypedColumn::IPv4(v) => v.get(row).copied().map(ColumnValue::IPv4),
            TypedColumn::IPv6(v) => v.get(row).copied().map(ColumnValue::IPv6),
            TypedColumn::MacAddr(v) => v.get(row).copied().map(ColumnValue::MacAddr),
            TypedColumn::Point(v) => v.get(row).copied().map(|p| ColumnValue::Point(p[0], p[1])),
            TypedColumn::Rect(v) => v
                .get(row)
                .copied()
                .map(|r| ColumnValue::Rect(r[0], r[1], r[2], r[3])),
        }
    }

    /// 当列底层是 I64 / Timestamp / Time 时，返回连续 `&[i64]`（真零拷贝，SIMD 直接 load）
    pub fn as_i64_slice(&self) -> Option<&[i64]> {
        match self {
            TypedColumn::I64(v) => Some(v.as_slice()),
            TypedColumn::Timestamp(v) => Some(v.as_slice()),
            TypedColumn::Time(v) => Some(v.as_slice()),
            _ => None,
        }
    }

    /// 当列底层是 I32 / Date 时，返回连续 `&[i32]`
    pub fn as_i32_slice(&self) -> Option<&[i32]> {
        match self {
            TypedColumn::I32(v) => Some(v.as_slice()),
            TypedColumn::Date(v) => Some(v.as_slice()),
            _ => None,
        }
    }

    /// 当列底层是 F64 时，返回连续 `&[f64]`
    pub fn as_f64_slice(&self) -> Option<&[f64]> {
        match self {
            TypedColumn::F64(v) => Some(v.as_slice()),
            _ => None,
        }
    }

    /// 当列底层是 F32 时，返回连续 `&[f32]`
    pub fn as_f32_slice(&self) -> Option<&[f32]> {
        match self {
            TypedColumn::F32(v) => Some(v.as_slice()),
            _ => None,
        }
    }

    /// 当列底层是 U64 时，返回连续 `&[u64]`
    pub fn as_u64_slice(&self) -> Option<&[u64]> {
        match self {
            TypedColumn::U64(v) => Some(v.as_slice()),
            TypedColumn::MacAddr(v) => Some(v.as_slice()),
            _ => None,
        }
    }

    /// 当列底层是 U128（Uuid/IPv6）时，返回连续 `&[u128]`
    pub fn as_u128_slice(&self) -> Option<&[u128]> {
        match self {
            TypedColumn::Uuid(v) => Some(v.as_slice()),
            TypedColumn::IPv6(v) => Some(v.as_slice()),
            _ => None,
        }
    }

    /// 当列底层是 Point 时，返回连续 `&[[f64; 2]]`
    pub fn as_point_slice(&self) -> Option<&[[f64; 2]]> {
        match self {
            TypedColumn::Point(v) => Some(v.as_slice()),
            _ => None,
        }
    }

    /// 当列底层是 Rect 时，返回连续 `&[[f64; 4]]`
    pub fn as_rect_slice(&self) -> Option<&[[f64; 4]]> {
        match self {
            TypedColumn::Rect(v) => Some(v.as_slice()),
            _ => None,
        }
    }

    /// 推断列类型 tag
    pub fn column_type(&self) -> ColumnType {
        match self {
            TypedColumn::I4(_) => ColumnType::I4,
            TypedColumn::I8(_) => ColumnType::I8,
            TypedColumn::I16(_) => ColumnType::I16,
            TypedColumn::I32(_) => ColumnType::I32,
            TypedColumn::I64(_) => ColumnType::I64,
            TypedColumn::U8(_) => ColumnType::U8,
            TypedColumn::U16(_) => ColumnType::U16,
            TypedColumn::U32(_) => ColumnType::U32,
            TypedColumn::U64(_) => ColumnType::U64,
            TypedColumn::F32(_) => ColumnType::F32,
            TypedColumn::F64(_) => ColumnType::F64,
            TypedColumn::Date(_) => ColumnType::Date,
            TypedColumn::Time(_) => ColumnType::Time,
            TypedColumn::Timestamp(_) => ColumnType::Timestamp,
            TypedColumn::Bool(_) => ColumnType::Bool,
            TypedColumn::Str(_) => ColumnType::Str,
            TypedColumn::Bytes(_) => ColumnType::Bytes,
            TypedColumn::Json(_) => ColumnType::Json,
            TypedColumn::Decimal128(_, _) => ColumnType::Decimal128,
            TypedColumn::Uuid(_) => ColumnType::Uuid,
            TypedColumn::IPv4(_) => ColumnType::IPv4,
            TypedColumn::IPv6(_) => ColumnType::IPv6,
            TypedColumn::MacAddr(_) => ColumnType::MacAddr,
            TypedColumn::Point(_) => ColumnType::Point,
            TypedColumn::Rect(_) => ColumnType::Rect,
        }
    }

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
                null_bitmap[i] = true;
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
                null_bitmap[i] = true;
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
                null_bitmap[i] = true;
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
                    null_bitmap[i] = true;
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
                null_bitmap[i] = true;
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
                null_bitmap[i] = true;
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
                    null_bitmap[i] = true;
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
                    null_bitmap[i] = true;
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
                    null_bitmap[i] = true;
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
                    null_bitmap[i] = true;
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
                    null_bitmap[i] = true;
                    v.push(&[]); // 空占位
                }
                ColumnValue::Json(j) => {
                    warn!(
                        "B119: ColumnValue::Json silently nulled on the TargetType::Str path (length={})",
                        j.len()
                    );
                    null_bitmap[i] = true;
                    v.push(&[]); // 空占位
                }
                ColumnValue::Wkb(w) => {
                    warn!(
                        "B119: ColumnValue::Wkb silently nulled on the TargetType::Str path (length={})",
                        w.len()
                    );
                    null_bitmap[i] = true;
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
                    null_bitmap[i] = true;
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
                    null_bitmap[i] = true;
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
                    null_bitmap[i] = true;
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
                    null_bitmap[i] = true;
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
                    null_bitmap[i] = true;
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
                    null_bitmap[i] = true;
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

/// I4 打包辅助：每两个 i8 值合并为一个 u8
fn pack_i4(buf: &mut Vec<u8>, pending: &mut Option<i8>, val: i8) {
    // 截断到 -8~7（低 4 位）
    let nibble = (val & 0x0F) as u8;
    match pending.take() {
        None => *pending = Some(val),
        Some(prev) => {
            let prev_nibble = (prev & 0x0F) as u8;
            buf.push((prev_nibble << 4) | nibble);
        }
    }
}

/// 归一化的目标类型（内部使用）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum TargetType {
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
    Decimal128,
    Uuid,
    IPv4,
    IPv6,
    MacAddr,
    Point,
    Rect,
    Str,
    Bytes,
    Json,
}
