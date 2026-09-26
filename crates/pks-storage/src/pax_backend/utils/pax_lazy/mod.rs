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
// ===== 模块拆分（2026-09-26，自原 714 行单文件按层拆出）=====
// LazyPaxSource（惰性块源：open/seek/read/统计）
mod lazy_source;
// LazyBlockIter 迭代器
mod lazy_iter;

pub use lazy_iter::*;
pub use lazy_source::*;

#[cfg(test)]
mod coverage_tests;
#[cfg(test)]
mod bloom_prune_tests;
