//! .idx 文件解析器（锚点②：idx v3 全解析 + seq 配对校验）
//!
//! 索引文件格式（spec §4.4）：
//! [PXI1:4][version:4=3][seq:u64][stats_mode:u8][reserved:3][num_blocks:u32][header_crc32:4]
//! → [bloom 参数节] (若 stats_mode=3)
//! → [基表条目 × num_blocks] (每条 28B)
//! → [统计节头] (若 stats_mode=3)
//! → [bloom 条目 × num_blocks × num_indexed]

use crate::{
    constants::*,
    error::*,
};

/// .idx 文件入口
pub struct IdxFile {
    pub header: IdxHeader,
    pub base_entries: Vec<BaseEntry>,
    pub stats: Option<IdxStats>,
}

/// idx 头 28B（num_blocks 入头后自包含）
#[derive(Debug)]
pub struct IdxHeader {
    pub magic: [u8; 4],
    pub version: u32, // 恒为 3
    pub seq: u64, // 与 .pax seq 配对
    pub stats_mode: u8, // 0=无统计, 3=bloom
    pub num_blocks: u32,
    pub header_crc: u32,
}

#[derive(Debug)]
pub struct BaseEntry {
    pub offset: u64, // 块在 .pax 文件中的绝对偏移
    pub block_len: u32,
    pub key_min: i64,
    pub key_max: i64,
    pub overlaps: bool, // block_len bit31
}

#[derive(Debug)]
pub struct IdxStats {
    pub bits_per_key: u16,
    pub hash_seed: u64,
    pub algo: u8,
    pub indexed_columns: Vec<u32>, // 列序号列表
    pub bloom_entries: Vec<BloomEntry>,
    /// 列统计节（v1.13，§4.4）：每列 num_blocks 条 [null_count, distinct_count]。
    /// 全列覆盖（含嵌套/向量列；嵌套 distinct = 行级值 distinct）。
    /// 与 zone_map 的关系 = 同一写时事实的两个投影（本节服务规划期，zone_map 服务扫描期）。
    pub column_stats: Vec<ColumnStat>,
}

/// 单列的逐块统计（column_stats[col] 的条目 i = 第 i 块）
#[derive(Debug)]
pub struct ColumnStat {
    pub col_idx: u32,
    pub entries: Vec<(u32, u32)>, // (null_count, distinct_count) × num_blocks
}

#[derive(Debug)]
pub struct BloomEntry {
    pub column_idx: u32,
    pub block_idx: u32,
    pub is_present: bool,
    pub bitmap: Vec<u8>,
}

impl IdxFile {
    /// 锚点②：idx 解析 —— 28B 头 → 基表 → bloom 节（如有）
    pub fn parse(data: &[u8]) -> PaxResult<Self> {
        if data.len() < 28 {
            return Err(PaxError::UnexpectedEof { context: "idx header" });
        }

        let magic: [u8; 4] = data[0..4].try_into().unwrap();
        if &magic != IDX_MAGIC {
            return Err(PaxError::InvalidMagic(magic));
        }
        let version = u32::from_le_bytes(data[4..8].try_into().unwrap());
        if version != 3 {
            return Err(PaxError::UnsupportedVersion(version));
        }
        let seq = u64::from_le_bytes(data[8..16].try_into().unwrap());
        let stats_mode = data[16];
        let _reserved = &data[17..20]; // 忽略
        let num_blocks = u32::from_le_bytes(data[20..24].try_into().unwrap());
        let header_crc_stored = u32::from_le_bytes(data[24..28].try_into().unwrap());

        // header CRC 覆盖前 24B
        let header_crc_computed = crate::Crc32::new().checksum(&data[0..24]);
        if header_crc_computed != header_crc_stored {
            return Err(PaxError::IdxCrcMismatch { expected: header_crc_stored, actual: header_crc_computed });
        }

        let mut pos = 28usize;
        let mut bloom_params: Option<(u16, u64, u8)> = None;

        // bloom 参数节（stats_mode=3 时，紧跟头 11B）
        if stats_mode == STATS_MODE_BLOOM {
            if pos + 11 > data.len() {
                return Err(PaxError::UnexpectedEof { context: "bloom params" });
            }
            let bits_per_key = u16::from_le_bytes(data[pos..pos+2].try_into().unwrap());
            let hash_seed = u64::from_le_bytes(data[pos+2..pos+10].try_into().unwrap());
            let algo = data[pos+10];
            pos += 11;
            bloom_params = Some((bits_per_key, hash_seed, algo));
        }

        // 基表条目：num_blocks × 28B（spec 走查表顺序：参数节之后、统计节头之前）
        let mut base_entries = Vec::with_capacity(num_blocks as usize);
        for _ in 0..num_blocks {
            if pos + 28 > data.len() {
                return Err(PaxError::UnexpectedEof { context: "base entry" });
            }
            let offset = u64::from_le_bytes(data[pos..pos+8].try_into().unwrap());
            let block_len_raw = u32::from_le_bytes(data[pos+8..pos+12].try_into().unwrap());
            let overlaps = (block_len_raw & 0x8000_0000) != 0;
            let block_len = block_len_raw & 0x7FFF_FFFF;
            let key_min = i64::from_le_bytes(data[pos+12..pos+20].try_into().unwrap());
            let key_max = i64::from_le_bytes(data[pos+20..pos+28].try_into().unwrap());
            base_entries.push(BaseEntry { offset, block_len, key_min, key_max, overlaps });
            pos += 28;
        }

        // 统计节头（基表之后）：num_indexed + 列号
        let mut stats = None;
        if let Some((bits_per_key, hash_seed, algo)) = bloom_params {
            if pos + 4 > data.len() {
                return Err(PaxError::UnexpectedEof { context: "num_indexed" });
            }
            let num_indexed = u32::from_le_bytes(data[pos..pos+4].try_into().unwrap());
            pos += 4;

            let mut indexed_columns = Vec::with_capacity(num_indexed as usize);
            for _ in 0..num_indexed {
                if pos + 4 > data.len() { return Err(PaxError::UnexpectedEof { context: "indexed col id" }); }
                indexed_columns.push(u32::from_le_bytes(data[pos..pos+4].try_into().unwrap()));
                pos += 4;
            }

            // bloom 条目：num_blocks × num_indexed 个（变长前缀）
            let mut bloom_entries = Vec::with_capacity(num_blocks as usize * indexed_columns.len());
            for b in 0..num_blocks {
                for (c, &col) in indexed_columns.iter().enumerate() {
                    if pos + 1 > data.len() { return Err(PaxError::UnexpectedEof { context: "bloom is_present" }); }
                    let is_present = data[pos] != 0; pos += 1;
                    let mut bitmap = vec![];
                    if is_present {
                        if pos + 4 > data.len() { return Err(PaxError::UnexpectedEof { context: "bloom len" }); }
                        let bm_len = u32::from_le_bytes(data[pos..pos+4].try_into().unwrap()) as usize;
                        pos += 4;
                        if pos + bm_len > data.len() { return Err(PaxError::UnexpectedEof { context: "bloom data" }); }
                        bitmap = data[pos..pos+bm_len].to_vec();
                        pos += bm_len;
                    }
                    bloom_entries.push(BloomEntry { column_idx: col, block_idx: b, is_present, bitmap });
                    let _ = c;
                }
            }

            // 列统计节（v1.13，§4.4）：恒在 bloom 条目之后（文件尾）
            // [stat_cols: u32][每列 × stat_cols: 每块 × num_blocks 条 [null u32][distinct u32]]
            if pos + 4 > data.len() { return Err(PaxError::UnexpectedEof { context: "idx stat_cols" }); }
            let stat_cols = u32::from_le_bytes(data[pos..pos+4].try_into().unwrap());
            pos += 4;
            let entries_per_col = num_blocks as usize;
            let stats_bytes = stat_cols as usize * entries_per_col * 8;
            if pos + stats_bytes > data.len() { return Err(PaxError::UnexpectedEof { context: "idx column stats" }); }
            let mut column_stats = Vec::with_capacity(stat_cols as usize);
            for col in 0..stat_cols {
                let mut entries = Vec::with_capacity(entries_per_col);
                for _ in 0..entries_per_col {
                    let n = u32::from_le_bytes(data[pos..pos+4].try_into().unwrap());
                    let d = u32::from_le_bytes(data[pos+4..pos+8].try_into().unwrap());
                    entries.push((n, d));
                    pos += 8;
                }
                column_stats.push(ColumnStat { col_idx: col, entries });
            }

            stats = Some(IdxStats { bits_per_key, hash_seed, algo, indexed_columns, bloom_entries, column_stats });
        }

        Ok(Self { header: IdxHeader { magic, version, seq, stats_mode, num_blocks, header_crc: header_crc_stored }, base_entries, stats })
    }
}
