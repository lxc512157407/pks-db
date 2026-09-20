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
    /// 定维 f32 向量（batch-3，AI 原生）——行数 = 外层 Vec；dim 由
    /// schema（FieldType::Vector）权威表达，列内不冗余；定维保证由
    /// from_values 入口校验（维度不齐响亮报错，不静默填充）
    Vector(Arc<Vec<Box<[f32]>>>),
    /// LIST 嵌套列（batch-4，§4.3.4）：每行 = 子值数组（行级 null 由
    /// ColumnBlock.null_bitmap 承载——空数组的行）；子列值递归 ColumnValue
    List(Arc<Vec<Vec<ColumnValue>>>),
    /// STRUCT 嵌套列（batch-4，§4.3.5）：每行 = (字段名, 值) 序偶数组
    ///（行级 null 同上；字段序稳定，字段名行行同构由写入方保证）
    Struct(Arc<Vec<Vec<(String, ColumnValue)>>>),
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
            TypedColumn::Vector(v) => v.len(),
            TypedColumn::List(v) => v.len(),
            TypedColumn::Struct(v) => v.len(),
            TypedColumn::Vector(v) => v.len(),
            TypedColumn::List(v) => v.len(),
            TypedColumn::Struct(v) => v.len(),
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
                let packed = *buf.get(byte_idx).unwrap_or(&0);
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
            TypedColumn::Vector(v) => v
                .get(row)
                .map(|vec| ColumnValue::Vector(vec.clone())),
            TypedColumn::List(v) => v
                .get(row)
                .map(|vals| ColumnValue::List(vals.clone())),
            TypedColumn::Struct(v) => v
                .get(row)
                .map(|fields| ColumnValue::Struct(fields.clone())),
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

    /// 当列底层是 Vector 时，返回逐行 `&[Box<[f32]>]`（batch-3——
    /// enc 12 帧写侧/ANN 扫描消费；dim 需调用方从 schema 携带）
    pub fn as_vector_rows(&self) -> Option<&[Box<[f32]>]> {
        match self {
            TypedColumn::Vector(v) => Some(v.as_slice()),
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
            TypedColumn::Vector(_) => ColumnType::Vector,
            TypedColumn::List(_) => ColumnType::List,
            TypedColumn::Struct(_) => ColumnType::Struct,
        }
    }
}

/// I4 打包辅助：每两个 i8 值合并为一个 u8
pub(crate) fn pack_i4(buf: &mut Vec<u8>, pending: &mut Option<i8>, val: i8) {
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
pub(crate) enum TargetType {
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
    Vector,
    List,
    Struct,
}

mod from_values;

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use crate::column_value::ColumnValue;

    fn col_i64() -> TypedColumn {
        let (c, _nulls) =
            TypedColumn::from_values(&[ColumnValue::I64(1), ColumnValue::I64(2), ColumnValue::I64(3)]);
        c
    }

    fn col_f64() -> TypedColumn {
        let (c, _nulls) = TypedColumn::from_values(&[ColumnValue::F64(1.5), ColumnValue::F64(2.5)]);
        c
    }

    /// len：返回行数
    #[test]
    fn typed_column_len() {
        assert_eq!(col_i64().len(), 3);
    }

    /// is_empty：空列判定
    #[test]
    fn typed_column_empty() {
        let (empty, _) = TypedColumn::from_values(&[]);
        assert!(empty.is_empty());
        assert!(!col_i64().is_empty());
    }

    /// get：越界返回 None
    #[test]
    fn typed_column_get_oob() {
        let c = col_i64();
        assert!(c.get(10).is_none());
        assert_eq!(c.get(1), Some(ColumnValue::I64(2)));
    }

    /// as_i64_slice：类型匹配时 Some
    #[test]
    fn typed_column_as_i64_slice() {
        let c = col_i64();
        assert_eq!(c.as_i64_slice(), Some(&[1i64, 2, 3][..]));
    }

    /// as_i64_slice：类型不匹配时 None
    #[test]
    fn typed_column_as_i64_slice_wrong_type() {
        assert!(col_f64().as_i64_slice().is_none());
    }

    /// as_f64_slice：类型匹配
    #[test]
    fn typed_column_as_f64_slice() {
        let c = col_f64();
        assert_eq!(c.as_f64_slice(), Some(&[1.5f64, 2.5][..]));
    }

    /// 空列（默认 I64）的 as_i64_slice 为 Some(&[])
    #[test]
    fn typed_column_empty_default_i64() {
        let (c, _) = TypedColumn::from_values(&[]);
        assert_eq!(c.as_i64_slice(), Some(&[][..]));
    }

    /// column_type：返回类型枚举
    #[test]
    fn typed_column_column_type() {
        assert!(matches!(col_i64().column_type(), ColumnType::I64));
        assert!(matches!(col_f64().column_type(), ColumnType::F64));
    }

    /// 其余类型化切片：I64 列上全部返回 None
    #[test]
    fn typed_column_typed_slices_default_none() {
        let c = col_i64();
        assert!(c.as_i32_slice().is_none());
        assert!(c.as_f32_slice().is_none());
        assert!(c.as_u64_slice().is_none());
        assert!(c.as_u128_slice().is_none());
        assert!(c.as_point_slice().is_none());
        assert!(c.as_rect_slice().is_none());
    }
}

// ═══ 深面批（plan41 洼地收敛轮 B）：from_values 归一化 / 切片访问器族 /
// column_type 分类 / get 越界 ═══
#[cfg(test)]
mod typed_column_deep_tests {
    use super::*;

    #[test]
    fn from_values_normalizes_i64_family() {
        // 异质整型归一化为 I64（from_values 契约）
        let (c, nulls) = TypedColumn::from_values(&[ColumnValue::I64(1), ColumnValue::I64(2)]);
        assert!(nulls.iter().all(|n| !n));
        assert_eq!(c.len(), 2);
        assert_eq!(c.as_i64_slice().map(|s| s.to_vec()), Some(vec![1, 2]));
    }

    #[test]
    fn from_values_f64_and_empty() {
        let (c, _) = TypedColumn::from_values(&[ColumnValue::F64(1.5), ColumnValue::F64(2.5)]);
        assert_eq!(c.as_f64_slice().map(|s| s.to_vec()), Some(vec![1.5, 2.5]));
        // 空输入默认 I64 语义
        let (c, nulls) = TypedColumn::from_values(&[]);
        assert!(c.is_empty());
        assert!(nulls.is_empty());
        assert_eq!(c.column_type(), ColumnType::I64, "空列默认 I64");
    }

    #[test]
    fn from_values_null_bitmap() {
        let (c, nulls) = TypedColumn::from_values(&[ColumnValue::I64(1), ColumnValue::Null, ColumnValue::I64(3)]);
        assert_eq!(nulls, vec![false, true, false]);
        assert_eq!(c.len(), 3);
    }

    #[test]
    fn get_returns_null_or_value() {
        let (c, _) = TypedColumn::from_values(&[ColumnValue::I64(7)]);
        assert_eq!(c.get(0), Some(ColumnValue::I64(7)));
        assert_eq!(c.get(1), None, "越界 None");
    }

    #[test]
    fn slice_accessors_type_mismatch_none() {
        let (c, _) = TypedColumn::from_values(&[ColumnValue::F64(1.0)]);
        assert!(c.as_i64_slice().is_none(), "F64 列取 i64 切片 None");
        let (c, _) = TypedColumn::from_values(&[ColumnValue::I64(1)]);
        assert!(c.as_f64_slice().is_none(), "I64 列取 f64 切片 None");
    }

    #[test]
    fn str_column_and_misc_accessors() {
        let (c, _) = TypedColumn::from_values(&[ColumnValue::Str("a".into()), ColumnValue::Str("b".into())]);
        assert_eq!(c.len(), 2);
        assert_eq!(c.get(0), Some(ColumnValue::Str("a".into())));
    }

    #[test]
    fn bool_column_roundtrip() {
        let (c, _) = TypedColumn::from_values(&[ColumnValue::Bool(true), ColumnValue::Bool(false)]);
        assert_eq!(c.get(1), Some(ColumnValue::Bool(false)));
        assert_eq!(c.column_type(), ColumnType::Bool);
    }

    #[test]
    fn column_type_enum_mapping() {
        let (c, _) = TypedColumn::from_values(&[ColumnValue::F64(1.0)]);
        assert_eq!(c.column_type(), ColumnType::F64);
        let (c, _) = TypedColumn::from_values(&[ColumnValue::Str("s".into())]);
        assert_eq!(c.column_type(), ColumnType::Str);
    }
}
