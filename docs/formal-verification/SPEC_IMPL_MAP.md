# 规约 ↔ 实现 字段级对照（SPEC_IMPL_MAP）

> **目的**：本文件闭合 PKS-DB 形式化验证的 P0 盲区——生产共识/事务路径
> `crates/pks-distributed` 与 `crates/pks-common` 是**独立实现**，不复用仿真层
> `crates/pks-deterministic-sim/src/raft.rs`。TLA+ 规约验证的是“参考/仿真模型 + 对生产模块
> 的弥补性覆盖”。本对照表把每条规约的**变量 / 动作 / 不变量**逐项对应到生产源码的
> **函数 / 状态 / 守卫**，供 reviewer 在改这些源码时核对是否发生“规约漂移”。
>
> 配套护栏：`.github/workflows/formal-verification.yml` 的 `paths` 已包含下列生产源码文件，
> 改动即自动重跑对应规约（见各表末行）。

---

## 1. `LeaderLease.tla` ↔ `crates/pks-distributed/src/leader_lease.rs`

**对应安全性质**：`LeaseReadSafety`——Lease 有效 ⇒ 其记录的 (leader, term) 必与集群当前一致，
否则 Follower 可能用旧 Lease 服务本地读 → 读到过期数据（线性一致违例）。

| 规约（TLA+） | 生产实现（`leader_lease.rs`） | 一致性核对点 |
|---|---|---|
| `currentTerm` | `ReplicationCoordinator` 的当前 term（集群任期） | 任期来源一致 |
| `leader` | coordinator 认知的当前 Leader | 同上 |
| `heartbeatAge` | `LeaseState.granted_at.elapsed()`（距上次续约的时长，封顶） | `renew_lease` 重置 `granted_at` |
| `leaseTerm` | `LeaseState.term` | `renew_lease(leader_id, term)` 写入 |
| `leaseLeader` | `LeaseState.leader_id` | `renew_lease(leader_id, term)` 写入 |
| `LeaderHeartbeat` | `renew_lease()`：收到 Leader heartbeat → `granted_at=now, term, leader_id` | 动作一一对应 |
| `LeaderStall` | 未收到 heartbeat：`granted_at.elapsed()` 持续增长，直至 `is_valid()` 为假 | 时间推进一致 |
| `CrashLeader` | coordinator 检测到 Leader 失联（触发选举） | 事件对应 |
| `ElectNewLeader` | 新 Leader 在新任期选出；**此时 Follower 的 Lease 尚未刷新**（须等新 Leader 发心跳才 `renew_lease`） | ⚠️ 危险窗口：规约刻意建模“选举后 Lease 不立即刷新” |
| `LeaseReadSafety` | `decide_read_mode()` 返回 `LeaseRead` 的前提是 `is_valid() && in_safe_window()`，且 Lease 的 (leader_id, term) 是续约时写的 | 代码靠 `duration < ElectionTimeout` 保证安全 |

**关键不变量锚点**：规约证明的安全性条件是 `LeaseDuration < ElectionTimeout`（业界经验法则）。
代码侧由 `renew_lease` 的 `duration = rtt*2 + 50ms`（远小于选举超时）+ `in_safe_window()`
（前 80% 窗口降级为 Read Index）共同保障。`in_safe_window()` 是**纵深防御**，规约建模的是硬上界
`heartbeatAge < LeaseDuration`。

> ⚠️ **漂移风险**：若有人把 `duration` 公式改成可能 ≥ 选举超时，或去掉 `in_safe_window()` 降级，
> 规约仍会通过（因为 `LeaderLease.cfg` 的常量没变），但生产实现已不安全。**改 `leader_lease.rs`
> 的续约/降级逻辑时必须同步复核本对照与 `.cfg` 常量。**

---

## 2. `Membership.tla` ↔ `crates/pks-distributed/src/membership.rs`

**对应安全性质**：`QuorumIntersection`——单步成员变更在途时，新旧配置任意一对多数派必相交，
否则可出现两套独立多数派 → 脑裂选两个 Leader。

| 规约（TLA+） | 生产实现（`membership.rs`） | 一致性核对点 |
|---|---|---|
| `conf` | `ClusterConfig.nodes`（当前已提交成员） | 状态对应 |
| `newConf` | 在途成员变更（已 propose 未 commit 的新配置） | 状态对应 |
| `phase` | 是否存在“在途 membership 日志条目”（Transitioning / Stable） | 状态对应 |
| `majority(C) = Cardinality(C)\div2+1` | `ClusterConfig.replication.majority() = node_count/2+1` | ✅ 已用单元测试核验：3→2、4→3、2→2 |
| `ProposeChange`（对称差=1） | `validate_membership_change` + `propose_membership_change`：一次只增删一个节点 | 单步约束对应 |
| `CommitChange` | `apply_membership_change`（条目 commit 后生效） | 动作对应 |
| `AbortChange` | Leader 失联时放弃在途变更、回退旧配置 | 动作对应 |
| `QuorumIntersection` | membership.rs 模块头的安全性论证（Ongaro §4.3 单步 ⇒ 多数派必交） | 论证对应 |

> ✅ **已交叉验证**：规约的 `majority()` 与代码 `majority()` 数值完全一致；单步（±1）下
> TLC 证明 `QuorumIntersection` 永不被违反，与 membership.rs 注释的论证吻合。
> ⚠️ 代码未显式在运行时断言“多数派必交”，该保证依赖“单步 + 串行排队”约定——规约正是把这条
> 约定形式化。若代码放开为“可一次变更多节点”，规约（及 `Membership_buggy` 负向测试）会立刻告警。

---

## 3. `WALRecovery.tla` ↔ `crates/pks-common/src/wal.rs` + storage 层恢复协议

**对应安全性质**：`WALDurability`（已提交 LSN ≤ 已落盘 LSN，commit 不得越过 flush）+
`NoApplyUncommitted`（回放 LSN ≤ 已提交 LSN，绝不回放未提交）。

| 规约（TLA+） | 生产实现 | 一致性核对点 |
|---|---|---|
| `memLSN` | storage 层（`group_commit.rs` / `shared_wal.rs`）内存 WAL 尾，未 fsync | 状态对应（**不在 wal.rs，在 storage 层**） |
| `durableLSN` | 已 fsync 落盘的 WAL 尾（`SharedWal.global_lsn` 经 fsync 后） | 状态对应 |
| `committedLSN` | 已向客户端确认提交的最高 LSN（须 ≤ durableLSN） | WAL 规则对应 |
| `appliedLSN` | 已回放至状态机/存储的最高 LSN（须 ≤ committedLSN） | 回放对应 |
| `Append` | group commit 把 `WalEntry` 追加到内存 buffer | 动作对应 |
| `Flush` | fsync（group commit 批量刷盘），推进 `durableLSN` | 动作对应 |
| `Commit` | 事务提交确认（仅当 WAL 记录已 durable） | WAL 规则对应 |
| `Apply` | 崩溃恢复重放 / 应用到状态机 | 动作对应 |
| `Crash` | 进程崩溃：内存未落盘部分丢失，`memLSN := durableLSN` | 语义对应 |
| `WALDurability` | ARIES “先写日志后应用”契约；`wal.rs` 的 `prev_lsn`/`lsn` newtype 防止 Undo 链在回放时损坏 | 契约对应 |
| `NoApplyUncommitted` | `wal.rs` 的 `WalOpType::Commit` 标记作为回放闸门（未提交事务无 Commit 标记，不回放） | 契约对应 |

> ⚠️ **分层说明**：`wal.rs` 只下沉**线上数据结构契约**（LSN/TxnId newtype 跨域隔离 +
> `WalEntry` CRC32 防撕裂写），真正的崩溃恢复算法在 storage 层（`shared_wal.rs` /
> `group_commit.rs`）。本规约建模的是 storage 恢复协议**必须守住的两条铁律**。
> **改 storage 恢复逻辑或 `wal.rs` 的 LSN/CRC 契约时，必须对照本表复核这两条不变量。**

---

## 4. `SITransaction.tla` ↔ `crates/pks-common/src/transaction.rs` + 并发控制层

**对应安全性质**：`NoWriteWriteConflict`——SI 先提交者胜（FCW）：任意两个已提交事务若写同一
key，其 `[begin_ts, commit_ts)` 区间必不重叠，否则写写冲突（丢失更新）必 abort。

| 规约（TLA+） | 生产实现 | 一致性核对点 |
|---|---|---|
| `clock`（逻辑时钟） | `begin_ts` / `commit_ts` 的时间戳来源（HLC / 逻辑时钟） | 序关系对应 |
| `Active`（含 begin、write_key） | `Transaction` 在 `Active` 状态，持有 `begin_ts` 与待写 key 集合 | 状态对应（**规约把多 key 抽象为单 write_key 代表冲突**） |
| `Committed`（含 begin、commit、write_key） | `Transaction` 提交后写入 `commit_ts`（`commit_ts > begin_ts`，见单测） | 状态对应 |
| `Begin` | `begin()`：分配 `begin_ts` | 动作对应 |
| `Commit`（带 FCW 检测） | 并发控制层提交时分配 `commit_ts` 并做写写冲突检测（冲突则 abort） | 动作对应（**检测在 executor/concurrency 层，不在 transaction.rs**） |
| `Abort` | `RolledBack` 状态 / 显式回滚 | 动作对应 |
| `NoWriteWriteConflict` | SI 安全：两提交事务同 key 必可串行化（`commit_ts > begin_ts` + 冲突 abort） | 契约对应 |

> ⚠️ **分层说明**：`transaction.rs` 仅承载 `begin_ts`/`commit_ts` 时间戳契约（单测
> `transaction_commit_ts_transition` 断言 `commit_ts > begin_ts`）；实际的**先提交者胜冲突检测**
> 在 executor / 并发控制层。本规约把该层的 SI 提交契约形式化，是 `transaction.rs` 时间戳契约的
> 直接责任外延。**改事务时间戳分配或并发控制的冲突判定时，必须对照本表。**

---

## 5. `ElectionPreVote*.tla` ↔ `crates/pks-distributed/src/election.rs` + `replication/election.rs`

**对应安全性质**：`NoStaleTermInflation`——集群任期一旦被抬高，必来自一个**日志足够新**（Election
Restriction 通过）的候选人。结合 `StaleCannotReachQuorum`（陈旧候选人拿不到多数派），即得：
**日志陈旧的孤立/重启节点无法抬高任期，因而无法打断健康 Leader**（Ongaro 论文 §9.6 的
disruptive server 防护）。

| 规约（TLA+） | 生产实现 | 一致性核对点 |
|---|---|---|
| `currentTerm` | `ReplicationCoordinator::current_term()`（`replication/accessors.rs`） | 状态对应 |
| `leader` / `leaderTerm` | 协调器认知的 Leader（`known_leader`）及其当选任期 | 状态对应 |
| `leaderHealthy` | 当前 Leader 存活、仍能触达多数派（建模用抽象；见 `HealthyReachesMajority`） | 事件对应 |
| `inWindow`（心跳窗口节点集合） | `RaftInner::last_leader_contact`（`replication/mod.rs`）+ `ReplicationConfig::election_timeout_min()`：`now - last_leader_contact < min` ⇒ 在窗口内 | 状态对应（**本轮新增**） |
| `PreVoteAttempt` | `start_election()` 先 `broadcast_request_vote(pre_vote=true)`；对端 `handle_request_vote` → `pre_vote()`（**不改 term / voted_for / 不 step down**） | 动作一一对应 |
| `candidate ∉ inWindow` | 候选人自身须已 `should_start_election()` 为真（即它自己距 Leader 心跳 ≥ 自身超时 ≥ min） | 动作守卫对应 |
| `candFresh`（条件1&2 是否通过） | `pre_vote()` 条件1 `term >= inner.current_term`（`replication/election.rs`）+ 条件2 Election Restriction `(cand_last_term,cand_last_index) >= (my_last_term,my_last_index)` | ✅ 通过则窗口外对端授予，否则只得自己 1 票 |
| 授予集 `G ⊆ (Servers \ inWindow) \ {cand}` | **条件3(a)**：`if let Some(contact) = inner.last_leader_contact && contact.elapsed() < self.config.read().replication.election_timeout_min() { return false; }` | **本轮修复**：窗口内节点拒绝授予 ⇒ 授予集**只可能是窗口外节点** |
| `preVoteGrants` / `majority` | `broadcast_request_vote()` 返回含自己的票数；`start_election` 里 `let majority = self.node_count / 2 + 1;` | ✅ `majority` 数值与 `membership.rs`、单测口径一致（3→2、4→3） |
| `BecomeCandidate`（门禁 = `preVotePassed`） | `if pre_votes < majority { return; }` 之后才 `term = current_term + 1; coordinator.become_candidate(term)` | **核心**：任期自增被 pre-vote 结果门控 |
| `bumpFresh`（历史变量） | 无直接字段；抽象「最近一次任期自增来自新鲜候选人」这一**历史事实**，供不变量检验 | 提示：代码只有在 pre-vote 过半后才自增，故该事实恒真 |
| `ProbeWindow` | Leader 持续心跳（`send_heartbeat`）→ 窗口内节点集合随时间变化，但健康时恒 ≥ majority | 环境抽象 |
| `LeaderCrash` / `WindowShrink` | Leader 失联 → 各节点心跳窗口陆续过期（`ElectionTimer`） | 事件对应 |
| `ElectLeader` | `become_leader(term)`（`replication/election.rs`）→ 刷新 `last_leader_contact`，窗口重建为全体 | 动作对应 |
| `NoStaleTermInflation` | `pre_vote()` 条件2（Election Restriction）挡下日志落后的候选人 | 代码级保证 |
| `StaleCannotReachQuorum` | 同上：陈旧候选人只拿 1 票 < majority | 代码级保证 |
| `NoDisruptionWhenLeaderHealthy` | 条件3(a) 的窗口算术：`preVoteGrants <= n - \|inWindow\| <= n - majority < majority` | **本轮新增**，代码级保证 |
| `HealthyReachesMajority` | 「健康」定义；对应「心跳间隔 << 最小选举超时」（默认 50ms << 150ms，见 `types.rs`） | 配置前提，改常量须复核 |

### ✅ 5.1 条件3 缝隙：已发现 → 已修复（含形式化护栏）

**原缺陷**（`replication/election.rs::pre_vote` 条件3）：注释写「本节点认为当前 Leader 还活着
（heartbeat 在窗口内）→ 拒绝 pre-vote」，实现却只做 `inner.role != NodeRole::Leader`
（**只有 Leader 自己拒绝**）。后果：一个**日志已更新**（条件1&2 均通过）但被分区于 Leader 的节点，
向多数派探票时会得到**跟随者的授予**（跟随者 `role != Leader` 恒真）→ pre-vote 过半 → 自增任期 →
发 `RequestVote(term+1)` → 健康 Leader `step_down_to_follower` → **被打断**。
性质：**可用性扰动窗口**（一次多余重选），**不是安全性违例**（不选双 Leader、不丢已提交数据）。

**本轮修复（已落地）**：

1. **时效锚点下沉到协调器**（关键）：`RaftInner::last_leader_contact: Option<Instant>`
   （`crates/pks-distributed/src/replication/mod.rs`），在三处「Leader 此刻确实可达」刷新：
   - `handle_append_entries`（term ≥ current_term 的合法 Leader 消息，含空心跳）；
   - `handle_install_snapshot`（合法快照安装）；
   - `become_leader`（本节点即 Leader）。
   **为何必须在协调器**：`pre_vote()` 有**两条**调用路径——`ElectionManager::handle_request_vote`
   （进程内）与 `grpc_transport::server`（入站 RPC **直连协调器**，绕过 ElectionManager）。
   只有下沉才能同时覆盖两者（只改 `ElectionManager` 会漏掉 gRPC 面）。
2. **条件3 补 (a)**：`pre_vote()` 在条件1&2 之后、`role != Leader` 之前，加入
   「距上次合法 Leader 消息 < `election_timeout_min` → 拒绝」（Raft 论文 §9.6 / Ongaro 博士论文
   的安全规则；用**最小**选举超时而非上限，是「仍安全且对合法选举最不打扰」的取法）。
3. **观测面**：`ReplicationCoordinator::millis_since_leader_contact()`
   （`replication/accessors.rs`），供测试与运维排查「Follower 为何拒票」。
4. **形式化护栏**：
   - 安全侧 `ElectionPreVote.tla` 新增 `NoDisruptionWhenLeaderHealthy`（+ `HealthyReachesMajority`），
     并用**可穷举的集合关系**证明（见下）；TLC：448 distinct states，**No error**。
   - 负向 `ElectionPreVote_nocontact_buggy.tla` = **条件3(a) 缺失**（即修复前实现）的模型，
     TLC 在 `leaderHealthy=TRUE` 抓到 `NoDisruptionWhenLeaderHealthy` 违例（72 states）。
     **它同时是回退护栏**：若有人删掉条件3(a)，该用例的违例就是对实现的精确写照。
5. **单元测试**（`replication/election.rs::tests`，4 例）：
   窗口内拒票 / 窗口过期放行（保 Liveness）/ 无 Leader 接触照授（保持修复前行为）/
   条件1&2 未被破坏。

**安全性论证（本规约形式化为可穷举的集合关系，而非直接假设）**：
「Leader 健康」定义为仍能触达多数派，即 `|inWindow| ≥ majority`（前提：心跳间隔 << 最小选举超时，
故窗口内节点确实 ≥ 多数派）。已与 Leader 失联的候选人在窗口外，只能从窗口外节点拉票，即
`G ⊆ (Servers \ inWindow) \ {cand}`，于是

```
preVoteGrants <= 1 + (n - |inWindow| - 1) = n - |inWindow| <= n - majority < majority
```

故**健康 Leader 期间 pre-vote 永远无法过半**，任期不会被抬高。等价地：健康 Leader 能触达的多数派
M_L 与任何 pre-vote 多数派 Q 必有交集（`|M_L| + |Q| > n`），交集中的节点必拒绝。

**上游配置前提（改 `types.rs` 须复核）**：`heartbeat_interval_ms` 必须 << `election_timeout_min_ms`
（默认 50ms << 150ms）。若把心跳间隔调大到接近最小选举超时，窗口内节点可能不足多数派 → 保证失效。
CI `paths` 已含 `types.rs` 与 `replication/{mod,follower,snapshot,lifecycle}.rs`。

> **改 `election.rs` / `replication/election.rs` 的选举、pre-vote、投票逻辑时，必须对照本表
> 复核**；尤其：`majority` 口径、pre-vote 的“不改 term”语义、条件3(a) 的窗口常量来源，
> 以及 `last_leader_contact` 的三个刷新点是否仍全覆盖「合法 Leader 消息」的入口。

---

## 6. `RaftMultiSlot.tla` ↔ `crates/pks-deterministic-sim/src/raft.rs`（生产同构参考模型）

**对应安全性质**：`ElectionSafety`（单任期至多一个 Leader）+ `StateMachineSafety`（已提交
条目顺序一致）+ `LogMatchingLite`（相同 index/term 的日志前缀一致）。

| 规约（TLA+） | 参考实现（`pks-deterministic-sim/src/raft.rs`） | 一致性核对点 |
|---|---|---|
| `currentTerm` | `RaftNode.current_term: u64`（raft.rs:46） | 任期来源一致 |
| `log` / `entries` | `RaftNode.log: Vec<LogEntry>` + `append()`（raft.rs:93） | 状态/动作对应 |
| `commitIndex` | `RaftNode.commit_index: usize`（raft.rs:50） | 状态对应 |
| `state`（Follower/Candidate/Leader） | `node.role`（`become_candidate` / `become_leader`） | 角色对应 |
| `RequestVote`（含 Election Restriction） | `request_vote` 携带 `last_log_term` / `last_log_index`（raft.rs:158-159） | 投票守卫对应 |
| `AppendEntries` + `leader_commit` | `append_entries`（raft.rs:170-171）→ `commit_index` 推进（421-436） | 动作对应 |
| `BecomeLeader` | `current_term += 1`（raft.rs:443）+ Leader 追加本任期条目（527） | 选主动作对应 |
| `ElectionSafety` | `fresh()`（raft.rs:145-149）要求新 Leader 日志最新 → 不会有两个同任期 Leader | 安全对应 |
| `StateMachineSafety` | `apply_committed()`（raft.rs:107）单调前推 `last_applied` | 状态机安全 |
| `LogMatchingLite` | `append_entries` 的 `prev_log_term` 校验（生产侧 `replication/follower.rs:43-47`） | 日志匹配对应 |

> ✅ **已交叉验证**：`RaftMultiSlot` 与 `pks-deterministic-sim/src/raft.rs` 同构（README 明示）；
> 生产侧 term-commit 规则见 §7 表。改 `raft.rs` 或 `pks-distributed` 选举/提交路径时须复核本表与 §7。

---

## 7. `RaftMultiSlot_live.tla` ↔ `crates/pks-deterministic-sim/src/raft.rs` + `crates/pks-distributed/src/replication/`（Liveness 补强 + 假设桥）

**对应进度性性质**：`RaftLeaderLive`（□◇ 存在 Leader，不会永久无主）+ `RaftTermination`
（◇ 存在 commitIndex>0，写入终被提交）。

**假设桥（铁律 13：假设须显式、诚实）**——本 Liveness 规约在 `TimeoutL` 上引入三道闸门与
“每任期至多一条写”抽象。下表逐项说明每条假设究竟是**实现侧真实性质**还是**有限模型抽象**：

| 模型假设 | 性质类别 | 实现侧证据 |
|---|---|---|
| 日志不少于任何节点（含崩溃 `diskLog`）→ 杜绝落后节点抢高 term | ✅ 接地 | `ElectionPreVote.tla` §5 `NoStaleTermInflation` / `StaleCannotReachQuorum` + Election Restriction（`replication/election.rs` 条件1&2）；生产侧 `current_term` / `last_log_term` 守卫 |
| 按任期提交规则：新 Leader 须先有**本任期**条目才能提交旧任期 | ✅ 接地 | 参考模型 `raft.rs:145-149,421-436`（仅提交 `term == current_term` 的条目）；生产侧 `replication/replicate/progress.rs:100-107` 的 Figure 8 安全检查 |
| 无主时才发起/重启选举（有主则跟随心跳） | ⚠️ 建模抽象 | 实现靠“收到 Leader 消息刷新 `last_leader_contact` + 心跳窗口”隐式保证，非硬闸门；对应 §5 的 `inWindow` 语义 |
| 至多一个候选（防并发候选→分裂投票死锁） | ⚠️ 建模抽象 | 真实 Raft 用**随机化选举超时**避免并发候选，保证“**最终**”而非“有界”无并发；模型把它强化为硬闸门以便有限可判定 |
| 每任期至多一条写（`LeaderAppend` 守卫 `LastTerm # currentTerm`） | ⚠️ 建模抽象 | 有限状态空间需要；实现允许多条（参考模型 `raft.rs:527` 循环 append）；不弱化安全性，仅限制未提交日志深度 |

> ⚠️ **诚实边界**：✅ 项是实现侧**已形式化/单测**的真实性质，桥是实的；⚠️ 项是**有限模型为可判定性
> 引入的抽象**，真实系统靠“随机超时 + 64 位 term 永不耗尽 + 网络最终稳定”自然满足，但本规约
> **未对实现侧证明**这些抽象前提成立。要让该 Liveness 证明对生产有端到端意义，须补一项实现侧
> 验证：在 `pks-distributed` 的确定性仿真/集成测试里断言“随机超时下终将选出唯一 Leader 并提交”
> （即把 ⚠️ 抽象替换为可观测的端到端活性测试，见 `tests/three_node_cluster_tests.rs` 一类）。
>
> **桥的现状（2026-09-29 补）**：⚠️ 抽象现已在**参考模型层**被实现侧测试兜住——
> `crates/pks-deterministic-sim/src/raft.rs::raft_tests::raft_liveness_under_random_timeouts`
> 跨 256 个随机种子、随机化选举超时 + 随机分区/崩溃下断言（1）终将选出 Leader、（2）`commit_index`
> 终将 > 0。该测试直接驱动与 `RaftMultiSlot.tla` 同构的 `RaftSimulator::run_raft_scenario`，是
> TLA+ `RaftLeaderLive` / `RaftTermination` 的实现层对等物。注意：`raft.rs` 是参考模型，与生产
> `pks-distributed` 路径同构但不等同；生产侧仍须有自己的等价活性护栏（见仓库待办“多节点 Jepsen ⏳”）。
>
> **多节点 Jepsen ⏳ → ✅ 已收口（2026-09-29）**：原待办已闭环，分两层落地——
> ① **参考模型层**（确定性、可重复）：`crates/pks-deterministic-sim/src/raft.rs::raft_tests::
>    raft_multinode_jepsen_linearizable` 在 **5 节点**（多数派 3/5）下，注入随机分区/崩溃/恢复
>    nemesis，跨 128 随机种子采样客户端历史，用 `LinearizabilityChecker`（Wing & Gong）对完整历史
>    做线性化判定；该测试读路径经 `fresh()`/`anchored()` 门控，故**并发故障期间**也能保证录到的
>    历史可线性化（即 Jepsen 范式在参考模型层的完整兑现）。
> ② **生产路径集成层**（真实 TCP `ReplicationCoordinator`）：`tests/linear_consistency_tests.rs`
>    的 `d9_five_node_porcupine_linearizability`（5 节点 porcupine 线性一致）、
>    `d9_five_node_leader_isolation_recovery`（5 节点 Leader 隔离→多数派重选→分区写入→恢复）、
>    `d9_five_node_follower_crash_recovery`（5 节点 Follower 崩溃→Leader 续写→恢复追平）。
>    **诚实边界**：真实集群读路径不经 `fresh()`/`anchored()` 门控，故 `d9_five_node_*` 的 porcupine
>    录制走“静默 Leader（无并发故障）”路径，并发故障下的完整线性化由 ① 的参考模型测试兜底；
>    生产路径测试的价值是验证 **5 节点拓扑 + 故障 nemesis 下 committed 数据不丢 / 多数派安全**，
>    与 D5/D6 的论证同构但升到 5 节点。

---

## 8. `WALRecovery_live.tla` ↔ `crates/pks-common/src/wal.rs` + storage 恢复协议（见 §3 + Liveness）

**对应进度性性质**：`WALLiveNoStarve`（`[]( (~crashed /\\ memLSN > committedLSN) => <>(committedLSN = memLSN) )`，
即已写入日志终将被提交，不永久饿死）。

| 规约（TLA+） | 实现侧 | 一致性核对点 |
|---|---|---|
| `Flush` / `Commit` / `Apply`（强公平性 `SF_`） | `group_commit.rs` / `shared_wal.rs` 的 fsync 与提交推进（见 §3） | 动作对应 |
| `WALLiveNoStarve` | 崩溃⇄恢复循环里 `committedLSN` 单调追上 `memLSN`（须 `durableLSN` 先推进） | 进度性对应 |

> 本规约复用 §3 的全部 Safety 铁律，仅补强进度性（用 `SF_` 钉住 `Flush/Commit/Apply`，
> 因为这些动作在崩溃态被禁用，`WF_` 会放过导致虚假活性违例）。改 storage 恢复/提交路径时
> 须同时复核 §3 与本条。

---

## 9. 行为一致性护栏（behavior-check）

`scripts/spec-impl-drift-check.py` 默认只做**符号存在性**校验（规约引用的 `snake_case` 实现符号
是否仍在源码里）。符号在 ≠ 行为对：实现可能保留函数名却悄悄改掉了关键安全不变量。
本节用 `[behavior-check]` 指令把**可静态核查的行为标记**钉死——脚本会 grep 指定实现文件，
确认该行为标记字符串仍存在；一旦实现重构把这段护栏删掉/改名，CI 即报漂移。

指令语法（行内，大小写/空白敏感，按字面子串匹配）：

```
[behavior-check] "<精确子串>" in `crates/<path>/<file>.rs`
```

### 9.1 term-commit 规则（Raft Figure 8）的两条行为护栏

映射 §6 / §7 的 term-commit 不变量（Leader 不能直接提交前任 term 条目，须先以本 term 的
noop 建立权威）。对应生产侧两条可 grep 的行为标记：

- **护航 noop（上任即追加本 term noop）**：`become_leader` 内必须存在 Figure 8 noop 追加。
  [behavior-check] "Figure 8: 新 Leader 追加一条本 term 的 noop entry" in `crates/pks-distributed/src/replication/election.rs`
- **提交门禁（非本 term 条目拒绝推进 commit_index）**：`advance_commit_index` 一族必须存在
  “条目 term != current_term 则拒绝推进”的早退。
  [behavior-check] "Figure 8: 拒绝推进 commit_index（条目非 current_term，等 noop commit 间接推进）" in `crates/pks-distributed/src/replication/replicate/progress.rs`

> 诚实边界：behavior-check 是“行为标记存在性”而非“行为正确性”证明——它防止护栏被**无意识地
> 整段删除/改名**（最危险的回归形态），但不替代 TLA+ 形式化或 `raft` 确定性仿真里对 term-commit
> 的端到端验证。两者互补：形式化证性质，behavior-check 防“性质实现被删”。

## 10. 如何使用本对照表

1. **改下述任一生产源码前**，先读对应小节，确认改动是否触及表中“一致性核对点”：
   - `crates/pks-distributed/src/leader_lease.rs` → §1
   - `crates/pks-distributed/src/membership.rs` → §2
   - `crates/pks-common/src/wal.rs` 及 storage 恢复逻辑 → §3
   - `crates/pks-common/src/transaction.rs` 及并发控制层 → §4
   - `crates/pks-distributed/src/election.rs` + `crates/pks-distributed/src/replication/election.rs` → §5（含 pre-vote 缝隙）
   - `crates/pks-deterministic-sim/src/raft.rs`（生产同构参考模型）→ §6（`RaftMultiSlot` Safety）
   - `crates/pks-deterministic-sim/src/raft.rs` + `crates/pks-distributed/src/replication/`
     （含 `replication/replicate/progress.rs` 的 Figure 8 检查）→ §7（`RaftMultiSlot_live` Liveness + 假设桥）
   - `crates/pks-common/src/wal.rs` 及 storage 恢复逻辑 → §3 + §8（`WALRecovery_live` Liveness）
2. **跑对应规约**：`bash scripts/run-tlaplus.sh <SpecName>`（或 CI 自动触发）。
3. **规约漂移告警**：若生产逻辑放宽了表中约束（如 membership 允许多节点变更、WAL 允许
   commit-before-flush、去掉 pre-vote 门禁），对应的 `*_buggy` 负向测试会从“抓到违例”变为
   “没抓到”→ CI 报错，提示规约已与被验证实现脱节，需同步更新。
4. **负向测试的可信前提**：负向测试必须真的看到 TLC 的 `is violated` 才算通过（`run-tlaplus.sh`
   已加固）；否则配置写错不变量名 / 模块解析失败也会退出非 0，被误判为“抓到违例”。
