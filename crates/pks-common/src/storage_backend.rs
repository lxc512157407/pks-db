//! StorageBackend 存储契约 trait（Plan34 S3-b：自 src/storage/pks_backend/mod.rs:430-999 平移）
//!
//! 全库存储后端统一契约（PaxBackend/BitcaskBackend 实现它；executor/
//! distributed/protocol/audit 消费它）。原位 re-export 保持
//! `crate::storage::pks_backend::StorageBackend` 与
//! `crate::storage::StorageBackend` 零改动。
//!
//! 依赖面（下沉时点）：CompactValue/Row/SmallStr（本 crate value 模块）、
//! EntityDef（本 crate entity）、PksResult（本 crate error）——零外部 crate 依赖。

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;

use crate::transaction::Transaction;
use crate::value::{CompactValue, Row, SmallStr};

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

/// 将 HashMap<String, Value> 转换为 CompactValue 数组
pub fn values_to_compact(
    values: &HashMap<String, Value>,
    field_names: &[String],
) -> Vec<CompactValue> {
    field_names
        .iter()
        .map(|name| {
            values
                .get(name)
                .map(|v| CompactValue::from_json_value(v.clone()))
                .unwrap_or(CompactValue::Null)
        })
        .collect()
}

/// nulls 位图载体：`bits` + 惰性 memoize 计数（plan43 E1a-1）。
///
/// 统计上报（`ChunkColumn::null_count`）被 DF 侧 FilterExec 构造经
/// StatisticsContext **每查询多次拉取**（pks_scan_exec.rs 统计门注释，
/// Q2/Q19 实测 +15~25ms 规划税），原 `Vec<bool>` 逐值 O(n) 扫描是税源。
/// 本类型把计数收敛进 `OnceLock`：首次调用算一次，之后 O(1)；
/// 统计门未开（从不调用）时零成本。`bits` 语义与 `Vec<bool>` 完全一致，
/// 经 `Deref<Target = [bool]>` 对消费面透明（索引/iter/len 零改动）。
#[derive(Debug, Clone, Default)]
pub struct NullMask {
    bits: Vec<bool>,
    null_count: OnceLock<usize>,
}

impl NullMask {
    pub fn new(bits: Vec<bool>) -> Self {
        Self {
            bits,
            null_count: OnceLock::new(),
        }
    }

    /// NULL 行数（`bits[i] == true` 计 1）；首次调用计数一次后 O(1)。
    pub fn null_count(&self) -> usize {
        *self.null_count
            .get_or_init(|| self.bits.iter().filter(|b| **b).count())
    }

    /// 位图原文（需要 `&[bool]` 的消费方显式取用）。
    pub fn bits(&self) -> &[bool] {
        &self.bits
    }

    /// 原地追加位图（chunk 拼接路径）。缓存计数随之失效——`take` 清空后
    /// 下次 `null_count()` 惰性重算，绝不返回拼接前的旧计数（谎报防线）。
    pub fn extend_from_slice(&mut self, other: &[bool]) {
        self.bits.extend_from_slice(other);
        self.null_count.take();
    }
}

impl std::ops::Deref for NullMask {
    type Target = [bool];
    fn deref(&self) -> &[bool] {
        &self.bits
    }
}

impl From<Vec<bool>> for NullMask {
    fn from(bits: Vec<bool>) -> Self {
        Self::new(bits)
    }
}

/// 列块的单列载体——同构 typed 向量，消除逐值 `CompactValue` 枚举分派。
///
/// 由 PAX 块的 `TypedColumn` 一次性归一化得到（每列一次 match），整数/浮点/布尔
/// 列为纯 typed Vec，字符串列为"单字节缓冲 + offsets"（零逐值堆分配）。
/// 罕见 backing（Json/Uuid/Point/…）走 `Compact` 回退，行为与旧逐值路径完全一致。
///
/// `nulls[i] == true` 表示第 i 行为 NULL（此时 typed values[i] 无意义，置默认值）；
/// `Compact` 变体直接以 `CompactValue::Null` 表示空值。
pub enum ChunkColumn {
    /// 有符号整数/时间族（I4~I64/Date/Time/Timestamp/Decimal128，
    /// 与 pax typed_get_compact 的 I64 归一化映射一致）
    I64 {
        values: Vec<i64>,
        nulls: NullMask,
    },
    /// 无符号整数族（U8~U64）
    U64 {
        values: Vec<u64>,
        nulls: NullMask,
    },
    F64 {
        values: Vec<f64>,
        nulls: NullMask,
    },
    Bool {
        values: Vec<bool>,
        nulls: NullMask,
    },
    /// 变长字符串（Str backing 原文 / Bytes backing 为 hex 文本）：
    /// 第 i 值 = bytes[offsets[i]..offsets[i+1]]（UTF-8），offsets.len() == n+1
    VarStr {
        bytes: Vec<u8>,
        offsets: Vec<u32>,
        nulls: NullMask,
    },
    /// Decimal 原生数值列（unscaled i128 + scale）：
    /// 第 i 值 = values[i] / 10^scale；nulls[i]==true 为 NULL
    Decimal128 {
        values: Vec<i128>,
        scale: u8,
        nulls: NullMask,
    },
    /// 逐值回退（Json/Uuid/IPv/Point/Rect backing、行存尾块、待 finalize 块）
    Compact(Vec<CompactValue>),
    /// plan32 G0：干净块零拷贝共享——values/nulls 直接 Arc 引用 PaxBlock 列
    /// buffer（存储层不依赖 Arrow；适配层负责 Arc→Arrow 包装）。语义与同名
    /// owned 变体逐一相同（nulls[i]==true = NULL）；产生条件：块无删除标记且
    /// 无热区覆盖（`PaxTable::scan_columns_impl` 快路径）。gather 降级为回退
    /// 路径而非删除——脏块/热区尾块照旧走 owned 变体。
    SharedI64 {
        values: std::sync::Arc<Vec<i64>>,
        nulls: std::sync::Arc<NullMask>,
    },
    /// 同 `SharedI64`（F64 列）
    SharedF64 {
        values: std::sync::Arc<Vec<f64>>,
        nulls: std::sync::Arc<NullMask>,
    },
    /// 同 `SharedI64`（Bool 列）
    SharedBool {
        values: std::sync::Arc<Vec<bool>>,
        nulls: std::sync::Arc<NullMask>,
    },
    /// 同 `SharedI64`（Str 列：共享 Arrow 布局的 VarLenBuffer）
    SharedVarStr {
        buf: std::sync::Arc<VarLenBuffer>,
        nulls: std::sync::Arc<NullMask>,
    },
    /// 同 `SharedI64`（Decimal 列：unscaled i128 + scale）
    SharedDecimal128 {
        values: std::sync::Arc<Vec<i128>>,
        scale: u8,
        nulls: std::sync::Arc<NullMask>,
    },
}

impl ChunkColumn {
    /// 行数
    /// 本列 NULL 行数（nulls[i]==true 计 1）。供统计上报（null_count=Exact(0)
    /// 时 DF 侧可消 IS NOT NULL 类恒真谓词）。plan43 E1a-1：owned/shared 变体
    /// 经 NullMask 惰性 memoize——首次调用计数一次后 O(1)（统计门被 DF 侧
    /// 每查询多次拉取，原逐值 O(n) 是 Q2/Q19 +15~25ms 规划税的税源）；
    /// Compact 为罕见逐值回退路径，保持 O(n) 不引入缓存载体。
    pub fn null_count(&self) -> usize {
        match self {
            // owned 变体：NullMask 内联持有
            ChunkColumn::I64 { nulls, .. }
            | ChunkColumn::U64 { nulls, .. }
            | ChunkColumn::F64 { nulls, .. }
            | ChunkColumn::Bool { nulls, .. }
            | ChunkColumn::VarStr { nulls, .. }
            | ChunkColumn::Decimal128 { nulls, .. } => nulls.null_count(),
            // plan32 G0 共享变体：Arc<NullMask> 多列/多引用共享同一计数
            ChunkColumn::SharedI64 { nulls, .. }
            | ChunkColumn::SharedF64 { nulls, .. }
            | ChunkColumn::SharedBool { nulls, .. }
            | ChunkColumn::SharedDecimal128 { nulls, .. }
            | ChunkColumn::SharedVarStr { nulls, .. } => nulls.null_count(),
            // 逐值载体：Null unit 计 1（罕见 backing 回退路径，无缓存）
            ChunkColumn::Compact(vals) => {
                vals.iter().filter(|v| matches!(v, CompactValue::Null)).count()
            }
        }
    }

    pub fn len(&self) -> usize {
        match self {
            ChunkColumn::I64 { values, .. } => values.len(),
            ChunkColumn::U64 { values, .. } => values.len(),
            ChunkColumn::F64 { values, .. } => values.len(),
            ChunkColumn::Bool { values, .. } => values.len(),
            ChunkColumn::VarStr { offsets, .. } => offsets.len().saturating_sub(1),
            ChunkColumn::Decimal128 { values, .. } => values.len(),
            ChunkColumn::Compact(v) => v.len(),
            ChunkColumn::SharedI64 { values, .. } => values.len(),
            ChunkColumn::SharedF64 { values, .. } => values.len(),
            ChunkColumn::SharedBool { values, .. } => values.len(),
            ChunkColumn::SharedDecimal128 { values, .. } => values.len(),
            ChunkColumn::SharedVarStr { buf, .. } => buf.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 取第 i 值还原为 `CompactValue`（typed 逆映射；测试/DSQP 出口用）。
    /// VarStr → SmallStr/String（与 str_to_compact 同规则）。
    // 五变体 typed 逆映射本就是一个 match 的事，拆分反而散射
    #[allow(clippy::cognitive_complexity)]
    pub fn get_compact(&self, i: usize) -> CompactValue {
        match self {
            ChunkColumn::Compact(v) => v.get(i).cloned().unwrap_or(CompactValue::Null),
            ChunkColumn::I64 { values, nulls } => {
                if nulls.get(i).copied().unwrap_or(true) {
                    CompactValue::Null
                } else {
                    values
                        .get(i)
                        .copied()
                        .map(CompactValue::I64)
                        .unwrap_or(CompactValue::Null)
                }
            }
            ChunkColumn::U64 { values, nulls } => {
                if nulls.get(i).copied().unwrap_or(true) {
                    CompactValue::Null
                } else {
                    values
                        .get(i)
                        .copied()
                        .map(CompactValue::U64)
                        .unwrap_or(CompactValue::Null)
                }
            }
            ChunkColumn::F64 { values, nulls } => {
                if nulls.get(i).copied().unwrap_or(true) {
                    CompactValue::Null
                } else {
                    values
                        .get(i)
                        .copied()
                        .map(CompactValue::F64)
                        .unwrap_or(CompactValue::Null)
                }
            }
            ChunkColumn::Bool { values, nulls } => {
                if nulls.get(i).copied().unwrap_or(true) {
                    CompactValue::Null
                } else {
                    values
                        .get(i)
                        .copied()
                        .map(CompactValue::Bool)
                        .unwrap_or(CompactValue::Null)
                }
            }
            ChunkColumn::VarStr {
                bytes,
                offsets,
                nulls,
            } => {
                if nulls.get(i).copied().unwrap_or(true) {
                    return CompactValue::Null;
                }
                let (s, e) = (
                    offsets.get(i).copied().unwrap_or(0) as usize,
                    offsets.get(i + 1).copied().unwrap_or(0) as usize,
                );
                let slice = bytes.get(s..e).unwrap_or(&[]);
                match std::str::from_utf8(slice) {
                    Ok(txt) => {
                        if let Some(ss) = SmallStr::new(txt) {
                            CompactValue::SmallStr(ss)
                        } else {
                            CompactValue::String(txt.to_string())
                        }
                    }
                    Err(_) => CompactValue::Null,
                }
            }
            ChunkColumn::Decimal128 {
                values,
                scale,
                nulls,
            } => {
                if nulls.get(i).copied().unwrap_or(true) {
                    CompactValue::Null
                } else {
                    // 数值变体直出（plan28 DSQP）：过滤/聚合/排序按数值语义消费
                    CompactValue::Decimal128(
                        values.get(i).copied().unwrap_or(0),
                        *scale,
                    )
                }
            }
            // plan32 Shared：与同名 owned 变体逐值等价（对拍测试锁定）
            ChunkColumn::SharedI64 { values, nulls } => {
                if nulls.get(i).copied().unwrap_or(true) {
                    CompactValue::Null
                } else {
                    values
                        .get(i)
                        .copied()
                        .map(CompactValue::I64)
                        .unwrap_or(CompactValue::Null)
                }
            }
            ChunkColumn::SharedF64 { values, nulls } => {
                if nulls.get(i).copied().unwrap_or(true) {
                    CompactValue::Null
                } else {
                    values
                        .get(i)
                        .copied()
                        .map(CompactValue::F64)
                        .unwrap_or(CompactValue::Null)
                }
            }
            ChunkColumn::SharedBool { values, nulls } => {
                if nulls.get(i).copied().unwrap_or(true) {
                    CompactValue::Null
                } else {
                    values
                        .get(i)
                        .copied()
                        .map(CompactValue::Bool)
                        .unwrap_or(CompactValue::Null)
                }
            }
            ChunkColumn::SharedVarStr { buf, nulls } => {
                if nulls.get(i).copied().unwrap_or(true) {
                    return CompactValue::Null;
                }
                match buf.get(i) {
                    Some(b) => match std::str::from_utf8(b) {
                        Ok(txt) => {
                            if let Some(ss) = SmallStr::new(txt) {
                                CompactValue::SmallStr(ss)
                            } else {
                                CompactValue::String(txt.to_string())
                            }
                        }
                        Err(_) => CompactValue::Null,
                    },
                    None => CompactValue::Null,
                }
            }
            ChunkColumn::SharedDecimal128 {
                values,
                scale,
                nulls,
            } => {
                if nulls.get(i).copied().unwrap_or(true) {
                    CompactValue::Null
                } else {
                    CompactValue::Decimal128(values.get(i).copied().unwrap_or(0), *scale)
                }
            }
        }
    }
}

/// 列式扫描结果块 — 存储层到 SQL 执行层的列直出载体（P0 改造）。
///
/// 设计目标：消除「列存 → Vec<Row> 行物化 → 再转列」的双重旋转税。
/// PAX 后端直接把列块按投影字段输出（零行组装）；行存后端（bitcask 等）
/// 走 trait 默认实现（行扫描后按列重排，行数少，代价可忽略）。
///
/// 列值用 `ChunkColumn` typed 载体（见其文档）；Arrow 转换只发生在
/// datafusion 适配层（`arrow_conv`），存储层不依赖 Arrow。
pub struct ColumnarChunk {
    /// 主键列（与各行一一对应，升序由实现保证；SQL 语义无序但保序可稳定 LIMIT）
    pub keys: Vec<i64>,
    /// 每列一个 typed 列载体，与 `field_names` 一一对应
    pub columns: Vec<ChunkColumn>,
    /// 本块的列名（投影子集，顺序即输出列顺序）
    pub field_names: Vec<String>,
}

impl ColumnarChunk {
    /// 行数（以 keys 为准；columns 应与 keys 等长，由构造方保证）
    pub fn num_rows(&self) -> usize {
        self.keys.len()
    }

    /// 从行列表按投影字段重排成列块（trait 默认实现使用；行存后端小数据量路径）
    pub fn from_rows(rows: Vec<Row>, fields: &[String]) -> Self {
        let n = rows.len();
        let mut keys = Vec::with_capacity(n);
        let mut columns: Vec<ChunkColumn> = fields
            .iter()
            .map(|_| ChunkColumn::Compact(Vec::with_capacity(n)))
            .collect();
        for row in rows {
            // 与 Row.field_names 对齐（同表共享 Arc，首行建映射即可；此处逐行 map 开销可接受，
            // 因为默认路径仅行存小热区使用；PAX 主路径不走这里）
            for (ci, fname) in fields.iter().enumerate() {
                let v = row
                    .field_names
                    .iter()
                    .position(|n| n == fname)
                    .and_then(|i| row.values.get(i).cloned())
                    .unwrap_or(CompactValue::Null);
                if let ChunkColumn::Compact(col) = &mut columns[ci] {
                    col.push(v);
                }
            }
            keys.push(row.key);
        }
        Self {
            keys,
            columns,
            field_names: fields.to_vec(),
        }
    }

    /// 校验内部一致性（columns 与 keys 等长）——测试与 debug_assert 用
    pub fn is_consistent(&self) -> bool {
        self.columns.len() == self.field_names.len()
            && self.columns.iter().all(|c| c.len() == self.keys.len())
    }
}


/// 后端无关的已封印 Region 元数据（供 filter_optimizer 做区域级裁剪）。
///
/// 由具体后端（如 BitcaskBackend）从自身 RegionManager 转换而来。
/// `field_min`/`field_max` 为该字段在该 Region 内的数值 min/max（None = 无统计）。
#[derive(Debug, Clone, Default)]
pub struct SealedRegionMeta {
    /// Region ID
    pub region_id: u32,
    /// 字段 → (min, max) ZoneMap
    pub field_ranges: std::collections::HashMap<String, (Option<f64>, Option<f64>)>,
}

/// 剪枝提示的区间端点（plan30）。
///
/// 数值族（I64/U64/F64/Date/Timestamp/Decimal）为数值序；字符串为 UTF-8 字典序
/// （`YYYY-MM-DD` 等定长格式字典序 = 时间序，可安全剪枝）。端点 None = 该侧无界。
#[derive(Debug, Clone, PartialEq)]
pub enum RangeBound {
    /// 含端点（>= low / <= high）
    Inclusive(NumericOrStr),
    /// 不含端点（> low / < high）
    Exclusive(NumericOrStr),
}

/// `RangeBound` 承载的单值：数值族或字符串（字典序）。
#[derive(Debug, Clone, PartialEq)]
pub enum NumericOrStr {
    I64(i64),
    U64(u64),
    F64(f64),
    /// Decimal 裸 i128 unscaled + scale（跨 scale 由剪枝侧 rescale 归一，禁走 f64）
    Decimal128(i128, u8),
    Str(String),
}

/// 块级剪枝提示（plan30）：列 → 值域区间。
///
/// 语义：块内该列的值域与区间**求交，交空可安全跳块**；实现拿不准（类型不匹配/
/// zone map 缺失/更新后未重算）必须放行整块——**允许保守多扫，漏扫才是错**。
/// 过滤权威始终在 DataFusion FilterExec（provider 侧范围/`$ne` 算子声明
/// `Inexact` 剪枝提示——DF54 的 Unsupported 会被挡在 scan 外），本提示只减少数据搬运。
#[derive(Debug, Clone, Default)]
pub struct RangeHint {
    /// 下界（None = 无下界）
    pub low: Option<RangeBound>,
    /// 上界（None = 无上界）
    pub high: Option<RangeBound>,
}

/// 流式列扫描的 chunk 迭代器（`scan_columns_iter` 返回值）。
///
/// Send 约束供物理计划跨分区并发消费（锁不跨 chunk 产出）。
pub type ColumnarChunkIter = Box<dyn Iterator<Item = crate::error::PksResult<ColumnarChunk>> + Send>;

pub trait StorageBackend: Send + Sync {
    fn as_any(&self) -> &dyn std::any::Any;

    fn open(&self, path: &std::path::Path) -> crate::error::PksResult<()>;
    fn create_table(&self, entity: &crate::entity::EntityDef) -> crate::error::PksResult<()>;
    fn drop_table(&self, table: &str) -> crate::error::PksResult<()>;

    /// 全二进制写入（核心接口）
    fn insert_binary(
        &self,
        table: &str,
        key: i64,
        values: &[CompactValue],
    ) -> crate::error::PksResult<()>;

    /// 批量全二进制写入（核心接口）
    fn insert_many_binary(
        &self,
        table: &str,
        rows: &[(i64, &[CompactValue])],
    ) -> crate::error::PksResult<()> {
        for (key, values) in rows {
            self.insert_binary(table, *key, values)?;
        }
        Ok(())
    }

    /// 全二进制全量替换（PUT 语义）：覆盖已有行，允许主键相同
    ///
    /// 默认实现转发到 `insert_binary`（对语义不区分覆盖/插入的后端/mock 等价）。
    /// 真实存储后端（bitcask/pax）按需 override 以实现 PUT 与 INSERT 的差异。
    fn replace_binary(
        &self,
        table: &str,
        key: i64,
        values: &[CompactValue],
    ) -> crate::error::PksResult<()> {
        self.insert_binary(table, key, values)
    }

    /// 批量全量替换（核心接口）
    fn replace_many_binary(
        &self,
        table: &str,
        rows: &[(i64, &[CompactValue])],
    ) -> crate::error::PksResult<()> {
        for (key, values) in rows {
            self.replace_binary(table, *key, values)?;
        }
        Ok(())
    }

    /// JSON 兼容写入
    fn insert(
        &self,
        table: &str,
        key: i64,
        values: std::collections::HashMap<String, serde_json::Value>,
    ) -> crate::error::PksResult<()> {
        self.insert_with_txn(table, key, values, None)
    }

    /// JSON 兼容全量替换（PUT 语义）
    fn replace(
        &self,
        table: &str,
        key: i64,
        values: std::collections::HashMap<String, serde_json::Value>,
    ) -> crate::error::PksResult<()> {
        self.replace_with_txn(table, key, values, None)
    }

    /// 带事务归属的 JSON 写入
    fn insert_with_txn(
        &self,
        table: &str,
        key: i64,
        values: std::collections::HashMap<String, serde_json::Value>,
        _txn_id: Option<&str>,
    ) -> crate::error::PksResult<()> {
        // P4.R1：trait 默认实现无实例级 entity_graph，直接以 values 键序为字段序。
        // 具体后端（BitcaskBackend/PaxBackend）会覆盖此方法并使用自身 entity_graph。
        let field_names: Vec<String> = values.keys().cloned().collect();
        let compact_values = values_to_compact(&values, &field_names);
        self.insert_binary(table, key, &compact_values)
    }

    /// 带事务归属的 JSON 全量替换（PUT 语义）
    fn replace_with_txn(
        &self,
        table: &str,
        key: i64,
        values: std::collections::HashMap<String, serde_json::Value>,
        _txn_id: Option<&str>,
    ) -> crate::error::PksResult<()> {
        let field_names: Vec<String> = values.keys().cloned().collect();
        let compact_values = values_to_compact(&values, &field_names);
        self.replace_binary(table, key, &compact_values)
    }

    /// 批量 JSON 写入
    fn insert_many(
        &self,
        table: &str,
        rows: &[(i64, std::collections::HashMap<String, serde_json::Value>)],
    ) -> crate::error::PksResult<()> {
        if rows.is_empty() {
            return Ok(());
        }
        // P4.R1：trait 默认实现无实例级 entity_graph，直接以首行 keys 为字段序。
        // 具体后端会覆盖此方法并使用自身 entity_graph 保证字段顺序一致性。
        let field_names: Vec<String> = rows[0].1.keys().cloned().collect();

        let binary_rows: Vec<(i64, Vec<CompactValue>)> = rows
            .iter()
            .map(|(key, values)| {
                let compact_values = values_to_compact(values, &field_names);
                (*key, compact_values)
            })
            .collect();

        let ptr_rows: Vec<(i64, &[CompactValue])> = binary_rows
            .iter()
            .map(|(k, v)| (*k, v.as_slice()))
            .collect();

        self.insert_many_binary(table, &ptr_rows)
    }

    /// 批量 JSON 全量替换（PUT 语义）
    fn replace_many(
        &self,
        table: &str,
        rows: &[(i64, std::collections::HashMap<String, serde_json::Value>)],
    ) -> crate::error::PksResult<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let field_names: Vec<String> = rows[0].1.keys().cloned().collect();
        let binary_rows: Vec<(i64, Vec<CompactValue>)> = rows
            .iter()
            .map(|(key, values)| {
                let compact_values = values_to_compact(values, &field_names);
                (*key, compact_values)
            })
            .collect();
        let ptr_rows: Vec<(i64, &[CompactValue])> = binary_rows
            .iter()
            .map(|(k, v)| (*k, v.as_slice()))
            .collect();
        self.replace_many_binary(table, &ptr_rows)
    }

    /// 批量带事务归属的 JSON 写入（K9：executor 批量 insert 入口）
    ///
    /// 默认实现退化为逐条 `insert_with_txn`；支持批量 journal 的后端（BitcaskBackend）
    /// 覆盖之以走真正的批量写入路径（单次 journal append + 批量索引/缓存更新）。
    fn insert_many_with_txn(
        &self,
        table: &str,
        rows: &[(i64, std::collections::HashMap<String, serde_json::Value>)],
        txn_id: Option<&str>,
    ) -> crate::error::PksResult<()> {
        for (key, values) in rows {
            self.insert_with_txn(table, *key, values.clone(), txn_id)?;
        }
        Ok(())
    }

    /// 批量带事务归属的 JSON 全量替换（PUT 语义）
    fn replace_many_with_txn(
        &self,
        table: &str,
        rows: &[(i64, std::collections::HashMap<String, serde_json::Value>)],
        txn_id: Option<&str>,
    ) -> crate::error::PksResult<()> {
        for (key, values) in rows {
            self.replace_with_txn(table, *key, values.clone(), txn_id)?;
        }
        Ok(())
    }

    /// 全二进制读取（核心接口）
    fn get_raw(
        &self,
        table: &str,
        key: i64,
    ) -> crate::error::PksResult<Option<std::sync::Arc<Vec<u8>>>>;

    /// JSON 兼容读取
    fn get(&self, table: &str, key: i64) -> crate::error::PksResult<Option<std::sync::Arc<Row>>>;

    /// 全二进制更新（核心接口）
    fn update_binary(
        &self,
        table: &str,
        key: i64,
        updates: &[CompactValue],
    ) -> crate::error::PksResult<()>;

    /// JSON 兼容更新
    fn update(
        &self,
        table: &str,
        key: i64,
        values: std::collections::HashMap<String, serde_json::Value>,
    ) -> crate::error::PksResult<()>;

    /// 带事务归属的 JSON 更新
    fn update_with_txn(
        &self,
        table: &str,
        key: i64,
        values: std::collections::HashMap<String, serde_json::Value>,
        _txn_id: Option<&str>,
    ) -> crate::error::PksResult<()> {
        self.update(table, key, values)
    }

    /// 批量更新（同表多行，每行相同字段集合）
    ///
    /// 默认实现退化为逐条 `update_with_txn`；支持批量写入的后端覆盖之以走
    /// 批量读取→批量修改→一次 journal append 的快路径。
    fn update_many_with_txn(
        &self,
        table: &str,
        keys: &[i64],
        values: &std::collections::HashMap<String, serde_json::Value>,
        txn_id: Option<&str>,
    ) -> crate::error::PksResult<()> {
        for &key in keys {
            self.update_with_txn(table, key, values.clone(), txn_id)?;
        }
        Ok(())
    }

    /// 原子更新
    fn update_atomic(
        &self,
        table: &str,
        key: i64,
        atomic_data: &std::collections::HashMap<String, serde_json::Value>,
    ) -> crate::error::PksResult<()>;

    /// 带事务归属的原子更新
    fn update_atomic_with_txn(
        &self,
        table: &str,
        key: i64,
        atomic_data: &std::collections::HashMap<String, serde_json::Value>,
        _txn_id: Option<&str>,
    ) -> crate::error::PksResult<()> {
        self.update_atomic(table, key, atomic_data)
    }

    /// 全二进制删除（核心接口）
    fn delete_binary(&self, table: &str, key: i64) -> crate::error::PksResult<()>;

    /// JSON 兼容删除
    fn delete(&self, table: &str, key: i64) -> crate::error::PksResult<()> {
        self.delete_with_txn(table, key, None)
    }

    /// 带事务归属的删除
    fn delete_with_txn(
        &self,
        table: &str,
        key: i64,
        _txn_id: Option<&str>,
    ) -> crate::error::PksResult<()> {
        self.delete_binary(table, key)
    }

    /// 原始字节扫描（核心接口）
    fn scan_raw(&self, table: &str) -> crate::error::PksResult<Vec<(i64, Vec<u8>)>>;

    /// JSON 兼容扫描
    fn scan(&self, table: &str) -> crate::error::PksResult<Vec<Row>>;

    /// 投影扫描
    fn scan_projected(&self, table: &str, fields: &[String]) -> crate::error::PksResult<Vec<Row>>;

    /// 带过滤下推的扫描
    fn scan_filtered(
        &self,
        table: &str,
        filters: &std::collections::HashMap<String, serde_json::Value>,
    ) -> crate::error::PksResult<Vec<Row>>;

    /// 过滤+投影组合扫描：WHERE 过滤后只组装投影列（避免读全部列）。
    ///
    /// 默认实现退化为 `scan_filtered`（全列），不裁列——保持正确性。
    /// PaxBackend 覆盖此方法实现真正的列级裁剪。
    fn scan_filtered_projected(
        &self,
        table: &str,
        filters: &std::collections::HashMap<String, serde_json::Value>,
        fields: &[String],
    ) -> crate::error::PksResult<Vec<Row>> {
        // 默认：先过滤全列再裁列（正确但非最优）
        let _ = fields;
        self.scan_filtered(table, filters)
    }

    /// 有序范围扫描
    fn scan_range(&self, table: &str, start: i64, end: i64) -> crate::error::PksResult<Vec<Row>>;

    /// 列式投影扫描（P0：SQL 读路径列直出）。
    ///
    /// 语义：返回 `fields` 投影列（fields 为空 = 全部列），多块时按块序返回。
    /// 默认实现回退行路径（`scan_projected`）再按列重排——任何后端不覆写也正确，
    /// 只是慢；PaxBackend 覆写以跳过行物化。
    fn scan_columns(
        &self,
        table: &str,
        fields: &[String],
    ) -> crate::error::PksResult<Vec<ColumnarChunk>> {
        let fields: Vec<String> = if fields.is_empty() {
            // 全列：借 scan_projected 空投影回退 scan 的语义拿全列行
            self.scan(table)?.into_iter().map(|r| r.field_names).next().map(|names| (*names).clone())
                .unwrap_or_default()
        } else {
            fields.to_vec()
        };
        if fields.is_empty() {
            return Ok(Vec::new());
        }
        let rows = self.scan_projected(table, &fields)?;
        Ok(vec![ColumnarChunk::from_rows(rows, &fields)])
    }

    /// 列式投影扫描 + 块级 zone-map 剪枝（plan30）。
    ///
    /// **hints 是剪枝提示不是过滤承诺**：允许保守多扫（该剪不剪只是慢），
    /// 漏扫才是错——实现方拿不准一律放行整块。值过滤权威始终在
    /// DataFusion FilterExec，本接口只减少搬运的数据量。
    /// 默认实现忽略 hints 直接回退 `scan_columns`——非 pax 后端零改动、永远正确。
    fn scan_columns_pruned(
        &self,
        table: &str,
        fields: &[String],
        hints: &std::collections::HashMap<String, RangeHint>,
    ) -> crate::error::PksResult<Vec<ColumnarChunk>> {
        let _ = hints;
        self.scan_columns(table, fields)
    }

    /// 仅键扫描（plan32 W2.5）：空投影（count(*) 等无列聚合）不需要任何数据列。
    ///
    /// 语义：返回 chunk 仅 keys 有值（columns/field_names 恒空），删除/热区
    /// 过滤与 `scan_columns_pruned` 一致；hints 仅用于跳块（同一保守性契约：
    /// 允许多扫，漏扫才是错）。默认实现回退 `scan` 行路径取键——任何后端
    /// 不覆写也正确，只是慢；PaxBackend 覆写以完全跳过列 gather。
    fn scan_keys_pruned(
        &self,
        table: &str,
        hints: &std::collections::HashMap<String, RangeHint>,
    ) -> crate::error::PksResult<Vec<ColumnarChunk>> {
        let _ = hints;
        let rows = self.scan(table)?;
        Ok(vec![ColumnarChunk {
            keys: rows.iter().map(|r| r.key).collect(),
            columns: Vec::new(),
            field_names: Vec::new(),
        }])
    }

    /// 流式列扫描（plan36 S2）：逐 chunk 拉取，内存界 = 在飞 chunk 而非全表。
    ///
    /// 语义与 `scan_columns_pruned` 一致（fields 投影、空=全列、hints 仅剪枝
    /// 提示），返回分区数供物理计划对齐。默认实现打包 Vec 版——任何后端不
    /// 覆写也正确，只是失去流式性质；PaxBackend lazy 模式覆写为按需解压
    /// 单块迭代。迭代器 Send（跨分区并发消费），锁不跨 chunk 产出。
    fn scan_columns_iter(
        &self,
        table: &str,
        fields: &[String],
        hints: &std::collections::HashMap<String, RangeHint>,
    ) -> crate::error::PksResult<(ColumnarChunkIter, usize)> {
        let chunks = self.scan_columns_pruned(table, fields, hints)?;
        let partitions = chunks.len();
        Ok((Box::new(chunks.into_iter().map(Ok)), partitions))
    }

    /// 该表是否在流式扫描路径上（plan36 S2 lazy 模式）。
    ///
    /// provider 据此选择流式 plan（scan_columns_iter）而非 Vec 版一次性
    /// gather——eager 表返回 false 走原路径，行为零变化。
    fn has_lazy_scan(&self, _table: &str) -> bool {
        false
    }

    /// 排序索引二分范围查找（扫描 + 数值过滤实现）
    fn find_range_sorted(&self, _field: &str, _low: f64, _high: f64) -> Vec<u64> {
        Vec::new()
    }

    fn count(&self, table: &str) -> crate::error::PksResult<u64>;

    /// 列出当前存储后端中的表名
    fn list_tables(&self) -> crate::error::PksResult<Vec<String>> {
        Ok(Vec::new())
    }

    fn flush(&self) -> crate::error::PksResult<()>;

    /// 应用 CAMAL 调优参数到存储引擎（运行时调整刷盘策略）
    fn apply_camal_config(
        &self,
        _memtable_size: usize,
        _batch_count: usize,
        _flush_interval_ms: u64,
    ) -> crate::error::PksResult<()> {
        Ok(()) // 默认空实现
    }

    /// 设置 Region 封存阈值（bytes），供 CAMAL 调优使用
    fn set_region_size(&self, _bytes: u64) -> crate::error::PksResult<()> {
        Ok(()) // 默认空实现
    }

    /// 设置 GC 触发阈值（sealed region 数量），供 CAMAL 调优使用
    fn set_gc_threshold(&self, _threshold: usize) -> crate::error::PksResult<()> {
        Ok(()) // 默认空实现
    }

    /// 设置 Region 封存阈值（MB），供配置系统外部化使用
    fn set_region_size_mb(&self, _mb: u64) -> crate::error::PksResult<()> {
        Ok(()) // 默认空实现
    }

    /// 🟠-24：热切换存储加密开关（供 Dashboard 配置驱动）。
    ///
    /// - `enable=true` + `provider_name`：启用 SecureRecord 加密
    /// - `enable=false`：关闭加密，后续写入明文（旧密文仍可读取）
    /// - 默认空实现（不支持加密的后端忽略）
    fn set_encryption(&self, _enable: bool, _provider_name: &str) -> crate::error::PksResult<()> {
        Ok(())
    }

    /// 🟠-24：读取当前加密是否启用（供 export_config 导出实际生效值）
    fn get_encryption_enabled(&self) -> bool {
        false
    }

    /// 🟠-24：读取当前加密 provider 名称（供 export_config 导出）
    fn get_crypto_provider(&self) -> String {
        "gmcrypto".to_string()
    }

    /// 热切换 LZ4 值压缩开关（供 Dashboard 配置驱动）。
    fn set_compression(&self, _enable: bool) -> crate::error::PksResult<()> {
        Ok(())
    }

    /// 读取压缩是否启用
    fn get_compression_enabled(&self) -> bool {
        false
    }

    /// 设置 Journal 刷盘间隔（毫秒），供配置系统外部化使用
    fn set_flush_interval_ms(&self, _ms: u64) -> crate::error::PksResult<()> {
        Ok(()) // 默认空实现
    }

    /// 读取当前 Region 封存阈值（MB），供 export_config 导出实际生效配置
    fn get_region_size_mb(&self) -> u64 {
        0 // 默认实现返回 0，表示后端未跟踪此参数
    }

    /// 读取当前 Journal 刷盘间隔（毫秒）
    fn get_flush_interval_ms(&self) -> u64 {
        0
    }

    /// 读取当前 GC 触发阈值（sealed region 数量）
    fn get_gc_threshold(&self) -> usize {
        0
    }

    /// PITR 时间旅行扫描：回放 WAL 到 `as_of_lsn`（含），返回 `table` 在该 LSN 时刻的状态。
    ///
    /// 语义（AS OF）：只回放 `entry.lsn <= as_of_lsn` 的记录，按 Insert/Update/Delete
    /// 重建目标表在那一刻的完整行集合。供 `SELECT ... AS OF LSN <n>` 使用。
    ///
    /// 默认不支持（返回 Err）；具体后端按需 override。WAL 未启用时也返回 Err。
    fn pitr_scan_as_of(&self, _table: &str, _as_of_lsn: u64) -> crate::error::PksResult<Vec<Row>> {
        Err(crate::error::PksError::Internal(
            "PITR AS OF not supported by this backend".into(),
        ))
    }

    /// 事务操作
    fn begin(&self, txn_id: &str) -> crate::error::PksResult<Transaction>;
    fn commit(&self, txn_id: &str) -> crate::error::PksResult<()>;
    fn rollback(&self, txn_id: &str) -> crate::error::PksResult<()>;

    /// P4.R1：注入实例级 entity_graph，让 storage 层与 PksDb 共享同一份注册表。
    ///
    /// 默认空实现（不关心 entity 的后端无需覆盖）。
    /// BitcaskBackend/PaxBackend 覆盖此方法，将传入的 Arc 存储到自身字段，
    /// 使 create_table 写入的 schema 在存储层可见（修复 entity_graph 不同步问题）。
    fn inject_entity_graph(
        &self,
        _entity_graph: std::sync::Arc<dashmap::DashMap<String, crate::entity::EntityDef>>,
    ) {
        // 默认空实现
    }

    /// 表 schema 是否含指定字段（归属章/RLS 判定用；注入 entity_graph 的后端覆写）。
    ///
    /// 默认 `false`（无 schema 概念的后端 = 无归属列，跳过盖章/过滤）。
    fn table_has_field(&self, _table: &str, _field: &str) -> bool {
        false
    }

    /// D3：注入实例级 CAMAL 调优缓存（默认空；BitcaskBackend 转发给 PksEngine，
    /// 消除多实例下调优参数跨实例串扰）。
    fn set_camal_cache(
        &self,
        _cache: std::sync::Arc<crate::storage_config::CamalParamsCache>,
    ) {
        // 默认空实现
    }

    // ─────────────────────────────────────────────────────────────────────────
    // Phase 2: 跨分片 2PC 事务扩展
    // ─────────────────────────────────────────────────────────────────────────

    /// 检测操作是否需要跨分片 2PC
    ///
    /// - 默认实现：返回 `Ok(false)`（单分片后端无需 2PC）
    /// - `RemoteShardBackend` 覆盖：查询 `TwoPhaseCoordinator::needs_two_phase()`
    fn needs_two_phase(&self, _ops: &[(String, i64)]) -> crate::error::PksResult<bool> {
        Ok(false)
    }

    /// 2PC Prepare 阶段：在所有参与者上打开事务
    ///
    /// - 默认实现：空操作（单分片后端无需 2PC）
    /// - `RemoteShardBackend` 覆盖：通过 `TwoPhaseCoordinator` 并行 prepare 所有分片
    ///
    /// 调用方应在 `begin(txn_id)` 之后、执行 DML 之前调用。
    fn prepare_two_phase(
        &self,
        _txn_id: &str,
        _ops: &[(String, i64)],
    ) -> crate::error::PksResult<()> {
        Ok(())
    }

    /// 2PC Commit 阶段：向所有参与者发送提交决定
    ///
    /// - 默认实现：空操作（单分片后端用普通 `commit()` 即可）
    /// - `RemoteShardBackend` 覆盖：通过 `TwoPhaseCoordinator` 并行 commit 所有分片
    fn commit_two_phase(&self, _txn_id: &str) -> crate::error::PksResult<()> {
        Ok(())
    }

    /// 2PC Rollback 阶段：向所有参与者发送中止决定
    ///
    /// - 默认实现：空操作（单分片后端用普通 `rollback()` 即可）
    /// - `RemoteShardBackend` 覆盖：通过 `TwoPhaseCoordinator` 并行 rollback 所有分片
    fn rollback_two_phase(&self, _txn_id: &str) -> crate::error::PksResult<()> {
        Ok(())
    }

    /// 🟠-23：返回指定表的已封印 Region 元数据（供 filter_optimizer 做区域级裁剪）。
    ///
    /// - 默认实现：返回空 Vec（不支持 Region 裁剪的后端，如 PaxBackend/MemoryBackend）
    /// - `BitcaskBackend` 覆盖：从 `PksEngine` 的 RegionManager 提取已封印 Region 的
    ///   FieldZoneMap，转换为 `SealedRegionMeta` 返回。
    /// - executor 调用 `build_filter_context` + `FilterOptimizer::filter` 后，
    ///   得到候选 Region ID 列表，用于加速范围/等值扫描。
    fn sealed_region_metas(&self, _table: &str) -> crate::error::PksResult<Vec<SealedRegionMeta>> {
        Ok(Vec::new())
    }

    /// 🟠-23：在指定候选 Region 集合上执行过滤扫描（scan_filtered 的区域裁剪版）。
    ///
    /// - 默认实现：退化为全表 `scan_filtered`（不裁剪，保持正确性）
    /// - `BitcaskBackend` 覆盖：使用 `engine.for_each_value_in_regions` 只扫描候选 Region，
    ///   跳过被 ZoneMap 裁剪掉的 Region，减少 I/O。
    /// - `candidate_region_ids` 为空时返回空结果（调用方负责传入合理候选集）。
    fn scan_filtered_in_regions(
        &self,
        table: &str,
        filters: &std::collections::HashMap<String, serde_json::Value>,
        candidate_region_ids: &[u32],
    ) -> crate::error::PksResult<Vec<Row>> {
        // 默认：忽略 region 裁剪，退化为全表过滤扫描
        let _ = candidate_region_ids;
        self.scan_filtered(table, filters)
    }
}

#[cfg(test)]
mod null_mask_tests {
    use super::{ChunkColumn, NullMask};
    use crate::value::CompactValue;
    use std::sync::Arc;

    /// 计数与逐值扫描对拍（plan43 E1a-1 验收：懒计数 == 原始 O(n) 语义）。
    fn naive_count(bits: &[bool]) -> usize {
        bits.iter().filter(|b| **b).count()
    }

    #[test]
    fn null_mask_boundary_patterns() {
        let cases: Vec<Vec<bool>> = vec![
            vec![],
            vec![false],
            vec![true],
            vec![false, true, false],
            vec![true, false, true, false, true],
            vec![false; 1025],
        ];
        for bits in cases {
            let m = NullMask::new(bits.clone());
            assert_eq!(m.null_count(), naive_count(&bits), "bits={bits:?}");
            assert_eq!(m.null_count(), naive_count(&bits));
            assert_eq!(m.len(), bits.len());
        }
    }

    #[test]
    fn null_mask_clone_preserves_count() {
        let m = NullMask::new(vec![false, true, false, true]);
        assert_eq!(m.null_count(), 2);
        let c = m.clone();
        assert_eq!(c.null_count(), 2);
        let m2 = NullMask::new(vec![true, false, false]);
        let c2 = m2.clone();
        assert_eq!(c2.null_count(), 1);
    }

    #[test]
    fn null_mask_extend_invalidates_cache() {
        let mut m = NullMask::new(vec![false, true, false]);
        assert_eq!(m.null_count(), 1);
        m.extend_from_slice(&[true, true]);
        assert_eq!(m.null_count(), 3, "extend 后缓存必须失效重算");
        let mut m2 = NullMask::new(vec![false]);
        m2.extend_from_slice(&[true, false]);
        assert_eq!(m2.null_count(), 1);
    }

    #[test]
    fn chunk_column_owned_and_shared_agree() {
        let bits = vec![false, true, true, false, true];
        let owned = ChunkColumn::I64 {
            values: vec![1, 0, 0, 4, 0],
            nulls: NullMask::new(bits.clone()),
        };
        let shared = ChunkColumn::SharedI64 {
            values: Arc::new(vec![1, 0, 0, 4, 0]),
            nulls: Arc::new(NullMask::new(bits.clone())),
        };
        let expect = naive_count(&bits);
        assert_eq!(owned.null_count(), expect);
        assert_eq!(shared.null_count(), expect);
        let nm = Arc::new(NullMask::new(bits));
        let a = ChunkColumn::SharedF64 {
            values: Arc::new(vec![0.0; 5]),
            nulls: Arc::clone(&nm),
        };
        let b = ChunkColumn::SharedBool {
            values: Arc::new(vec![false; 5]),
            nulls: Arc::clone(&nm),
        };
        assert_eq!(a.null_count(), b.null_count());
        assert_eq!(b.null_count(), expect);
    }

    #[test]
    fn chunk_column_compact_counts_null_units() {
        let col = ChunkColumn::Compact(vec![
            CompactValue::I64(1),
            CompactValue::Null,
            CompactValue::F64(2.0),
            CompactValue::Null,
        ]);
        assert_eq!(col.null_count(), 2);
        let dense = ChunkColumn::Compact(vec![CompactValue::I64(1); 3]);
        assert_eq!(dense.null_count(), 0);
    }

    #[test]
    fn null_mask_concurrent_init() {
        let bits: Vec<bool> = (0..4096).map(|i| i % 3 == 0).collect();
        let expect = naive_count(&bits);
        let m = Arc::new(NullMask::new(bits));
        let mut handles = Vec::new();
        for _ in 0..4 {
            let m = Arc::clone(&m);
            handles.push(std::thread::spawn(move || {
                for _ in 0..100 {
                    assert_eq!(m.null_count(), expect);
                }
            }));
        }
        for h in handles {
            h.join().expect("no panic under concurrent init");
        }
    }
}
