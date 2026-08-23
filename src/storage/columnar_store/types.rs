//! 列存存储引擎 — 类型定义
//!
//! 双层类型系统：
//! - `ColumnValue`：单值多态 enum（协议层 + 内存计算层）
//! - `TypedColumn`：批量连续 typed buffer（存储层，SIMD ready）
//!
//! 设计原则（"内存雾化时机"）：
//! - 物理层（磁盘 / mmap）是纯二进制连续内存，SIMD 友好
//! - 写入时通过 `TypedColumn::from_values` 归一化为单一变体
//! - 读取 / 过滤 / 聚合尽量在 TypedColumn 上直接做（零雾化）
//! - 只在最后组装 Row 返回用户时才把 typed buffer 解包成 ColumnValue
//!
//! Null 处理（双重表示，合理冗余）：
//! - `ColumnValue::Null`：单值传递、serde 序列化
//! - `ColumnBlock.null_bitmap`：按行快速过滤 IS NULL / IS NOT NULL
//! 两者并存，互不替代。删任一都会导致全链路返工或语义退化。

use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tracing::warn;

// ========================================================================
// 变长连续缓冲区（Arrow 式布局）
// ========================================================================

/// 变长元素连续存储（Arrow UTF-8 / Binary 布局）
///
/// 所有元素的字节拼接到一块连续 `bytes` 内存，由 `offsets` 数组索引。
/// 消除 `Vec<String>` / `Vec<Vec<u8>>` 的逐元素堆分配，提升 cache locality。
///
/// 布局示意（3 个元素 "foo", "hello", "" ）：
/// ```text
/// bytes:  [ f o o h e l l o ]
/// offsets: [ 0, 3, 8, 8 ]   // len = n+1
/// ```
/// 第 i 个元素 = `&bytes[offsets[i]..offsets[i+1]]`
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct VarLenBuffer {
    /// 所有元素字节连续拼接
    bytes: Vec<u8>,
    /// offsets[i] = 第 i 个元素的起始偏移；len = n+1，offsets[n] = bytes.len()
    offsets: Vec<u32>,
}

// 审计20 🟠-2 完整修复：derive(Deserialize) 会绕过 from_raw 校验，直接接受任意 offsets。
// 手写 Deserialize 以复用 from_raw 的不变量校验（非空/首0/单调/≤bytes.len()），
// 使磁盘/不可信数据经 serde 反序列化时也受保护（修了一半 → 修全）。
impl<'de> Deserialize<'de> for VarLenBuffer {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct Raw {
            bytes: Vec<u8>,
            offsets: Vec<u32>,
        }
        let raw = Raw::deserialize(deserializer)?;
        VarLenBuffer::from_raw(raw.bytes, raw.offsets).ok_or_else(|| {
            serde::de::Error::custom("VarLenBuffer offsets invariant check failed (non-empty/first-0/monotonic/upper-bound)")
        })
    }
}

impl VarLenBuffer {
    /// 创建空 buffer，预分配 n 个元素的 offsets + bytes 空间
    pub fn with_capacity(n: usize) -> Self {
        let mut offsets = Vec::with_capacity(n + 1);
        offsets.push(0);
        Self {
            // B3b: 预分配 bytes（假设平均字符串长度 ~16B，避免多次 grow）
            bytes: Vec::with_capacity(n * 16),
            offsets,
        }
    }

    /// 追加一段字节（move 语义，调用方传 &str 或 &[u8]）
    #[inline]
    pub fn push(&mut self, data: &[u8]) {
        self.bytes.extend_from_slice(data);
        self.offsets.push(self.bytes.len() as u32);
    }

    /// 追加 owned String（move 字节进连续 buffer，String 壳被丢弃）
    #[inline]
    pub fn push_string(&mut self, s: String) {
        self.bytes.extend_from_slice(s.as_bytes());
        self.offsets.push(self.bytes.len() as u32);
    }

    /// 追加 owned Vec<u8>（move 字节进连续 buffer）
    #[inline]
    pub fn push_vec(&mut self, v: Vec<u8>) {
        self.bytes.extend_from_slice(&v);
        self.offsets.push(self.bytes.len() as u32);
    }

    /// 元素个数
    #[inline]
    pub fn len(&self) -> usize {
        // offsets 有 n+1 个元素（含初始 0）
        self.offsets.len() - 1
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 获取第 i 个元素的字节切片
    #[inline]
    pub fn get(&self, i: usize) -> Option<&[u8]> {
        let start = *self.offsets.get(i)? as usize;
        let end = *self.offsets.get(i + 1)? as usize;
        Some(&self.bytes[start..end])
    }

    /// 获取第 i 个元素作为 &str（Str 列专用，假定 UTF-8）
    #[inline]
    pub fn get_str(&self, i: usize) -> Option<&str> {
        // SAFETY：Str 列的 bytes 全部来自 String/SmallStr，保证 UTF-8
        // 使用 get; from_utf8 做安全检查（极少数混合路径可能写入非 UTF-8）
        self.get(i).map(|b| std::str::from_utf8(b).unwrap_or(""))
    }

    /// 迭代所有元素作为 &str
    pub fn iter_str(&self) -> impl Iterator<Item = &str> {
        let bytes = &self.bytes;
        self.offsets
            .windows(2)
            .map(move |w| std::str::from_utf8(&bytes[w[0] as usize..w[1] as usize]).unwrap_or(""))
    }

    /// 迭代所有元素作为 &[u8]
    pub fn iter_bytes(&self) -> impl Iterator<Item = &[u8]> {
        let bytes = &self.bytes;
        self.offsets
            .windows(2)
            .map(move |w| &bytes[w[0] as usize..w[1] as usize])
    }

    /// 连续字节缓冲区引用（序列化/直读用）
    pub fn raw_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// offsets 数组引用
    pub fn offsets(&self) -> &[u32] {
        &self.offsets
    }

    /// 从已分离的 bytes + offsets 构造（反序列化用）
    ///
    /// 审计20 🟠-2 修复：原直接接受任意 offsets，get/get_str 首次切片 panic。
    /// 现校验：① offsets 非空且首元素 0 ② 单调非递减 ③ 全部 ≤ bytes.len()，失败返回 None。
    pub fn from_raw(bytes: Vec<u8>, offsets: Vec<u32>) -> Option<Self> {
        if offsets.is_empty() || offsets[0] != 0 {
            return None;
        }
        let bytes_len = bytes.len() as u32;
        for w in offsets.windows(2) {
            if w[0] > w[1] || w[1] > bytes_len {
                return None;
            }
        }
        Some(Self { bytes, offsets })
    }
}

// ========================================================================
// 协议层 + 内存计算层：单值类型
// ========================================================================

/// 列值类型（28 变体，含 Null）
///
/// 用途：DSQP/JSON 协议交互、SQL 参数绑定、单值内存计算。
/// 物理存储不直接用这个 enum，而是经过 `TypedColumn::from_values` 归一化后
/// 存入 `TypedColumn`（连续 typed buffer）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ColumnValue {
    // ── 整数（有符号）──
    /// 半字节整数（-8 ~ 7），单值用 i8 承载，物理存储由 TypedColumn::I4 打包
    I4(i8),
    I8(i8),
    I16(i16),
    I32(i32),
    I64(i64),
    // ── 整数（无符号）──
    U8(u8),
    U16(u16),
    U32(u32),
    U64(u64),
    // ── 浮点 ──
    F32(f32),
    F64(f64),
    // ── 时间（物理为整数，语义层格式化；统一 UTC 存储，禁止本地时区）──
    /// 日期：自 epoch 以来的天数（i32）
    Date(i32),
    /// 时间：自午夜以来的纳秒数（i64）
    Time(i64),
    /// 时间戳：自 epoch 以来的微秒数（i64，UTC）
    Timestamp(i64),
    // ── 其他 ──
    Bool(bool),
    Str(String),
    Bytes(Vec<u8>),
    /// 二进制 JSON（JSONB 格式），物理同 Bytes，语义层走 simd-json 解析
    Json(Vec<u8>),
    /// 128 位定点数（scale 由值本身携带）
    Decimal128(i128, u8),
    // ── 标识符与网络（定长二进制，SIMD 友好）──
    /// UUID（128 位，裸 u128 承载；u64×2 比较，哈希友好）
    Uuid(u128),
    /// IPv4 地址（u32，点分格式只在语义层转换）
    IPv4(u32),
    /// IPv6 地址（u128，裸整数承载）
    IPv6(u128),
    /// MAC 地址（u64，低 48 位有效，高 16 位为 0）
    MacAddr(u64),
    // ── 几何（LBS 场景，配套 R-Tree 插件）──
    /// 二维点 (lng, lat)，双 f64 紧排，AVX2 一次 load 2 点
    Point(f64, f64),
    /// 矩形 MBR (xmin, ymin, xmax, ymax)，R-Tree 节点原生类型
    Rect(f64, f64, f64, f64),
    // ── 变长语义标记（物理归一化到 Str/Bytes，不新增 TypedColumn 变体）──
    /// XML 文档（物理同 Str，XPath 优化属应用层）
    Xml(String),
    /// WKB 几何（Well-Known Binary，物理同 Bytes，Polygon/Path 等变长几何）
    Wkb(Vec<u8>),
    // ── 空值 ──
    Null,
}

impl ColumnValue {
    /// 尝试转为 i64（数值类型 sign/zero-extend；String 尝试 parse；其他返回 None）
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            ColumnValue::I4(v) => Some(*v as i64),
            ColumnValue::I8(v) => Some(*v as i64),
            ColumnValue::I16(v) => Some(*v as i64),
            ColumnValue::I32(v) => Some(*v as i64),
            ColumnValue::I64(v) => Some(*v),
            ColumnValue::U8(v) => Some(*v as i64),
            ColumnValue::U16(v) => Some(*v as i64),
            ColumnValue::U32(v) => Some(*v as i64),
            ColumnValue::U64(v) => {
                if *v <= i64::MAX as u64 {
                    Some(*v as i64)
                } else {
                    None
                }
            }
            ColumnValue::Date(days) => Some(*days as i64),
            ColumnValue::Time(ns) => Some(*ns),
            ColumnValue::Timestamp(us) => Some(*us),
            ColumnValue::Bool(b) => Some(*b as i64),
            ColumnValue::F32(v) => Some(*v as i64),
            ColumnValue::F64(v) => Some(*v as i64),
            ColumnValue::Decimal128(v, _) => {
                if *v <= i64::MAX as i128 && *v >= i64::MIN as i128 {
                    Some(*v as i64)
                } else {
                    None
                }
            }
            ColumnValue::Str(s) => s.parse::<i64>().ok(),
            ColumnValue::Bytes(_)
            | ColumnValue::Json(_)
            | ColumnValue::Xml(_)
            | ColumnValue::Wkb(_)
            | ColumnValue::Uuid(_)
            | ColumnValue::IPv4(_)
            | ColumnValue::IPv6(_)
            | ColumnValue::MacAddr(_)
            | ColumnValue::Point(..)
            | ColumnValue::Rect(..)
            | ColumnValue::Null => None,
        }
    }

    /// 尝试转为 f64（数值类型 widen；String 尝试 parse；其他返回 None）
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            ColumnValue::F32(v) => Some(*v as f64),
            ColumnValue::F64(v) => Some(*v),
            // Decimal128 感知 scale：裸 unscaled i128 直接转 f64 会放大 10^scale 倍，
            // zone map 剪枝（may_contain 的 as_numeric 路径）拿它对查询探针比较
            // 会整块假阴性（"250.00" 探针 250.0 vs unscaled 25000.0 → 误剪）。
            ColumnValue::Decimal128(v, scale) => Some(*v as f64 / 10_f64.powi(*scale as i32)),
            // 修复：Str 必须直接 parse::<f64>()，不能走 as_i64() → parse::<i64>()
            // 原因：detect_target_type 把 "3.14" 识别为 F64 列后，fill 阶段调用
            // as_f64()，若走 as_i64() 会 parse::<i64>() 失败 → None → unwrap_or(0.0)
            // → 数据静默丢失（"3.14" 变 0.0）。
            ColumnValue::Str(s) => s.parse::<f64>().ok(),
            _ => self.as_i64().map(|i| i as f64),
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            ColumnValue::Str(v) => Some(v),
            ColumnValue::Xml(v) => Some(v),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            ColumnValue::Bool(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_bytes(&self) -> Option<&[u8]> {
        match self {
            ColumnValue::Bytes(v) => Some(v),
            ColumnValue::Json(v) => Some(v),
            ColumnValue::Wkb(v) => Some(v),
            _ => None,
        }
    }

    pub fn is_null(&self) -> bool {
        matches!(self, ColumnValue::Null)
    }

    /// 是否为数值类（整数 / 浮点 / 定点 / 时间戳底层）
    pub fn is_numeric(&self) -> bool {
        matches!(
            self,
            ColumnValue::I4(_)
                | ColumnValue::I8(_)
                | ColumnValue::I16(_)
                | ColumnValue::I32(_)
                | ColumnValue::I64(_)
                | ColumnValue::U8(_)
                | ColumnValue::U16(_)
                | ColumnValue::U32(_)
                | ColumnValue::U64(_)
                | ColumnValue::F32(_)
                | ColumnValue::F64(_)
                | ColumnValue::Date(_)
                | ColumnValue::Time(_)
                | ColumnValue::Timestamp(_)
                | ColumnValue::Decimal128(_, _)
        )
    }
}

// ========================================================================
// 存储层：批量连续 typed buffer（SIMD ready）
// ========================================================================

/// 半字节（nibble）打包的 I4 缓冲区。
///
/// 每字节存 2 个 -8~7 的值：行 i 的值在 `buf[i/2]` 的高/低 nibble。
/// **审计20 🟠-3 修复**：原 `I4(Vec<u8>)` 用 `buf.len()*2` 作行数，奇数行返回 n+1
/// （尾部 padding nibble 被计为幻影第 n+1 行，get(n) 返回 I4(0) 而非 None）。
/// 现显式跟踪逻辑行数 `len`，消除 padding 歧义。
#[derive(Debug, Clone, PartialEq)]
pub struct I4Buffer {
    pub(crate) buf: Vec<u8>,
    /// 逻辑行数（= 打包前的值个数，奇数时尾部 padding 不计入）
    pub(crate) len: usize,
}

impl I4Buffer {
    /// 从已打包字节构造（逻辑行数必须 ≤ buf.len()*2）
    pub fn from_packed(buf: Vec<u8>, len: usize) -> Self {
        debug_assert!(len <= buf.len() * 2, "I4 logical row count exceeds buffer capacity");
        Self { buf, len }
    }
    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
    #[inline]
    pub fn buf(&self) -> &[u8] {
        &self.buf
    }
}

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
            TypedColumn::Decimal128(v, scale) => v.get(row).copied().map(|x| ColumnValue::Decimal128(x, *scale)),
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
            TargetType::I32 => {
                TypedColumn::I32(Arc::new(Self::fill_scalar(values, &mut null_bitmap, 0, |x| {
                    x.as_i64().unwrap_or(0) as i32
                })))
            }
            TargetType::I64 => {
                TypedColumn::I64(Arc::new(Self::fill_scalar(values, &mut null_bitmap, 0, |x| {
                    x.as_i64().unwrap_or(0)
                })))
            }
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
            TargetType::F64 => {
                TypedColumn::F64(Arc::new(Self::fill_scalar(values, &mut null_bitmap, 0.0, |x| {
                    x.as_f64().unwrap_or(0.0)
                })))
            }
            TargetType::Date => Self::fill_date(values, &mut null_bitmap),
            TargetType::Time => Self::fill_time(values, &mut null_bitmap),
            TargetType::Timestamp => Self::fill_timestamp(values, &mut null_bitmap),
            TargetType::Bool => {
                TypedColumn::Bool(Arc::new(Self::fill_scalar(values, &mut null_bitmap, false, |x| {
                    x.as_bool().unwrap_or(false)
                })))
            }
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
enum TargetType {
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
fn detect_target_type(values: &[ColumnValue]) -> TargetType {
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
