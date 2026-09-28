//! plan37 P0：解压块 LRU 缓存——消 JOIN 重复解压。
//!
//! ## 病灶（plan36 §5 已记录的欠账）
//!
//! lazy 扫描是"解压单块即弃"：多表 JOIN 里 lineitem 被扫多遍时，
//! 同一块（mmap 区间 → 解压 → PaxBlock）每遍都重新解压。SF=0.5 的
//! Q7/8/9 全贴 ~28s 地板、Q15 47s，大头就是重复解压。经典系统
//! （DuckDB/StarRocks）都有未压缩块缓存，我们没有——这一档补上。
//!
//! ## 设计
//!
//! - **缓存层级**：挂在 `LazyPaxSource`（每表一个，Arc 身份跨查询共享）。
//!   缓存键 = 块号（usize），值 = `Arc<PaxBlock>`（解压+解码后的产物，
//!   含列数据）。**同一 key_range 剪枝语义不受影响**：缓存的是"磁盘块
//!   解压产物"，与查询的 key_range 过滤正交（read_block 里剪枝判断在
//!   缓存查找之前，用的是 idx 元数据，不解压）。
//! - **并发**：moka sync LRU——get/insert 无锁快路径，与 next_chunk 的
//!   多分区并发拉取匹配。重复解压窗口（并发首次 miss）无害：插入幂等。
//! - **内存预算**：按块解压后估算大小计费（`PaxBlock::estimated_size`），
//!   容量由 `PKS_BLOCK_CACHE_MB` 环境变量控制（默认 2GB；0 = 关闭）。
//!   这是纯内存增益换磁盘解压 CPU，不进 DataFusion 内存池（那是算子
//!   内存，块缓存是存储层自己的账——与 plan36 S3 池封顶同口径分开记）。
//! - **失效**：stable 块文件不可变（PAX 追加式 + 全量 flush 才换文件），
//!   开库期间无失效；重开库 = 新 LazyPaxSource = 新缓存实例，天然失效。
//!   delta 覆盖排除仍在 lazy_block_chunk 层做（每查询动态算），与缓存无关。
//!
//! ## 语义保证
//!
//! 缓存命中块与现场解压块产物完全一致（同一 read_block 路径产出），
//! tests/pax_lazy_tests.rs 的差分测试（缓存开/关逐列一致）锁定。

use std::sync::Arc;

use moka::sync::Cache as MokaCache;

use crate::pax_backend::pax_blocks::PaxBlock;

/// 每表一个的解压块缓存（LRU，按估算字节数计费）。
pub struct BlockCache {
    /// BATCH-15 十三期：键 = (块号, 投影列集指纷)。
    /// 投影指纹 = 列号升序 FNV-1a；全列读（projected=None）
    /// 用 u64::MAX 占位。原键仅 usize 块号且只在
    /// projected.is_none() 时查/存——DF 扫描总是带投影，
    /// 导致 cache_hits 恒 0（TPC-H 22 题 147 万帧全裸解；
    /// 投影读出的 PaxBlock 列集即投影子集，
    /// 绑定指纹即可安全复用（同投影重扫免解码）。
    inner: MokaCache<(usize, u64), Arc<PaxBlock>>,
}

/// 默认预算 2GB——覆盖 SF=0.5 lineitem 全量解压块（~1.2GB）有余量，
/// 又不至于挤占查询算子内存（本机白天 26GB 可用口径）。
const DEFAULT_BUDGET_MB: usize = 2048;

impl BlockCache {
    /// 按环境变量预算建缓存（`PKS_BLOCK_CACHE_MB`，0 = 禁用返回 None）。
    pub fn from_env() -> Option<Self> {
        let mb = std::env::var("PKS_BLOCK_CACHE_MB")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(DEFAULT_BUDGET_MB);
        if mb == 0 {
            return None;
        }
        Some(Self::with_budget_mb(mb))
    }

    pub fn with_budget_mb(mb: usize) -> Self {
        Self {
            inner: MokaCache::builder()
                // moka 0.12 weigher 口径是 u32；单块估算不会超 u32
                // （8192 行 × 列数 × 16B，千列也只是 ~GB/千 级），saturate 防御。
                .max_capacity((mb as u64 * 1024 * 1024).min(u32::MAX as u64))
                .weigher(|_k, v: &Arc<PaxBlock>| {
                    (v.estimated_size as u64).min(u32::MAX as u64) as u32
                })
                .build(),
        }
    }

    pub fn get(&self, block_idx: usize, proj_sig: u64) -> Option<Arc<PaxBlock>> {
        self.inner.get(&(block_idx, proj_sig))
    }

    pub fn put(&self, block_idx: usize, proj_sig: u64, block: PaxBlock) -> Arc<PaxBlock> {
        let arc = Arc::new(block);
        self.inner.insert((block_idx, proj_sig), Arc::clone(&arc));
        arc
    }

    /// 投影列集→指纹（列号升序即调用方已升序，
    /// 保持原序即投影语义）。FNV-1a 再散列号
    /// + 表列数上限，列号 < 列数 不同投影指纹必不同。
    pub fn proj_signature(projected: Option<&[usize]>, num_columns: usize) -> u64 {
        let Some(cols) = projected else {
            return u64::MAX; // 全列占位
        };
        let mut h: u64 = 0xcbf29ce484222325;
        for &c in cols {
            h ^= (c as u64).min(num_columns as u64) ^ 0x9e3779b97f4a7c15;
            h = h.wrapping_mul(0x100000001b3);
        }
        h ^ (num_columns as u64)
    }

    pub fn entry_count(&self) -> u64 {
        self.inner.entry_count()
    }
}
