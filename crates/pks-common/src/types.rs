//! 共享值类型（Plan34：线上/跨域契约类型下沉地）
//!
//! 定位：存放被多个未来 crate 共同引用的枚举/结构体（已下沉：DistanceMetric、
//! AckLevel；后续：CompactValue / Row / SagaStep / WalEntry …）。
//! 铁律：本模块只放**纯数据类型及其自包含方法**（serde derive 可用、
//! 零外部 crate 依赖的小方法如 `AckLevel::stricter`），不放跨域逻辑。

/// 距离度量类型（自 src/storage/vector/distance 下沉，Plan34 破环#12 批 A）
///
/// 原 storage::vector::distance::DistanceMetric 经原位 re-export 保持
/// 全库 `crate::storage::vector::DistanceMetric` 引用零改动；
/// config 域已改为直引本定义（消除 config→storage 边）。
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum DistanceMetric {
    /// 余弦距离 = 1 - cos(a,b)
    Cosine,
    /// L2 欧几里得距离
    L2,
    /// 内积距离 = -dot(a,b)，适用于已归一化的最大内积搜索
    InnerProduct,
}

/// 复制确认级别（表级或请求级可配）（自 src/distributed/types.rs 下沉，Plan34 破环#10）
///
/// 参见 [plans/分布式.md §三-3.3](file:///f:/datachain/pks-db/plans/分布式.md) 复制确认级别。
/// hooks 域（`PksHook::on_batch` 签名）与 distributed 域共同引用；
/// 下沉后 hooks 不再需要 cfg(not(distributed)) 的 fallback 枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AckLevel {
    /// 等多数派确认（默认）。RPO = 0。
    /// 返回时机：本地 fsync 完成 **且** majority ACK 收到。
    #[default]
    Majority,
    /// 只等 Leader 本地 fsync，复制异步进行。延迟接近单机。
    /// ⚠️ Leader 宕机时可能静默丢失最后若干窗口的数据。
    /// 仅用于可容忍丢失的数据（日志/埋点/监控）。
    LeaderOnly,
    /// ParallelRaft 模式：本地 fsync 与网络复制并行执行。
    /// 返回时机：majority ACK 收到（不强制等本地 fsync）。
    /// 安全性：多数派已持有日志 → Leader 宕机新 Leader 仍有数据 → RPO = 0。
    /// 延迟：max(T_fsync, T_rtt)，比 Majority 的 T_fsync + T_rtt 更低。
    /// 参考：PolarFS ParallelRaft (VLDB 2018) / eBay NuRaft Parallel Log Appending。
    Parallel,
}

impl AckLevel {
    /// 两条 AckLevel 的"更严格"判断
    pub fn stricter(self, other: Self) -> Self {
        match (self, other) {
            (Self::Majority, _) | (_, Self::Majority) => Self::Majority,
            (Self::Parallel, _) | (_, Self::Parallel) => Self::Parallel,
            (Self::LeaderOnly, Self::LeaderOnly) => Self::LeaderOnly,
        }
    }

    /// 是否需要同步等待本地 fsync
    pub fn needs_sync_fsync(self) -> bool {
        matches!(self, Self::Majority | Self::LeaderOnly)
    }

    /// 是否需要等待 majority ACK
    pub fn needs_majority_ack(self) -> bool {
        matches!(self, Self::Majority | Self::Parallel)
    }
}


// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod ack_level_tests {
    use super::*;

    #[test]
    fn stricter_majority_wins() {
        assert_eq!(AckLevel::Majority.stricter(AckLevel::Majority), AckLevel::Majority);
        assert_eq!(AckLevel::Majority.stricter(AckLevel::LeaderOnly), AckLevel::Majority);
        assert_eq!(AckLevel::Majority.stricter(AckLevel::Parallel), AckLevel::Majority);
    }

    #[test]
    fn stricter_parallel_over_leader_only() {
        assert_eq!(AckLevel::LeaderOnly.stricter(AckLevel::Parallel), AckLevel::Parallel);
        assert_eq!(AckLevel::LeaderOnly.stricter(AckLevel::LeaderOnly), AckLevel::LeaderOnly);
        assert_eq!(AckLevel::Parallel.stricter(AckLevel::Parallel), AckLevel::Parallel);
        assert_eq!(AckLevel::Parallel.stricter(AckLevel::Majority), AckLevel::Majority);
        assert_eq!(AckLevel::Parallel.stricter(AckLevel::LeaderOnly), AckLevel::Parallel);
    }

    #[test]
    fn needs_sync_fsync_matrix() {
        assert!(AckLevel::Majority.needs_sync_fsync());
        assert!(AckLevel::LeaderOnly.needs_sync_fsync());
        assert!(!AckLevel::Parallel.needs_sync_fsync(), "Parallel 等 majority 不强制本地 fsync");
    }

    #[test]
    fn needs_majority_ack_matrix() {
        assert!(AckLevel::Majority.needs_majority_ack());
        assert!(AckLevel::Parallel.needs_majority_ack());
        assert!(!AckLevel::LeaderOnly.needs_majority_ack(), "LeaderOnly 只等本地");
    }

    #[test]
    fn default_is_majority_and_serde_roundtrip() {
        assert_eq!(AckLevel::default(), AckLevel::Majority);
        let m = crate::types::DistanceMetric::L2;
        let json = serde_json::to_string(&m).expect("serde ser");
        let back: crate::types::DistanceMetric = serde_json::from_str(&json).expect("serde de");
        assert_eq!(back, DistanceMetric::L2);
    }
}
