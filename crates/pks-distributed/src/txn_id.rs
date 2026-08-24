//! 全局事务 ID 生成器
//!
//! 遵循 [plans/分布式.md §三-3.4](file:///f:/datachain/pks-db/plans/分布式.md) 全局 txn_id 设计。
//!
//! ## 设计
//!
//! - **分布式模式**：使用 HLC 时钟生成全局唯一 txn_id（去中心化，无需 TSO）
//! - **单机模式**：使用本地 AtomicU64 计数器（现有行为，零开销）
//!
//! ## 编码
//!
//! 分布式 txn_id = `(physical_ts << 20) | (node_id << 12) | (logical & 0xFFF)`
//! - 高 44 位为物理时间戳（微秒级，覆盖 ~203 天）
//! - 中 8 位为节点 ID（最多 256 个节点）
//! - 低 12 位为逻辑计数器（每微秒 4096 次操作）
//!
//! 关键：node_id 分量保证不同节点不会生成相同的 txn_id。

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::hlc::HlcClock;
use super::types::NodeId;

/// 全局 txn_id 生成器
pub struct TxnIdGenerator {
    /// 模式：Some = HLC 分布式模式，None = 本地计数器模式
    hlc: Option<Arc<HlcClock>>,
    /// 节点 ID（分布式模式下用于 txn_id 编码）
    node_id: NodeId,
    /// 本地计数器（单机模式后备）
    counter: AtomicU64,
}

impl TxnIdGenerator {
    /// 创建单机模式生成器（使用本地 AtomicU64 计数器）
    pub fn local() -> Self {
        Self {
            hlc: None,
            node_id: NodeId::new(0),
            counter: AtomicU64::new(1),
        }
    }

    /// 创建分布式模式生成器（使用 HLC 时钟 + node_id 编码）
    pub fn distributed(hlc: Arc<HlcClock>) -> Self {
        let node_id = hlc.node_id();
        Self {
            hlc: Some(hlc),
            node_id,
            counter: AtomicU64::new(1),
        }
    }

    /// 生成下一个 txn_id
    ///
    /// 分布式模式：`(physical_ts << 20) | (node_id << 12) | (logical & 0xFFF)`
    /// 保证不同节点不会生成相同 txn_id（node_id 分量不同）。
    pub fn next_id(&self) -> u64 {
        match &self.hlc {
            Some(hlc) => {
                let ts = hlc.now();
                // 编码：physical_ts(44位) | node_id(8位) | logical(12位)
                (ts.physical_ts << 20) | ((self.node_id.0 & 0xFF) << 12) | (ts.logical & 0xFFF)
            }
            None => self.counter.fetch_add(1, Ordering::SeqCst),
        }
    }

    /// 是否为分布式模式
    pub fn is_distributed(&self) -> bool {
        self.hlc.is_some()
    }
}

impl Default for TxnIdGenerator {
    fn default() -> Self {
        Self::local()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_generator_is_monotonic() {
        let generator = TxnIdGenerator::local();
        let mut prev = generator.next_id();
        for _ in 0..100 {
            let curr = generator.next_id();
            assert!(curr > prev, "本地 txn_id 必须单调递增");
            prev = curr;
        }
    }

    #[test]
    fn distributed_generator_is_monotonic() {
        let hlc = Arc::new(HlcClock::new(NodeId::new(1)));
        let generator = TxnIdGenerator::distributed(hlc);
        let t1 = generator.next_id();
        let t2 = generator.next_id();
        assert!(t2 > t1, "HLC txn_id 必须单调递增");
    }

    #[test]
    fn distributed_ids_are_unique_across_generators() {
        // 两个不同节点使用各自的 HLC → 生成的 txn_id 应唯一
        let hlc1 = Arc::new(HlcClock::new(NodeId::new(1)));
        let hlc2 = Arc::new(HlcClock::new(NodeId::new(2)));

        let gen1 = TxnIdGenerator::distributed(hlc1);
        let gen2 = TxnIdGenerator::distributed(hlc2);

        let ids1: Vec<u64> = (0..50).map(|_| gen1.next_id()).collect();
        let ids2: Vec<u64> = (0..50).map(|_| gen2.next_id()).collect();

        // 两个集合不应有交集（HLC 保证全局唯一）
        let set1: std::collections::HashSet<u64> = ids1.into_iter().collect();
        let set2: std::collections::HashSet<u64> = ids2.into_iter().collect();
        assert!(
            set1.intersection(&set2).count() == 0,
            "不同节点的 txn_id 不应重复"
        );
    }
}
