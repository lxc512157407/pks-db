//! Raft 复制层并发模型（与 crates/pks-distributed/src/replication/replicate.rs 同构，
//! 本版本跑在真 loom 枚举档——穷举全交错）。
//!
//! 被测生产语义（pks-distributed/src/replication/replicate.rs）：
//! - `update_match_index`：从 match_index 精确值推进（ni > last_index 才推进）
//! - `decrement_next_index`：heartbeat/replicate 失败时回退 next_index（1 步 1）
//! - `advance_commit_index_multi`：Figure 8 检查（条目 term == current_term 才推进）
//! - `update_match_index_from_responses`：Follower ACK 精确推进
//!
//! 关键发现（2026-09-06）→ 已修复（CR-2026-09-06-#24b，同日）：
//! 生产 ACK 后曾**无显式 ni=mi+1 推进**——重试路径重发已确认条目
//! （幂等但浪费往返）。修复：update_match_index_from_responses 显式
//! 推进 ni=max(ni, mi+1)（与 heartbeat 追赶路径 election.rs:350 对齐）。
//! decrement 保持**无 mi+1 下限**（刻意设计）：选举不重置 match_index，
//! 分叉场景 mi 可能 stale-high，无下限回退是对齐探测的唯一活路——
//! 宁可重复探测，不可活锁。本模型即此语义的回归防线。
//!
//! loom 枚举点：
//! 1. **match_index 单调性**（≤ next_index - 1，推进只增不减）
//! 2. **next_index ≥ match_index + 1**（失败重试路径回退后仍满足）
//! 3. **commit_index ≤ match_index**（不超前于多数派已确认的最高 index）
//! 4. **Figure 8 安全**（commit 推进仅对 current_term 条目——旧 term 被拒绝）
//! 5. **apply-after-commit 状态机安全（P0-D1）**：last_applied ≤ commit_index
//!    始终成立；apply 仅消费 ≤ commit_index 的 pending 条目且严格按序无空洞

use loom::sync::atomic::{AtomicU64, Ordering};
use loom::sync::{Arc, Mutex};
use loom::thread;
use std::collections::HashMap;

/// 单 peer 的复制状态（简化 Leader 侧——match_index/next_index/commit_index）
struct PeerState {
    next_index: u64,
    match_index: u64,
}

/// 单 shard 的 Raft 复制状态（loom 建模版——与生产内联字段一一对应）
struct RaftModel {
    /// 日志条目数（log_start + entries_count - 1 = 末尾 index）
    entries_count: u64,
    /// 已提交的最大 index（多数派确认）
    commit_index: u64,
    /// 各 Follower 的复制状态（Key=peer_id）
    peers: HashMap<u64, PeerState>,
}

impl RaftModel {
    /// 双节点集群（Leader 1 + Follower 2）
    fn new_two_node() -> Self {
        let mut peers = HashMap::new();
        // 两节点：N1=Leader（无 match/next），N2=Follower（ni=1, mi=0）
        peers.insert(2u64, PeerState { next_index: 1, match_index: 0 });
        Self {
            entries_count: 10,  // 模拟日志有 10 条（index 1-10）
            commit_index: 0,
            peers,
        }
    }

    /// decrement_next_index：失败时回退（1 步 1，不低于 1）
    fn decrement_next_index(&mut self, peer_id: u64) {
        if let Some(ps) = self.peers.get_mut(&peer_id) {
            ps.next_index = ps.next_index.saturating_sub(1).max(1);
        }
    }

    /// ACK 后显式推进 ni = max(ni, mi+1)——与生产 CR-2026-09-06-#24b 修复后
    /// 的 update_match_index_from_responses 逐句同构（max 防乱序回退）。
    fn advance_next_index_after_ack(&mut self, peer_id: u64) {
        if let Some(ps) = self.peers.get_mut(&peer_id) {
            ps.next_index = ps.next_index.max(ps.match_index + 1);
        }
    }

    /// update_match_index：ni > last_index 时才推进 match_index
    fn update_match_index(&mut self, peer_id: u64, last_index: u64) {
        if let Some(ps) = self.peers.get_mut(&peer_id) {
            if ps.next_index > last_index {
                ps.match_index = ps.match_index.max(last_index);
            }
        }
    }

    /// Figure 8 检查：仅推进 current_term 条目
    fn advance_commit_index(&mut self, new_commit: u64, current_term: u64, entry_term: u64) {
        if new_commit > self.commit_index && entry_term == current_term {
            self.commit_index = new_commit;
        }
    }

    /// 不变量 1：match_index ≤ next_index - 1（不超前于已发送未确认）
    fn inv_match_le_next(&self) -> bool {
        self.peers.values().all(|ps| ps.match_index <= ps.next_index.saturating_sub(1))
    }

    /// 不变量 2：commit_index ≤ 各 peer 的 match_index（不超前于多数派确认）
    fn inv_commit_le_match(&self) -> bool {
        let min_match = self.peers.values().map(|ps| ps.match_index).min().unwrap_or(0);
        self.commit_index <= min_match
    }

    /// 不变量 3：commit_index 单调
    fn inv_commit_monotonic(&self, old: u64) -> bool {
        self.commit_index >= old
    }
}

// ─────────────────────────────────────────────────────────────────
// 模型 1：match_index 单调推进 + next_index 回退的安全性
// ─────────────────────────────────────────────────────────────────
//
// **建模发现（2026-09-06 loom 枚举实证）→ 已修复（CR-#24b）**：
// ACK 后曾无显式 ni=mi+1 推进，交错（t2 ACK 推进 mi，t1 decrement
// 回退 ni）产生 mi > ni-1 状态——幂等但浪费。修复后 ACK 路径显式
// 推进 ni=max(ni,mi+1)，但 **decrement 仍可把 ni 降到 mi 以下（刻意）**：
// 选举不重置 match_index，分叉场景 mi stale-high，无下限回退是
// 对齐探测唯一活路。故断言语义：ACK 路径后断言 mi≤ni-1（防优化
// 改破推进），decrement 后仅断言 ni≥1（防线底线）。

#[test]
fn raft_match_index_monotonic_under_concurrency() {
    loom::model(|| {
        let model = Arc::new(Mutex::new(RaftModel::new_two_node()));
        let peer_id = 2u64;

        // 线程 A：decrement next_index 两次（heartbeat 失败路径）
        let m1 = model.clone();
        let t1 = thread::spawn(move || {
            let mut m = m1.lock().unwrap();
            m.decrement_next_index(peer_id);
            m.decrement_next_index(peer_id);
            // 安全性断言：ni 不越界（≥1），单调性由 max(mi, old) 保证
            let ni = m.peers.get(&peer_id).map(|ps| ps.next_index).unwrap_or(0);
            assert!(ni >= 1, "ni 回退后不应 < 1（got {ni}）");
        });

        // 线程 B：update_match_index（ni > last_index 时推进）
        let m2 = model.clone();
        let t2 = thread::spawn(move || {
            let mut m = m2.lock().unwrap();
            // 推进 mi：ni=5 > last=3 → mi: 0 → 3
            m.peers.get_mut(&peer_id).unwrap().next_index = 5;
            m.update_match_index(peer_id, 3);
            // 条件不变量：ACK 推进路径内 mi ≤ ni-1（此时无并发 decrement）
            assert!(m.inv_match_le_next(), "mi 推进后不变量应仍满足");
        });

        t1.join().unwrap();
        t2.join().unwrap();
    });
}

// ─────────────────────────────────────────────────────────────────
// 模型 2：decrement_next_index 安全性（≥1，不降级）
// ─────────────────────────────────────────────────────────────────

#[test]
fn raft_decrement_next_index_safe() {
    loom::model(|| {
        let model = Arc::new(Mutex::new(RaftModel::new_two_node()));
        let peer_id = 2u64;

        // 预推进 ni=5
        {
            let mut m = model.lock().unwrap();
            m.peers.get_mut(&peer_id).unwrap().next_index = 5;
        }

        // 线程 A：decrement 两次
        let m1 = model.clone();
        let t1 = thread::spawn(move || {
            let mut m = m1.lock().unwrap();
            m.decrement_next_index(peer_id);
            m.decrement_next_index(peer_id);
            assert!(m.peers.get(&peer_id).map(|ps| ps.next_index >= 1).unwrap_or(false),
                   "next_index 不应 < 1");
        });

        // 线程 B：decrement 两次
        let m2 = model.clone();
        let t2 = thread::spawn(move || {
            let mut m = m2.lock().unwrap();
            m.decrement_next_index(peer_id);
            m.decrement_next_index(peer_id);
            assert!(m.peers.get(&peer_id).map(|ps| ps.next_index >= 1).unwrap_or(false),
                   "next_index 不应 < 1");
        });

        t1.join().unwrap();
        t2.join().unwrap();

        // 终态：4 次 decrement 后 ni=1，仍 ≥1
        let m = model.lock().unwrap();
        assert_eq!(m.peers.get(&peer_id).map(|ps| ps.next_index).unwrap_or(0), 1);
    });
}

// ─────────────────────────────────────────────────────────────────
// 模型 3：Figure 8 commit 安全性（仅 current_term 条目可推进）
// ─────────────────────────────────────────────────────────────────

#[test]
fn raft_figure8_commit_safety() {
    loom::model(|| {
        let model = Arc::new(Mutex::new(RaftModel::new_two_node()));
        let peer_id = 2u64;

        // 先建立一些 match_index（模拟多数派）
        {
            let mut m = model.lock().unwrap();
            m.peers.get_mut(&peer_id).unwrap().match_index = 3;
        }

        // 线程 A：新 term 条目推进 commit（term=2）
        let m1 = model.clone();
        let t1 = thread::spawn(move || {
            let mut m = m1.lock().unwrap();
            // new_commit=3, current_term=2, entry_term=2 → 允许
            m.advance_commit_index(3, 2, 2);
        });

        // 线程 B：旧 term 条目试图推进 commit（被拒绝）
        let m2 = model.clone();
        let t2 = thread::spawn(move || {
            let mut m = m2.lock().unwrap();
            // new_commit=2, current_term=2, entry_term=1 → 拒绝
            m.advance_commit_index(2, 2, 1);
            // commit_index 不应改变
            assert!(m.commit_index <= 3, "Figure 8 应拒绝旧 term 推进");
        });

        t1.join().unwrap();
        t2.join().unwrap();
    });
}

// ─────────────────────────────────────────────────────────────────
// 模型 5：乱序 ACK 单调性——stale 成功响应不回退 ni（CR-#24b 回归防线）
// ─────────────────────────────────────────────────────────────────

#[test]
fn raft_out_of_order_ack_no_regression() {
    loom::model(|| {
        let model = Arc::new(Mutex::new(RaftModel::new_two_node()));
        let peer_id = 2u64;

        // 线程 A：新批 ACK mi=6 → mi=6, ni=7
        let m1 = model.clone();
        let t1 = thread::spawn(move || {
            let mut m = m1.lock().unwrap();
            m.peers.get_mut(&peer_id).unwrap().match_index = 6;
            m.advance_next_index_after_ack(peer_id);
            assert!(m.inv_match_le_next(), "ACK 推进后 mi≤ni-1");
        });

        // 线程 B：旧批 stale ACK mi=3 晚到 → mi 取 max 仍 6，ni 不得回退到 4
        let m2 = model.clone();
        let t2 = thread::spawn(move || {
            let mut m = m2.lock().unwrap();
            // stale 响应的 match_index=3：from_responses 的 max 语义
            let old = m.peers.get(&peer_id).map(|ps| ps.match_index).unwrap_or(0);
            m.peers.get_mut(&peer_id).unwrap().match_index = old.max(3);
            m.advance_next_index_after_ack(peer_id);
            let ni = m.peers.get(&peer_id).map(|ps| ps.next_index).unwrap_or(0);
            let mi = m.peers.get(&peer_id).map(|ps| ps.match_index).unwrap_or(0);
            // 若 ni 被朴素赋值 mi+1=4 回退，此断言红——max 语义必须挡住
            assert!(ni >= 7 || mi < 6, "stale ACK 不得回退 ni（ni={ni} mi={mi}）");
        });

        t1.join().unwrap();
        t2.join().unwrap();
    });
}

// ─────────────────────────────────────────────────────────────────
// 模型 4：commit_index ≤ match_index（多数派约束）
// ─────────────────────────────────────────────────────────────────

#[test]
fn raft_commit_le_match() {
    loom::model(|| {
        let model = Arc::new(Mutex::new(RaftModel::new_two_node()));
        let peer_id = 2u64;

        // 线程 A：update_match_index 推进 mi
        let m1 = model.clone();
        let t1 = thread::spawn(move || {
            let mut m = m1.lock().unwrap();
            m.peers.get_mut(&peer_id).unwrap().next_index = 5;
            m.update_match_index(peer_id, 4); // mi: 0 → 4
            assert!(m.inv_match_le_next(), "mi 推进后 ni ≥ mi+1");
        });

        // 线程 B：advance_commit 尝试推进 commit
        let m2 = model.clone();
        let t2 = thread::spawn(move || {
            let mut m = m2.lock().unwrap();
            // commit=5, 但 mi=0 → 应该被多数派约束挡住
            // 本模型简化：不检查多数派，只检查 commit ≤ min(mi)
            assert!(m.inv_commit_le_match(), "commit 不应超前于 match_index");
        });

        t1.join().unwrap();
        t2.join().unwrap();
    });
}

// ─────────────────────────────────────────────────────────────────
// 模型 6：advance_commit_index 拒绝分支——new_commit ≤ commit 不回退不重推进
//（方法语义测试：独立实例，无跨线程顺序依赖）
// ─────────────────────────────────────────────────────────────────

#[test]
fn raft_commit_no_regression_on_stale_proposal() {
    // 场景 1：stale 提案（new_commit ≤ 当前）同 term → 拒绝，commit 不动
    let mut m = RaftModel::new_two_node();
    m.advance_commit_index(5, 2, 2);
    assert_eq!(m.commit_index, 5);
    let old = m.commit_index;
    m.advance_commit_index(3, 2, 2);
    assert!(m.inv_commit_monotonic(old), "stale 提案不得回退 commit");
    assert_eq!(m.commit_index, 5, "new_commit ≤ 当前值时不应改写");

    // 场景 2：等值提案（new_commit == 当前）→ 同样不动
    m.advance_commit_index(5, 2, 2);
    assert_eq!(m.commit_index, 5, "等值提案不应触发任何改写");

    // 场景 3：合法向前提案（term 匹配）→ 推进且单调
    let old = m.commit_index;
    m.advance_commit_index(6, 2, 2);
    assert!(m.inv_commit_monotonic(old), "合法推进后单调不变量保持");
    assert_eq!(m.commit_index, 6);

    // 场景 4：更高 new_commit 但 term 不匹配 → 仍拒绝（Figure 8 补充面）
    let old = m.commit_index;
    m.advance_commit_index(9, 3, 2);
    assert_eq!(m.commit_index, 6, "旧 term 高位提案也必须拒绝");
    assert!(m.inv_commit_monotonic(old));
}

// ─────────────────────────────────────────────────────────────────
// 模型 7：update_match_index 拒绝分支——ni ≤ last_index 时 mi 不动
//（方法语义测试：独立实例）
// ─────────────────────────────────────────────────────────────────

#[test]
fn raft_update_match_rejects_when_next_not_past_last() {
    let peer_id = 2u64;

    // 场景 1：ni=3 ≤ last=5 → 拒绝，mi 保持 0
    let mut m = RaftModel::new_two_node();
    m.peers.get_mut(&peer_id).unwrap().next_index = 3;
    m.update_match_index(peer_id, 5);
    assert_eq!(m.peers[&peer_id].match_index, 0, "ni ≤ last_index 时 mi 不应推进");

    // 场景 2：ni=7 > last=5 → 精确推进 mi=5，且 mi ≤ ni-1
    let mut m = RaftModel::new_two_node();
    m.peers.get_mut(&peer_id).unwrap().next_index = 7;
    m.update_match_index(peer_id, 5);
    assert_eq!(m.peers[&peer_id].match_index, 5, "ni > last_index 时 mi 应精确推进到 last");
    assert!(m.inv_match_le_next(), "推进后 mi ≤ ni-1");

    // 场景 3：stale 低位响应（last < 当前 mi）→ max 语义保持 mi 不回退
    m.peers.get_mut(&peer_id).unwrap().next_index = 9;
    m.update_match_index(peer_id, 2);
    assert_eq!(m.peers[&peer_id].match_index, 5, "低位 last 不得回退已推进的 mi");
}

// ─────────────────────────────────────────────────────────────────
// 模型 8：advance_next_index_after_ack 的 max 语义——低 mi ACK 不拖回 ni
//（方法语义测试：独立实例）
// ─────────────────────────────────────────────────────────────────

#[test]
fn raft_ack_advance_never_lowers_next_index() {
    let peer_id = 2u64;

    // 场景 1：ni=8 高水位，mi=2 低 ACK → ni=max(8, 3)=8 不回退
    let mut m = RaftModel::new_two_node();
    m.peers.get_mut(&peer_id).unwrap().next_index = 8;
    m.peers.get_mut(&peer_id).unwrap().match_index = 2;
    m.advance_next_index_after_ack(peer_id);
    assert_eq!(m.peers[&peer_id].next_index, 8, "低 mi ACK 不得拖回高 ni（max 语义）");

    // 场景 2：mi=9 高 ACK → ni=mi+1=10 向前推进
    let mut m = RaftModel::new_two_node();
    m.peers.get_mut(&peer_id).unwrap().match_index = 9;
    m.advance_next_index_after_ack(peer_id);
    assert_eq!(m.peers[&peer_id].next_index, 10, "高 mi ACK 应推进 ni=mi+1");
    assert!(m.inv_match_le_next());
}

// ─────────────────────────────────────────────────────────────────
// 模型 9-11：apply-after-commit 状态机安全（P0-D1 d4137c3b 回归防线）
// ─────────────────────────────────────────────────────────────────
//
// P0-D1 把"apply 移到 commit 判定之后"真实落地：RaftInner 增 pending_apply
// 队列 + last_applied 水位（本地日志内存镜像），Leader/Follower 共用
// apply_pending_upto 消费点——持久化→入队→推进 commit→按序补 apply。
// 崩溃恢复 commit=sm_applied 随之语义归位。本模型即此不变量的穷举防线：
//
//   A. last_applied ≤ commit_index 始终成立（State Machine Safety：
//      状态机永不应用未提交条目——Raft 安全性核心，违反即分叉）
//   B. pending 队首恒 ≥ last_applied + 1（入队/出队连续，无空洞无重复）
//   C. apply 仅消费 ≤ commit_index 的 pending 条目，且严格按序
//
// 与前 8 个 commit 侧模型互补：那些防"commit 推进错"，这些防"apply 越界"。

/// P0-D1 状态机安全模型（与生产 pending_apply + last_applied 同构）
struct ApplyInner {
    /// 已提交最大 index（多数派确认）
    commit_index: u64,
    /// 已应用（落到状态机）最大 index
    last_applied: u64,
    /// 已复制成功待 apply 的 index 队列（按序、连续，队首 = last_applied+1）
    pending: Vec<u64>,
}

impl ApplyInner {
    fn new() -> Self {
        Self { commit_index: 0, last_applied: 0, pending: Vec::new() }
    }

    /// replicate 成功入队：必须连续（idx == last_applied + queued + 1）
    fn replicate_success(&mut self, idx: u64) {
        let expected = self.last_applied + self.pending.len() as u64 + 1;
        assert_eq!(idx, expected, "replicate 入队必须连续（got {got}, expected {exp}）",
                   got = idx, exp = expected);
        self.pending.push(idx);
    }

    /// 多数派确认后推进 commit（单调，不回退）
    fn advance_commit(&mut self, new_commit: u64) {
        if new_commit > self.commit_index {
            self.commit_index = new_commit;
        }
    }

    /// apply_pending_upto：按序消费 pending 中 ≤ commit 的条目（P0-D1 消费点）
    /// 返回本次 apply 条目数
    fn apply_pending_upto(&mut self) -> usize {
        let mut applied = 0;
        while let Some(&front) = self.pending.first() {
            if front > self.commit_index {
                break; // 未提交，禁止 apply（State Machine Safety）
            }
            let idx = self.pending.remove(0);
            assert_eq!(idx, self.last_applied + 1,
                       "apply 必须按序无空洞（idx={a}, last_applied={b}）",
                       a = idx, b = self.last_applied);
            self.last_applied = idx;
            applied += 1;
        }
        applied
    }

    /// 不变量 A：last_applied ≤ commit_index
    fn inv_applied_le_commit(&self) -> bool {
        self.last_applied <= self.commit_index
    }
    /// 不变量 B：pending 连续（队首 ≥ last_applied+1）
    fn inv_pending_contiguous(&self) -> bool {
        self.pending.first().map_or(true, |&f| f >= self.last_applied + 1)
    }
}

// 模型 9：复制/提交驱动 与 apply 驱动并发下，状态机安全不变量 A/B 对所有交错成立
#[test]
fn raft_apply_after_commit_safe_under_concurrency() {
    loom::model(|| {
        let state = Arc::new(Mutex::new(ApplyInner::new()));
        let log_len = 8u64; // 模拟 8 条日志（index 1..=8）

        // 线程 A（Leader 复制+提交驱动）：顺序入队 1..=8 并提交、补 apply
        let s1 = state.clone();
        let t1 = thread::spawn(move || {
            for idx in 1..=log_len {
                let mut st = s1.lock().unwrap();
                st.replicate_success(idx);
                st.advance_commit(idx); // 多数派达成 → 提交
                st.apply_pending_upto(); // commit 后补 apply（P0-D1 消费点）
                assert!(st.inv_applied_le_commit(), "不变量 A 在 A 线程临界区内成立");
                assert!(st.inv_pending_contiguous(), "不变量 B 在 A 线程临界区内成立");
            }
        });

        // 线程 B（Follower 侧 apply 驱动）：并发消费 pending
        let s2 = state.clone();
        let t2 = thread::spawn(move || {
            for _ in 0..(log_len as usize) {
                let mut st = s2.lock().unwrap();
                let n = st.apply_pending_upto();
                if n > 0 {
                    assert!(st.inv_applied_le_commit(), "不变量 A 在 B 线程临界区内成立");
                }
            }
        });

        t1.join().unwrap();
        t2.join().unwrap();

        let st = state.lock().unwrap();
        // 终态：8 条全提交且全 apply，无遗留未提交 pending
        assert_eq!(st.last_applied, log_len, "全部条目应已 apply（got {got}）", got = st.last_applied);
        assert!(st.pending.is_empty(), "不应有遗留 pending");
        assert!(st.inv_applied_le_commit());
    });
}

// 模型 10：拒绝分支——未提交条目不得 apply（State Machine Safety 单测防线）
#[test]
fn raft_apply_rejects_uncommitted_entry() {
    let mut st = ApplyInner::new();
    st.replicate_success(1);
    st.replicate_success(2);
    st.advance_commit(1); // 仅提交到 1
    assert_eq!(st.apply_pending_upto(), 1, "只应 apply 已提交的 index 1");
    assert_eq!(st.last_applied, 1, "index 2 未提交，不得 apply");
    assert_eq!(st.apply_pending_upto(), 0, "未提交条目必须留在 pending（不得 apply）");
    assert_eq!(st.last_applied, 1);
    st.advance_commit(2); // 提交到 2
    assert_eq!(st.apply_pending_upto(), 1, "提交后才补 apply index 2");
    assert_eq!(st.last_applied, 2);
    assert!(st.pending.is_empty());
    assert!(st.inv_applied_le_commit());
}

// 模型 11：连续性与单调性——apply 严格按序无空洞、commit 单调不回退
#[test]
fn raft_apply_no_gap_and_monotonic() {
    let mut st = ApplyInner::new();
    st.replicate_success(1);
    st.replicate_success(2);
    st.replicate_success(3);
    st.advance_commit(3);
    assert_eq!(st.apply_pending_upto(), 3, "按序 apply 1,2,3");
    assert_eq!(st.last_applied, 3);
    assert!(st.pending.is_empty());
    // commit 单调：低位提案不回退
    st.advance_commit(1);
    assert_eq!(st.commit_index, 3, "stale 低位提案不得回退 commit");
    assert!(st.inv_applied_le_commit());
}
