//! 增量 delta 载荷编码
//!
//! 对已有 `write_delta` 回调产生的块载荷做轻量压缩：连续相同字节用
//! run-length 表示；单 bit/少量 bit 变化可由 BitPatch 表示，供后续有基线
//! 数据的路径复用。

use std::io;

use pks_common::column_value::ColumnValue;
use pks_common::pks_codec::{deserialize as pks_deserialize, serialize as pks_serialize};
use serde::{Deserialize, Serialize};

const DELTA_PAYLOAD_MAGIC: &[u8; 4] = b"PDR2";
const TAG_RUN_LENGTH: u8 = 1;
const MIN_REPEAT_RUN: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
#[doc(hidden)]
pub struct BitPatch {
    #[doc(hidden)]
    pub len: usize,
    #[doc(hidden)]
    pub flips: Vec<BitFlip>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[doc(hidden)]
pub struct BitFlip {
    #[doc(hidden)]
    pub byte_offset: u32,
    #[doc(hidden)]
    pub bit_mask: u8,
}

impl BitPatch {
    #[doc(hidden)]
    pub fn diff(base: &[u8], target: &[u8]) -> Option<Self> {
        if base.len() != target.len() {
            return None;
        }

        let flips = base
            .iter()
            .zip(target.iter())
            .enumerate()
            .filter_map(|(idx, (&old, &new))| {
                let bit_mask = old ^ new;
                (bit_mask != 0).then_some(BitFlip {
                    byte_offset: idx as u32,
                    bit_mask,
                })
            })
            .collect();

        Some(Self {
            len: base.len(),
            flips,
        })
    }

    #[doc(hidden)]
    pub fn apply(&self, base: &[u8]) -> Option<Vec<u8>> {
        if base.len() != self.len {
            return None;
        }

        let mut out = base.to_vec();
        for flip in &self.flips {
            let idx = flip.byte_offset as usize;
            if idx >= out.len() {
                return None;
            }
            out[idx] ^= flip.bit_mask;
        }
        Some(out)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RunLength {
    Literal(Vec<u8>),
    Repeat { byte: u8, len: usize },
}

#[doc(hidden)]
pub fn encode_delta_payload(raw: &[u8]) -> Vec<u8> {
    let runs = coalesce_run_length(raw);
    let run_length_size = encoded_run_length_size(&runs);
    if run_length_size >= raw.len() {
        // 修复 silent data corruption：raw 若恰好以 DELTA_PAYLOAD_MAGIC 开头，
        // decode_delta_payload 会误把它当成 delta 载荷解析（仅凭 starts_with 判定），
        // 把用户数据破坏性地"解码"成别的内容且不报错。
        // 此时即使 RLE 编码更大，也必须强制走 delta 格式以保证 decode 正确。
        if !raw.starts_with(DELTA_PAYLOAD_MAGIC) {
            return raw.to_vec();
        }
        // raw 以 MAGIC 开头：fall through 到 delta 编码
    }

    let mut out = Vec::with_capacity(run_length_size);
    out.extend_from_slice(DELTA_PAYLOAD_MAGIC);
    out.push(TAG_RUN_LENGTH);
    out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    out.extend_from_slice(&(runs.len() as u32).to_le_bytes());
    for run in runs {
        match run {
            RunLength::Literal(bytes) => {
                out.push(0);
                out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
                out.extend_from_slice(&bytes);
            }
            RunLength::Repeat { byte, len } => {
                out.push(1);
                out.extend_from_slice(&(len as u32).to_le_bytes());
                out.push(byte);
            }
        }
    }
    out
}

#[doc(hidden)]
pub fn decode_delta_payload(stored: &[u8]) -> io::Result<Vec<u8>> {
    if !stored.starts_with(DELTA_PAYLOAD_MAGIC) {
        return Ok(stored.to_vec());
    }
    if stored.len() < 13 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "delta payload header truncated",
        ));
    }
    if stored[4] != TAG_RUN_LENGTH {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unsupported delta payload tag",
        ));
    }

    let original_len = u32::from_le_bytes(
        stored
            .get(5..9)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "delta payload original_len truncated",
                )
            })?,
    ) as usize;
    // 防 OOM/DoS：original_len 来自不可信 delta payload，未校验会让 Vec::with_capacity(original_len)
    // 巨量分配，与 persist/decoding 同形地雷。
    const MAX_DELTA_PAYLOAD: usize = 1 << 28; // 256MB，远超单列 delta 还原体积
    if original_len > MAX_DELTA_PAYLOAD {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "delta original_len too large",
        ));
    }
    let run_count = u32::from_le_bytes(
        stored
            .get(9..13)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "delta payload run_count truncated",
                )
            })?,
    ) as usize;
    let mut pos = 13;
    let mut out = Vec::with_capacity(original_len);

    for _ in 0..run_count {
        if pos + 5 > stored.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "delta run header truncated",
            ));
        }
        let tag = stored[pos];
        pos += 1;
        let len = u32::from_le_bytes(
            stored
                .get(pos..pos + 4)
                .and_then(|s| s.try_into().ok())
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidData, "delta run length truncated")
                })?,
        ) as usize;
        pos += 4;

        match tag {
            0 => {
                if pos + len > stored.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "delta literal run truncated",
                    ));
                }
                out.extend_from_slice(&stored[pos..pos + len]);
                pos += len;
            }
            1 => {
                // 防 OOM：repeat 路径的 len 来自不可信流，无上限会让 out 越过 original_len 触发
                // 巨量 realloc（事后才被长度校验拒绝）。提前按 original_len 卡死。
                if out.len().saturating_add(len) > original_len {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "delta repeat run exceeds original_len",
                    ));
                }
                if pos >= stored.len() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "delta repeat run truncated",
                    ));
                }
                out.extend(std::iter::repeat_n(stored[pos], len));
                pos += 1;
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid delta run tag",
                ));
            }
        }
    }

    if out.len() != original_len {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "delta payload length mismatch",
        ));
    }
    // 完整性校验：输入字节必须被完整消费。旧实现只校验输出长度，
    // 任何"合法 runs + 尾部垃圾"都会被静默接受，构成完整性漏洞。
    if pos != stored.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "delta payload has trailing bytes (input not fully consumed)",
        ));
    }
    Ok(out)
}

fn coalesce_run_length(raw: &[u8]) -> Vec<RunLength> {
    let mut runs = Vec::new();
    let mut literal = Vec::new();
    let mut pos = 0;

    while pos < raw.len() {
        let byte = raw[pos];
        let mut end = pos + 1;
        while end < raw.len() && raw[end] == byte {
            end += 1;
        }

        let len = end - pos;
        if len >= MIN_REPEAT_RUN {
            flush_literal(&mut runs, &mut literal);
            runs.push(RunLength::Repeat { byte, len });
        } else {
            literal.extend_from_slice(&raw[pos..end]);
        }
        pos = end;
    }

    flush_literal(&mut runs, &mut literal);
    runs
}

fn flush_literal(runs: &mut Vec<RunLength>, literal: &mut Vec<u8>) {
    if !literal.is_empty() {
        runs.push(RunLength::Literal(std::mem::take(literal)));
    }
}

fn encoded_run_length_size(runs: &[RunLength]) -> usize {
    let mut size = DELTA_PAYLOAD_MAGIC.len() + 1 + 4 + 4;
    for run in runs {
        size += 1 + 4;
        size += match run {
            RunLength::Literal(bytes) => bytes.len(),
            RunLength::Repeat { .. } => 1,
        };
    }
    size
}

// ============================================================================
// Cell Patch Set（方案 B：逻辑 cell overlay，DuckDB per-column change 同构）
//
// 设计：增量腿不再为脏块写整块 v5 帧，而只写"真正变更的 cell"列表。
// 复用 `pks_codec`（postcard，serde 二进制、varint 紧凑、自描述）序列化
// `CellPatchSet`——无需自写长度协议；`ColumnValue` 已 derive Serialize/Deserialize。
// 外层仍走 `encode_delta_payload`/`decode_delta_payload`（RLE 信封），`.pax_delta`
// 信封（magic/CRC/按 block_idx 索引）完全不动，仅 payload 前加 1 字节 kind 前缀。
// ============================================================================

/// 增量块载荷类型：0 = 整块 v5 帧（旧路径，覆盖删除/追加/无 overlay 块）；
/// 1 = cell patch 集（方案 B：只含变更的 cell）。
pub const DELTA_KIND_FULL_BLOCK: u8 = 0;
/// 见 `DELTA_KIND_FULL_BLOCK`。
pub const DELTA_KIND_CELL_PATCH: u8 = 1;

/// 单个变更的 cell：列索引 + 行偏移 + 新值（逻辑，非字节级）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CellChange {
    pub col: u32,
    pub row: u32,
    pub value: ColumnValue,
}

/// 一个脏块的 cell 变更集合（只含真正变更的 cell，不含未变 cell）。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CellPatchSet {
    pub changes: Vec<CellChange>,
}

/// 把 `CellPatchSet` 序列化为字节（postcard，自描述；外层再由调用方 RLE 包裹）。
pub fn encode_cell_patch_set(set: &CellPatchSet) -> pks_common::error::PksResult<Vec<u8>> {
    pks_serialize(set)
}

/// 从字节还原 `CellPatchSet`（postcard）。
pub fn decode_cell_patch_set(bytes: &[u8]) -> pks_common::error::PksResult<CellPatchSet> {
    pks_deserialize(bytes)
}

// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod delta_tests {
    use super::*;

    /// BitFlip diff/apply：多字节多 bit 翻转往返
    #[test]
    fn bitpatch_diff_apply_roundtrip() {
        let base = [0u8, 0xFF, 0x0F, 0x55];
        let target = [1u8, 0x0F, 0xF0, 0xAA];
        let d = BitPatch::diff(&base, &target).expect("等长 diff");
        assert!(!d.flips.is_empty());
        let applied = d.apply(&base).expect("apply");
        assert_eq!(applied, target);
    }

    /// BitFlip：不等长 → None
    #[test]
    fn bitpatch_diff_unequal_len_none() {
        assert!(BitPatch::diff(&[1, 2], &[1, 2, 3]).is_none());
    }

    /// BitFlip：apply 时 base 长度不符 → None
    #[test]
    fn bitpatch_apply_len_guard() {
        let d = BitPatch::diff(&[1, 2, 3, 4], &[9, 9, 9, 9]).unwrap();
        assert!(d.apply(&[1, 2]).is_none());
    }

    /// 无差异 → 空 flips、apply 返回原数据
    #[test]
    fn bitpatch_identical_empty_flips() {
        let base = [7u8; 16];
        let d = BitPatch::diff(&base, &base).unwrap();
        assert!(d.flips.is_empty());
        assert_eq!(d.apply(&base).unwrap(), base);
    }

    /// encode/decode 往返：普通数据
    #[test]
    fn payload_roundtrip_normal() {
        let raw = b"hello incremental world".to_vec();
        let stored = encode_delta_payload(&raw);
        assert_eq!(decode_delta_payload(&stored).unwrap(), raw);
    }

    /// raw 以 MAGIC 开头：必须走 delta 格式防 silent corruption（强制 fall-through 分支）
    #[test]
    fn payload_magic_prefix_forces_delta() {
        let raw = b"PDR2fake payload".to_vec(); // 真实 MAGIC 前缀（b"PDR2"）
        let stored = encode_delta_payload(&raw);
        assert!(stored.starts_with(DELTA_PAYLOAD_MAGIC), "编码后以 MAGIC 开头");
        assert_eq!(decode_delta_payload(&stored).unwrap(), raw, "往返无损");
    }

    /// 重复数据 RLE 更省：Repeat run 编码小于原始
    #[test]
    fn payload_repetitive_compression() {
        let raw = vec![7u8; 100];
        let stored = encode_delta_payload(&raw);
        assert!(stored.len() < raw.len(), "RLE 应压缩重复数据：{} vs 100", stored.len());
        assert_eq!(decode_delta_payload(&stored).unwrap(), raw);
    }

    /// CellPatchSet 往返：多类型值 + 多 cell（方案 B 核心序列化复用 pks_codec）
    #[test]
    fn cell_patch_set_roundtrip() {
        let set = CellPatchSet {
            changes: vec![
                CellChange { col: 0, row: 3, value: ColumnValue::I64(42) },
                CellChange { col: 1, row: 3, value: ColumnValue::Str("new".into()) },
                CellChange { col: 2, row: 7, value: ColumnValue::F64(3.14) },
                CellChange { col: 3, row: 0, value: ColumnValue::Null },
                CellChange {
                    col: 4,
                    row: 1,
                    value: ColumnValue::List(vec![ColumnValue::I32(1), ColumnValue::I32(2)]),
                },
            ],
        };
        let bytes = encode_cell_patch_set(&set).expect("encode");
        let back = decode_cell_patch_set(&bytes).expect("decode");
        assert_eq!(back, set);
    }

    /// CellPatchSet 经 RLE 信封包裹后仍可往返（与 .pax_delta 实际落盘路径一致）
    #[test]
    fn cell_patch_set_through_rle_envelope() {
        let set = CellPatchSet {
            changes: vec![CellChange {
                col: 1,
                row: 5,
                value: ColumnValue::Str("alpha".into()),
            }],
        };
        let inner = encode_cell_patch_set(&set).unwrap();
        let enveloped = encode_delta_payload(&inner);
        let decoded = decode_delta_payload(&enveloped).unwrap();
        assert_eq!(decode_cell_patch_set(&decoded).unwrap(), set);
    }
}
