use super::*;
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
        // SAFETY: `file` 以只读方式打开，`mmap` 持有该 `File` 句柄，在 `mmap` 存活期间
        // `file` 不会被 drop；本函数不会写/截断底层文件，映射内容保持稳定，无 UB。
        let mmap = unsafe { Mmap::map(&file)? };
        let data = &mmap[..];

        // header：magic(4) + version(4) + num_blocks(4) + num_columns(4) + block_size(4) + reserved(12)
        if data.len() < 32 || data.get(0..4) != Some(b"PAX1") {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                pks_common::i18n::msg("lazy: invalid PAX magic", &[]),
            ));
        }
        let num_columns = u32::from_le_bytes(
            data.get(12..16)
                .and_then(|s| s.try_into().ok())
                .ok_or_else(|| {
                    std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        pks_common::i18n::msg("lazy: truncated num_columns", &[]),
                    )
                })?,
        ) as usize;
        let num_blocks =
            u32::from_le_bytes(data.get(8..12).and_then(|s| s.try_into().ok()).ok_or_else(
                || {
                    std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        pks_common::i18n::msg("lazy: truncated num_blocks", &[]),
                    )
                },
            )?) as usize;
        let version =
            u32::from_le_bytes(data.get(4..8).and_then(|s| s.try_into().ok()).ok_or_else(
                || std::io::Error::new(std::io::ErrorKind::UnexpectedEof, pks_common::i18n::msg("lazy: truncated version", &[])),
            )?);
        let format_v5 = version == 5;

        // 跳过字段名表（与 load_table_from_file 同款遍历——校验长度防越界）。
        // v5 头 40B（v1.12 F1：version 分流前只能保证 32B——预读后扩读）
        let mut pos = if format_v5 {
            if data.len() < 40 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    pks_common::i18n::msg("lazy: v5 header truncated (40B required)", &[]),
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
                    pks_common::i18n::msg("lazy: truncated field-name length", &[]),
                ));
            }
            let name_len = u32::from_le_bytes(
                data.get(pos..pos + 4)
                    .and_then(|s| s.try_into().ok())
                    .ok_or_else(|| {
                        std::io::Error::new(
                            std::io::ErrorKind::UnexpectedEof,
                            pks_common::i18n::msg("lazy: truncated field-name length", &[]),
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
                format!(
                    "lazy: sidecar index missing {} (must be produced by PaxStreamTableWriter)",
                    idx_path.display()
                ),
            )
        })?;
        if blocks.len() != num_blocks {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                pks_common::i18n::msg(
                    "lazy: idx block count {0} mismatches file header {1}",
                    &[&blocks.len().to_string(), &num_blocks.to_string()],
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
            && (kmax < lo || kmin > hi)
        {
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
                pks_common::i18n::msg(
                    "idx block offset out of bounds {0}..{1} (file {2} bytes, possible corruption)",
                    &[
                        &start.to_string(),
                        &end.to_string(),
                        &self.mmap.len().to_string(),
                    ],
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
            crate::pax_backend::utils::pax_io_v5::read_pax_block_v5_frame_cached(
                slice,
                self.num_columns,
                projected,
                i,
                self.frame_cache.as_ref(),
            )?
        } else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                pks_common::i18n::msg(
                    "lazy: PAX version <5 retired from production read path (120/120 migrated, plan46 §4.6)",
                    &[],
                ),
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
            Ok(None) => None,       // 剪枝跳过或越界
            Err(e) => Some(Err(e)), // 真 IO/解码错误必须上抛，不静默吞
        })
    }

    /// 克隆 Arc 产出 owned 块迭代器（plan36 S2 扫描链用）。
    ///
    /// 与 `iter_blocks` 语义一致，但持有 `Arc<Self>` 而非借用——可直接装箱
    /// 跨线程/长生命周期消费（`scan_columns_iter` 返回值）。块解码发生在
    /// `next()` 被调时（真流式：消费方拉一块才解压一块，内存界 = 在飞块）。
    pub fn iter_blocks_owned(self: &Arc<Self>, key_range: Option<(i64, i64)>) -> LazyBlockIter {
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
