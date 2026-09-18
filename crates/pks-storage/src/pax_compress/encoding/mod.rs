//! Per-column 自适应编码（RLE / Delta / Bit-Packing / Dictionary）
//!
//! 2026 列存标准：不应对所有列统一用 zstd，而是根据列数据的特征
//! 自动选择最优编码。参考 BtrBlocks (SIGMOD 2022) 的自适应选择策略。
//!
//! ## 编码格式
//!
//! 每列编码后布局：`[encoding_type:u8][encoded_data...]`
//! 解码时先读 type，再按对应编码恢复。
//!
//! ## 选择策略（choose_encoding）
//!
//! 1. **RLE**（Run-Length Encoding）：连续重复值多 → 压缩比极高
//!    - 适用：低基数列（性别/状态/布尔）、大量 NULL
//!    - 效果：100 万行全是 "active" → 压成 1 个 run
//!
//! 2. **Delta**：相邻值差值小 → 差值用更少字节存
//!    - 适用：时序列（自增 ID、时间戳）、递增序列
//!    - 效果：1,2,3,...1000000 → 差值全是 1，存 100 万个 1
//!
//! 3. **Bit-Packing**：值范围小 → 用最少 bit 存
//!    - 适用：小整数（0-255 用 8bit，0-15 用 4bit）
//!    - 效果：年龄列 0-150 → 8bit/值 vs i64 的 64bit/值 = 8× 压缩
//!
//! 4. **Raw**（不编码）：数据太短或无规律 → 原样存（仍走 zstd）

use crate::columnar_store::ColumnValue;
use std::io;

/// 单列解码值数上限（与 pax_io_read 的 MAX_ROWS 同口径：单块 ≤ 1M 行）。
/// 2026-08-28 fuzz 实证（pax_compress_fuzz）：解码器对头部声明的 count
/// 直接 `Vec::with_capacity(count)`（bitpack/dictionary/fsst/rle 五处），
/// u32 头部最大 43 亿 × 24B/值 → OOM。结构性守卫：声明超上限即判损坏。
const MAX_COLUMN_VALUES: usize = 1 << 20;

// ─── 编码类型标签 ──────────────────────────────────────────────

/// 列编码类型
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum ColumnEncoding {
    /// 不编码（原样存，后续走 zstd）
    Raw = 0x00,
    /// Run-Length Encoding（连续重复值压缩）
    Rle = 0x01,
    /// Delta Encoding（差值编码）
    Delta = 0x02,
    /// Bit-Packing（紧凑位打包）
    BitPack = 0x03,
    /// Dictionary（字典编码，低基数字符串）
    Dictionary = 0x04,
    /// FSST（Fast Static Symbol Table，高频子串符号表编码——高基数长字符串）。
    ///
    /// plan36 S1b 口径；crate 用 omnizip-fsst（纯 Rust 移植，自包含
    /// "序列化符号表 + 转义文本"载荷）而非 fsst v10——后者依赖 arrow-array
    /// 的 OffsetSizeTrait，违反 plan32 "存储层 Arrow-free" 原则。
    Fsst = 0x05,
}

impl ColumnEncoding {
    /// 从 u8 恢复
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0x00 => Some(Self::Raw),
            0x01 => Some(Self::Rle),
            0x02 => Some(Self::Delta),
            0x03 => Some(Self::BitPack),
            0x04 => Some(Self::Dictionary),
            0x05 => Some(Self::Fsst),
            _ => None,
        }
    }
}

// ─── 自动选择逻辑 ──────────────────────────────────────────────

/// 自动选择最优列编码
///
/// 决策顺序（优先级从高到低）：
/// 1. 数据量太小（< 8 行）→ Raw（编码开销 > 收益）
/// 2. I64 列：
///    a. 连续重复率 > 50% → RLE
///    b. 相邻差值全在 i8 范围 → Delta
///    c. 值域 [0, 255] → BitPack(8)
///    d. 值域 [0, 65535] → BitPack(16)
/// 3. Str 列：
///    a. 去重后 < 行数 50%（低基数）→ Dictionary
/// 4. 其他 → Raw
pub fn choose_encoding(values: &[ColumnValue]) -> ColumnEncoding {
    if values.len() < 8 {
        return ColumnEncoding::Raw;
    }

    // 检查 I64 列
    if values
        .iter()
        .all(|v| matches!(v, ColumnValue::I64(_) | ColumnValue::Null))
    {
        let i64s: Vec<Option<i64>> = values
            .iter()
            .map(|v| match v {
                ColumnValue::I64(n) => Some(*n),
                _ => None,
            })
            .collect();
        return choose_i64_encoding(&i64s);
    }

    // 检查 Str 列（低基数 → Dictionary；高基数长串 → Fsst 候选）
    if values
        .iter()
        .all(|v| matches!(v, ColumnValue::Str(_) | ColumnValue::Null))
    {
        let unique_count = count_unique_strs(values);
        if unique_count < values.len() / 2 {
            return ColumnEncoding::Dictionary;
        }
        // FSST：高基数字符串，字节量与平均串长达标才值得符号表
        // （omnizip-fsst 的载荷 = 序列化符号表 + 转义文本，小数据会亏表开销）
        if is_fsst_candidate(values) {
            return ColumnEncoding::Fsst;
        }
    }

    ColumnEncoding::Raw
}

/// FSST 候选判定：总字节数 ≥ 4KB 且平均串长 ≥ 8（短串无子串可压，
/// 符号表开销倒挂——参考实现 FSST_LEAST_INPUT_MAX_LENGTH=5，这里取
/// 更保守的 8，宁可少选不可错选）。
fn is_fsst_candidate(values: &[ColumnValue]) -> bool {
    let mut total = 0usize;
    let mut count = 0usize;
    for v in values {
        if let ColumnValue::Str(s) = v {
            total += s.len();
            count += 1;
        }
    }
    if count == 0 || total < 4096 {
        return false;
    }
    (total / count) >= 8
}

/// I64 列编码选择
fn choose_i64_encoding(values: &[Option<i64>]) -> ColumnEncoding {
    let non_null: Vec<i64> = values.iter().filter_map(|&v| v).collect();
    if non_null.is_empty() {
        return ColumnEncoding::Raw;
    }

    // 1. RLE：连续重复率
    if is_rle_candidate(&non_null) {
        return ColumnEncoding::Rle;
    }

    // 2. Delta：相邻差值范围
    // 🔴 修复 Null 交错 bug：encode_delta 在全部值上算 delta（Null→0），
    // 如果列有 Null，non_null 上的 delta 范围检查不覆盖实际编码。
    // 正确做法：有 Null 的列不用 Delta（避免 Null↦0 导致的差值越界）。
    let has_null = non_null.len() < values.len();
    if !has_null && let Some(ColumnEncoding::Delta) = delta_encoding(&non_null) {
        return ColumnEncoding::Delta;
    }

    // 3. Bit-Packing：值域范围
    // 2026-08-28 fuzz 实证（pax_compress_fuzz）：与 Delta 同形 Null 交错地雷——
    // encode_bitpack 的 `_ => 0` 把 Null 映射为 0，解码后 Null 静默变 I64(0)。
    // 有 Null 的列不用 BitPack（落到 RLE/Raw，二者保留 null 标记）。
    let has_null = non_null.len() < values.len();
    if !has_null && let Some(ColumnEncoding::BitPack) = bitpack_encoding(&non_null) {
        return ColumnEncoding::BitPack;
    }

    ColumnEncoding::Raw
}

/// RLE 候选判定：连续重复率 > 0.5 时适合 RLE。
fn is_rle_candidate(non_null: &[i64]) -> bool {
    let mut run_count = 1;
    for i in 1..non_null.len() {
        if non_null[i] != non_null[i - 1] {
            run_count += 1;
        }
    }
    let repeat_ratio = 1.0 - (run_count as f64 / non_null.len() as f64);
    repeat_ratio > 0.5
}

/// Delta 候选判定：相邻差值全部落在 i8 范围内时适合 Delta。
fn delta_encoding(non_null: &[i64]) -> Option<ColumnEncoding> {
    let mut max_delta = 0i64;
    let mut min_delta = 0i64;
    for i in 1..non_null.len() {
        // wrapping：极端 i64 列（跨 i64::MIN/MAX）相邻差会溢出——模 2^64 差值
        // 与 encode_delta 的 wrapping 链路自洽（i8 delta 存低 8 位，解码模加还原），
        // debug 构建不再 panic；差值超 i8 域时照常拒绝 Delta 落 Raw。
        let delta = non_null[i].wrapping_sub(non_null[i - 1]);
        if delta > max_delta {
            max_delta = delta;
        }
        if delta < min_delta {
            min_delta = delta;
        }
    }
    if max_delta <= 127 && min_delta >= -128 {
        Some(ColumnEncoding::Delta)
    } else {
        None
    }
}

/// Bit-Packing 候选判定：min ≥ 0 且 max 落在 u8/u16 范围内时适合 BitPack。
fn bitpack_encoding(non_null: &[i64]) -> Option<ColumnEncoding> {
    let min_val = *non_null.iter().min()?;
    if min_val < 0 {
        return None;
    }
    let max_val = *non_null.iter().max()?;
    if max_val <= 255 {
        return Some(ColumnEncoding::BitPack);
    }
    if max_val <= 65535 {
        return Some(ColumnEncoding::BitPack);
    }
    None
}

/// 统计字符串列的唯一值数
fn count_unique_strs(values: &[ColumnValue]) -> usize {
    use std::collections::HashSet;
    let mut set = HashSet::new();
    for v in values {
        if let ColumnValue::Str(s) = v {
            set.insert(s.as_str());
        }
    }
    set.len()
}

// ─── 编码/解码实现 ─────────────────────────────────────────────

/// 编码一列：`[encoding_type:u8][encoded_data...]`
pub use codec::{decode_column, encode_column};
mod codec;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod codec_guard_tests;
