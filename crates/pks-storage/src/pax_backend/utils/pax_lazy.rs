//! plan36 S2：.pax 惰性块源——SF=3 的入场券。
//!
//! `open_path`（eager）把全部块解码驻留内存（SF=3 lineitem ≈ 18GB）；本模块
//! 提供 lazy 对偶：**只 mmap 文件 + 加载旁车 idx（28B/块，SF=3 全表 ~5MB）**，
//! 扫描时按需解压解码单块、即弃。查询期内存界 = 在飞块 × 分区数，与表规模
//! 解耦；数据本体常驻 OS page cache（压缩态 SF=3 全集 1-2GB，含得住）。
//!
//! 块读取复用 `read_pax_block_from_slice`（与 eager 读路径同一解码器）——
//! 不是第二套解码实现，eager/lazy 差分测试（tests/pax_lazy_tests.rs）保证
//! 两条路径产物逐列一致。
//!
//! v1 剪枝：idx 只带 key 区间——主键范围外的块不解压即跳过。列级 zone map
//! 剪枝（idx v2 扩展）留待后续；谓词过滤权威仍在 FilterExec，与 plan30 同语义。

use std::path::Path;
use std::sync::Arc;

use memmap2::Mmap;

use super::pax_io_read::{read_pax_block_parallel, read_pax_block_v3_parallel};
use super::pax_stream::{read_pax_idx, read_pax_idx_stats, IdxColumnStats};
use crate::pax_backend::pax_blocks::PaxBlock;
use pks_common::entity::EntityDef;

/// 一张表的 .pax 惰性源：mmap + 块偏移表 + 表元数据。
///
/// Sync + Send（mmap 是只读映射，跨线程共享安全）；克隆语义经 Arc。
pub struct LazyPaxSource {
    mmap: Mmap,
    /// 逐块 (offset, row_count, key_min, key_max)——来自 .pax.idx
    blocks: Vec<(u64, u32, i64, i64)>,
    /// 数据块区起始偏移（header + 字段名表之后）
    #[allow(dead_code)] // 块偏移表已绝对化；保留作格式文档锚点
    data_start: usize,
    /// v3 起块帧带 CRC32 前缀（v1/v2 无——读侧按版本选路）
    block_crc: bool,
    num_columns: usize,
    entity: EntityDef,
    total_rows: u64,
    /// plan44 W1：idx v2 统计节聚合（每列 null/distinct，open 时单遍聚合缓存）。
    /// v1 idx 或统计节损坏 → None（统计 Absent 降级，不影响扫描）。
    idx_stats: Option<Vec<IdxColumnStats>>,
    /// plan37 P0：解压块 LRU（跨查询共享；None = 禁用——预算 0 或未开）。
    block_cache: Option<crate::pax_backend::pax_block_cache::BlockCache>,
}

impl LazyPaxSource {
    /// 打开 `<table>.pax`（+ 旁车 `.pax.idx`；idx 缺失则报错——lazy 模式
    /// 依赖 idx 定位，顺序解析整文件的兜底留给 eager 路径）。
    pub fn open(pax_path: &Path, entity: &EntityDef) -> std::io::Result<Self> {
        let file = std::fs::File::open(pax_path)?;
        let mmap = unsafe { Mmap::map(&file)? };
        let data = &mmap[..];

        // header：magic(4) + version(4) + num_blocks(4) + num_columns(4) + block_size(4) + reserved(12)
        if data.len() < 32 || data.get(0..4) != Some(b"PAX1") {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "lazy: 非法 PAX 魔数",
            ));
        }
        let num_columns = u32::from_le_bytes(
            data.get(12..16)
                .and_then(|s| s.try_into().ok())
                .ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "lazy: 截断的 num_columns",
                    )
                })?,
        ) as usize;
        let num_blocks = u32::from_le_bytes(
            data.get(8..12)
                .and_then(|s| s.try_into().ok())
                .ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "lazy: 截断的 num_blocks",
                    )
                })?,
        ) as usize;
        let version = u32::from_le_bytes(
            data.get(4..8)
                .and_then(|s| s.try_into().ok())
                .ok_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "lazy: 截断的版本号")
                })?,
        );
        let block_crc = version >= 3;

        // 跳过字段名表（与 load_table_from_file 同款遍历——校验长度防越界）
        let mut pos = 32usize;
        for _ in 0..num_columns {
            if pos + 4 > data.len() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "lazy: 字段名长度截断",
                ));
            }
            let name_len = u32::from_le_bytes(
                data.get(pos..pos + 4)
                    .and_then(|s| s.try_into().ok())
                    .ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::UnexpectedEof,
                            "lazy: 截断的字段名长度",
                        )
                    })?,
            ) as usize;
            pos += 4 + name_len;
        }
        let data_start = pos;

        let idx_path = pax_path.with_extension("pax.idx");
        let blocks = read_pax_idx(&idx_path)?.ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("lazy: sidecar index missing {} (must be produced by PaxStreamTableWriter)", idx_path.display()),
            )
        })?;
        if blocks.len() != num_blocks {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "lazy: idx 块数 {} 与文件头 {} 不符",
                    blocks.len(),
                    num_blocks
                ),
            ));
        }
        let total_rows = blocks.iter().map(|b| b.1 as u64).sum();

        // plan44 W1：idx v2 统计节（v1 返回 None 降级，不影响打开）
        let idx_stats = read_pax_idx_stats(&idx_path, num_blocks, num_columns)?;

        Ok(Self {
            mmap,
            blocks,
            data_start,
            block_crc,
            num_columns,
            entity: entity.clone(),
            total_rows,
            idx_stats,
            block_cache: crate::pax_backend::pax_block_cache::BlockCache::from_env(),
        })
    }

    /// 表实体定义
    pub fn entity(&self) -> &EntityDef {
        &self.entity
    }

    /// 总行数（idx 求和，O(1) 不触块）
    pub fn total_rows(&self) -> u64 {
        self.total_rows
    }

    /// 块数
    pub fn num_blocks(&self) -> usize {
        self.blocks.len()
    }

    /// idx v2 聚合统计（每列 null/distinct，按实体字段位索引）。
    /// v1 idx / 统计节损坏 → None。
    pub fn idx_column_stats(&self) -> Option<&[IdxColumnStats]> {
        self.idx_stats.as_deref()
    }

    /// 按需读第 i 块（mmap 切片 → read_pax_block_from_slice 解码 → 即弃）。
    /// key_range 过滤：区间与 [lo, hi] 交空的块返回 None（不解压即跳块——v1 剪枝）。
    pub fn read_block(
        &self,
        i: usize,
        key_range: Option<(i64, i64)>,
    ) -> std::io::Result<Option<PaxBlock>> {
        self.read_block_projected(i, key_range, None)
    }

    /// 投影懒解压版 [`Self::read_block`]：`projected: Some(&[col_idx])` 只解
    /// 投影列，非投影列跳帧（空占位列保持列序，`lazy_block_chunk` 按索引
    /// 取列不受影响）。
    ///
    /// 缓存策略（plan37 ④a）：**查不写**——命中时返回的是全列块（投影消费方
    /// 自行收窄）；投影块不进缓存（缓存键只有块号，写投影块会污染后续全列
    /// 读的语义）。
    pub fn read_block_projected(
        &self,
        i: usize,
        key_range: Option<(i64, i64)>,
        projected: Option<&[usize]>,
    ) -> std::io::Result<Option<PaxBlock>> {
        let Some(&(offset, _, kmin, kmax)) = self.blocks.get(i) else {
            return Ok(None); // 越界 = 无此块（迭代器自然终止语义）
        };
        if let Some((lo, hi)) = key_range
            && (kmax < lo || kmin > hi) {
                return Ok(None); // 块 key 区间与查询区间交空——跳过
            }
        let start = offset as usize;
        let end = self
            .blocks
            .get(i + 1)
            .map(|&(next, ..)| next as usize)
            .unwrap_or_else(|| self.block_region_end());
        // 校验体系补课 ⑤（fuzz 实证）：idx 偏移被篡改/损坏时 mmap[start..end]
        // 直接 panic（越界切片）——损坏文件能把进程硬崩。切片前做边界校验，
        // 损坏一律显式 InvalidData，不让 panic 逃出读路径。
        if start > end || end > self.mmap.len() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!(
                    "idx 块偏移越界 {start}..{end}（文件 {} 字节，possible corruption）",
                    self.mmap.len()
                ),
            ));
        }
        // plan37 P0：缓存命中免解压（跨查询/JOIN 重扫热点；键 = 块号——
        // 同一 LazyPaxSource 的块号与 mmap 偏移一一对应，稳定不变）。
        if let Some(cache) = &self.block_cache
            && let Some(hit) = cache.get(i)
        {
            return Ok(Some((*hit).clone()));
        }
        let slice = &self.mmap[start..end];
        let (block, _consumed) = if self.block_crc {
            read_pax_block_v3_parallel(slice, self.num_columns, projected)?
        } else {
            read_pax_block_parallel(slice, self.num_columns, projected)?
        };
        // estimated_size 归零的旧块（未走 register 估算路径）按行×列近似计费
        let mut block = block;
        if block.estimated_size == 0 {
            block.estimated_size = block.row_count * block.columns.len() * 16;
        }
        if let Some(cache) = &self.block_cache
            && projected.is_none() {
                return Ok(Some((*cache.put(i, block)).clone()));
            }
        Ok(Some(block))
    }

    /// 数据区末尾 = 文件尾 - 1（尾部聚类键 TLV 1 字节：0x00 显式无键 / 0x01 有键段）
    fn block_region_end(&self) -> usize {
        self.mmap.len().saturating_sub(1)
    }

    /// 迭代全部块（key_range 剪枝可选）——扫描方的流式消费入口。
    pub fn iter_blocks(
        &self,
        key_range: Option<(i64, i64)>,
    ) -> impl Iterator<Item = std::io::Result<PaxBlock>> + '_ {
        (0..self.blocks.len()).filter_map(move |i| match self.read_block(i, key_range) {
            Ok(Some(b)) => Some(Ok(b)),
            Ok(None) => None,        // 剪枝跳过或越界
            Err(e) => Some(Err(e)), // 真 IO/解码错误必须上抛，不静默吞
        })
    }

    /// 克隆 Arc 产出 owned 块迭代器（plan36 S2 扫描链用）。
    ///
    /// 与 `iter_blocks` 语义一致，但持有 `Arc<Self>` 而非借用——可直接装箱
    /// 跨线程/长生命周期消费（`scan_columns_iter` 返回值）。块解码发生在
    /// `next()` 被调时（真流式：消费方拉一块才解压一块，内存界 = 在飞块）。
    pub fn iter_blocks_owned(
        self: &Arc<Self>,
        key_range: Option<(i64, i64)>,
    ) -> LazyBlockIter {
        LazyBlockIter {
            src: Arc::clone(self),
            next: 0,
            key_range,
        }
    }

    /// 第 i 块的元数据（offset, row_count, key_min, key_max）——分区规划用
    pub fn block_meta(&self, i: usize) -> Option<(u64, u32, i64, i64)> {
        self.blocks.get(i).copied()
    }
}

/// owned 惰性块迭代器（见 [`LazyPaxSource::iter_blocks_owned`]）。
pub struct LazyBlockIter {
    src: Arc<LazyPaxSource>,
    next: usize,
    key_range: Option<(i64, i64)>,
}

impl Iterator for LazyBlockIter {
    type Item = std::io::Result<PaxBlock>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let i = self.next;
            if i >= self.src.num_blocks() {
                return None;
            }
            self.next += 1;
            match self.src.read_block(i, self.key_range) {
                Ok(Some(b)) => return Some(Ok(b)),
                Ok(None) => continue, // 剪枝跳块，看下一块
                Err(e) => return Some(Err(e)), // 真错误上抛，不静默吞
            }
        }
    }
}
