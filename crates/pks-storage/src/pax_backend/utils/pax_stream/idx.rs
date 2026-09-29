//! PXI 索引读取（自 pax_stream.rs 1:1 下沉）：idx/v3/stats/blooms。

//! plan36 S1a：.pax 流式物化 writer——一次生成终身复用的落盘侧。
//!
//! 与 `flush_table_to_file_with`（全表驻留后一次性落盘）相对，本模块把
//! "攒块→编码压缩→append 文件→即弃"流水化：内存界 = 单块（BLOCK_SIZE 行），
//! 与表规模无关。TPC-H SF=3 lineitem 1.8 亿行物化期内存 MB 级。
//!
//! 值保真度由结构保证：行值进 `PaxTable.buffer`（与 `insert_row`/DSQP 写入
//! 同一 JSON→列存转换路径 `flush_buffer → build_block_from_values`），块由
//! `write_pax_block_with` 写出（与 `save()` 同一编码+压缩出口）——不手工
//! 复刻任何转换逻辑。chunk 表无 persistence，`maybe_rebalance` 首行即返回，
//! 无 evict 空壳风险。
//!
//! 布局与 flush_table_to_file_with 逐字节对齐（header + 字段名表 + 块序列 +
//! 尾部 0x00），产物可被 `load_table_from_file` / `open_path` 直接读取。
//!
//! 旁车索引 `<table>.pax.idx`：
//! - v1：逐块 `[offset u64][row_count u32][key_min i64][key_max i64]`，28B/块
//! - v2（plan44 W1）：基表（同 v1）+ 尾部追加统计节 `PXS1` magic，每块每列
//!   `[null u64][distinct u64]`——供 LazyPaxSource 免解压聚合 null_count，
//!   规划期消除 Q2/Q19 的 15~25ms 统计税。min/max 按列存储但当前不聚合
//!   （plan43 E2 落地时再用）。大 SF 自动落精简档（仅 null/distinct，
//!   块数超阈值切换）。

use std::fs::File;
use std::io::{self, BufWriter, Seek, Write};
use std::path::Path;

use serde_json::Value;

use crate::columnar_store::BLOCK_SIZE;
use crate::pax_backend::pax_table::PaxTable;
use pks_common::entity::EntityDef;

use super::super::pax_io::{CompressionAlgo, PAX_MAGIC};
use super::super::pax_io_v5::{write_header_v5, write_pax_block_v5};
use super::{PAX_HEADER_SIZE, PXI_MAGIC, PXI_VERSION, PXS_MAGIC};

/// 读取 .pax.idx：返回逐块 `(offset, row_count, key_min, key_max)`。
/// v2 文件另含统计节，调用方用 [`read_pax_idx_stats`] 获取聚合统计。
/// 文件不存在返回 None（惰性扫描方自行顺序解析）。
/// 返回类型是 .pax.idx 的公开磁盘布局（offset, row_count, key_min, key_max），
/// 引入别名会遮蔽四元组语义，维持原类型并豁免 type_complexity。
#[allow(clippy::type_complexity)]
pub fn read_pax_idx(path: &Path) -> io::Result<Option<Vec<(u64, u32, i64, i64)>>> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if bytes.len() < 12 || bytes.get(0..4) != Some(PXI_MAGIC) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            pks_common::i18n::msg("pax.idx: invalid magic", &[]),
        ));
    }
    let version = u32::from_le_bytes(
        bytes
            .get(4..8)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, pks_common::i18n::msg("pax.idx: truncated version", &[])))?,
    );
    if version == 3 {
        return read_pax_idx_v3(&bytes, path);
    }
    if version != 1 && version != PXI_VERSION {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("pax.idx: unsupported version {version}"),
        ));
    }
    let count = u32::from_le_bytes(
        bytes
            .get(8..12)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, pks_common::i18n::msg("pax.idx: truncated entry count", &[])))?,
    ) as usize;
    if bytes.len() < 12 + count * 28 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            pks_common::i18n::msg("pax.idx: entry count mismatches file length", &[]),
        ));
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let p = 12 + i * 28;
        let entry = (
            bytes
                .get(p..p + 8)
                .and_then(|s| <[u8; 8]>::try_from(s).ok())
                .map(u64::from_le_bytes),
            bytes
                .get(p + 8..p + 12)
                .and_then(|s| <[u8; 4]>::try_from(s).ok())
                .map(u32::from_le_bytes),
            bytes
                .get(p + 12..p + 20)
                .and_then(|s| <[u8; 8]>::try_from(s).ok())
                .map(i64::from_le_bytes),
            bytes
                .get(p + 20..p + 28)
                .and_then(|s| <[u8; 8]>::try_from(s).ok())
                .map(i64::from_le_bytes),
        );
        match entry {
            (Some(offset), Some(row_count), Some(key_min), Some(key_max)) => {
                out.push((offset, row_count, key_min, key_max));
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    pks_common::i18n::msg("pax.idx: entry read out of bounds", &[]),
                ));
            }
        }
    }
    Ok(Some(out))
}

/// idx v3 解析（plan46 §4.4 v1.13）：头 28B → bloom 参数 11B → 基表 ×num_blocks
/// （offset/block_len/key_min/key_max）→ 统计节头 → bloom 条目（变长跳过）→ 列统计节。
/// 四元组的 row_count 在 v3 基表中不存在（spec：idx 内无 row_count）——从 .pax
/// 块帧头 O(1) 直读（row_count 在 crc+block_len 之后 = offset+8）。
fn read_pax_idx_v3(bytes: &[u8], idx_path: &Path) -> io::Result<Option<Vec<(u64, u32, i64, i64)>>> {
    if bytes.len() < 28 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            pks_common::i18n::msg("pax.idx v3: truncated header", &[]),
        ));
    }
    let num_blocks = u32::from_le_bytes(bytes[20..24].try_into().unwrap()) as usize;
    // 基表起点 = 头 28B + bloom 参数 11B（stats_mode=3 时）
    let stats_mode = bytes[16];
    let mut pos = 28 + if stats_mode == 3 { 11 } else { 0 };
    let base_end = pos + num_blocks * 28;
    if bytes.len() < base_end {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            pks_common::i18n::msg("pax.idx v3: truncated base table", &[]),
        ));
    }
    // .pax 本体：row_count 直读源（v5 块帧 [crc][block_len][row_count] → offset+8）。
    // 路径推导不能用 with_extension（双后缀 .pax.idx 会被错误替换为 .pax.pax）
    let pax_path = idx_path
        .to_str()
        .and_then(|s| s.strip_suffix(".idx"))
        .map(Path::new)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, pks_common::i18n::msg("pax.idx v3: invalid idx path", &[])))?
        .to_path_buf();
    let pax = std::fs::read(&pax_path).map_err(|e| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            pks_common::i18n::msg(
                "pax.idx v3 base table lacks row_count; must read .pax block header: {0}",
                &[&e.to_string()],
            ),
        )
    })?;
    let mut out = Vec::with_capacity(num_blocks);
    for i in 0..num_blocks {
        let p = pos + i * 28;
        let offset = u64::from_le_bytes(bytes[p..p + 8].try_into().unwrap());
        let block_len = u32::from_le_bytes(bytes[p + 8..p + 12].try_into().unwrap()) & 0x7FFF_FFFF;
        let key_min = i64::from_le_bytes(bytes[p + 12..p + 20].try_into().unwrap());
        let key_max = i64::from_le_bytes(bytes[p + 20..p + 28].try_into().unwrap());
        let rc_off = offset as usize + 8;
        if rc_off + 4 > pax.len() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                pks_common::i18n::msg(
                    "pax.idx v3 base entry {0} offset out of bounds vs .pax",
                    &[&i.to_string()],
                ),
            ));
        }
        let row_count = u32::from_le_bytes(pax[rc_off..rc_off + 4].try_into().unwrap());
        out.push((offset, row_count, key_min, key_max));
    }
    let _ = base_end;
    Ok(Some(out))
}

/// idx v3 统计节聚合（v1.13 列统计节）：跳过基表/统计节头/bloom 条目（变长），
/// 解列统计节 [stat_cols][每列 num_blocks × (null u32, distinct u32)] 聚合。
#[allow(clippy::needless_range_loop)]
fn read_pax_idx_stats_v3(
    bytes: &[u8],
    num_blocks: usize,
    num_columns: usize,
) -> io::Result<Option<Vec<IdxColumnStats>>> {
    if bytes.len() < 28 {
        return Ok(None);
    }
    let nb = u32::from_le_bytes(bytes[20..24].try_into().unwrap()) as usize;
    if nb != num_blocks {
        return Ok(None); // 与调用方上下文不符，降级
    }
    let stats_mode = bytes[16];
    let mut pos = 28 + if stats_mode == 3 { 11 } else { 0 };
    pos += nb * 28; // 基表
    if pos + 4 > bytes.len() {
        return Ok(None);
    }
    let num_indexed = u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap()) as usize;
    pos += 4;
    pos += num_indexed * 4; // col_ids
    // bloom 条目变长跳过：num_blocks × num_indexed 条
    for _ in 0..nb * num_indexed {
        let Some(&present) = bytes.get(pos) else {
            return Ok(None);
        };
        pos += 1;
        if present != 0 {
            let Some(len_bytes) = bytes.get(pos..pos + 4) else {
                return Ok(None);
            };
            let bm_len = u32::from_le_bytes(len_bytes.try_into().unwrap()) as usize;
            pos += 4 + bm_len;
        }
    }
    // 列统计节
    let Some(stat_cols_b) = bytes.get(pos..pos + 4) else {
        return Ok(None);
    };
    let stat_cols = u32::from_le_bytes(stat_cols_b.try_into().unwrap()) as usize;
    pos += 4;
    if stat_cols != num_columns {
        return Ok(None); // 列数与 schema 不符，降级
    }
    if bytes.len() < pos + stat_cols * nb * 8 {
        return Ok(None);
    }
    let mut out = vec![IdxColumnStats::default(); num_columns];
    for stats in out.iter_mut() {
        for _ in 0..nb {
            let null = u32::from_le_bytes(bytes[pos..pos + 4].try_into().unwrap());
            let distinct = u32::from_le_bytes(bytes[pos + 4..pos + 8].try_into().unwrap());
            pos += 8;
            stats.null_count += null as u64;
            stats.distinct_sum += distinct as u64;
            stats.blocks_with_stats += 1;
        }
    }
    Ok(Some(out))
}

/// idx v3 聚合统计（每列一份，按实体字段位索引）
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct IdxColumnStats {
    /// 全表 null 数（含全 null 列贡献）
    pub null_count: u64,
    /// 跨块 distinct_count 求和（每块独立去重，跨块上界——Inexact）
    pub distinct_sum: u64,
    /// 本列有统计的块数（全 null 列 has=0，贡献为 0；供调试/校验）
    pub blocks_with_stats: u64,
}

/// 解析 idx v2 统计节，单遍聚合为每列汇总（不留逐块明细）。
/// v1 文件或统计节损坏 → None（降级，调用方按"无统计"处理，不报错）。
///
/// 统计节布局（在 12B 头 + count×28B 基表之后）：
/// `[PXS1 magic u32][mode u8][pad 3B][num_columns u32]`
/// mode=1（全量）: count × num_columns × `[has u8][null u64][distinct u64]`
///                 + has=1 时 `[tail_len u32][cv min][cv max]`
/// mode=2（精简）: count × num_columns × `[has u8][null u64][distinct u64]`
/// 统计节逐块解析：嵌套循环按块×列聚合，复杂度来自分支数（截断/占位/模式）。
#[allow(clippy::cognitive_complexity, clippy::type_complexity)]
/// 读 idx v3 bloom 条目：返回逐块位图（None = v1/无 bloom/损坏——降级恒不剪枝）。
/// 布局：头(28+11) → 基表 nb×28 → [num_indexed u32][col_ids] → bloom 条目
/// [present u8][len u32][bitmap]? × (nb×num_indexed)——只消费首索引列（主键）
pub fn read_pax_idx_blooms(path: &Path) -> Option<Vec<Vec<u8>>> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 28 || bytes.get(0..4) != Some(PXI_MAGIC) {
        return None;
    }
    let version = u32::from_le_bytes(bytes[4..8].try_into().ok()?);
    if version != 3 {
        return None;
    }
    let nb = u32::from_le_bytes(bytes[20..24].try_into().ok()?) as usize;
    let stats_mode = bytes[16];
    if stats_mode != 3 {
        return None;
    }
    let mut pos = 28 + 11 + nb * 28;
    let num_indexed = u32::from_le_bytes(bytes.get(pos..pos + 4)?.try_into().ok()?) as usize;
    pos += 4 + num_indexed * 4;
    let mut out = Vec::with_capacity(nb);
    for _ in 0..nb {
        // 首索引列（主键）的条目；其余索引列跳过（当前写侧恒单列）
        for ci in 0..num_indexed {
            let present = *bytes.get(pos)?;
            pos += 1;
            if present != 0 {
                let blen = u32::from_le_bytes(bytes.get(pos..pos + 4)?.try_into().ok()?) as usize;
                pos += 4;
                let bm = bytes.get(pos..pos + blen)?.to_vec();
                pos += blen;
                if ci == 0 {
                    out.push(bm);
                }
            } else if ci == 0 {
                out.push(Vec::new()); // absent → 恒不剪枝占位
            }
        }
    }
    if out.len() != nb {
        return None;
    }
    Some(out)
}

pub fn read_pax_idx_stats(
    path: &Path,
    num_blocks: usize,
    num_columns: usize,
) -> io::Result<Option<Vec<IdxColumnStats>>> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if bytes.len() < 12 || bytes.get(0..4) != Some(PXI_MAGIC) {
        return Ok(None); // 交给 read_pax_idx 报错；本函数只读统计节
    }
    let version = u32::from_le_bytes(
        bytes
            .get(4..8)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, pks_common::i18n::msg("pax.idx: truncated version", &[])))?,
    );
    if version == 3 {
        return read_pax_idx_stats_v3(&bytes, num_blocks, num_columns);
    }
    if version < 2 {
        return Ok(None); // v1 无统计节
    }
    let count = u32::from_le_bytes(
        bytes
            .get(8..12)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, pks_common::i18n::msg("pax.idx: truncated entry count", &[])))?,
    ) as usize;
    if count != num_blocks {
        return Ok(None); // 与文件头不一致，交 read_pax_idx 交叉校验
    }
    let base_end = 12 + count * 28;
    if bytes.len() < base_end + 12 {
        return Ok(None); // 统计节头都放不下
    }
    // 统计节头
    if u32::from_le_bytes(
        bytes
            .get(base_end..base_end + 4)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::UnexpectedEof, pks_common::i18n::msg("pax.idx: truncated stats-section magic", &[]))
            })?,
    ) != PXS_MAGIC
    {
        return Ok(None); // 非 PXS1 magic——旧 v2 或损坏，降级
    }
    let mode = *bytes
        .get(base_end + 4)
        .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, pks_common::i18n::msg("pax.idx: truncated mode byte", &[])))?;
    let file_num_columns = u32::from_le_bytes(
        bytes
            .get(base_end + 8..base_end + 12)
            .and_then(|s| s.try_into().ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, pks_common::i18n::msg("pax.idx: truncated column count", &[])))?,
    ) as usize;
    if file_num_columns != num_columns {
        return Ok(None); // 列数与 schema 不符，降级
    }
    if mode != 1 && mode != 2 {
        return Ok(None);
    }

    let mut out = vec![IdxColumnStats::default(); num_columns];
    let mut pos = base_end + 12;
    for _b in 0..count {
        for stats in out.iter_mut() {
            let Some(&has) = bytes.get(pos) else {
                return Ok(None); // 截断
            };
            pos += 1;
            if has == 0 {
                if mode == 2 {
                    pos += 16; // 精简档 has=0 也有 16B 占位
                }
                continue;
            }
            if pos + 16 > bytes.len() {
                return Ok(None);
            }
            let null = u64::from_le_bytes(
                bytes
                    .get(pos..pos + 8)
                    .and_then(|s| s.try_into().ok())
                    .ok_or_else(|| {
                        io::Error::new(io::ErrorKind::UnexpectedEof, pks_common::i18n::msg("pax.idx: truncated null_count", &[]))
                    })?,
            );
            let distinct = u64::from_le_bytes(
                bytes
                    .get(pos + 8..pos + 16)
                    .and_then(|s| s.try_into().ok())
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            pks_common::i18n::msg("pax.idx: truncated distinct_count", &[]),
                        )
                    })?,
            );
            pos += 16;
            stats.null_count += null;
            stats.distinct_sum += distinct;
            stats.blocks_with_stats += 1;
            if mode == 1 {
                if pos + 4 > bytes.len() {
                    return Ok(None);
                }
                let tail_len = u32::from_le_bytes(
                    bytes
                        .get(pos..pos + 4)
                        .and_then(|s| s.try_into().ok())
                        .ok_or_else(|| {
                            io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                pks_common::i18n::msg("pax.idx: truncated cv tail_len", &[]),
                            )
                        })?,
                ) as usize;
                pos += 4 + tail_len; // 跳过 cv min/max（E2 落地时再解析）
                if pos > bytes.len() {
                    return Ok(None);
                }
            }
        }
    }
    Ok(Some(out))
}
