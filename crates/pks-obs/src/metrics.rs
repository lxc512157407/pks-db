//! PKS-DB 基础监控埋点 — 实例级查询指标统计
//!
//! 职责：
//! 1. 统计查询数（成功/失败）
//! 2. 累计查询延迟（微秒）
//! 3. 通过 DSQP `metrics` 操作暴露快照
//!
//! 设计原则（对标铁律 14 智能适配器 + 铁律 1 二进制优先）：
//! - 实例级隔离：每个 DsqpExecutor 持有独立 PksMetrics，多实例不串扰
//! - 无锁热路径：使用 AtomicU64 + Relaxed 序，埋点不阻塞业务
//! - 非侵入：埋点仅在 execute() 入口/出口，不深入各操作处理器
//!
//! Tier 1 范围：仅计数与延迟累计；直方图/Prometheus exporter 属 Tier 2（见 Plan 10 §10.4）。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;

/// 单个 shard 的复制延迟快照（Leader 视角）
///
/// lag 口径（plan50 WP3 修正公式）：`leader_commit_index - follower_match_index`
/// ——跨节点心跳索引比对，非本地 `applied - committed`（那是 apply 积压，
/// 不是复制延迟）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ShardReplicationLag {
    pub shard_id: u64,
    pub leader_commit_index: u64,
    /// 各 follower 的落后条目数（match_index 差值）；单节点 shard 为空
    pub follower_lag_entries: HashMap<String, u64>,
}

impl ShardReplicationLag {
    /// 该 shard 的最大 follower 落后条目数（最慢副本）
    pub fn max_lag_entries(&self) -> u64 {
        self.follower_lag_entries.values().copied().max().unwrap_or(0)
    }
}

/// 查询指标快照（瞬时值，多字段读取期间可能有轻微漂移）
///
/// 用于序列化输出给 DSQP `metrics` 操作的调用方。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MetricsSnapshot {
    /// 累计处理的查询总数（含成功与失败）
    pub query_count: u64,
    /// 失败查询数（execute 返回 Err）
    pub error_count: u64,
    /// 累计查询延迟（微秒）
    pub total_latency_us: u64,
    /// 各 shard 复制延迟（plan50 WP3；单节点/未启用分布式为空）
    pub replication_lag: Vec<ShardReplicationLag>,
}

impl MetricsSnapshot {
    /// 平均延迟（微秒）；无查询时返回 0 避免除零
    pub fn avg_latency_us(&self) -> u64 {
        self.total_latency_us
            .checked_div(self.query_count)
            .unwrap_or(0)
    }
}

/// PKS-DB 基础监控计数器（实例级，线程安全）
///
/// 不实现 Clone：计数器语义上唯一，克隆会导致双份计数。
/// 多实例共享需通过 `Arc<PksMetrics>`，而非 Clone。
pub struct PksMetrics {
    query_count: AtomicU64,
    error_count: AtomicU64,
    total_latency_us: AtomicU64,
    /// 各 shard 复制延迟（plan50 WP3）。读多写少（每次 /metrics 拉取全量覆写），
    /// RwLock 语义清晰；热路径（计数器）不经过此锁。
    replication_lag: RwLock<Vec<ShardReplicationLag>>,
}

impl PksMetrics {
    /// 创建全零计数器
    pub fn new() -> Self {
        Self {
            query_count: AtomicU64::new(0),
            error_count: AtomicU64::new(0),
            total_latency_us: AtomicU64::new(0),
            replication_lag: RwLock::new(Vec::new()),
        }
    }

    /// 覆写各 shard 复制延迟快照（拉模式：/metrics 端点聚合时调用）
    ///
    /// 全量覆写而非逐项合并——lag 是瞬时状态，旧 shard 的残留条目
    /// （如已下线的 shard）应随覆写消失。
    pub fn set_replication_lag(&self, lags: Vec<ShardReplicationLag>) {
        *self.replication_lag.write().unwrap_or_else(|e| e.into_inner()) = lags;
    }

    /// 记录一次查询完成
    ///
    /// 参数：
    /// - `success`：execute 是否成功返回（Err 视为失败）
    /// - `latency_us`：本次查询耗时（微秒）
    pub fn record_query(&self, success: bool, latency_us: u64) {
        self.query_count.fetch_add(1, Ordering::Relaxed);
        if !success {
            self.error_count.fetch_add(1, Ordering::Relaxed);
        }
        // 延迟累加放最后：即使 latency 溢出也不影响前两个计数器
        self.total_latency_us
            .fetch_add(latency_us, Ordering::Relaxed);
    }

    /// 获取当前指标快照
    ///
    /// 注意：三个字段分别读取，非原子一致。监控场景可接受，
    /// 不应用于强一致的事务判断。
    pub fn snapshot(&self) -> MetricsSnapshot {
        MetricsSnapshot {
            query_count: self.query_count.load(Ordering::Relaxed),
            error_count: self.error_count.load(Ordering::Relaxed),
            total_latency_us: self.total_latency_us.load(Ordering::Relaxed),
            replication_lag: self
                .replication_lag
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        }
    }
}

impl Default for PksMetrics {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for PksMetrics {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let snap = self.snapshot();
        f.debug_struct("PksMetrics")
            .field("query_count", &snap.query_count)
            .field("error_count", &snap.error_count)
            .field("total_latency_us", &snap.total_latency_us)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // === ShardReplicationLag ===

    #[test]
    fn max_lag_empty_followers_is_zero() {
        let lag = ShardReplicationLag::default();
        assert_eq!(lag.max_lag_entries(), 0, "单节点 shard（无 follower）lag=0");
    }

    #[test]
    fn max_lag_takes_slowest_follower() {
        let mut lag = ShardReplicationLag {
            shard_id: 1,
            leader_commit_index: 100,
            follower_lag_entries: HashMap::new(),
        };
        lag.follower_lag_entries.insert("n1".into(), 3);
        lag.follower_lag_entries.insert("n2".into(), 17);
        lag.follower_lag_entries.insert("n3".into(), 5);
        assert_eq!(lag.max_lag_entries(), 17, "取最慢副本");
    }

    // === MetricsSnapshot ===

    #[test]
    fn avg_latency_zero_when_no_queries() {
        let snap = MetricsSnapshot::default();
        assert_eq!(snap.avg_latency_us(), 0, "无查询避免除零");
    }

    #[test]
    fn avg_latency_computes_mean() {
        let snap = MetricsSnapshot {
            query_count: 4,
            error_count: 1,
            total_latency_us: 1000,
            replication_lag: vec![],
        };
        assert_eq!(snap.avg_latency_us(), 250);
    }

    // === PksMetrics 生命周期 ===

    #[test]
    fn new_counters_start_at_zero() {
        let m = PksMetrics::new();
        let snap = m.snapshot();
        assert_eq!(snap.query_count, 0);
        assert_eq!(snap.error_count, 0);
        assert_eq!(snap.total_latency_us, 0);
        assert!(snap.replication_lag.is_empty());
    }

    #[test]
    fn record_query_success_and_failure() {
        let m = PksMetrics::new();
        m.record_query(true, 100);
        m.record_query(true, 200);
        m.record_query(false, 50);
        let snap = m.snapshot();
        assert_eq!(snap.query_count, 3, "失败也计入总查询数");
        assert_eq!(snap.error_count, 1);
        assert_eq!(snap.total_latency_us, 350);
        assert_eq!(snap.avg_latency_us(), 116); // 350/3 = 116（整除截断）
    }

    #[test]
    fn zero_latency_query_recorded() {
        let m = PksMetrics::new();
        m.record_query(true, 0);
        let snap = m.snapshot();
        assert_eq!(snap.query_count, 1);
        assert_eq!(snap.total_latency_us, 0);
        assert_eq!(snap.avg_latency_us(), 0);
    }

    #[test]
    fn set_replication_lag_overwrites() {
        let m = PksMetrics::new();
        let old = vec![ShardReplicationLag {
            shard_id: 1,
            leader_commit_index: 10,
            follower_lag_entries: HashMap::from([("n1".to_string(), 4)]),
        }];
        m.set_replication_lag(old);

        let new = vec![
            ShardReplicationLag {
                shard_id: 2,
                leader_commit_index: 50,
                follower_lag_entries: HashMap::from([("n2".to_string(), 7)]),
            },
            ShardReplicationLag {
                shard_id: 3,
                leader_commit_index: 60,
                follower_lag_entries: HashMap::new(),
            },
        ];
        m.set_replication_lag(new);

        let snap = m.snapshot();
        assert_eq!(snap.replication_lag.len(), 2, "全量覆写：旧 shard 残留应消失");
        assert!(snap.replication_lag.iter().all(|l| l.shard_id != 1));
        assert_eq!(snap.replication_lag[0].max_lag_entries(), 7);
    }

    #[test]
    fn concurrent_recording_counts_all() {
        use std::sync::Arc;
        use std::thread;
        let m = Arc::new(PksMetrics::new());
        let mut handles = Vec::new();
        for _ in 0..4 {
            let m = Arc::clone(&m);
            handles.push(thread::spawn(move || {
                for _ in 0..1000 {
                    m.record_query(true, 1);
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let snap = m.snapshot();
        assert_eq!(snap.query_count, 4000, "原子计数器并发不丢更新");
        assert_eq!(snap.error_count, 0);
        assert_eq!(snap.total_latency_us, 4000);
    }

    #[test]
    fn default_equals_new() {
        let m = PksMetrics::default();
        assert_eq!(m.snapshot(), MetricsSnapshot::default());
    }

    #[test]
    fn debug_impl_shows_counters() {
        let m = PksMetrics::new();
        m.record_query(false, 5);
        let s = format!("{m:?}");
        assert!(s.contains("query_count: 1") && s.contains("error_count: 1"), "Debug 应含计数：{s}");
    }
}
