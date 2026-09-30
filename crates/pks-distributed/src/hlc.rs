//! HLC（Hybrid Logical Clock）混合逻辑时钟
//!
//! 遵循 [plans/分布式.md §三-3.4](file:///f:/datachain/pks-db/plans/分布式.md)。
//!
//! ## 设计
//!
//! 去中心化全局时间戳，与 PKS-DB 嵌入式定位一致，不需要额外的集中式 TSO 服务。
//! 参考 CockroachDB 的 HLC 实现。
//!
//! - 每个节点维护 `(physical_ts, logical_counter)`
//! - `physical_ts` 来自系统时钟（微秒级）
//! - 发送消息时附上当前 HLC；接收消息时取 `max(local_physical, remote_physical)`，
//!   若相等则推进 `logical_counter`
//! - 持久化到专用文件，重启时恢复，防止时钟倒退
//! - 不依赖外部 NTP，但要求节点间时钟漂移不超过阈值（默认 500ms）
//!
//! ## 全局 txn_id
//!
//! HLC 生成的 `(physical_ts << 20) | logical_counter` 可直接作为全局 txn_id，
//! 替换本地 `TXN_ID_COUNTER`（executor/mod.rs 的 AtomicU64）。

use std::path::Path;
use parking_lot::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use super::types::NodeId;

/// HLC 时间戳：物理时钟分量 + 逻辑计数器分量
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct HlcTimestamp {
    /// 物理时间戳（微秒级 UNIX epoch）
    pub physical_ts: u64,
    /// 逻辑计数器（同物理时间戳内的递增序号）
    pub logical: u64,
}

impl HlcTimestamp {
    /// 最小值（初始化用）
    pub const ZERO: Self = Self {
        physical_ts: 0,
        logical: 0,
    };

    /// 将 HLC 编码为单个 u64，作为全局 txn_id
    ///
    /// 编码方案：`physical_ts << 12 | (logical & 0xFFF)`
    /// - 高 52 位为物理时间戳（微秒级），覆盖 ~143 年
    /// - 低 12 位为逻辑计数器，支持每微秒 4096 次操作
    pub fn encode(&self) -> u64 {
        (self.physical_ts << 12) | (self.logical & 0xFFF)
    }

    /// 从编码的 u64 解码
    pub fn decode(encoded: u64) -> Self {
        Self {
            physical_ts: encoded >> 12,
            logical: encoded & 0xFFF,
        }
    }
}

impl Default for HlcTimestamp {
    fn default() -> Self {
        Self::ZERO
    }
}

impl std::fmt::Display for HlcTimestamp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "HLC({}, {})", self.physical_ts, self.logical)
    }
}

/// 时钟漂移超阈值时的状态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClockHealth {
    /// 时钟正常
    Healthy,
    /// 时钟漂移超过阈值，进入降级模式（拒绝写入，只允许读）
    Degraded,
}

/// HLC 时钟
///
/// 线程安全：内部用 `Mutex` 保护 `(physical_ts, logical)` 状态。
/// 高频路径 `now()` 只持锁极短时间（读系统时钟 + 可能的自增）。
pub struct HlcClock {
    inner: Mutex<HlcInner>,
    node_id: NodeId,
    /// 最大允许的时钟漂移（微秒，默认 500ms = 500_000µs）
    max_drift_us: u64,
}

struct HlcInner {
    /// 最后一次分配的物理时间戳
    last_physical_us: u64,
    /// 逻辑计数器
    logical: u64,
    /// 时钟健康状态
    health: ClockHealth,
    /// 最近一次观察到的远程 HLC（用于漂移检测的基线）
    last_remote_ts: Option<HlcTimestamp>,
}

impl HlcClock {
    /// 创建新的 HLC 时钟
    ///
    /// 初始 physical_ts 取当前系统时间，logical = 0。
    pub fn new(node_id: NodeId) -> Self {
        let now_us = current_unix_micros();
        Self {
            inner: Mutex::new(HlcInner {
                last_physical_us: now_us,
                logical: 0,
                health: ClockHealth::Healthy,
                last_remote_ts: None,
            }),
            node_id,
            max_drift_us: 500_000, // 500ms
        }
    }

    /// 设置最大时钟漂移阈值（微秒）
    pub fn with_max_drift(mut self, drift_us: u64) -> Self {
        self.max_drift_us = drift_us;
        self
    }

    /// 分配新的 HLC 时间戳（本地生成，不涉及网络）
    ///
    /// 算法：
    /// 1. `new_physical = max(last_physical, system_now)`
    /// 2. 若 `new_physical == last_physical`：`logical += 1`
    /// 3. 若 `new_physical > last_physical`：`logical = 0`
    /// 4. 更新 `last_physical = new_physical`
    pub fn now(&self) -> HlcTimestamp {
        let mut inner = self.inner.lock();
        let system_now = current_unix_micros();

        let new_physical = if system_now > inner.last_physical_us {
            system_now
        } else {
            inner.last_physical_us
        };

        if new_physical == inner.last_physical_us {
            inner.logical += 1;
        } else {
            inner.logical = 0;
            inner.last_physical_us = new_physical;
        }

        HlcTimestamp {
            physical_ts: new_physical,
            logical: inner.logical,
        }
    }

    /// 接收远程 HLC 时间戳并更新本地时钟
    ///
    /// 算法：
    /// 1. `new_physical = max(local_last_physical, remote_physical, system_now)`
    /// 2. 若 `new_physical == local_last_physical && new_physical == remote_physical`:
    ///    `logical = max(local_logical, remote_logical) + 1`
    /// 3. 若 `new_physical == local_last_physical`:
    ///    `logical = max(local_logical, remote_logical)`
    /// 4. 若 `new_physical == remote_physical`:
    ///    `logical = remote_logical + 1`
    /// 5. 否则 `logical = 0`
    ///
    /// 返回更新后的 HLC 时间戳。
    pub fn observe(&self, remote: HlcTimestamp) -> HlcTimestamp {
        let mut inner = self.inner.lock();
        let system_now = current_unix_micros();

        // 漂移检测：如果远程时间戳远超本地系统时间，标记降级
        if remote.physical_ts > system_now.saturating_add(self.max_drift_us) {
            inner.health = ClockHealth::Degraded;
            tracing::warn!(
                node = %self.node_id,
                remote_ts = remote.physical_ts,
                local_now = system_now,
                drift_us = remote.physical_ts.saturating_sub(system_now),
                "hlc clock drift exceeds threshold; entering degraded mode"
            );
        }

        let new_physical = system_now
            .max(inner.last_physical_us)
            .max(remote.physical_ts);

        let new_logical =
            if new_physical == inner.last_physical_us && new_physical == remote.physical_ts {
                inner.logical.max(remote.logical) + 1
            } else if new_physical == inner.last_physical_us {
                inner.logical.max(remote.logical)
            } else if new_physical == remote.physical_ts {
                remote.logical + 1
            } else {
                0
            };

        inner.last_physical_us = new_physical;
        inner.logical = new_logical;
        inner.last_remote_ts = Some(remote);

        HlcTimestamp {
            physical_ts: new_physical,
            logical: new_logical,
        }
    }

    /// 时钟是否健康（未检测到漂移）
    pub fn is_healthy(&self) -> bool {
        self.inner.lock().health == ClockHealth::Healthy
    }

    /// 获取当前时钟健康状态
    pub fn health(&self) -> ClockHealth {
        self.inner.lock().health
    }

    /// 当前节点 ID
    pub fn node_id(&self) -> NodeId {
        self.node_id
    }

    // ─── 持久化 ───

    /// 持久化 HLC 状态到文件（防止重启后时钟倒退）
    ///
    /// 格式：8 字节 physical_ts + 8 字节 logical（小端）
    pub fn persist(&self, path: &Path) -> std::io::Result<()> {
        let inner = self.inner.lock();
        let mut buf = [0u8; 16];
        buf[..8].copy_from_slice(&inner.last_physical_us.to_le_bytes());
        buf[8..].copy_from_slice(&inner.logical.to_le_bytes());
        std::fs::write(path, buf)
    }

    /// 从文件恢复 HLC 状态
    ///
    /// 恢复时取 `max(persisted_physical, system_now)` 防止时钟倒退。
    pub fn recover(&self, path: &Path) -> std::io::Result<()> {
        let data = std::fs::read(path)?;
        if data.len() < 16 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                pks_common::i18n::msg("HLC state file corrupt (less than 16 bytes)", &[]),
            ));
        }
        let persisted_physical = u64::from_le_bytes([
            data[0], data[1], data[2], data[3], data[4], data[5], data[6], data[7],
        ]);
        let persisted_logical = u64::from_le_bytes([
            data[8], data[9], data[10], data[11], data[12], data[13], data[14], data[15],
        ]);

        let mut inner = self.inner.lock();
        let system_now = current_unix_micros();
        // 防止时钟倒退：取 max(persisted, system_now)
        inner.last_physical_us = persisted_physical.max(system_now);
        inner.logical = persisted_logical;

        tracing::info!(
            node = %self.node_id,
            persisted_physical = persisted_physical,
            persisted_logical = persisted_logical,
            recovered_physical = inner.last_physical_us,
            "hlc state recovered"
        );
        Ok(())
    }
}

/// 获取当前 UNIX epoch 微秒时间戳
fn current_unix_micros() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_micros() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::thread;

    #[test]
    fn now_is_monotonic() {
        let clock = HlcClock::new(NodeId::new(1));
        let t1 = clock.now();
        let t2 = clock.now();
        assert!(t2 > t1, "HLC 时间戳必须单调递增");
    }

    #[test]
    fn now_advances_logical_on_same_physical() {
        // 快速连续调用 now()，确保 logical 递增
        let clock = HlcClock::new(NodeId::new(1));
        let timestamps: Vec<_> = (0..100).map(|_| clock.now()).collect();
        for i in 1..100 {
            assert!(
                timestamps[i] > timestamps[i - 1],
                "HLC 必须严格单调递增：{} <= {}",
                timestamps[i - 1],
                timestamps[i]
            );
        }
    }

    #[test]
    fn observe_updates_from_remote() {
        let clock = HlcClock::new(NodeId::new(1));
        let local = clock.now();

        // 远程时间戳比本地"未来"
        let remote = HlcTimestamp {
            physical_ts: local.physical_ts + 1_000_000,
            logical: 5,
        };
        let updated = clock.observe(remote);
        assert!(updated.physical_ts >= remote.physical_ts);

        // 后续 now() 应该 > updated
        let next = clock.now();
        assert!(next > updated);
    }

    #[test]
    fn observe_detects_clock_skew() {
        let clock = HlcClock::new(NodeId::new(1)).with_max_drift(1000); // 1ms 阈值
        let local = clock.now();

        // 远程时间戳超前 1 秒，远超 1ms 阈值
        let skewed = HlcTimestamp {
            physical_ts: local.physical_ts + 1_000_000,
            logical: 0,
        };
        clock.observe(skewed);
        assert_eq!(clock.health(), ClockHealth::Degraded);
    }

    #[test]
    fn encode_decode_roundtrip() {
        let ts = HlcTimestamp {
            physical_ts: 1_700_000_000_000_000, // ~2023
            logical: 42,
        };
        let encoded = ts.encode();
        let decoded = HlcTimestamp::decode(encoded);
        assert_eq!(ts, decoded);
    }

    #[test]
    fn encode_preserves_ordering() {
        let t1 = HlcTimestamp {
            physical_ts: 100,
            logical: 0,
        };
        let t2 = HlcTimestamp {
            physical_ts: 100,
            logical: 1,
        };
        let t3 = HlcTimestamp {
            physical_ts: 101,
            logical: 0,
        };
        assert!(t1.encode() < t2.encode());
        assert!(t2.encode() < t3.encode());
    }

    #[test]
    fn persist_and_recover() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hlc.dat");

        let clock = HlcClock::new(NodeId::new(1));
        let t1 = clock.now();
        clock.persist(&path).unwrap();

        // 创建新时钟并恢复
        let clock2 = HlcClock::new(NodeId::new(1));
        clock2.recover(&path).unwrap();
        let t2 = clock2.now();
        assert!(t2 >= t1, "恢复后时间戳不应倒退");
    }

    #[test]
    fn cross_thread_monotonicity() {
        let clock = std::sync::Arc::new(HlcClock::new(NodeId::new(1)));
        let mut handles = Vec::new();

        for _ in 0..4 {
            let c = clock.clone();
            handles.push(thread::spawn(move || {
                (0..50).map(|_| c.now()).collect::<Vec<_>>()
            }));
        }

        let all: Vec<_> = handles
            .into_iter()
            .flat_map(|h| h.join().unwrap())
            .collect();
        assert_eq!(all.len(), 200);

        // 所有时间戳应唯一（HLC 保证严格单调）
        let mut sorted = all.clone();
        sorted.sort();
        sorted.dedup();
        assert_eq!(sorted.len(), 200, "HLC 时间戳应全部唯一");
    }
}
