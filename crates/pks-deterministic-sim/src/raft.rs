//! Raft 状态机 + 全集群确定性仿真（天花板差距 #1 的"真实协议"升级）
//!
//! 在 `RegisterNode`（单 key 线性化寄存器，极简多数派提交）之上，本模块把被测协议
//! 升级为**真实的 Raft**：
//! - 多槽复制日志（`log`/`wal`）
//! - Leader 选举（任期 + 随机超时 + 多数派投票）
//! - 日志复制（AppendEntries + 按任期提交）
//! - **WAL 持久化 + 崩溃/恢复**（崩溃丢失易失内存，从 WAL 重载；已提交项不丢）
//! - 分区/崩溃/恢复故障注入
//!
//! 仿真器产出与 [`crate::Op`] / [`crate::LinearizabilityChecker`] 完全兼容的 history，
//! 因此可以直接复用同一把"独立取证"的线性一致检查器。产出仍由 `seed` 完全确定。
//!
//! 正确性根基（与真实 Raft 一致）：
//! - 写只在**多数派按当前任期复制**后才提交并确认 → 已确认写永不丢失、永不覆写。
//! - 读只在 Leader **新鲜**（近期与多数派有心跳联系）时服务 → 不会读到分区后的旧值。

use crate::*;
use std::collections::{HashMap, HashSet};

/// 无操作日志项的值哨兵（不修改寄存器值，仅用于推进 commit_index）。
const NOOP: u64 = u64::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Follower,
    Candidate,
    Leader,
}

#[derive(Clone, Debug)]
pub struct LogEntry {
    pub term: u64,
    /// 真实写的值；`real=false` 为 no-op（不改动寄存器）。
    pub value: u64,
    pub real: bool,
    /// 发起该条目的客户端操作 id（仅真实写设置）；用于把"已提交"精确绑定到具体写，
    /// 免疫 Leadership 变更导致的日志索引漂移。
    pub client_id: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct RaftNode {
    pub id: NodeId,
    pub role: Role,
    pub current_term: u64,
    pub voted_for: Option<NodeId>,
    /// 内存中的复制日志（索引 1..=len，0 为占位）。崩溃时清空（易失）。
    pub log: Vec<LogEntry>,
    pub commit_index: usize,
    pub last_applied: usize,
    /// 寄存器当前已应用的值（仅真实写更新）。
    pub applied_value: Option<u64>,
    /// 预写日志（持久）：与 `log` 同步，崩溃后作为恢复源。
    pub wal: Vec<LogEntry>,
    pub alive: bool,
    /// 逻辑 tick，超过即触发选举超时。
    pub election_deadline: u64,
    pub votes: HashSet<NodeId>,
    pub next_index: HashMap<NodeId, usize>,
    pub match_index: HashMap<NodeId, usize>,
    pub leader_id: Option<NodeId>,
    /// 最近一次收到 Leader 心跳/AppendEntries 的 tick（用于 Follower 选举超时重置）。
    pub last_contact_tick: u64,
    /// 各 Follower 最近一次给我们回响应的 tick（用于 Leader 新鲜度判定）。
    pub last_resp: HashMap<NodeId, u64>,
}

impl RaftNode {
    fn new(id: NodeId, election_deadline: u64) -> Self {
        RaftNode {
            id,
            role: Role::Follower,
            current_term: 0,
            voted_for: None,
            log: Vec::new(),
            commit_index: 0,
            last_applied: 0,
            applied_value: None,
            wal: Vec::new(),
            alive: true,
            election_deadline,
            votes: HashSet::new(),
            next_index: HashMap::new(),
            match_index: HashMap::new(),
            leader_id: None,
            last_contact_tick: 0,
            last_resp: HashMap::new(),
        }
    }

    /// 追加一条日志项（同时写入 WAL —— 预写语义：先落盘再对外）。
    fn append(&mut self, e: LogEntry) {
        self.log.push(e.clone());
        self.wal = self.log.clone();
    }

    fn truncate_after(&mut self, keep_index: usize) {
        // 保留索引 1..=keep_index 的项。
        if self.log.len() > keep_index {
            self.log.truncate(keep_index);
            self.wal = self.log.clone();
        }
    }

    /// 应用已提交但未应用的真实写。
    fn apply_committed(&mut self) {
        // commit_index 可能被新 Leader 的 leader_commit 拉低 → 先回退。
        if self.last_applied > self.commit_index {
            self.last_applied = self.commit_index;
            self.applied_value = self
                .log
                .iter()
                .take(self.last_applied)
                .rev()
                .find(|e| e.real)
                .map(|e| e.value);
        }
        while self.last_applied < self.commit_index {
            self.last_applied += 1;
            let e = &self.log[self.last_applied - 1];
            if e.real {
                self.applied_value = Some(e.value);
            }
        }
    }

    /// Leader 是否"新鲜"：自身 + 近 `fresh_ticks` 内有响应的节点构成多数派。
    fn fresh(&self, tick: u64, fresh_ticks: u64, node_ids: &[NodeId], majority: usize) -> bool {
        let thr = tick.saturating_sub(fresh_ticks);
        let mut cnt = 0usize;
        for &id in node_ids {
            if id == self.id {
                cnt += 1;
            } else if self.last_resp.get(&id).copied().unwrap_or(0) >= thr {
                cnt += 1;
            }
        }
        cnt >= majority
    }

    /// Leader 是否已"锚定"：其已提交前缀中包含至少一个本任期条目（通常是当选时追加的 no-op）。
    ///
    /// 只有锚定后才可安全服务读确认——否则可能读到尚未被本任期追认的旧值：
    /// 旧 Leader 已在多数派提交 v2 后崩溃，新 Leader 继承 `commit_index` 但尚未经本任期
    /// no-op 重新提交 v2，此时其 `applied_value` 仍停在 v1，服务读就会读到已回退的旧值，
    /// 违反线性一致。提交本任期 no-op 会隐式提交其前所有条目，锚定后即安全。
    fn anchored(&self) -> bool {
        (1..=self.commit_index).any(|i| self.log[i - 1].term == self.current_term)
    }
}

#[derive(Clone, Debug)]
enum RaftMessage {
    RequestVote {
        term: u64,
        candidate_id: NodeId,
        last_log_term: u64,
        last_log_index: usize,
    },
    RequestVoteResp {
        term: u64,
        vote_granted: bool,
    },
    AppendEntries {
        term: u64,
        leader_id: NodeId,
        prev_index: usize,
        prev_term: u64,
        entries: Vec<LogEntry>,
        leader_commit: usize,
    },
    AppendEntriesResp {
        term: u64,
        success: bool,
        match_index: usize,
    },
}

struct Inflight {
    from: NodeId,
    to: NodeId,
    msg: RaftMessage,
    deliver: u64,
}

/// 客户端挂起操作。
struct PendingClient {
    id: usize,
    kind: OpKind,
    value: Option<u64>,
    issue_tick: u64,
    /// 当前承载该写的 Leader（避免每个 tick 重复追加同一写）。
    assigned_leader: Option<NodeId>,
    resolved: bool,
}

#[derive(Clone, Debug)]
pub struct RaftScenarioConfig {
    pub nodes: u64,
    /// 期望成功落盘到 history 的客户端操作数（达到即停止发起新操作）。
    pub num_client_ops: usize,
    /// 仿真总 tick 数。
    pub ticks: usize,
    pub seed: u64,
    pub election_timeout: u64,
    pub fresh_ticks: u64,
    pub partition_prob: f64,
    pub partition_steps: u64,
    pub crash_prob: f64,
    pub recover_prob: f64,
}

impl Default for RaftScenarioConfig {
    fn default() -> Self {
        RaftScenarioConfig {
            nodes: 3,
            num_client_ops: 10,
            ticks: 140,
            seed: 42,
            election_timeout: 5,
            fresh_ticks: 3,
            partition_prob: 0.12,
            partition_steps: 3,
            crash_prob: 0.04,
            recover_prob: 0.12,
        }
    }
}

fn majority(nodes: u64) -> usize {
    (nodes / 2 + 1) as usize
}

/// 仿真器：驱动真实 Raft 集群 + 客户端负载 + 故障注入，产出 history。
/// `run_raft_scenario` 的返回：除客户端 history 外，额外暴露集群级进度信号，
/// 供 Liveness 活性断言使用（桥接 TLA+ `RaftLeaderLive` / `RaftTermination`）。
#[derive(Clone, Debug)]
pub struct RaftRunResult {
    /// 客户端可见历史（与 `LinearizabilityChecker` 兼容）。
    pub history: Vec<Op>,
    /// 仿真期间是否曾选出过 Leader（对应 TLA+ `RaftLeaderLive` 的"终将出现 Leader"）。
    pub leader_elected: bool,
    /// 仿真期间观察到的全局最大 `commit_index`（>0 即"终将提交"，对应 `RaftTermination`）。
    pub max_commit_index: usize,
    /// 仿真期间观察到的最大任期（辅助诊断活性/任期推进）。
    pub max_term: u64,
}

pub struct RaftSimulator;

impl RaftSimulator {
    pub fn run_raft_scenario(cfg: &RaftScenarioConfig) -> RaftRunResult {
        let mut rng = DeterministicRng::new(cfg.seed);
        let mut clock = SimClock::new();
        let mut net = PartitionNetwork::new();
        let mut nodes: HashMap<NodeId, RaftNode> = HashMap::new();
        let node_ids: Vec<NodeId> = (1..=cfg.nodes).collect();
        let maj = majority(cfg.nodes);

        for &id in &node_ids {
            let deadline = 1 + rng.below(cfg.election_timeout);
            nodes.insert(id, RaftNode::new(id, deadline));
        }

        let mut inflight: Vec<Inflight> = Vec::new();
        let mut pending: Vec<PendingClient> = Vec::new();
        let mut history: Vec<Op> = Vec::new();
        let mut next_op_id: usize = 0;
        let mut write_version: u64 = 0;

        // 故障调度状态
        let mut isolated_until: Option<(NodeId, u64)> = None;
        let mut crashed: HashSet<NodeId> = HashSet::new();

        let mut tick: u64 = 0;
        // 活性进度累加器（桥接 TLA+ Liveness：终将选主 + 终将提交）
        let mut leader_elected = false;
        let mut max_commit_index: usize = 0;
        let mut max_term: u64 = 0;
        while (tick as usize) < cfg.ticks && history.len() < cfg.num_client_ops {
            tick += 1;
            clock.advance(1);

            // —— 故障注入（nemesis）——
            // 分区
            if rng.chance(cfg.partition_prob) {
                let victim = 2 + rng.below(cfg.nodes.saturating_sub(1).max(1));
                net.isolate(victim);
                isolated_until = Some((victim, tick + cfg.partition_steps));
            }
            if let Some((v, until)) = isolated_until {
                if tick >= until {
                    net.heal(v);
                    isolated_until = None;
                }
            }
            // 崩溃 / 恢复
            if rng.chance(cfg.crash_prob) {
                let victim = 1 + rng.below(cfg.nodes);
                if let Some(n) = nodes.get_mut(&victim) {
                    if n.alive {
                        n.alive = false;
                        n.role = Role::Follower;
                        n.log.clear();
                        n.commit_index = 0;
                        n.last_applied = 0;
                        n.applied_value = None;
                        n.voted_for = None;
                        n.votes.clear();
                        n.next_index.clear();
                        n.match_index.clear();
                        n.leader_id = None;
                        n.last_resp.clear();
                        crashed.insert(victim);
                    }
                }
            }
            if rng.chance(cfg.recover_prob) {
                let victim = 1 + rng.below(cfg.nodes);
                if crashed.remove(&victim) {
                    if let Some(n) = nodes.get_mut(&victim) {
                        n.alive = true;
                        // 从 WAL 恢复日志（持久化的是"日志项"，不是"已提交量"）。
                        n.log = n.wal.clone();
                        n.role = Role::Follower;
                        n.voted_for = None;
                        // ★ 关键修正（seed-38 Leader Completeness 违例的根因）：
                        // WAL 只保证崩溃后日志项不丢，但**绝不**等于已提交。commit_index
                        // 必须由新 Leader 通过 leader_commit 重新建立（真实 Raft：commitIndex
                        // 不持久化，重启后为 0，靠 Leader 的 leaderCommit 校正）。
                        // 严禁 `commit_index = log.len()`：那会把"只在少数派落盘、从未经
                        // 多数派提交"的条目误判为已提交，进而被后续 Leader 截断，产生
                        // "读到了已回退的更旧值"的线性一致违例。
                        n.commit_index = 0;
                        n.last_applied = 0;
                        n.applied_value = None;
                        n.votes.clear();
                        n.next_index.clear();
                        n.match_index.clear();
                        n.leader_id = None;
                        n.last_resp.clear();
                        n.last_contact_tick = 0;
                        n.election_deadline = tick + cfg.election_timeout + rng.below(3);
                    }
                    // 复位其它节点对该节点的 match/next 视图：崩溃前 Leader 持有的
                    // match_index/next_index 已失效（节点内存日志曾被清空），否则 Leader
                    // 会基于陈旧索引向恢复节点发送错误的 AppendEntries 起点。
                    for other in nodes.values_mut() {
                        other.match_index.remove(&victim);
                        other.next_index.remove(&victim);
                    }
                }
            }

            // —— 当前新鲜 Leader（客户端只与新鲜 Leader 交互）——
            let leader_id = nodes
                .values()
                .find(|n| {
                    n.role == Role::Leader
                        && n.alive
                        && n.fresh(tick, cfg.fresh_ticks, &node_ids, maj)
                })
                .map(|n| n.id);
            // 活性信号累加（桥接 TLA+ Liveness）：
            // 任一节点曾持 Leader 角色 ⇒ 选主活性达成；同时记录全局最大
            // commit_index / term（提交活性 + 任期推进）。
            for n in nodes.values() {
                if n.role == Role::Leader {
                    leader_elected = true;
                }
                if n.commit_index > max_commit_index {
                    max_commit_index = n.commit_index;
                }
                if n.current_term > max_term {
                    max_term = n.current_term;
                }
            }

            // —— 客户端负载 ——
            if history.len() < cfg.num_client_ops
                && pending.len() < 4
                && rng.chance(0.5)
            {
                if leader_id.is_some() {
                    let is_write = rng.chance(0.5);
                    let value = if is_write {
                        write_version += 1;
                        Some(write_version)
                    } else {
                        None
                    };
                    pending.push(PendingClient {
                        id: next_op_id,
                        kind: if is_write { OpKind::Write } else { OpKind::Read },
                        value,
                        issue_tick: tick,
                        assigned_leader: None,
                        resolved: false,
                    });
                    next_op_id += 1;
                }
            }

            // —— 节点定时器：选举超时 + Leader 复制/心跳 ——
            let alive_ids: HashSet<NodeId> =
                nodes.iter().filter(|(_, n)| n.alive).map(|(k, _)| *k).collect();
            for &id in &node_ids {
                let node = match nodes.get_mut(&id) {
                    Some(n) if n.alive => n,
                    _ => continue,
                };
                match node.role {
                    Role::Leader => {
                        // 向各 Follower 发送 AppendEntries（心跳或带新条目）
                            for &fid in &node_ids {
                                if fid == id {
                                    continue;
                                }
                                if !alive_ids.contains(&fid) {
                                    continue;
                                }
                                let ni = *node.next_index.get(&fid).unwrap_or(&(node.log.len() + 1));
                            let prev_index = ni - 1;
                            let prev_term = if prev_index == 0 {
                                0
                            } else {
                                node.log[prev_index - 1].term
                            };
                            let entries: Vec<LogEntry> = if ni <= node.log.len() {
                                node.log[ni - 1..].to_vec()
                            } else {
                                Vec::new()
                            };
                            inflight.push(Inflight {
                                from: id,
                                to: fid,
                                msg: RaftMessage::AppendEntries {
                                    term: node.current_term,
                                    leader_id: id,
                                    prev_index,
                                    prev_term,
                                    entries,
                                    leader_commit: node.commit_index,
                                },
                                deliver: tick + 1,
                            });
                        }
                        node.match_index.insert(id, node.log.len());
                        // 按当前任期提交
                        // 提交规则：Leader 只能"直接"提交当前任期的条目；但提交一个当前
                        // 任期条目会隐式提交其之前的所有条目（含旧任期）。因此扫描
                        // commit_index 之上所有"当前任期且多数派已复制"的最高位置并跳转，
                        // 不能因遇到旧任期条目而 break（否则当前任期的 no-op 永远提交不了）。
                        let mut new_commit = node.commit_index;
                        for n in (node.commit_index + 1)..=node.log.len() {
                            if node.log[n - 1].term == node.current_term {
                                let cnt = node
                                    .match_index
                                    .values()
                                    .filter(|&&m| m >= n)
                                    .count();
                                if cnt >= maj && n > new_commit {
                                    new_commit = n;
                                }
                            }
                        }
                        node.commit_index = new_commit;
                        node.apply_committed();
                    }
                    Role::Follower | Role::Candidate => {
                        if tick >= node.election_deadline {
                            // 发起选举
                            node.role = Role::Candidate;
                            node.current_term += 1;
                            node.voted_for = Some(id);
                            node.votes = HashSet::new();
                            node.votes.insert(id);
                            node.election_deadline =
                                tick + cfg.election_timeout + rng.below(3) + 1;
                            node.leader_id = None;
                            let last_log_term = node.log.last().map(|e| e.term).unwrap_or(0);
                            let last_log_index = node.log.len();
                            for &fid in &node_ids {
                                if fid == id {
                                    continue;
                                }
                                if !alive_ids.contains(&fid) {
                                    continue;
                                }
                                inflight.push(Inflight {
                                    from: id,
                                    to: fid,
                                    msg: RaftMessage::RequestVote {
                                        term: node.current_term,
                                        candidate_id: id,
                                        last_log_term,
                                        last_log_index,
                                    },
                                    deliver: tick + 1,
                                });
                            }
                        }
                    }
                }
            }

            // —— 投递到期消息（按可达性过滤）——
            // 注意：必须把"未到期"的消息保留回 inflight，否则本 tick 发出的
            // （deliver = tick+1）消息会被 drain 丢弃，导致选票/心跳永远送达不了。
            let mut not_due: Vec<Inflight> = Vec::new();
            let mut due: Vec<Inflight> = Vec::new();
            for m in inflight.drain(..) {
                if m.deliver <= tick {
                    due.push(m);
                } else {
                    not_due.push(m);
                }
            }
            inflight = not_due;
            for m in due {
                if !net.reachable(m.from, m.to) {
                    continue; // 分区丢包
                }
                process_message(
                    &mut nodes,
                    &mut inflight,
                    m,
                    tick,
                    &mut rng,
                    cfg.election_timeout,
                    &node_ids,
                );
            }

            // —— 客户端操作解决 ——
            for p in pending.iter_mut() {
                if p.resolved {
                    continue;
                }
                let lid = match leader_id {
                    Some(l) => l,
                    None => continue,
                };
                let node = match nodes.get_mut(&lid) {
                    Some(n) => n,
                    None => continue,
                };
                match p.kind {
                    OpKind::Write => {
                        // 当前新鲜 Leader 是否已在其日志中承载本写（含旧任期复制过来的条目）。
                        let already_in_log = node
                            .log
                            .iter()
                            .any(|e| e.real && e.client_id == Some(p.id));
                        if !already_in_log {
                            // 客户端重试语义：把写追加到当前 Leader（不修改已存在的条目）。
                            if node.role == Role::Leader && node.alive {
                                node.append(LogEntry {
                                    term: node.current_term,
                                    value: p.value.expect("写必有值"),
                                    real: true,
                                    client_id: Some(p.id),
                                });
                                node.match_index.insert(node.id, node.log.len());
                            }
                        }
                        // 记录"由哪个 Leader 承载"，避免每个 tick 重复追加同一写。
                        p.assigned_leader = leader_id;
                        // 解决：当前 Leader 已提交承载本 client_id 的真实条目即视为写成功。
                        // 用 client_id 而非绝对索引，免疫 Leadership 变更导致的日志索引漂移。
                        let committed = (1..=node.commit_index).any(|i| {
                            let e = &node.log[i - 1];
                            e.real && e.client_id == Some(p.id)
                        });
                        if committed {
                            p.resolved = true;
                            history.push(Op {
                                id: p.id,
                                kind: OpKind::Write,
                                start: Timestamp(p.issue_tick),
                                end: Timestamp(tick),
                                ok: true,
                                version: p.value,
                            });
                        }
                    }
                    OpKind::Read => {
                        if node.role == Role::Leader
                            && node.alive
                            && node.fresh(tick, cfg.fresh_ticks, &node_ids, maj)
                            && node.anchored()
                        {
                            p.resolved = true;
                            history.push(Op {
                                id: p.id,
                                kind: OpKind::Read,
                                start: Timestamp(p.issue_tick),
                                end: Timestamp(tick),
                                ok: true,
                                version: node.applied_value,
                            });
                        }
                    }
                }
            }
            pending.retain(|p| !p.resolved);
        }

        RaftRunResult { history, leader_elected, max_commit_index, max_term }
    }
}

#[allow(clippy::too_many_arguments)]
fn process_message(
    nodes: &mut HashMap<NodeId, RaftNode>,
    inflight: &mut Vec<Inflight>,
    m: Inflight,
    tick: u64,
    rng: &mut DeterministicRng,
    election_timeout: u64,
    node_ids: &[NodeId],
) {
    let receiver = match nodes.get_mut(&m.to) {
        Some(n) if n.alive => n,
        _ => return, // 接收方死亡/不存在 → 丢包
    };

    match m.msg {
        RaftMessage::AppendEntries {
            term,
            leader_id,
            prev_index,
            prev_term,
            entries,
            leader_commit,
        } => {
            if term < receiver.current_term {
                // 拒绝（旧任期）
                inflight.push(Inflight {
                    from: m.to,
                    to: m.from,
                    msg: RaftMessage::AppendEntriesResp {
                        term: receiver.current_term,
                        success: false,
                        match_index: receiver.log.len(),
                    },
                    deliver: tick + 1,
                });
                return;
            }
            // 见到更高/相等任期 → 退为 Follower
            if term > receiver.current_term || receiver.role != Role::Follower {
                receiver.current_term = term.max(receiver.current_term);
                receiver.voted_for = None;
                receiver.role = Role::Follower;
                receiver.leader_id = Some(leader_id);
            }
            receiver.leader_id = Some(leader_id);
            receiver.last_contact_tick = tick;
            receiver.election_deadline = tick + election_timeout + rng.below(3);

            let consistent = if prev_index == 0 {
                true
            } else {
                receiver.log.len() >= prev_index
                    && receiver.log[prev_index - 1].term == prev_term
            };
            if !consistent {
                inflight.push(Inflight {
                    from: m.to,
                    to: m.from,
                    msg: RaftMessage::AppendEntriesResp {
                        term: receiver.current_term,
                        success: false,
                        match_index: receiver.log.len(),
                    },
                    deliver: tick + 1,
                });
                return;
            }
            if !entries.is_empty() {
                receiver.truncate_after(prev_index);
                for e in entries {
                    receiver.append(e);
                }
            }
            if leader_commit > receiver.commit_index {
                receiver.commit_index = leader_commit.min(receiver.log.len());
            }
            receiver.apply_committed();
            inflight.push(Inflight {
                from: m.to,
                to: m.from,
                msg: RaftMessage::AppendEntriesResp {
                    term: receiver.current_term,
                    success: true,
                    match_index: receiver.log.len(),
                },
                deliver: tick + 1,
            });
        }
        RaftMessage::AppendEntriesResp {
            term,
            success,
            match_index,
        } => {
            if term < receiver.current_term {
                return;
            }
            if term > receiver.current_term {
                receiver.current_term = term;
                receiver.role = Role::Follower;
                receiver.voted_for = None;
                receiver.leader_id = None;
                return;
            }
            // 仅 Leader 关心响应
            if receiver.role != Role::Leader {
                return;
            }
            receiver.last_resp.insert(m.from, tick);
            if success {
                receiver.match_index.insert(m.from, match_index);
                let ni = match_index + 1;
                let cur = receiver.next_index.get(&m.from).copied().unwrap_or(1);
                if ni > cur {
                    receiver.next_index.insert(m.from, ni);
                }
            } else {
                // 回退 next_index
                let cur = receiver.next_index.get(&m.from).copied().unwrap_or(1);
                let back = cur.saturating_sub(1).max(1);
                receiver.next_index.insert(m.from, back);
            }
            // 重新尝试提交：扫描 commit_index 之上"当前任期且多数派已复制"的最高位置并跳转
            // （提交当前任期条目会隐式提交其前所有条目，不能遇旧任期条目就 break）。
            let mut new_commit = receiver.commit_index;
            for n in (receiver.commit_index + 1)..=receiver.log.len() {
                if receiver.log[n - 1].term == receiver.current_term {
                    let cnt = receiver.match_index.values().filter(|&&x| x >= n).count();
                    if cnt >= majority(node_ids.len() as u64) && n > new_commit {
                        new_commit = n;
                    }
                }
            }
            receiver.commit_index = new_commit;
            receiver.apply_committed();
        }
        RaftMessage::RequestVote {
            term,
            candidate_id,
            last_log_term,
            last_log_index,
        } => {
            if term < receiver.current_term {
                inflight.push(Inflight {
                    from: m.to,
                    to: m.from,
                    msg: RaftMessage::RequestVoteResp {
                        term: receiver.current_term,
                        vote_granted: false,
                    },
                    deliver: tick + 1,
                });
                return;
            }
            if term > receiver.current_term {
                receiver.current_term = term;
                receiver.voted_for = None;
                receiver.role = Role::Follower;
                receiver.leader_id = None;
            }
            let up_to_date = match receiver.log.last() {
                None => true,
                Some(last) => {
                    last_log_term > last.term
                        || (last_log_term == last.term && last_log_index >= receiver.log.len())
                }
            };
            let grant = (receiver.voted_for.is_none() || receiver.voted_for == Some(candidate_id))
                && up_to_date;
            if grant {
                receiver.voted_for = Some(candidate_id);
                receiver.election_deadline = tick + election_timeout + rng.below(3);
            }
            inflight.push(Inflight {
                from: m.to,
                to: m.from,
                msg: RaftMessage::RequestVoteResp {
                    term: receiver.current_term,
                    vote_granted: grant,
                },
                deliver: tick + 1,
            });
        }
        RaftMessage::RequestVoteResp { term, vote_granted } => {
            if term < receiver.current_term {
                return;
            }
            if term > receiver.current_term {
                receiver.current_term = term;
                receiver.role = Role::Follower;
                receiver.voted_for = None;
                receiver.leader_id = None;
                return;
            }
            if receiver.role != Role::Candidate {
                return;
            }
            if vote_granted {
                receiver.votes.insert(m.from);
            }
            if receiver.votes.len() >= majority(node_ids.len() as u64) {
                // 成为 Leader：追加 no-op 以在本任期推进 commit
                receiver.role = Role::Leader;
                receiver.leader_id = Some(receiver.id);
                receiver.append(LogEntry {
                    term: receiver.current_term,
                    value: NOOP,
                    real: false,
                    client_id: None,
                });
                receiver.match_index.clear();
                receiver.next_index.clear();
                receiver.match_index.insert(receiver.id, receiver.log.len());
                for &fid in node_ids {
                    if fid != receiver.id {
                        receiver.next_index.insert(fid, receiver.log.len() + 1);
                        receiver.match_index.insert(fid, 0);
                    }
                }
            }
        }
    }
}

/// 端到端便捷：跑 Raft 场景 + 线性一致判定。
pub fn simulate_raft_and_check(cfg: &RaftScenarioConfig) -> (Vec<Op>, bool) {
    let history = RaftSimulator::run_raft_scenario(cfg).history;
    let ok = LinearizabilityChecker::check(&history);
    (history, ok)
}

#[cfg(test)]
mod raft_tests {
    use super::*;

    #[test]
    fn raft_all_seeds_linearizable() {
        for seed in 0u64..256 {
            let cfg = RaftScenarioConfig {
                seed,
                ..Default::default()
            };
            let (h, ok) = simulate_raft_and_check(&cfg);
            assert!(ok, "seed {seed} 非线化，history:\n{}", render_trace(&h));
        }
    }

    #[test]
    fn raft_deterministic() {
        let cfg = RaftScenarioConfig {
            seed: 2026,
            ..Default::default()
        };
        let a = RaftSimulator::run_raft_scenario(&cfg).history;
        let b = RaftSimulator::run_raft_scenario(&cfg).history;
        assert_eq!(render_trace(&a), render_trace(&b));
    }

    #[test]
    fn raft_acked_writes_survive_crash() {
        // 提高崩溃概率，验证已确认写不丢（线性化自然保证）。
        for seed in 0u64..128 {
            let cfg = RaftScenarioConfig {
                seed,
                crash_prob: 0.12,
                recover_prob: 0.2,
                partition_prob: 0.1,
                ticks: 200,
                num_client_ops: 12,
                ..Default::default()
            };
            let (h, ok) = simulate_raft_and_check(&cfg);
            assert!(ok, "seed {seed} 非线化（崩溃场景），history:\n{}", render_trace(&h));
        }
    }

    #[test]
    fn raft_has_successful_ops() {
        // 烟雾：默认配置下应当确实产生了成功操作（不是全 FAIL）。
        let cfg = RaftScenarioConfig::default();
        let h = RaftSimulator::run_raft_scenario(&cfg).history;
        let ok_count = h.iter().filter(|o| o.ok).count();
        assert!(ok_count >= 5, "成功操作过少：{ok_count}，trace:\n{}", render_trace(&h));
    }

    /// 多节点 Jepsen 式线性一致验证（桥接仓库待办"多节点 Jepsen ⏳"，参考模型层）。
    ///
    /// 把 `RaftSimulator` 从默认 3 节点扩到 **5 节点**（多数派=3），在更高强度的
    /// 并发分区/崩溃/恢复故障注入下，跨多随机种子采样客户端历史，用独立的
    /// `LinearizabilityChecker`（Wing & Gong）对**完整历史**做线性化判定。
    /// 这是 Jepsen 范式在参考模型层的实现：history → 线性化检查器，故障由 nemesis 注入。
    ///
    /// 与 3 节点测试的区别：5 节点容错更强（可同时丢 2 节点），能暴露 3 节点下
    /// 触发不到的多数派/选举交互；同时确认"扩节点数"本身不破坏线性一致。
    ///
    /// 性质断言只针对"成功操作"（`check` 内部已过滤 `ok`），但本测试额外记录每个种子的
    /// 成功操作数并要求非空下限，避免"history 全 FAIL → 平凡线性化"的假绿。
    #[test]
    fn raft_multinode_jepsen_linearizable() {
        let mut lin_failures: Vec<(u64, usize, String)> = Vec::new();
        let mut min_ok: usize = usize::MAX;
        let mut total_ok: usize = 0;
        const SEEDS: u64 = 128;
        for seed in 0u64..SEEDS {
            let cfg = RaftScenarioConfig {
                seed,
                nodes: 5,
                num_client_ops: 14,
                ticks: 300,
                election_timeout: 5,
                fresh_ticks: 3,
                // 偶发故障（不是持续故障）：崩溃概率低、恢复快，使集群在故障间隙仍能
                // 选出新鲜 Leader 并推进提交——这正是真实 Raft 在随机超时下的"最终"活性。
                // 若调得过于激进，集群长期无 Leader，历史为空 → 平凡线性化（假绿），
                // 由下方 min_ok 下限拦截。
                partition_prob: 0.10,
                partition_steps: 3,
                crash_prob: 0.02,
                recover_prob: 0.20,
            };
            let history = RaftSimulator::run_raft_scenario(&cfg).history;
            let ok_count = history.iter().filter(|o| o.ok).count();
            total_ok += ok_count;
            if ok_count < min_ok {
                min_ok = ok_count;
            }
            if !LinearizabilityChecker::check(&history) {
                lin_failures.push((seed, ok_count, render_trace(&history)));
            }
        }
        assert!(
            lin_failures.is_empty(),
            "多节点(5) Jepsen 线性一致违例：{}/{} 种子失败；首个失败种子 trace:\n{}",
            lin_failures.len(),
            SEEDS,
            lin_failures.first().map(|(_, _, t)| t.as_str()).unwrap_or("")
        );
        assert!(
            min_ok >= 4,
            "多节点(5) Jepsen 成功操作数下限过低（min_ok={min_ok}），性质判定可能平凡；\
             检查 nemesis 是否过于激进导致集群长期无 Leader",
            min_ok = min_ok
        );
        println!(
            "raft_multinode_jepsen_linearizable 通过: {} 种子全线性化；成功操作合计 {}（平均 {:.1}），最少 {}",
            SEEDS, total_ok, total_ok as f64 / SEEDS as f64, min_ok
        );
    }

    /// 实现侧 Liveness 活性桥（桥接 SPEC_IMPL_MAP §7 的 ⚠️ 建模抽象）。
    ///
    /// TLA+ `RaftMultiSlot_live` 证明了：在"可靠时序假设"下
    /// `RaftLeaderLive`（□◇ 存在 Leader）与 `RaftTermination`（◇ commitIndex>0）成立。
    /// 该假设里"至多一个候选""每任期至多一条写"是有限模型的抽象，真实 Raft 靠
    /// **随机化选举超时**保证"最终"收敛。本测试在**实现层**直接断言：
    /// 跨 256 个随机种子、随机化选举超时 + 随机分区/崩溃下，集群终将选出 Leader 并推进提交。
    /// 这是把形式化 Liveness 证明接回生产的端到端活性护栏——若实现改坏（如随机超时失效、
    /// 选主死锁），此处必红。
    #[test]
    fn raft_liveness_under_random_timeouts() {
        let mut failures = Vec::new();
        for seed in 0u64..256 {
            let cfg = RaftScenarioConfig {
                seed,
                nodes: 3,
                election_timeout: 5,
                ticks: 400,
                // num_client_ops 设很大，确保主循环跑满 ticks（不被"录满 N 条操作"提前退出），
                // 否则未提交时可能误判；活性必须在"足够长时间窗"内成立。
                num_client_ops: 1000,
                partition_prob: 0.1,
                partition_steps: 3,
                crash_prob: 0.03,
                recover_prob: 0.15,
                fresh_ticks: 3,
            };
            let r = RaftSimulator::run_raft_scenario(&cfg);
            // (1) 终将选出 Leader；(2) 终将推进 commit（commit_index > 0）。
            if !r.leader_elected || r.max_commit_index == 0 {
                failures.push((seed, r.leader_elected, r.max_commit_index));
            }
        }
        assert!(
            failures.is_empty(),
            "随机超时下未达活性的种子数 = {}；示例（seed, leader_elected, max_commit_index）：{:?}",
            failures.len(),
            failures.iter().take(5).collect::<Vec<_>>()
        );
    }
}
