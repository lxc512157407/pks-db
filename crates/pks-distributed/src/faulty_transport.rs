//! FaultyTransport — 消息级故障注入传输层（Layer 4.2）
//!
//! 包装任意 `ReplicationTransport`，按 seeded RNG 对每条出站消息按概率注入故障：
//!   - **drop**：消息丢弃（返回 `Unreachable`）
//!   - **delay**：消息延迟（sleep 指定毫秒）
//!   - **reorder**（隐式）：不同消息的 delay 值不同 → 先发后到的乱序效果
//!   - **duplicate**：消息重复（概率性发两次，取第一个响应）
//!
//! **补充**（非替代）现有 `DirectTransport`/`TcpTestTransport` 的 `AtomicBool`
//! 全有全无故障模型。两者并存：
//! - `AtomicBool` 模型（全节点瘫痪/恢复）适合测试 leader 切换/故障恢复流程
//! - `FaultyTransport`（消息级概率故障）适合测试持续丢包/延迟下的系统行为
//!
//! 后者覆盖前者无法测的真实分布式混沌场景：
//!   - 50% 丢包率下的 log replication 收敛
//!   - 持续延迟导致 election timeout
//!   - 消息重复导致的 stale vote / stale append
//!
//! # 局限性
//!
//! `FaultyConfig.local_id` 字段当前**未在 `decide_fault` 中使用**——故障判定
//! 是 per-message 随机的，不是 per-(src,dst) 定向的。如需定向故障（如只对
//! leader→follower2 丢包），需扩展 `decide_fault` 读取 target 参数并查表。
//!
//! # 可复现性
//!
//! 所有 RNG 由固定 seed 驱动（`FaultyConfig.seed`）。相同 seed + 相同操作序列
//! → 相同故障注入模式，CI 可精确复现。
//!
//! # 用法
//!
//! ```ignore
//! use pks_db::distributed::faulty_transport::{FaultyTransport, FaultyConfig};
//! use pks_db::distributed::transport::ReplicationTransport;
//!
//! let inner = Arc::new(MyTransport::new());
//! let faulty = FaultyTransport::new(inner, FaultyConfig {
//!     seed: 42,
//!     drop_rate: 0.1,       // 10% 丢包
//!     delay_ms: 50,         // 最多 50ms 延迟
//!     delay_rate: 0.3,      // 30% 消息被延迟
//!     duplicate_rate: 0.05, // 5% 重复
//!     local_id: 1.into(),
//! });
//! // faulty 实现了 ReplicationTransport，可直接注入 coordinator
//! ```

use std::sync::Arc;

use super::transport::{
    AppendEntriesRequest, AppendEntriesResponse, InstallSnapshotRequest, InstallSnapshotResponse,
    ReplicationTransport, RequestVoteRequest, RequestVoteResponse, TransportError, TransportStats,
};
use super::types::NodeId;
use parking_lot::{Mutex, RwLock};

// ═══════════════════════════════════════════════════════════
//  配置
// ═══════════════════════════════════════════════════════════

/// 故障注入配置
#[derive(Debug, Clone)]
pub struct FaultyConfig {
    /// RNG 种子（相同 seed → 相同故障序列，CI 可复现）
    pub seed: u64,
    /// 丢包率 [0.0, 1.0]：每条消息按此概率被丢弃
    pub drop_rate: f64,
    /// 延迟率 [0.0, 1.0]：每条消息按此概率被延迟
    pub delay_rate: f64,
    /// 最大延迟毫秒数（延迟消息在 [0, delay_ms] 间随机 sleep）
    pub delay_ms: u64,
    /// 重复率 [0.0, 1.0]：每条消息按此概率被发送两次
    pub duplicate_rate: f64,
    /// 本节点 ID（用于 per-(src,dst) 故障区分）
    pub local_id: NodeId,
}

impl Default for FaultyConfig {
    fn default() -> Self {
        Self {
            seed: 0,
            drop_rate: 0.0,
            delay_rate: 0.0,
            delay_ms: 0,
            duplicate_rate: 0.0,
            local_id: NodeId::new(0),
        }
    }
}

// ═══════════════════════════════════════════════════════════
//  SeededRng — 轻量确定性 RNG（不需要 rand crate）
// ═══════════════════════════════════════════════════════════

/// xorshift64* — 轻量确定性 PRNG，无需外部依赖。
/// 足够用于故障注入的概率判定（非密码学用途）。
struct SeededRng {
    state: u64,
}

impl SeededRng {
    fn new(seed: u64) -> Self {
        // 避免全 0 状态（xorshift 的吸收态）
        Self {
            state: if seed == 0 { 0xDEADBEEFCAFEBABE } else { seed },
        }
    }

    #[inline]
    fn next_u64(&mut self) -> u64 {
        // xorshift64* (Marsaglia)
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }

    /// 返回 [0.0, 1.0) 的伪随机浮点数
    #[inline]
    fn next_f64(&mut self) -> f64 {
        // 取高 53 位 → f64
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// 返回 [0, n) 的伪随机整数
    #[inline]
    fn next_range(&mut self, n: u64) -> u64 {
        if n == 0 {
            return 0;
        }
        self.next_u64() % n
    }
}

// ═══════════════════════════════════════════════════════════
//  FaultyTransport
// ═══════════════════════════════════════════════════════════

/// 消息级故障注入传输层。
///
/// 包装内层 transport，对每条出站消息按概率注入 drop/delay/duplicate。
/// 故障判定由 seeded XORSHIFT RNG 驱动，保证可复现。
pub struct FaultyTransport {
    inner: Arc<dyn ReplicationTransport>,
    /// 运行时可变的故障配置（chaos 测试在运行中动态调节故障率）
    config: RwLock<FaultyConfig>,
    rng: Mutex<SeededRng>,
    /// 统计：各故障类型计数（供测试断言和诊断）
    stats: Mutex<FaultStats>,
    /// 定向分区集合：被切断的 peer（100% 拒绝，与概率 drop 互补）
    partitioned: Mutex<std::collections::HashSet<NodeId>>,
}

/// 故障注入统计
#[derive(Debug, Default, Clone)]
pub struct FaultStats {
    pub total_calls: u64,
    pub dropped: u64,
    pub delayed: u64,
    pub duplicated: u64,
    pub succeeded: u64,
}

impl FaultyTransport {
    pub fn new(inner: Arc<dyn ReplicationTransport>, config: FaultyConfig) -> Self {
        let seed = config.seed;
        Self {
            inner,
            config: RwLock::new(config),
            rng: Mutex::new(SeededRng::new(seed)),
            stats: Mutex::new(FaultStats::default()),
            partitioned: Mutex::new(std::collections::HashSet::new()),
        }
    }

    /// 定向分区：切断本节点到指定 peer 的全部出站消息（100% 确定性拒绝，
    /// 与概率 drop 互补——用于模拟网络分区/脑裂场景，plan41 差距#24）。
    pub fn cut_peer(&self, target: NodeId) {
        self.partitioned.lock().insert(target);
    }

    /// 恢复分区：重新打通到指定 peer 的消息（分区愈合）。
    pub fn restore_peer(&self, target: NodeId) {
        self.partitioned.lock().remove(&target);
    }

    /// 获取当前故障注入统计快照
    pub fn fault_stats(&self) -> FaultStats {
        self.stats.lock().clone()
    }

    /// 运行时动态更新故障配置（不重置 RNG，保持故障序列连续性）。
    ///
    /// chaos 测试在运行中调用此方法逐步调节故障级别：
    /// ```ignore
    /// faulty.update_config(FaultyConfig { drop_rate: 0.3, ..Default::default() });
    /// ```
    pub fn update_config(&self, config: FaultyConfig) {
        *self.config.write() = config;
    }

    /// 读取当前故障配置快照
    pub fn current_config(&self) -> FaultyConfig {
        self.config.read().clone()
    }

    /// 按当前 RNG 状态决定对一条发往 `target` 的消息注入什么故障。
    ///
    /// 返回：
    /// - `Ok(None)` → 正常发送
    /// - `Ok(Some(delay_ms))` → 延迟 delay_ms 后发送
    /// - `Err(TransportError::Unreachable)` → 丢弃
    fn decide_fault(&self, target: NodeId) -> Result<Option<u64>, TransportError> {
        let mut rng = self.rng.lock();
        let mut stats = self.stats.lock();
        let config = self.config.read();
        stats.total_calls += 1;

        // 0. 定向分区判定（最高优先级——被切 peer 100% 拒绝，不消耗 RNG）
        if self.partitioned.lock().contains(&target) {
            stats.dropped += 1;
            return Err(TransportError::Unreachable(target));
        }

        // 1. drop 判定（最高优先级——丢的消息不 delay/duplicate）
        if config.drop_rate > 0.0 && rng.next_f64() < config.drop_rate {
            stats.dropped += 1;
            return Err(TransportError::Unreachable(target));
        }

        // 2. duplicate 判定（不影响最终结果，只额外发一次）
        if config.duplicate_rate > 0.0 && rng.next_f64() < config.duplicate_rate {
            stats.duplicated += 1;
            // duplicate 不短路——继续走 delay 判定，然后内层会发两次
        }

        // 3. delay 判定
        if config.delay_rate > 0.0 && config.delay_ms > 0 && rng.next_f64() < config.delay_rate {
            let delay = rng.next_range(config.delay_ms) + 1;
            stats.delayed += 1;
            return Ok(Some(delay));
        }

        Ok(None)
    }

    /// 执行单次 RPC，应用故障注入。
    ///
    /// 泛型参数：`rpc` 是闭包，接受 () 返回 `Result<Resp, TransportError>`。
    /// 这里的 `Resp` 必须是 Clone（duplicate 需要）——但 Rust 的 RPC 返回值
    /// 通常 move，我们改为发两次取第一次结果。
    fn rpc_with_faults<Resp, F>(&self, target: NodeId, rpc: F) -> Result<Resp, TransportError>
    where
        F: Fn() -> Result<Resp, TransportError>,
    {
        match self.decide_fault(target) {
            Err(e) => return Err(e),
            Ok(Some(delay_ms)) => {
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
            }
            Ok(None) => {}
        }

        // 检查是否需要 duplicate（通过 stats 的 duplicated 计数差判断）
        let pre_dup;
        {
            let stats = self.stats.lock();
            pre_dup = stats.duplicated;
        }

        let result = rpc();

        // 如果 duplicate 了，发第二次但只取第一次结果
        let post_dup;
        {
            let stats = self.stats.lock();
            post_dup = stats.duplicated;
        }
        if post_dup > pre_dup {
            let _ = rpc(); // 丢弃第二次结果
        }

        {
            let mut stats = self.stats.lock();
            if result.is_ok() {
                stats.succeeded += 1;
            }
        }

        result
    }
}

// ═══════════════════════════════════════════════════════════
//  ReplicationTransport impl
// ═══════════════════════════════════════════════════════════

impl ReplicationTransport for FaultyTransport {
    fn append_entries(
        &self,
        target: NodeId,
        request: AppendEntriesRequest,
    ) -> Result<AppendEntriesResponse, TransportError> {
        self.rpc_with_faults(target, || {
            self.inner.append_entries(target, request.clone())
        })
    }

    fn request_vote(
        &self,
        target: NodeId,
        request: RequestVoteRequest,
    ) -> Result<RequestVoteResponse, TransportError> {
        self.rpc_with_faults(target, || self.inner.request_vote(target, request.clone()))
    }

    fn install_snapshot(
        &self,
        target: NodeId,
        request: InstallSnapshotRequest,
    ) -> Result<InstallSnapshotResponse, TransportError> {
        self.rpc_with_faults(target, || {
            self.inner.install_snapshot(target, request.clone())
        })
    }

    fn stats(&self) -> TransportStats {
        let mut s = self.inner.stats();
        let fs = self.stats.lock();
        // 把故障统计叠加到 failures 计数里（drop 算 failure）
        s.failures += fs.dropped;
        s
    }
}

// ═══════════════════════════════════════════════════════════
//  测试
// ═══════════════════════════════════════════════════════════

#[cfg(test)]
mod tests {
    use super::*;
    use crate::distributed::transport::{
        AppendEntriesRequest, PassthroughTransport, ReplicationTransport, RequestVoteRequest,
    };

    // ── 辅助：PassthroughTransport 包装 ──────────────────────────

    fn make_faulty(drop_rate: f64, delay_rate: f64, dup_rate: f64, seed: u64) -> FaultyTransport {
        FaultyTransport::new(
            Arc::new(PassthroughTransport),
            FaultyConfig {
                seed,
                drop_rate,
                delay_rate,
                delay_ms: 10,
                duplicate_rate: dup_rate,
                local_id: NodeId::new(1),
            },
        )
    }

    fn dummy_append_entries() -> AppendEntriesRequest {
        AppendEntriesRequest {
            shard_id: 0,
            term: 1,
            leader_id: NodeId::new(1),
            prev_log_index: 0,
            prev_log_term: 0,
            entries: vec![],
            leader_commit: 0,
            leader_hlc_ts: 0,
        }
    }

    // ── 确定性 ────────────────────────────────────────────────────

    /// 相同 seed 应产生相同故障序列
    #[test]
    fn same_seed_produces_same_fault_sequence() {
        let t1 = make_faulty(0.5, 0.0, 0.0, 42);
        let t2 = make_faulty(0.5, 0.0, 0.0, 42);

        for i in 0..50 {
            let r1 = t1.append_entries(NodeId::new(2), dummy_append_entries());
            let r2 = t2.append_entries(NodeId::new(2), dummy_append_entries());
            assert_eq!(
                r1.is_ok(),
                r2.is_ok(),
                "iteration {}: seed 相同但故障序列不同 (r1={:?}, r2={:?})",
                i,
                r1.is_ok(),
                r2.is_ok()
            );
        }
    }

    /// 不同 seed 应（大概率）产生不同故障序列
    #[test]
    fn different_seed_produces_different_sequence() {
        let t1 = make_faulty(0.5, 0.0, 0.0, 1);
        let t2 = make_faulty(0.5, 0.0, 0.0, 999);

        let mut diff = 0;
        for _ in 0..100 {
            let r1 = t1
                .append_entries(NodeId::new(2), dummy_append_entries())
                .is_ok();
            let r2 = t2
                .append_entries(NodeId::new(2), dummy_append_entries())
                .is_ok();
            if r1 != r2 {
                diff += 1;
            }
        }
        assert!(
            diff > 10,
            "不同 seed 的故障序列差异过小（{}/100），RNG 可能退化",
            diff
        );
    }

    // ── 丢包率 ────────────────────────────────────────────────────

    /// drop_rate=0 → 永不丢包
    #[test]
    fn zero_drop_rate_never_drops() {
        let t = make_faulty(0.0, 0.0, 0.0, 1);
        for _ in 0..200 {
            let r = t.append_entries(NodeId::new(2), dummy_append_entries());
            assert!(r.is_ok(), "drop_rate=0 不应丢包");
        }
        assert_eq!(t.fault_stats().dropped, 0);
    }

    /// drop_rate=1.0 → 永远丢包
    #[test]
    fn full_drop_rate_always_drops() {
        let t = make_faulty(1.0, 0.0, 0.0, 1);
        for _ in 0..50 {
            let r = t.append_entries(NodeId::new(2), dummy_append_entries());
            assert!(r.is_err(), "drop_rate=1.0 应永远丢包");
        }
        assert_eq!(t.fault_stats().dropped, 50);
    }

    /// drop_rate≈0.3 → 实际丢包率应接近 30%（±10%）
    #[test]
    fn moderate_drop_rate_is_statistically_correct() {
        let t = make_faulty(0.3, 0.0, 0.0, 12345);
        let n = 1000u32;
        let mut dropped = 0u32;
        for _ in 0..n {
            if t.append_entries(NodeId::new(2), dummy_append_entries())
                .is_err()
            {
                dropped += 1;
            }
        }
        let rate = dropped as f64 / n as f64;
        assert!(
            (0.20..=0.40).contains(&rate),
            "drop_rate=0.3 实际丢包率 {} 偏离过大（1000 次中 {} 丢）",
            rate,
            dropped
        );
    }

    // ── 透传 ──────────────────────────────────────────────────────

    /// drop_rate=0 且 delay_rate=0 时，请求应正常透传并返回成功
    #[test]
    fn passthrough_when_no_faults_configured() {
        let t = make_faulty(0.0, 0.0, 0.0, 1);
        let resp = t
            .append_entries(NodeId::new(2), dummy_append_entries())
            .expect("no-fault config should passthrough");
        assert!(resp.success, "PassthroughTransport 应返回 success=true");
        assert_eq!(t.fault_stats().succeeded, 1);
    }

    /// request_vote 也能透传
    #[test]
    fn request_vote_passthrough() {
        let t = make_faulty(0.0, 0.0, 0.0, 1);
        let req = RequestVoteRequest {
            shard_id: 0,
            term: 1,
            candidate_id: NodeId::new(1),
            last_log_index: 0,
            last_log_term: 0,
            pre_vote: false,
        };
        let resp = t
            .request_vote(NodeId::new(2), req)
            .expect("request_vote should passthrough");
        assert!(
            resp.vote_granted,
            "PassthroughTransport 应返回 vote_granted=true"
        );
    }

    // ── 统计 ──────────────────────────────────────────────────────

    /// fault_stats 记录各类型故障计数
    #[test]
    fn fault_stats_tracks_all_categories() {
        // drop_rate=0.5 跑 200 次，验证统计一致
        let t = make_faulty(0.5, 0.0, 0.0, 777);
        for _ in 0..200 {
            let _ = t.append_entries(NodeId::new(2), dummy_append_entries());
        }
        let fs = t.fault_stats();
        assert_eq!(fs.total_calls, 200);
        assert_eq!(fs.dropped + fs.succeeded, 200);
        assert!(fs.dropped > 50, "应有不少于 50 次丢包，实际 {}", fs.dropped);
        assert!(
            fs.succeeded > 50,
            "应有不少于 50 次成功，实际 {}",
            fs.succeeded
        );
    }

    // ── SeededRng 单元测试 ───────────────────────────────────────

    #[test]
    fn seeded_rng_deterministic() {
        let mut r1 = SeededRng::new(42);
        let mut r2 = SeededRng::new(42);
        for _ in 0..100 {
            assert_eq!(r1.next_u64(), r2.next_u64());
        }
    }

    #[test]
    fn seeded_rng_uniform_distribution() {
        // next_f64 应近似均匀分布 [0, 1)
        let mut rng = SeededRng::new(123);
        let n = 10000;
        let mut sum = 0.0;
        for _ in 0..n {
            sum += rng.next_f64();
        }
        let mean = sum / n as f64;
        assert!(
            (0.45..=0.55).contains(&mean),
            "next_f64 均值 {} 偏离 0.5 过大（非均匀分布）",
            mean
        );
    }

    #[test]
    fn seeded_rng_zero_seed_does_not_stall() {
        // seed=0 不应导致吸收态（全 0 输出）
        let mut rng = SeededRng::new(0);
        let v = rng.next_u64();
        assert_ne!(v, 0, "seed=0 不应输出全 0（吸收态）");
    }
}
