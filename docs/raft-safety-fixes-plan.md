# Raft 安全性修复计划（基于 Jepsen/论文对标核验）

> 2026-08-08 基于业界分布式数据库（Jepsen etcd 测试 + Raft 论文 Figure 8）已知数据丢失场景，
> 逐个核验 PKS-DB 的 Raft 实现，发现 7 个真实问题。本文档是修复计划。
> 每项带 `file:line` 证据 + 根因 + 修法。

## 已修复

| 问题 | Commit | 说明 |
|:---|:---|:---|
| replicate_batch 假成功 | `edb53c08` | Majority未达成/复制失败时返回Err（之前返回Ok导致客户端假成功） |

## 修复优先级

| 优先级 | 问题 | 后果 | 改动量 | 状态 |
|:---|:---|:---|:---|:---|
| **P0** | #1 Election Restriction | 已提交数据被覆盖丢失 | 4处 | ✅ f0b7000d |
| **P0** | #2 Figure 8 noop + term检查 | 旧term条目复活 | 3处+序列化 | ✅ f0b7000d |
| **P1** | #3 Truncate分叉后缀 | 日志分叉不修复、双重apply | 1处 | ✅ f0b7000d |
| **P1** | #4 Snapshot回退 | 落后副本永远追不上 | 4处+新字段 | ✅ 002d2f32 |
| **P2** | #5 Stale Leader Read | 分区后返回过期数据 | leader_id改term感知 | ✅ 本轮 |
| **P2** | #6 Client Dedup | 重试重复写入 | 序列化兼容(大) | ⏸ DSQP层已有IdempotencyCache去重, Raft层不重复做 |
| **P3** | #7 Pre-Vote | 可用性抖动 | 新机制 | ⏸ 需协议扩展(RequestVote加pre_vote标记), 待后续 |

---

## P0-1: Election Restriction（选举限制）

### 根因
Raft §5.4.1 要求：投票时只投给 log 至少和自己在同一样新的候选人。当前 `try_vote` 完全缺失此检查。

### 4 处改动

**1a. `election.rs:211-212` — 填了错误的 last_log_index/last_log_term**
- 当前：`commit_index()`（错误，≠ last_log_index）和 `term - 1`（捏造）
- 修为：`next_log_index - 1` + 从 `log_store.term_for_index()` 查真实 term

**1b. `replication.rs:1091` — try_vote 加日志比较参数**
- 加 `(cand_last_index, cand_last_term)` 参数
- 在 voted_for 前加：`(cand_last_term, cand_last_index) >= (my_last_term, my_last_index)` 比较，不满足则拒绝

**1c. `election.rs:265` — handle_request_vote 透传字段**
- `try_vote(request.candidate_id, request.term, request.last_log_index, request.last_log_term)`

**1d. 测试**：log 落后节点投票被拒

---

## P1-1: Truncate Conflicting Suffix

### 根因
`handle_append_entries` 追加新条目前不截断分叉后缀。

### 1 处改动
- `replication.rs:994` persist_entries 前检查：`term_for_index(entry.index) != entry.term` 则先 `truncate(entry.index)`（方法已存在 raft_log.rs:632）

---

## P0-2: Figure 8 noop + term 检查

### 根因
become_leader 不追加 noop + advance_commit_index_multi 不检查 term。

### 3 处改动
1. `replication.rs:1062` become_leader 后追加 noop entry（复用 Checkpoint+空data，不改结构体）
2. `replication.rs:906` advance_commit_index_multi 加 `term_for_index(last_index)==current_term` 门禁
3. 测试：noop commit 后旧 term 条目才间接推进

---

## P1-2: Snapshot InstallSnapshot 回退

### 4 处改动
1. `raft_log.rs` RaftLogStore 加 `last_included_index/term` + 持久化 + term_for_index 快照边界
2. `replication.rs:755` replicate_to_followers 加 `next_index<=last_included` 时走 InstallSnapshot
3. `replication.rs:385` handle_install_snapshot 恢复后 truncate + set_last_included + 更新 next_log_index
4. `replication.rs:438` create_snapshot 持久化 last_included

---

## P2-1: Stale Leader Read
leader_id 改 (NodeId, term) 感知；handle_append_entries 收到更高 term 时回写；is_local_leader 校验 term。

## P2-2: Client Dedup
WalEntry 加 request_id + 序列化兼容；replicate_batch 入口查重。

## P3: Pre-Vote
选举前加 pre-vote 预阶段。

---

## 执行顺序
P0-1 → P1-1 → P0-2 → P1-2 → P2-1 → P2-2 → P3
每步 cargo check 双路径零错误 + 针对性测试。
