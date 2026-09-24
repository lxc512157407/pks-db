//! v5 列帧解码缓存（BATCH-15 十四期刀②）
//!
//! 问题：投影感知块缓存（十三期）缓存整个解压 PaxBlock，宽投影
//! （Q1/Q6/Q17/Q19/Q21）解压驻留估算 8192 行 × 8 列 × 16B ≈ 1MB/块，
//! 5860 块 ≈ 5.8GB 单投影即超默认 2GB 预算（6GB 实测反慢 10%），
//! LRU 自踢 → cache_hits 恒 0。
//!
//! 本层缓存**解码产物列帧**而非整块：键 `(块号, 列号)`，值
//! `Arc<ColumnBlock>`。收益几何：
//! - 粒度从"块×投影"细化到"块×列"——不同投影共享同列条目
//!   （Q1 的 l_shipdate 与 Q15 的 l_shipdate 是同一条缓存）；
//! - 解码产物 TypedColumn 内部全 Arc（types.rs:17），命中 clone
//!   即指针拷贝；
//! - 权重按列帧实际解码体积（values 字节数）估算，远小于整块
//!   驻留（无跨列放大），同预算下条目数高一个量级。
//!
//! 语义边界：与十三期块缓存同构——只对**无 pending 的已解码列帧**
//! 生效（read_column_block_v5_from_slice 产物天然满足）；keys/deleted
//! 仍走整块路径（小头，块缓存覆盖）。
//!
//! 预算：`PKS_FRAME_CACHE_MB`（默认 1024，0=关闭）。与块缓存独立
//! 计量（FRAME_CACHE_* 计数器），bench 报告可分别观测。

use crate::columnar_store::ColumnBlock;
use moka::sync::Cache as MokaCache;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

static FRAME_CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static FRAME_CACHE_MISSES: AtomicU64 = AtomicU64::new(0);
static FRAME_CACHE_PUTS: AtomicU64 = AtomicU64::new(0);

const DEFAULT_FRAME_BUDGET_MB: usize = 1024;

pub struct FrameCache {
    inner: MokaCache<(usize, usize), Arc<ColumnBlock>>,
}

impl FrameCache {
    /// `PKS_FRAME_CACHE_MB`，0 = None（关闭）
    pub fn from_env() -> Option<Self> {
        let mb = std::env::var("PKS_FRAME_CACHE_MB")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(DEFAULT_FRAME_BUDGET_MB);
        if mb == 0 {
            return None;
        }
        Some(Self::with_budget_mb(mb))
    }

    pub fn with_budget_mb(mb: usize) -> Self {
        Self {
            inner: MokaCache::builder()
                .max_capacity(mb as u64 * 1024 * 1024)
                .weigher(|_k, v: &Arc<ColumnBlock>| {
                    // 列帧权重 = typed 数据字节数（u32 饱和；ZoneMap 等元数据
                    // 几十字节忽略不计）。对 FORBP 帧是解压后宽度（8192×8B
                    // = 64KB 级），对 FSST 扁平符号表是字节总量。
                    (v.estimated_bytes() as u64).min(u32::MAX as u64) as u32
                })
                .build(),
        }
    }

    pub fn get(&self, block_idx: usize, col_idx: usize) -> Option<Arc<ColumnBlock>> {
        let hit = self.inner.get(&(block_idx, col_idx));
        if hit.is_some() {
            FRAME_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
        } else {
            FRAME_CACHE_MISSES.fetch_add(1, Ordering::Relaxed);
        }
        hit
    }

    pub fn put(&self, block_idx: usize, col_idx: usize, col: ColumnBlock) -> Arc<ColumnBlock> {
        FRAME_CACHE_PUTS.fetch_add(1, Ordering::Relaxed);
        let arc = Arc::new(col);
        self.inner.insert((block_idx, col_idx), Arc::clone(&arc));
        arc
    }

    pub fn entry_count(&self) -> u64 {
        self.inner.entry_count()
    }
}

/// (hits, misses, puts) 快照——bench 报告用
pub fn frame_cache_snapshot() -> (u64, u64, u64) {
    (
        FRAME_CACHE_HITS.load(Ordering::Relaxed),
        FRAME_CACHE_MISSES.load(Ordering::Relaxed),
        FRAME_CACHE_PUTS.load(Ordering::Relaxed),
    )
}
