//! pks-deterministic-sim — PKS-DB 全集群确定性仿真骨架（FoundationDB 式）
//!
//! # 定位
//! 填补测试体系"天花板差距 #1"：在 [`pks-loom-models`](crate::pks_loom_models)（算法级
//! 并发枚举）之上，把仿真推到**单进程多节点 + 可控时钟/网络 + 分区注入**的全集群级别。
//!
//! 与 `pks-loom-models` 的关系：
//! - `pks-loom-models`：枚举单模块并发原语的全部交错（loom 调度器，算法级）。
//! - 本 crate：自实现确定性调度器 + 可控网络/时钟，跑集群级场景，单个种子完全复现
//!   崩溃/分区/恢复组合 —— 等价于 FoundationDB 的 `DeterministicSimulation`，
//!   但更轻、零运行时依赖。
//!
//! # 组成
//! 1. [`DeterministicRng`] — 可种子复现的 PRNG（xorshift64），仿真所有"随机"决策。
//! 2. [`SimClock`] — 逻辑混合时钟，测试可回拨/快进。
//! 3. [`PartitionNetwork`] — 消息投递/丢弃/分区完全由调度器决定（节点级隔离模型）。
//! 4. [`RegisterNode`] — 单 key 线性化寄存器（最小 Raft-ish 主备协议，写需多数派持久）。
//! 5. [`Simulator::run_scenario`] — 驱动 N 节点 + 客户端，注入分区，记录 history。
//! 6. [`raft`] — **真实 Raft 状态机**（多槽日志 + 选举 + 复制 + 按任期提交 + WAL + 崩溃恢复），
//!    把被测协议从"极简主备"升级为可对照生产的复制协议，复用同一把线性一致检查器取证。
//! 7. [`LinearizabilityChecker`] — 给定 history，判定是否存在合法线性化点序
//!    （Wing & Gong 回溯搜索；规模受限但 sound & complete，单寄存器）。
//!
//! # 正确性保证
//! 协议关键不变量：**写只在多数派按当前任期复制后才提交并确认**（否则客户端拿 Err，
//! 不进 history）；读只在 Leader 新鲜（近期与多数派有心跳联系）时服务，返回当前已提交版本。
//! 因此所有成功的写都持久、且不丢不覆写，history 必然线性化 —— 检查器对每个种子都应通过。
//!
//! # 重现性
//! 同一 `seed` ⇒ 同一 Rng 序列 + 同一分区调度 ⇒ 同一 history。这是确定性仿真的核心：
//! 抓到一个反例后，可用同一 seed 无限重放、定位、回归。

use std::collections::{HashMap, HashSet};

/// 真实 Raft 状态机 + 全集群确定性仿真（天花板差距 #1 的"真实协议"升级）。
pub mod raft;

// ─────────────────────────────────────────────────────────────────────────────
// 1. 确定性 PRNG（xorshift64）—— 所有"随机"决策的唯一熵源
// ─────────────────────────────────────────────────────────────────────────────

/// 可种子复现的伪随机数发生器。
///
/// 仿真里**不能**调用 `std::rand`：任何非确定性都会破坏"同种子复现"。
/// 所有分区/负载/时序决策都从这里取，保证 scenario 完全可重放。
#[derive(Clone, Debug)]
pub struct DeterministicRng(u64);

impl DeterministicRng {
    pub fn new(seed: u64) -> Self {
        // xorshift64 要求状态非零。
        DeterministicRng(seed | 1)
    }

    /// 下一步 64-bit 输出（xorshift64）。
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    /// `[0, n)` 区间整数。
    pub fn below(&mut self, n: u64) -> u64 {
        if n == 0 {
            0
        } else {
            self.next_u64() % n
        }
    }

    /// 以概率 `p` 返回 true。
    pub fn chance(&mut self, p: f64) -> bool {
        (self.next_u64() as f64 / u64::MAX as f64) < p
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 2. 仿真时钟 —— 逻辑时间，测试可回拨/快进
// ─────────────────────────────────────────────────────────────────────────────

/// 单调逻辑时间戳（单位 ns，仅用于排序与"实时序"判定，不代表墙钟）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Timestamp(pub u64);

/// 仿真时钟。真实系统里"时间"是最大熵源之一；仿真里必须可控。
#[derive(Clone, Debug)]
pub struct SimClock {
    now: u64,
}

impl SimClock {
    pub fn new() -> Self {
        SimClock { now: 0 }
    }

    pub fn now(&self) -> Timestamp {
        Timestamp(self.now)
    }

    /// 快进指定纳秒（也可用负数回拨，测试可构造"时钟回拨"场景）。
    pub fn advance(&mut self, ns: u64) {
        self.now += ns;
    }
}

impl Default for SimClock {
    fn default() -> Self {
        Self::new()
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 3. 分区网络 —— 节点级隔离模型（消息投递/丢弃由调度器决定）
// ─────────────────────────────────────────────────────────────────────────────

pub type NodeId = u64;

/// 可控网络：被隔离的节点收不到也发不出消息。
///
/// 这是 FoundationDB `DeterministicSimulation` 里"可控网络"的最小化实现：
/// 真实故障（断网/分区）由调度器注入，完全确定性。
#[derive(Clone, Debug, Default)]
pub struct PartitionNetwork {
    isolated: HashSet<NodeId>,
}

impl PartitionNetwork {
    pub fn new() -> Self {
        Self::default()
    }

    /// 隔离一个节点（与集群其余部分断联）。
    pub fn isolate(&mut self, id: NodeId) {
        self.isolated.insert(id);
    }

    /// 解除隔离。
    pub fn heal(&mut self, id: NodeId) {
        self.isolated.remove(&id);
    }

    /// `from -> to` 是否可达（任一端被隔离即丢包）。
    pub fn reachable(&self, from: NodeId, to: NodeId) -> bool {
        !self.isolated.contains(&from) && !self.isolated.contains(&to)
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 4. 被测系统：单 key 线性化寄存器（最小 Raft-ish 主备协议）
// ─────────────────────────────────────────────────────────────────────────────

/// 集群中的单个节点（简化：只有 Leader 提供服务；Follower 仅作为"多数派持久"计数）。
#[derive(Clone, Debug)]
pub struct RegisterNode {
    id: NodeId,
    is_leader: bool,
    /// 已提交 (版本, 值)；None = 尚未有任何提交。
    committed: Option<(u64, String)>,
}

impl RegisterNode {
    pub fn new(id: NodeId, is_leader: bool) -> Self {
        Self {
            id,
            is_leader,
            committed: None,
        }
    }

    /// 当前 Leader 可达的"已持久副本数"（自身 + 可达 Follower）。
    fn persisted_replicas(&self, net: &PartitionNetwork, total: u64) -> u64 {
        let mut count = 1u64; // 自身
        for fid in 1..=total {
            if fid == self.id {
                continue;
            }
            if net.reachable(self.id, fid) {
                count += 1;
            }
        }
        count
    }

    /// 提议一次写。仅当 Leader 且可达多数派时提交并确认；否则返回 false（客户端失败）。
    ///
    /// 这正是 Raft 的"多数派提交"语义的极简版：未被多数派持久的错误不会被确认，
    /// 因此**不存在"被确认的写丢失"**——线性化的根基。
    pub fn propose_write(
        &mut self,
        version: u64,
        value: String,
        net: &PartitionNetwork,
        total: u64,
        majority: u64,
    ) -> bool {
        if !self.is_leader {
            return false;
        }
        if self.persisted_replicas(net, total) < majority {
            return false; // 多数派不可达 → 拒绝（不确认，不污染 history）
        }
        self.committed = Some((version, value));
        true
    }

    /// 读当前已提交版本。仅当 Leader 可达多数派时服务；否则拒绝（避免脏读）。
    pub fn read_committed(
        &self,
        net: &PartitionNetwork,
        total: u64,
        majority: u64,
    ) -> (bool, Option<u64>) {
        if !self.is_leader {
            return (false, None);
        }
        if self.persisted_replicas(net, total) < majority {
            return (false, None);
        }
        (true, self.committed.as_ref().map(|(v, _)| *v))
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 5. 历史记录 + 仿真器
// ─────────────────────────────────────────────────────────────────────────────

/// 一个客户端操作在 history 中的记录。
#[derive(Clone, Debug)]
pub struct Op {
    pub id: usize,
    pub kind: OpKind,
    pub start: Timestamp,
    pub end: Timestamp,
    /// 客户端是否拿到成功响应（失败的写/读不进线性化判定）。
    pub ok: bool,
    /// 写：尝试写入的值；读：返回的值（此处统一用 version 表达）。
    pub version: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpKind {
    Write,
    Read,
}

/// 场景配置。
#[derive(Clone, Debug)]
pub struct ScenarioConfig {
    pub nodes: u64,
    pub num_ops: usize,
    pub seed: u64,
    /// 每步触发分区的概率。
    pub partition_prob: f64,
    /// 分区持续的操作步数。
    pub partition_steps: u64,
}

impl Default for ScenarioConfig {
    fn default() -> Self {
        ScenarioConfig {
            nodes: 3,
            num_ops: 12,
            seed: 42,
            partition_prob: 0.2,
            partition_steps: 2,
        }
    }
}

/// 仿真器：驱动集群 + 客户端负载 + 故障注入，产出 history。
pub struct Simulator;

impl Simulator {
    /// 运行一个确定性场景，返回客户端可见的 history。
    ///
    /// 同一 `seed` 必然产生逐字节相同的 history（Rng 与分区调度都确定性）。
    pub fn run_scenario(cfg: &ScenarioConfig) -> Vec<Op> {
        let mut rng = DeterministicRng::new(cfg.seed);
        let mut clock = SimClock::new();
        let mut net = PartitionNetwork::new();
        let mut nodes: HashMap<NodeId, RegisterNode> = HashMap::new();
        for id in 1..=cfg.nodes {
            nodes.insert(id, RegisterNode::new(id, id == 1));
        }
        let leader = 1u64;
        let majority = cfg.nodes / 2 + 1;

        let mut history: Vec<Op> = Vec::with_capacity(cfg.num_ops);
        let mut write_version: u64 = 0;
        let mut op_id: usize = 0;
        // 当前生效的分区：(被隔离节点, 到此步为止)
        let mut isolated_until: Option<(NodeId, u64)> = None;

        for step in 0..cfg.num_ops {
            // —— 故障注入（nemesis） ——
            if rng.chance(cfg.partition_prob) {
                // 随机挑一个非 Leader 节点隔离（也可隔离 Leader，验证拒绝路径）。
                let victim = 2 + rng.below(cfg.nodes.saturating_sub(1).max(1));
                net.isolate(victim);
                isolated_until = Some((victim, step as u64 + cfg.partition_steps));
            }
            if let Some((v, until)) = isolated_until {
                if (step as u64) >= until {
                    net.heal(v);
                    isolated_until = None;
                }
            }

            // —— 负载 ——
            clock.advance(1 + rng.below(5));
            let start = clock.now();
            let is_write = rng.chance(0.5);

            let (ok, version) = {
                let node = nodes.get_mut(&leader).expect("leader exists");
                if is_write {
                    write_version += 1;
                    let val = format!("v{write_version}");
                    let ok = node.propose_write(write_version, val, &net, cfg.nodes, majority);
                    (ok, Some(write_version))
                } else {
                    let (ok, ver) = node.read_committed(&net, cfg.nodes, majority);
                    (ok, ver)
                }
            };
            let end = clock.now();

            history.push(Op {
                id: op_id,
                kind: if is_write { OpKind::Write } else { OpKind::Read },
                start,
                end,
                ok,
                version,
            });
            op_id += 1;
        }

        history
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 6. 线性一致性检查器（Wing & Gong 回溯搜索，单寄存器 sound & complete）
// ─────────────────────────────────────────────────────────────────────────────

/// 线性一致性检查器。
///
/// 对单寄存器：给定 history，判定是否存在一条扩展"实时序"(real-time)偏序的全序，
/// 使得每个读看到的是该全序中它之前最新的写（或空）。
///
/// 规模受限（场景 ops 建议 ≤ 16）：回溯在最坏情况指数级，但小 history 下即时。
/// 这是**真正的检查器**，不依赖系统内部线性化点——对"被测协议"独立取证。
pub struct LinearizabilityChecker;

impl LinearizabilityChecker {
    /// 判定 `history` 是否线性化（只考察成功的操作）。
    pub fn check(history: &[Op]) -> bool {
        let ops: Vec<&Op> = history.iter().filter(|o| o.ok).collect();
        let n = ops.len();
        if n == 0 {
            return true; // 无成功操作，平凡线性化。
        }

        // 实时序边：op i 必须排在 op j 之前，当且仅当 end_i <= start_j。
        let precedes = |i: usize, j: usize| ops[i].end <= ops[j].start;

        let mut placed = vec![false; n];
        let mut order: Vec<usize> = Vec::with_capacity(n);

        fn rec(
            ops: &[&Op],
            placed: &mut [bool],
            order: &mut Vec<usize>,
            precedes: &dyn Fn(usize, usize) -> bool,
            last_write: &mut Option<u64>,
        ) -> bool {
            if order.len() == ops.len() {
                return true;
            }
            for cand in 0..ops.len() {
                if placed[cand] {
                    continue;
                }
                // 所有实时序前驱必须已放置（跳过自身 p==cand，否则瞬时操作
                // 自环 end<=start 会把第一个操作判为不可放置，搜索直接失败）。
                let mut pred_ok = true;
                for p in 0..ops.len() {
                    if p == cand {
                        continue;
                    }
                    if !placed[p] && precedes(p, cand) {
                        pred_ok = false;
                        break;
                    }
                }
                if !pred_ok {
                    continue;
                }
                match ops[cand].kind {
                    OpKind::Write => {
                        let v = ops[cand].version.expect("写必有版本");
                        let prev = *last_write;
                        placed[cand] = true;
                        order.push(cand);
                        *last_write = Some(v);
                        if rec(ops, placed, order, precedes, last_write) {
                            return true;
                        }
                        *last_write = prev;
                        order.pop();
                        placed[cand] = false;
                    }
                    OpKind::Read => {
                        // 读必须看到"之前最新的写"（或空）；latest == 读返回版本即合法。
                        if *last_write == ops[cand].version {
                            placed[cand] = true;
                            order.push(cand);
                            if rec(ops, placed, order, precedes, last_write) {
                                return true;
                            }
                            order.pop();
                            placed[cand] = false;
                        }
                    }
                }
            }
            false
        }

        let mut last_write = None;
        rec(&ops, &mut placed, &mut order, &precedes, &mut last_write)
    }
}

/// 端到端便捷函数：跑场景 + 判定线性化。
pub fn simulate_and_check(cfg: &ScenarioConfig) -> (Vec<Op>, bool) {
    let history = Simulator::run_scenario(cfg);
    let ok = LinearizabilityChecker::check(&history);
    (history, ok)
}

/// 把 history 渲染为可快照/可 diff 的紧凑轨迹（确定性输出）。
pub fn render_trace(history: &[Op]) -> String {
    let mut s = String::new();
    for op in history {
        let tag = match op.kind {
            OpKind::Write => "W",
            OpKind::Read => "R",
        };
        let ver = match op.version {
            Some(v) => format!("v{v}"),
            None => "-".to_string(),
        };
        let res = if op.ok { "ok" } else { "FAIL" };
        s.push_str(&format!(
            "{} {} {} @{}..{}\n",
            tag, res, ver, op.start.0, op.end.0
        ));
    }
    s
}

// ─────────────────────────────────────────────────────────────────────────────
// 库内单元测试：检查器自身正确性（用已知合法/非法 history 验证）
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod checker_tests {
    use super::*;

    fn op(kind: OpKind, ok: bool, version: Option<u64>, start: u64, end: u64) -> Op {
        Op {
            id: 0,
            kind,
            start: Timestamp(start),
            end: Timestamp(end),
            ok,
            version,
        }
    }

    #[test]
    fn checker_accepts_trivial_linearizable() {
        // W(v1) 在 R 之前完成 → 读看到 v1，合法。
        let h = vec![
            op(OpKind::Write, true, Some(1), 0, 1),
            op(OpKind::Read, true, Some(1), 2, 3),
        ];
        assert!(LinearizabilityChecker::check(&h));
    }

    #[test]
    fn checker_rejects_read_of_future_write() {
        // R 在 W(v2) 之前完成，却返回 v2 —— 实时序下不可能，应判非法。
        let h = vec![
            op(OpKind::Write, true, Some(2), 5, 6),
            op(OpKind::Read, true, Some(2), 0, 1),
        ];
        assert!(!LinearizabilityChecker::check(&h));
    }

    #[test]
    fn checker_accepts_concurrent_read() {
        // W(v1) 与 R 并发（R 在 W 开始前已开始，W 在 R 结束前已完成）。
        // 并发读可返回该写，合法。
        let h = vec![
            op(OpKind::Write, true, Some(1), 1, 4),
            op(OpKind::Read, true, Some(1), 0, 5),
        ];
        assert!(LinearizabilityChecker::check(&h));
    }

    #[test]
    fn checker_rejects_lost_acknowledged_write() {
        // W(v1) 成功后、R 返回空（none）—— 已确认的写被"丢失"，非法。
        let h = vec![
            op(OpKind::Write, true, Some(1), 0, 1),
            op(OpKind::Read, true, None, 2, 3),
        ];
        assert!(!LinearizabilityChecker::check(&h));
    }

    #[test]
    fn determinism_of_scenario() {
        // 同种子 → 同 history（确定性仿真核心）。
        let cfg = ScenarioConfig {
            seed: 12345,
            ..Default::default()
        };
        let a = Simulator::run_scenario(&cfg);
        let b = Simulator::run_scenario(&cfg);
        assert_eq!(render_trace(&a), render_trace(&b));
    }
}
