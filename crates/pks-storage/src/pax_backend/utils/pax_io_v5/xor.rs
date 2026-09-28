//! float-xor 位级编解码与 BitWriter（自 pax_io_v5.rs 1:1 下沉）。

//! PAX v5 编解码（plan46 §4.1-4.3 冻结口径，batch-1 写侧）
//!
//! 与 v4 的布局差异（全部 plan46 冻结口径，值流编码层与 v4 同源复用）：
//! - 文件头 40B：`block_rows`/`block_bytes` 双阈值 + `seq` u64 + flags（v4 32B 单阈值无 seq）
//! - 块帧：+`block_len` 自描述跳块（`块尾 = 块首 + 4 + block_len`）；deleted 每行 1B → 位图 ⌈n/8⌉
//! - 列帧：公共头 11B（enc_tag u8 **前置** + flags）→ enc 特有 → validity 裸位图 → 数据裸 → zone_map 41B
//!   （v4：enc_tag u32 居中 + region `[is_comp][raw_len][comp_len][payload]` 封装 + zone_map cv 老格式）
//! - 聚类 TLV 尾段：v5 不写不读（v1.13 裁决——cluster_by 迁 EntityDef，plan46 §8.2.1 #2）
//!
//! 跨实现对拍：写出的 v5 由 crates/pks-format 参考读侧独立解析验证（spec 可执行契约）。

use crate::columnar_store::ColumnBlock;
use crate::pax_backend::pax_blocks::PaxBlock;
use crate::zone_map::ZoneMap;
use pks_common::column_value::ColumnValue;
use pks_common::storage_backend::VarLenBuffer;
use std::io;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::super::pax_io::{
    PAX_MAGIC, PHYS_DATE, PHYS_I32, PHYS_I64, PHYS_TIME, PHYS_TIMESTAMP, PHYS_U32, PHYS_U64,
    try_dict_raw, try_forbp_raw, typed_fixed_raw, typed_var_raw,
};
use super::super::pax_io_column::{bitmap_to_nulls, fixed_raw_to_typed};
use super::super::pax_io_read::read_keys_from_slice;

// ============================================================================
// 常量（与 pks-format/constants.rs 同值——跨实现对拍由参考读侧保证；
// pks-storage 热路径不引 pks-format 类型，只引数值常量时以静态断言对齐）
// ============================================================================

/// 位写入器（LSB-first，与 bloom 位图/validity 同口径）
struct BitWriter {
    buf: Vec<u8>,
    cur: u64,
    nbits: u32,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            buf: Vec::new(),
            cur: 0,
            nbits: 0,
        }
    }
    /// 追加低 `n` 位（value 低 n 位有效；逐位写入——n+缓冲可超 64 位，
    /// u64 整块移位在 meaningful 段 ≥57 位时高位丢失，NaN payload 对拍实证）
    fn push(&mut self, value: u64, n: u32) {
        for i in 0..n {
            let bit = (value >> i) & 1;
            self.cur |= bit << self.nbits;
            self.nbits += 1;
            if self.nbits == 8 {
                self.buf.push((self.cur & 0xFF) as u8);
                self.cur = 0;
                self.nbits = 0;
            }
        }
    }
    fn finish(mut self) -> Vec<u8> {
        if self.nbits > 0 {
            self.buf.push((self.cur & 0xFF) as u8);
        }
        self.buf
    }
}

/// FLOAT_XOR 编码：返回 (enc_specific, data, leading_width)。
/// 输入 = 浮点位模式序列（f64 双宽或 f32 单宽，phys 决定）。
/// None = 不适用（非浮点 / 全 null / 压缩无收益——位流 ≥ 裸宽则回落 fixed）。
pub(crate) fn try_float_xor_raw(bits: &[u64], width_bytes: u8) -> Option<(Vec<u8>, Vec<u8>)> {
    let n = bits.len();
    if n == 0 {
        return None;
    }
    let total_bits = if width_bytes == 8 { 64u32 } else { 32 };
    // 每值前导零计数（首值 base 除外——base 原样存 enc 特有段）
    // 0 XOR 特殊码按"计数全 1 + 长 0"占 leading_width + 6 位
    struct Entry {
        lz: u32,    // XOR 前导零
        ml: u32,    // meaningful 长度
        mb: u64,    // meaningful bits（低 ml 位有效）
        zero: bool, // XOR == 0 特殊码
    }
    let mut entries = Vec::with_capacity(n.saturating_sub(1));
    // F32 位模式零扩 u64 后 leading_zeros 是 64 位口径——先截回 total_bits 宽
    let mask: u64 = if total_bits == 64 {
        u64::MAX
    } else {
        (1u64 << total_bits) - 1
    };
    let mut prev = bits[0] & mask;
    for &raw in &bits[1..] {
        let b = raw & mask;
        let xor = prev ^ b;
        if xor == 0 {
            entries.push(Entry {
                lz: 0,
                ml: 0,
                mb: 0,
                zero: true,
            });
        } else {
            let lz = xor.leading_zeros() - (64 - total_bits); // 截宽后的前导零
            let tz = xor.trailing_zeros();
            let ml = total_bits - lz - tz;
            // 6 位 mlen 域只能表 0..=63——ml=64（lz=tz=0 的满宽 XOR，如
            // 正负值/NaN payload 相邻）装不下，整列回落 fixed（mixed_table
            // crosscheck 实证：NaN payload 与负浮点相邻触发）
            if ml > 63 {
                return None;
            }
            let mb = xor >> tz;
            entries.push(Entry {
                lz,
                ml,
                mb,
                zero: false,
            });
        }
        prev = b;
    }
    // leading_width = max 前导零计数（特殊码的"全 1"也占同样位宽）
    let max_lz = entries
        .iter()
        .map(|e| if e.zero { (1u32 << 30) - 1 } else { e.lz })
        .max()
        .unwrap_or(0);
    // 特殊码计数域全 1 需要 leading_width 位全 1 可表示 → 若真实 lz 超过
    // (1<<lw)-2 特殊码歧义。简化：lw 取位宽使全 1 = 特殊码，
    // 真实 lz 用 lw 位存（≤ 全1-1）。max_lz 已知 → lw = ceil(log2(max_lz+2))
    let mut lw = 0u32;
    while (1u64 << lw) < (max_lz as u64 + 2) {
        lw += 1;
    }
    // §7.9 F8 值域：f64 ≤63 / f32 ≤31；lw=0 仅单值帧
    let max_lw = if width_bytes == 8 { 63u32 } else { 31u32 };
    if lw > max_lw || (lw == 0 && n > 1) {
        return None; // 值域外——车道不适用
    }
    // 位流尺寸收益判定：每值 lw+6+ml 位 vs 裸 width*8 位
    let packed_bits: u64 = entries
        .iter()
        .map(|e| (lw + 6 + if e.zero { 0 } else { e.ml }) as u64)
        .sum();
    let raw_bits = (n as u64) * (width_bytes as u64) * 8;
    if packed_bits >= raw_bits {
        return None; // 无收益回落 fixed（垃圾浮点/随机位模式场景）
    }
    let mut bw = BitWriter::new();
    let all_ones = (1u64 << lw) - 1;
    for e in &entries {
        if e.zero {
            bw.push(all_ones, lw);
            bw.push(0, 6);
        } else {
            bw.push(e.lz as u64, lw);
            bw.push(e.ml as u64, 6);
            bw.push(e.mb, e.ml);
        }
    }
    let data = bw.finish();
    // enc 特有 = [base: width][leading_width u8]
    let mut spec = Vec::with_capacity(width_bytes as usize + 1);
    spec.extend_from_slice(&bits[0].to_le_bytes()[..width_bytes as usize]);
    spec.push(lw as u8);
    Some((spec, data))
}

/// 浮点位模式提取：F64 → u64 位模式（phys 1, width 8）、F32 → 零扩 u64
///（phys 17, width 4——附录 B PHYS 编号）。非 F64/F32 → None。
pub(crate) fn float_bits(
    t: &crate::columnar_store::types::TypedColumn,
) -> Option<(Vec<u64>, u8, u8)> {
    use crate::columnar_store::types::TypedColumn;
    match t {
        TypedColumn::F64(v) => {
            let bits: Vec<u64> = v.iter().map(|f| f.to_bits()).collect();
            Some((bits, 1, 8))
        }
        TypedColumn::F32(v) => {
            let bits: Vec<u64> = v.iter().map(|f| f.to_bits() as u64).collect();
            Some((bits, 17, 4))
        }
        _ => None,
    }
}
