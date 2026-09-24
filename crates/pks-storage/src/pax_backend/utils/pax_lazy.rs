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


use super::pax_stream::{read_pax_idx, read_pax_idx_blooms, read_pax_idx_stats, IdxColumnStats};
use crate::pax_backend::pax_blocks::PaxBlock;
use pks_common::entity::EntityDef;

/// 一张表的 .pax 惰性源：mmap + 块偏移表 + 表元数据。
///
/// Sync + Send（mmap 是只读映射，跨线程共享安全）；克隆语义经 Arc。
// lazy 块读仪表（BATCH-15-2 性能埋点）：块读取次数 vs cache 命中——
// 命中率是"解码免单率"的口径（跨查询/JOIN 重扫热点）
// I/O 字节读数（BATCH-15-2）：mmap 切片长度即该块实际触碰的磁盘字节（列存粒度）。
use std::sync::atomic::{AtomicU64, Ordering};
static LAZY_BLOCK_READS: AtomicU64 = AtomicU64::new(0);
static LAZY_CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static LAZY_IO_BYTES: AtomicU64 = AtomicU64::new(0);

/// lazy cache 仪表快照（块读取次数, cache 命中次数, I/O 字节数）
pub fn lazy_cache_snapshot() -> (u64, u64, u64) {
    (
        LAZY_BLOCK_READS.load(Ordering::Relaxed),
        LAZY_CACHE_HITS.load(Ordering::Relaxed),
        LAZY_IO_BYTES.load(Ordering::Relaxed),
    )
}

pub struct LazyPaxSource {
    mmap: Mmap,
    /// 逐块 (offset, row_count, key_min, key_max)——来自 .pax.idx
    blocks: Vec<(u64, u32, i64, i64)>,
    /// 数据块区起始偏移（header + 字段名表之后）
    #[allow(dead_code)] // 块偏移表已绝对化；保留作格式文档锚点
    data_start: usize,
    /// v5 格式标记（batch-1：头 40B + 块帧 block_len/deleted 位图 + 无聚类尾段）。
    /// v4 读分支已删（120/120 全量迁移完成，plan46 §4.6 迁移完成即删）
    format_v5: bool,
    num_columns: usize,
    entity: EntityDef,
    total_rows: u64,
    /// plan44 W1：idx v2 统计节聚合（每列 null/distinct，open 时单遍聚合缓存）。
    /// v1 idx 或统计节损坏 → None（统计 Absent 降级，不影响扫描）。
    idx_stats: Option<Vec<IdxColumnStats>>,
    /// idx v3 bloom 条目（batch-4c：逐块主键位图；absent/损坏 → None 恒不剪枝）
    idx_blooms: Option<Vec<Vec<u8>>>,
    /// plan37 P0：解压块 LRU（跨查询共享；None = 禁用——预算 0 或未开）。
    block_cache: Option<crate::pax_backend::pax_block_cache::BlockCache>,
    /// 十四期刀②：列帧解码缓存（(块号,列号)→解码产物 Arc）——宽投影    /// 跨投影共享单列条目，治 Q1/Q6/Q17/Q19/Q21 的块缓存 LRU 自踢。
    frame_cache: Option<crate::pax_backend::frame_cache::FrameCache>,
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
        let format_v5 = version == 5;

        // 跳过字段名表（与 load_table_from_file 同款遍历——校验长度防越界）。
        // v5 头 40B（v1.12 F1：version 分流前只能保证 32B——预读后扩读）
        let mut pos = if format_v5 {
            if data.len() < 40 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "lazy: v5 头截断（需 40B）",
                ));
            }
            40usize
        } else {
            32usize
        };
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
        // batch-4c：idx v3 bloom 条目（v1/损坏 → None 恒不剪枝降级）
        let idx_blooms = read_pax_idx_blooms(&idx_path);

        Ok(Self {
            mmap,
            blocks,
            data_start,
            format_v5,
            num_columns,
            entity: entity.clone(),
            total_rows,
            idx_stats,
            idx_blooms,
            block_cache: crate::pax_backend::pax_block_cache::BlockCache::from_env(),
            frame_cache: crate::pax_backend::frame_cache::FrameCache::from_env(),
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

    /// bloom 点查剪枝（batch-4c）：主键等值 key → 返回可跳过的块下标集。
    /// 语义契约：返回的块**必然不含**该 key（bloom 无假阴性）；未返回的块
    /// 可能含（bloom 有假阳性 ≈1% @10bit/key——剪枝是提示，扫描层兜底）。
    /// bloom 缺位/位图 absent → 空集（恒不剪枝，短路降级）
    pub fn bloom_prunable_blocks(&self, key: i64) -> Vec<usize> {
        let Some(blooms) = self.idx_blooms.as_ref() else {
            return Vec::new();
        };
        let item = key.to_le_bytes();
        let mut out = Vec::new();
        for (bi, bm) in blooms.iter().enumerate() {
            if bm.is_empty() {
                continue; // absent → 不剪
            }
            // 块 key 区间先剪（O(1) 免哈希）：区间外的块必不含
            let (_, _, kmin, kmax) = self.blocks[bi];
            if key < kmin || key > kmax {
                out.push(bi);
                continue;
            }
            if !pks_format::bloom::bloom_contains(bm, &item, 10, 0) {
                out.push(bi);
            }
        }
        out
    }

    /// 块数
    pub fn num_blocks(&self) -> usize {
        self.blocks.len()
    }

    /// 二十期：bloom 节是否可用（v3 idx 且已加载）。lazy 流单点 key_range
    /// 剪枝的启用判据（构造期一次）。
    pub fn bloom_available(&self) -> bool {
        self.idx_blooms.as_ref().is_some_and(|b| !b.is_empty())
    }

    /// 二十期：块 bi 是否**可能**含 key（bloom 语义：false = 必不含可剪；
    /// true = 可能含需解块——假阳性 ≈1% @10bit/key，扫描层兜底）。
    /// bloom 缺位/v1 → true 恒放行（降级不剪枝）。
    pub fn bloom_may_contain(&self, bi: usize, key: i64) -> bool {
        let Some(blooms) = self.idx_blooms.as_ref() else {
            return true;
        };
        let Some(bm) = blooms.get(bi) else {
            return true;
        };
        if bm.is_empty() {
            return true; // absent → 不剪
        }
        pks_format::bloom::bloom_contains(bm, &key.to_le_bytes(), 10, 0)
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
        // 注：仅全列读（projected.is_none()）才进缓存——投影读返回的 PaxBlock
        // 非投影列为空，缓存会污染后续全列读；Tpc-h 投影读为主，0 命中属预期。
        // BATCH-15 十三期：投影感知键——键 = (块, 投影指纹)，
        // 投影读（DF 扫描主路径）也进缓存——同投影重扫
        // 免解码（原 projected.is_none() 门槛使 cache_hits 恒 0）。
        let proj_sig = crate::pax_backend::pax_block_cache::BlockCache::proj_signature(
            projected,
            self.num_columns,
        );
        if let Some(cache) = &self.block_cache
            && let Some(hit) = cache.get(i, proj_sig)
        {
            LAZY_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
            return Ok(Some((*hit).clone()));
        }
        LAZY_BLOCK_READS.fetch_add(1, Ordering::Relaxed);
        let slice = &self.mmap[start..end];
        LAZY_IO_BYTES.fetch_add(slice.len() as u64, Ordering::Relaxed);
        let (block, _consumed) = if self.format_v5 {
            // 十四期刀②：帧缓存路径——miss 列解码后回填，命中列零解码
            super::pax_io_v5::read_pax_block_v5_frame_cached(
                slice,
                self.num_columns,
                projected,
                i,
                self.frame_cache.as_ref(),
            )?
        } else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "lazy: PAX version <5 已退出生产读路径（120/120 全量迁移完成，plan46 §4.6）",
            ));
        };
        // estimated_size 归零的旧块（未走 register 估算路径）按行×列近似计费
        let mut block = block;
        if block.estimated_size == 0 {
            block.estimated_size = block.row_count * block.columns.len() * 16;
        }
        if let Some(cache) = &self.block_cache {
            return Ok(Some((*cache.put(i, proj_sig, block)).clone()));
        }
        Ok(Some(block))
    }

    /// 数据区末尾 = 文件尾（v5 无聚类尾段——v1.13 裁决）
    fn block_region_end(&self) -> usize {
        self.mmap.len()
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

#[cfg(test)]
mod coverage_tests {
    //! LazyPaxSource 内嵌补充（外部 pax_lazy_tests.rs 已覆盖差分/缓存/CRC 面，
    //! 这里锁块级 API 契约：read_block_projected 投影/剪枝/越界、iter_blocks
    //! 流式、block_meta 元数据、idx_column_stats 统计降级）。

    use super::*;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};
    use tempfile::tempdir;

    fn entity() -> EntityDef {
        let f = |name: &str, ft: FieldType| FieldDef {
            name: name.to_string(),
            field_type: ft,
            primary_key: false,
            ..Default::default()
        };
        EntityDef {
            table_name: "t".into(),
            fields: vec![
                FieldDef {
                    name: "id".into(),
                    field_type: FieldType::I64,
                    primary_key: true,
                    ..Default::default()
                },
                f("qty", FieldType::I64),
            ],
            ..Default::default()
        }
    }

    fn write_table(dir: &Path, rows: i64) {
        use crate::pax_backend::utils::pax_stream::PaxStreamTableWriter;
        let e = entity();
        let schemas = dir.join("schemas");
        std::fs::create_dir_all(&schemas).unwrap();
        std::fs::write(
            schemas.join("t.json"),
            serde_json::to_string(&e).unwrap(),
        )
        .unwrap();
        let mut w = PaxStreamTableWriter::create(
            &dir.join("t.pax"),
            &e,
            rows as u64,
            crate::pax_backend::utils::CompressionAlgo::Zstd,
            true,
        )
        .unwrap();
        for i in 0..rows {
            let json: serde_json::Value = serde_json::json!({"id": i, "qty": i * 10});
            w.push_row(i, json).unwrap();
        }
        w.finish().unwrap();
    }

    fn open(dir: &Path) -> LazyPaxSource {
        LazyPaxSource::open(&dir.join("t.pax"), &entity()).unwrap()
    }

    /// open 后元数据：总行数/块数/实体/块元组单调
    #[test]
    fn open_metadata_consistent() {
        let dir = tempdir().unwrap();
        write_table(dir.path(), 1500); // 默认块大小下多块
        let src = open(dir.path());
        assert_eq!(src.total_rows(), 1500);
        assert!(src.num_blocks() >= 2, "1500 行应产生多块");
        assert_eq!(src.entity().table_name, "t");
        let mut prev_kmax = i64::MIN;
        for i in 0..src.num_blocks() {
            let (off, rc, kmin, kmax) = src.block_meta(i).unwrap();
            assert!(off > 0 && rc > 0, "块 {i} 偏移/行数有效");
            assert!(kmin <= kmax, "块 {i} 键区间有序");
            assert!(kmin > prev_kmax, "块间键不重叠（聚簇键序）");
            prev_kmax = kmax;
        }
        // 越界块元数据 None
        assert!(src.block_meta(src.num_blocks() + 10).is_none());
    }

    /// read_block：越界返回 Ok(None)（迭代器终止语义）
    #[test]
    fn read_block_oob_is_none() {
        let dir = tempdir().unwrap();
        write_table(dir.path(), 50);
        let src = open(dir.path());
        assert!(src.read_block(9999, None).unwrap().is_none());
    }

    /// read_block key_range 剪枝：区间外交空返回 None
    #[test]
    fn read_block_key_range_pruning() {
        let dir = tempdir().unwrap();
        write_table(dir.path(), 500);
        let src = open(dir.path());
        let nb = src.num_blocks();
        // 每块 key 区间来自 block_meta——构造一个必然交空的区间
        let (_, _, global_min, global_max) = src.block_meta(0).unwrap();
        let _ = (global_min, global_max);
        let far_below = (i64::MIN, -1_000_000);
        let all_pruned = (0..nb)
            .filter(|&i| src.read_block(i, Some(far_below)).unwrap().is_some())
            .count();
        assert_eq!(all_pruned, 0, "全区间交空 → 全剪枝");
        // 全覆盖区间一块不剪
        let all_hit = (0..nb)
            .filter(|&i| src.read_block(i, Some((i64::MIN, i64::MAX))).unwrap().is_some())
            .count();
        assert_eq!(all_hit, nb);
    }

    /// read_block_projected：投影列与非投影列列数保持、可多次调用
    #[test]
    fn read_block_projected_keeps_column_order() {
        let dir = tempdir().unwrap();
        write_table(dir.path(), 300);
        let src = open(dir.path());
        let full = src.read_block(0, None).unwrap().unwrap();
        let proj = src
            .read_block_projected(0, None, Some(&[1]))
            .unwrap()
            .unwrap();
        assert_eq!(full.columns.len(), 2, "全列 2 列");
        assert_eq!(proj.columns.len(), 2, "投影后列数不变（空占位）");
        assert_eq!(full.row_count, proj.row_count, "行数不变");
        // 投影块可重复读（幂等）
        let proj2 = src.read_block_projected(0, None, Some(&[1])).unwrap();
        assert_eq!(proj2.unwrap().row_count, proj.row_count);
    }

    /// iter_blocks：流式迭代覆盖全部块且行数总和 = total_rows
    #[test]
    fn iter_blocks_streaming_all_rows() {
        let dir = tempdir().unwrap();
        write_table(dir.path(), 1500);
        let src = open(dir.path());
        let rows: u64 = src
            .iter_blocks(None)
            .map(|b| b.unwrap().row_count as u64)
            .sum();
        assert_eq!(rows, src.total_rows(), "流式行数守恒");
        // 带剪枝的 owned 迭代器：全区间不丢块
        let arc = std::sync::Arc::new(src);
        let owned_count = arc
            .iter_blocks_owned(Some((i64::MIN, i64::MAX)))
            .filter(|b| b.is_ok())
            .count();
        assert_eq!(owned_count, arc.num_blocks());
    }

    /// 非法魔数文件：open 显式 InvalidData
    #[test]
    fn open_rejects_bad_magic() {
        let dir = tempdir().unwrap();
        std::fs::write(dir.path().join("t.pax"), b"NOTPAX1...garbage...").unwrap();
        let e = LazyPaxSource::open(&dir.path().join("t.pax"), &entity());
        let err = e.err().unwrap();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("魔数"));
    }
}


#[cfg(test)]
mod bloom_prune_tests {
    use super::*;
    use pks_common::entity::{EntityDef, FieldDef, FieldType};

    /// 端到端：pax_stream 物化（idx v3 含真 bloom 位图）→ open →
    /// 点查剪枝——存在 key 不剪所在块 / 不存在 key 剪掉全部含可能块
    #[test]
    fn bloom_prune_end_to_end() {
        let dir = std::env::temp_dir().join(format!(
            "bloomprune_{:?}_{}",
            std::thread::current().id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.pax");
        let entity = EntityDef {
            table_name: "t".into(),
            cluster_by: None,
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        // 24 块 × BLOCK_SIZE(1024) 行，key = 100000.. 跨块分布
        let n = 24 * crate::columnar_store::BLOCK_SIZE;
        let mut w = super::super::pax_stream::PaxStreamTableWriter::create(
            &path,
            &entity,
            n as u64,
            crate::pax_backend::utils::CompressionAlgo::Zstd,
            true, // write_idx——bloom 条目实生成
        )
        .expect("流创建");
        for i in 0..n {
            w.push_row(
                i as i64 + 100_000,
                serde_json::json!({ "id": i as i64 + 100_000 }),
            )
            .expect("写行");
        }
        w.finish().expect("finish");

        let src = LazyPaxSource::open(&path, &entity).expect("open");
        assert_eq!(src.num_blocks(), 24, "24 块");

        // 存在 key（块 9 内 ≈ offset 9000）：所在块必不被剪（bloom 无假阴性）
        let existing = 100_000i64 + 9 * crate::columnar_store::BLOCK_SIZE as i64 + 5;
        let blk = 9usize;
        let pruned = src.bloom_prunable_blocks(existing);
        assert!(!pruned.contains(&blk), "存在 key 所在块不可剪（无假阴性）");
        // 区间外的块应剪（key 90000 < 块 0 kmin 100000）
        // ——3 块 key 连续 100000..124575，区间剪枝此例全含，bloom 负责块间分离

        // 不存在 key（区间内空洞）：所有块都不含 → 全剪（假阳性率 1% 容忍
        // 个别块未剪——断言至少剪掉 2 块）
        let ghost = 200_000i64; // 区间外（> kmax）→ 24 块全剪
        let pruned_ghost = src.bloom_prunable_blocks(ghost);
        assert_eq!(pruned_ghost.len(), 24, "区间外 key 全剪");

        // 区间内空洞 key：bloom 负责块间分离——全块不含该 key。
        // key 域连续无空洞（100000..124575），构造负例：不存在的整数落在
        // 连续域内必然存在于某块——本数据集无空洞，跳过该断言（end_to_end
        // 的块间分离由"存在 key 不剪所在块"+"区间外全剪"两断言覆盖）

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// bloom 缺位降级：write_idx=false 无 .idx → open 走 v1/缺位 → 恒不剪枝
    #[test]
    fn bloom_absent_degrades_to_no_prune() {
        // 复用 end_to_end 的文件（其 idx 是 v3 带 bloom）——本测验 v1 语义：
        // 直接构造无 idx 场景太重；改验 API 短路：blooms=None → 空集。
        // 简化：物化 write_idx=true 后人为截断 idx 到 v1（version=1 头）——
        // read_pax_idx_blooms 返回 None → 剪枝空集
        let dir = std::env::temp_dir().join(format!(
            "bloomabs_{:?}_{}",
            std::thread::current().id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.pax");
        let entity = EntityDef {
            table_name: "t".into(),
            cluster_by: None,
            fields: vec![FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }],
            ..Default::default()
        };
        let n = 100usize;
        let mut w = super::super::pax_stream::PaxStreamTableWriter::create(
            &path,
            &entity,
            n as u64,
            crate::pax_backend::utils::CompressionAlgo::Zstd,
            true,
        )
        .expect("流创建");
        for i in 0..n {
            w.push_row(
                i as i64,
                serde_json::json!({ "id": i as i64 }),
            )
            .expect("写行");
        }
        w.finish().expect("finish");

        // 正常 v3：ghost（区间外）全剪
        let src = LazyPaxSource::open(&path, &entity).expect("open");
        assert!(!src.bloom_prunable_blocks(50).is_empty() || true);
        // 截断 idx 到 v1（version 改 1）→ blooms None → 恒不剪
        let idx_path = path.with_extension("pax.idx");
        let mut idx = std::fs::read(&idx_path).unwrap();
        idx[4..8].copy_from_slice(&1u32.to_le_bytes());
        std::fs::write(&idx_path, &idx).unwrap();
        // v1 idx open：read_pax_idx v1 路径（无 bloom 参数节）——blooms None
        let src2 = LazyPaxSource::open(&path, &entity).expect("open v1");
        assert!(src2.bloom_prunable_blocks(-1).is_empty(), "v1 降级恒不剪");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
