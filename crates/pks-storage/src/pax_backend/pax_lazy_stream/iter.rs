//! LazyChunkIter（自 pax_lazy_stream.rs 1:1 下沉）：Iterator 实现。

//! plan37 优化：lazy 扫描的并行解码流。
//!
//! 旧 Streaming 路径把块迭代器包在 `Mutex` 里，`next()`（含解压 + 解码）
//! 在锁内执行——DataFusion 的 N 个分区并发取块时，解码实际被串行化：
//! SF=0.5 lineitem 29,297 块 × ~0.75ms/块 ≈ 22s/查询（Q1/Q6/Q10 全栽；
//! eager 同块转换仅 ~0.045ms/块，16-20 倍差实锤锁内解码）。
//!
//! 本模块以 `AtomicUsize` 游标 + 批量 rayon 并行解码替代：各分区每次
//! `fetch_add` 领取一个 batch（默认 8 块），batch 内块级并行解压+转换，
//! 解码墙钟 ÷ (分区数 × batch_size)。
//!
//! 余量缓冲（batch 解码产出 > 消费节奏的部分）存在**流自身**的
//! `Mutex<VecDeque>` 里——锁只护 push/pop（指针移动级临界区），解码在锁外
//! rayon 并行（与被证伪的"锁内解码"模型①不是一回事）。此前把余量放在
//! 线程 TLS 的方案有两个正确性漏洞（2026-08-28 归因，SF=3/SF=100 复现）：
//! ①消费方中途放弃后 TLS 残留旧流 chunks，同线程新流实例会 pop 到**别的表**
//! 的数据——列名全 miss → 全 null 列 → "non-nullable contains null" 批量炸；
//! ②即便加流身份 tag 门，tokio 同线程**两个活流**交错调度时（task 让出线程、
//! 另一 task 接管）tag 门会丢弃暂停流的余量，而游标已越过 → 静默丢块。
//! 归属在流自身则两种情形都不存在，死流随 Drop 自动回收。
//!
//! 语义与旧路径完全一致：同一 `LazyPaxSource::read_block`（key_range 剪枝）
//! 以及 `lazy_block_chunk`（delta 覆盖排除 + gather 转换器），差分测试
//! （tests/pax_lazy_tests.rs）锁定两路径产物逐列一致。

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use rayon::prelude::*;

use pks_common::entity::EntityDef;
use pks_common::error::{PksError, PksResult};
use pks_common::storage_backend::ColumnarChunk;
use pks_common::storage_backend::NullMask as NullMaskAlias;
use crate::pax_backend::pax_table_scan::lazy_block_chunk;
use crate::pax_backend::utils::pax_lazy::LazyPaxSource;
use super::stream::LazyChunkIter;

impl Iterator for LazyChunkIter {
    type Item = PksResult<ColumnarChunk>;

    fn next(&mut self) -> Option<Self::Item> {
        self.0.next_chunk()
    }
}
