//! plan37 优化：lazy 扫描的并行解码流。
//!
//! 旧 Streaming 路径把块迭代器包在 `Mutex` 里，`next()`（含解压 + 解码）
//! 在锁内执行——DataFusion 的 N 个分区并发取块时，解码实际被串行化：
//! SF=0.5 lineitem 29,297 块 × ~0.75ms/块 ≈ 22s/查询（Q1/Q6/Q10 全栽；
//! eager 同块转换仅 ~0.045ms/块，16-20 倍差实锤锁内解码）。
//!
//! 本模块以 `AtomicUsize` 游标 + 无锁 `next_chunk()` 替代：各分区独立
//! `fetch_add` 取块号、并行解码同一只读 mmap，解码墙钟 ÷ 分区数。
//!
//! 语义与旧路径完全一致：同一 `LazyPaxSource::read_block`（key_range 剪枝）
//! + `lazy_block_chunk`（delta 覆盖排除 + gather 转换器），差分测试
//! （tests/pax_lazy_tests.rs）锁定两路径产物逐列一致。

use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use pks_common::entity::EntityDef;
use pks_common::error::{PksError, PksResult};
use pks_common::storage_backend::ColumnarChunk;
use crate::pax_backend::pax_table_scan::lazy_block_chunk;
use crate::pax_backend::utils::pax_lazy::LazyPaxSource;

/// 一张 lazy 表的并行块扫描流：块游标原子推进，解码在锁外并行。
pub struct LazyChunkStream {
    src: Arc<LazyPaxSource>,
    block_cursor: AtomicUsize,
    key_range: Option<(i64, i64)>,
    entity: EntityDef,
    fields: Vec<String>,
    delta_keys: Arc<HashSet<i64>>,
    /// delta 尾块（开库后写入的行）：顺序消费，与旧路径 `.chain(delta_tail)` 同语义
    tail: Vec<Mutex<Option<ColumnarChunk>>>,
    tail_cursor: AtomicUsize,
    /// 尾块行数合计（构造时快照——`next_tail` 会 take 走 chunk，统计口径需先留底）
    tail_rows: u64,
    table: String,
}

impl LazyChunkStream {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        src: Arc<LazyPaxSource>,
        key_range: Option<(i64, i64)>,
        entity: EntityDef,
        fields: Vec<String>,
        delta_keys: HashSet<i64>,
        tail: Vec<ColumnarChunk>,
        table: String,
    ) -> Self {
        let tail_rows = tail.iter().map(|c| c.num_rows() as u64).sum();
        Self {
            src,
            block_cursor: AtomicUsize::new(0),
            key_range,
            entity,
            fields,
            delta_keys: Arc::new(delta_keys),
            tail: tail.into_iter().map(|c| Mutex::new(Some(c))).collect(),
            tail_cursor: AtomicUsize::new(0),
            tail_rows,
            table,
        }
    }

    /// stable 块数（不含 delta 尾块）——分区规划口径与旧路径一致
    pub fn total_blocks(&self) -> usize {
        self.src.num_blocks()
    }

    /// 分区数 = 块数 + 尾块数（并行度上限，与旧路径同口径）
    pub fn partitions(&self) -> usize {
        self.total_blocks() + self.tail.len()
    }

    /// CBO 统计口径行数：key_range 交叠块的行数和 + 尾块行数（快照）。
    ///
    /// O(块数) 只读 .pax.idx 内存元数据（`block_meta`，免解压）。delta 行级
    /// 排除与交叠块内剪枝会让实际产出更少——这是保守上界，量级正确即可
    /// （用途是 Join 顺序/构建侧等代价决策）。P1：修物理层统计报 Exact(0)
    /// 误导 CBO 的问题（provider 层 `statistics()` 已另报精确 count）。
    pub fn estimated_rows(&self) -> u64 {
        let (lo, hi) = match self.key_range {
            Some((lo, hi)) => (lo, hi),
            None => (i64::MIN, i64::MAX),
        };
        let mut rows = 0u64;
        for i in 0..self.src.num_blocks() {
            if let Some((_, rc, kmin, kmax)) = self.src.block_meta(i)
                && kmax >= lo
                && kmin <= hi
            {
                rows += rc as u64;
            }
        }
        rows + self.tail_rows
    }

    /// 无锁取下一个 chunk：stable 块按需解码（剪枝跳过），耗尽后收 delta 尾块。
    ///
    /// 并发安全：游标 `fetch_add` 原子推进互不相交；mmap 只读共享；
    /// 解码产物各归各线程，无共享可变状态。
    pub fn next_chunk(&self) -> Option<PksResult<ColumnarChunk>> {
        loop {
            let i = self.block_cursor.fetch_add(1, Ordering::Relaxed);
            if i >= self.src.num_blocks() {
                return self.next_tail();
            }
            match self.src.read_block(i, self.key_range) {
                Ok(None) => continue, // 剪枝跳过，看下一块
                Ok(Some(block)) => {
                    // 全部键被 delta 覆盖的块整块跳过（免解压优化；行级排除在
                    // lazy_block_chunk 内做——与旧 filter 闭包同语义）
                    if block.keys.iter().all(|k| self.delta_keys.contains(k)) {
                        continue;
                    }
                    let chunk =
                        lazy_block_chunk(&block, &self.entity, &self.fields, &self.delta_keys);
                    return Some(Ok(chunk));
                }
                Err(e) => {
                    return Some(Err(PksError::IoContext {
                        context: format!("lazy 块读取失败（表 {}）", self.table),
                        source: e,
                    }))
                }
            }
        }
    }

    fn next_tail(&self) -> Option<PksResult<ColumnarChunk>> {
        let t = self.tail_cursor.fetch_add(1, Ordering::Relaxed);
        let slot = self.tail.get(t)?;
        match slot.lock() {
            Ok(mut g) => g.take().map(Ok),
            Err(_) => Some(Err(PksError::Internal(
                "lazy delta 尾块锁中毒".to_string(),
            ))),
        }
    }
}

/// 旧 `scan_columns_iter` 接口的适配器（串行消费同一流，解码逻辑单份）。
pub struct LazyChunkIter(pub Arc<LazyChunkStream>);

impl Iterator for LazyChunkIter {
    type Item = PksResult<ColumnarChunk>;

    fn next(&mut self) -> Option<Self::Item> {
        self.0.next_chunk()
    }
}
