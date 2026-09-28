# 形式化验证（TLA+）— 复制层 / WAL / 事务 / 选举 Safety

> 本目录是测试体系"天花板差距 #10"（形式化验证）的落地。提供 **七份 Safety 规约 + 两份 Liveness 进度性规约** + **五份负向用例** + 一份字段级对照文档：
> - `RaftSafety.tla`（single-decree 最小核）、`RaftMultiSlot.tla`（与 `pks-deterministic-sim/src/raft.rs` 同构的真实多槽 Raft）
> - `LeaderLease.tla`（Lease 读安全，对应 `pks-distributed/leader_lease.rs`）
> - `Membership.tla`（单步成员变更 quorum 相交，对应 `pks-distributed/membership.rs`）
> - `WALRecovery.tla`（WAL 崩溃恢复持久性，对应 `pks-common/wal.rs` 契约 + storage 恢复协议）
> - `SITransaction.tla`（快照隔离提交安全，对应 `pks-common/transaction.rs` 时间戳契约 + 并发控制层）
> - `ElectionPreVote.tla`（**Pre-Vote 选举安全**，对应 `pks-distributed/election.rs` + `replication/election.rs`）
> - **Liveness（进度性）补强**：`WALRecovery_live.tla`（WAL 写入不永久饿死）、`RaftMultiSlot_live.tla`（真实多槽 Raft 不永久无主 + 写入终被提交；在显式"可靠时序假设"下用强公平性证明，详见各自文件头注释与下文"局限与后续"）
> - 负向用例：`Membership_buggy.tla` / `WALRecovery_buggy.tla` / `SITransaction_buggy.tla` / `ElectionPreVote_buggy.tla`（放宽关键约束证明敏感性）+ `ElectionPreVote_nocontact_buggy.tla`（**条件3(a) 缺失=修复前实现**的模型，保护本轮修复不回退）
> - `SPEC_IMPL_MAP.md`：规约 ↔ 实现**字段级对照**文档（闭合 `pks-distributed` 盲区的关键护栏）
>
> **状态：✅ 已用 TLC 实跑验证 + 已接入 CI（`.github/workflows/formal-verification.yml`，直接复用 `scripts/run-tlaplus.sh`）+ 本地一键运行脚本（`scripts/run-tlaplus.sh` / `.ps1` 就绪）。**

## 为什么需要它

PKS-DB 已有三层**实现级**正确性保障：

- `pks-loom-models` — 算法级并发枚举（loom 调度器）
- `crates/pks-deterministic-sim` — 集群级确定性仿真（可控时钟/网络/分区 + 线性一致检查器，**真实 Raft 协议已落地并全种子 + 崩溃场景绿色**）
- `chaos_nemesis_tests.rs` — Jepsen 式负载 + 故障 + 守恒律混沌

但它们都验证"实现"。**TLA+ 验证"规约"**：用模型检查器穷举协议所有可能交错，证明 Safety 不变量恒成立，不依赖任何具体代码。

## 内容

| 文件 | 说明 |
|---|---|
| `RaftSafety.tla` | Raft 式复制 **single-decree 最小核**（单槽单值）的 TLA+ 规约：`ElectionSafety` + `StateMachineSafety`，含 `Crash`/`Recover`。证明"同一时刻至多一个值被选定"。 |
| `RaftSafety.cfg` | 单核 TLC 配置（3 节点 + 值集 `{v1,v2,v3}` + `TermBound=3`）。 |
| `RaftMultiSlot.tla` | **真实多槽 Raft** 规约，与 `raft.rs` 同构：多槽日志 + WAL(`diskLog`) + 选举/复制/按任期提交/WAL 恢复。含 `ElectionSafety` + `StateMachineSafety` + `LogMatchingLite` 三条 Safety。 |
| `RaftMultiSlot.cfg` | 多槽 TLC 配置（3 节点 + `LogBound=2` + `TermBound=2` + 值集 `{v1,v2}`）。 |
| `RaftMultiSlot_live.tla` | **真实多槽 Raft 的 Liveness（进度性）补强版**：在 `RaftMultiSlot.tla` 的 Safety 之上，引入"可靠时序假设"（扰动预算 `disruptBudget` + `TimeoutL` 三道闸门：无主 / 至多一个候选 / 日志不少于任何节点（基于持久 `diskLog`）），用强公平性 `SF_` 证明 `RaftLeaderLive`（不会永久无主）与 `RaftTermination`（写入终被提交）。`LeaderAppend` 每任期至多一条（活性有限化抽象），使有限模型可判定。 |
| `RaftMultiSlot_live.cfg` | Liveness TLC 配置（3 节点 + `LogBound=2` + `TermBound=4` + 值集 `{v1}`）。 |
| `WALRecovery_live.tla` | **WAL 崩溃恢复的 Liveness（进度性）补强版**：在 `WALRecovery.tla` 的 Safety 之上用强公平性 `SF_` 钉住数据推进链（`Flush`/`Commit`/`Apply`），证明进度性属性 `WALLiveNoStarve`（写入不永久饿死）；`LSNBound∈{2,3,4,5,6,8}` 实测全绿。 |
| `WALRecovery_live.cfg` | Liveness TLC 配置（`LSNBound=3`，含 `PROPERTY WALLiveNoStarve`）。 |
| `LeaderLease.tla` | **Leader Lease 读安全** 规约，对应 `crates/pks-distributed/src/leader_lease.rs`：`LeaseReadSafety`（Lease 有效期内其 `(leader, term)` 必须与集群当前一致）。覆盖 Leader 续约/失联/重选等动作，证明 `LeaseDuration < ElectionTimeout` 铁律。 |
| `LeaderLease.cfg` | Lease TLC 配置（3 节点 + `TermBound=3` + `LeaseDuration=2` + `ElectionTimeout=3`，安全侧）。 |
| `Membership.tla` | **单步成员变更安全** 规约，对应 `crates/pks-distributed/src/membership.rs`：`QuorumIntersection`（变更在途时新旧配置多数派必相交，杜绝脑裂）。约束一次只增删 1 个节点。 |
| `Membership.cfg` | 成员变更 TLC 配置（`Servers={n1,n2,n3,n4}` + `MinSize=1`）。 |
| `Membership_buggy.tla` | `Membership.tla` 的**负向用例**：放宽单步约束为“一次增删 2 个节点”。CI/脚本期望其触发 `QuorumIntersection` 违例，证明规约确实在盯这条铁律（敏感性）。 |
| `Membership_buggy.cfg` | 负向用例配置（`Servers={n1,n2,n3,n4,n5}` + `MinSize=1`，使不相交多数派可达）。 |
| `WALRecovery.tla` | **WAL 崩溃恢复持久性** 规约，对应 `crates/pks-common/src/wal.rs` 契约 + storage 恢复协议：`WALDurability`（已提交 LSN ≤ 已落盘 LSN，commit 不得越过 flush）+ `NoApplyUncommitted`（绝不回放未提交）。建模 Append/Flush/Commit/Apply/Crash/Recover/Resume 动作。 |
| `WALRecovery.cfg` | WAL TLC 配置（`LSNBound=3`）。 |
| `WALRecovery_buggy.tla` | `WALRecovery.tla` 的**负向用例**：新增 `CommitUnsafe`（允许 `committedLSN'=memLSN`，commit-before-flush）。CI/脚本期望触发 `WALDurability` 违例。 |
| `WALRecovery_buggy.cfg` | 负向用例配置（`LSNBound=3`）。 |
| `SITransaction.tla` | **快照隔离（SI）提交安全** 规约，对应 `crates/pks-common/src/transaction.rs` 时间戳契约 + 并发控制层：`NoWriteWriteConflict`（先提交者胜，写写冲突必 abort）。建模 Begin/Commit（带 FCW 检测）/Abort 动作。 |
| `SITransaction.cfg` | SI TLC 配置（`Keys={k1}` + `TidBound=4` + `TsBound=5`）。 |
| `SITransaction_buggy.tla` | `SITransaction.tla` 的**负向用例**：Commit 跳过 FCW 冲突检测。CI/脚本期望触发 `NoWriteWriteConflict` 违例。 |
| `SITransaction_buggy.cfg` | 负向用例配置（同 `SITransaction.cfg`）。 |
| `ElectionPreVote.tla` | **Pre-Vote 选举安全** 规约，对应 `crates/pks-distributed/src/election.rs::start_election` + `src/replication/election.rs::pre_vote`：`HealthyReachesMajority`（「健康」≡ Leader 仍能触达多数派）+ `NoStaleTermInflation`（任期被抬高 ⟹ 必来自日志足够新的候选人）+ `StaleCannotReachQuorum`（陈旧候选人只得 1 票 < 多数派）+ `NoDisruptionWhenLeaderHealthy`（**存在健康 Leader 时任期不得被抬高**，即条件3(a) 的成果）。建模 ProbeWindow / PreVoteAttempt / BecomeCandidate（门禁=pre-vote 过半）/ LeaderCrash / WindowShrink / ElectLeader，并用**可穷举的集合关系**（`inWindow` 心跳窗口 + `cand ∉ inWindow` + 授予集 `G ⊆ (Servers \ inWindow) \ {cand}`）证明「健康 Leader 期间 pre-vote 无法过半」。 |
| `ElectionPreVote.cfg` | Pre-Vote TLC 配置（`Servers={n1,n2,n3}` + `TermBound=3`，含上述四条不变量）。 |
| `ElectionPreVote_buggy.tla` | **负向用例（敏感性）**：去掉 Pre-Vote 门禁（`BecomeCandidate` 不再要求 `preVotePassed`，即经典无 pre-vote 实现）。CI/脚本期望触发 `NoStaleTermInflation` 违例。 |
| `ElectionPreVote_buggy.cfg` | 负向用例配置（同上）。 |
| `ElectionPreVote_nocontact_buggy.tla` | **负向用例（修复回退护栏）**：去掉 `pre_vote()` 条件3(a)（授予者不再限于心跳窗口之外）——**这正是修复前的实现**（条件3 只判 `role != Leader`）。CI/脚本期望触发 `NoDisruptionWhenLeaderHealthy` 违例；若不再违例，说明 `ElectionPreVote.tla` 的安全侧门禁失效。 |
| `ElectionPreVote_nocontact_buggy.cfg` | 负向用例配置（同上）。 |
| `SPEC_IMPL_MAP.md` | **规约 ↔ 实现字段级对照**：把每条规约的变量/动作/不变量逐项对应到生产源码，并记录 `election.rs` pre_vote 条件3 的修复（§5.1）。改生产源码时的复核清单。 |

> **文件命名约定**：TLA+ 要求"文件名 == 模块名"（模块名不可含连字符），故模块 `RaftSafety` / `RaftMultiSlot` / `WALRecovery` / `SITransaction` 对应同名 `.tla`/`.cfg`。负向用例模块名须与文件名一致（如 `WALRecovery_buggy`）。

## 模型检查实跑结果（TLC）

本地与 CI 均用 Zulu JDK 17 + `tla2tools.jar` 运行：

| 规约 | 配置 | 结果 | 状态空间 |
|---|---|---|---|
| `RaftSafety` | 3 节点 / `TermBound=3` | ✅ No error found | 512 distinct states |
| `RaftMultiSlot` | 3 节点 / `LogBound=2` `TermBound=2` / 值集 `{v1,v2}` | ✅ No error found | 822,965 distinct states（搜索深度 21） |
| `RaftMultiSlot_live` | 3 节点 / `LogBound=2` `TermBound=4` / 值集 `{v1}` | ✅ No error found（含 `RaftLeaderLive` + `RaftTermination` 两条进度性） | 19,126 distinct states（搜索深度 19，4s） |
| `LeaderLease` | 3 节点 / `TermBound=3` / `LeaseDuration=2` / `ElectionTimeout=3`（安全侧） | ✅ No error found | 48 distinct states |
| `LeaderLease`（不安全侧） | 同上但 `LeaseDuration=3` / `ElectionTimeout=2` | ❌ `LeaseReadSafety` 被违反 | 35 distinct states |
| `Membership` | 4 节点 / `MinSize=1`（单步 ±1） | ✅ No error found | 71 distinct states |
| `Membership_buggy`（负向） | 5 节点 / 放宽 ±2 | ❌ `QuorumIntersection` 被违反 | 2 distinct states（首步即破） |
| `WALRecovery` | `LSNBound=3` | ✅ No error found | 59 distinct states |
| `WALRecovery_live` | `LSNBound∈{2,3,4,5,6,8}` | ✅ No error found（含 `WALLiveNoStarve`） | `LSNBound=3` ≈ 1,598 distinct states（更大 bound 见下文） |
| `WALRecovery_buggy`（负向） | `LSNBound=3` / 放开 commit-before-flush | ❌ `WALDurability` 被违反 | —（触发违例） |
| `SITransaction` | `Keys={k1}` / `TidBound=4` / `TsBound=5` | ✅ No error found | —（小状态空间，秒级） |
| `SITransaction_buggy`（负向） | 同上 / 跳过 FCW 检测 | ❌ `NoWriteWriteConflict` 被违反 | —（触发违例） |
| `ElectionPreVote` | 3 节点 / `TermBound=3` | ✅ No error found | 448 distinct states |
| `ElectionPreVote_buggy`（负向） | 同上 / 去掉 pre-vote 门禁 | ❌ `NoStaleTermInflation` 被违反 | 50 distinct states |
| `ElectionPreVote_nocontact_buggy`（负向） | 同上 / **去掉条件3(a)**（修复前实现） | ❌ `NoDisruptionWhenLeaderHealthy` 被违反 | 72 distinct states |

- 七条**安全**规约（RaftSafety / RaftMultiSlot / LeaderLease / Membership / WALRecovery / SITransaction / ElectionPreVote）均**穷举了全部可达状态**，对应 Safety 不变量**零违例**。
- 五个**负向用例**（Membership_buggy / WALRecovery_buggy / SITransaction_buggy / ElectionPreVote_buggy / ElectionPreVote_nocontact_buggy）连同 LeaderLease 反例配置，均被 TLC 抓到对应违例——证明规约**确实在验证目标性质**（不是空跑）。负向测试的通过条件是**真的看到 TLC 的 `is violated`**（`run-tlaplus.sh` 已加固，避免把“配置写错不变量名/模块解析失败”误判为抓到违例）。
- LeaderLease 敏感性要点：把 `LeaseDuration` 与 `ElectionTimeout` 反过来（Lease 有效期 > 选举超时），TLC 立刻在 `CrashLeader → LeaderStall → ElectNewLeader` 路径上抓到陈旧 Lease 读（旧 Leader 记录未刷新、heartbeatAge 仍 < LeaseDuration）。这正是 `LeaseDuration < ElectionTimeout` 铁律的危险面。
- Membership 敏感性要点：`conf={n1..n5}` 一步删掉 `{n1,n2}` → `newConf={n3,n4,n5}`，conf 的多数派 `{n1,n2,n3}` 与 newConf 的多数派 `{n4,n5}` 不相交 → 脑裂。单步（±1）约束正是为杜绝此路径。
- TLC 报告的指纹碰撞概率在 `3.8E-16`（Membership）到 `2.8E-8`（RaftMultiSlot）之间（FPSet 层，可忽略；FPSet 对碰撞做链式处理，不丢状态）。
- 注：`LogBound=3`/`TermBound=3` 会把状态空间推到数千万级（实测 >2300 万 distinct 仍在增长），CI/本地默认用 `2/2` 以保证分钟级完成；要更强证明可在 `.cfg` 上调高（代价是运行时）。

## 模型检查器发现的真实协议 Bug（已修）

调试 / 模型检查过程暴露了规约与实现一致性的关键点，均已修正：

1. **`votedFor` 崩溃恢复后未持久化 → 双 Leader（选举安全违例）**
   原 `Recover` 把 `votedFor` 重置为 `Nil` 但保留 `currentTerm`，使恢复节点"忘了本任期投的票"又在同任期改投他人，凑出两个 Leader。`votedFor` 与 `currentTerm` 同属稳定存储，崩溃恢复必须保留（与 `RaftSafety` 单核模型一致）。`Crash` 同理保留。
2. **选票未绑定任期 → 旧任期选票在更高任期凑齐多数**
   原 `BecomeLeader` 统计 `votedFor[u]=s` 时不区分任期，导致节点在 term T 投的票被 term T+1 的选举复用。`BecomeLeader` 现仅统计 `votedFor[u]=s /\ currentTerm[u]=currentTerm[s]`（节点自投票后未推进任期 ⇒ 投票必在本任期），杜绝跨任期借票。
3. **`LeaderAppend` 无日志长度上限 → 状态空间无限 + `EntrySeq` 越界**
   模型日志需有界（TLC 可行性），`LeaderAppend` 现加 `LenLog(s) < LogBound` 守卫。

> 以上三点与 `raft.rs` 的 seed-2 / seed-34 / seed-38 修复同源：Raft 的"选票按任期""WAL 恢复只重置 commitIndex""日志有界"是 Safety 的硬约束，规约层与实现层必须同时守住。

4. **`replication/election.rs::pre_vote` 条件3 与注释不符 → 健康 Leader 可被 pre-vote 打断（本轮已修）**
   注释写「本节点认为当前 Leader 还活着（heartbeat 在窗口内）→ 拒绝 pre-vote」，实现却只做了
   `inner.role != NodeRole::Leader`（**只有 Leader 自己拒绝**）。跟随者 `role != Leader` 恒真，
   于是**日志已更新但被分区**的节点（条件1&2 均通过）能拿到跟随者的无脑授予 → pre-vote 过半 →
   自增任期 → 健康 Leader `step_down_to_follower`。性质：**可用性扰动窗口**（一次多余重选），
   非安全违例（不丢已提交数据、不选双 Leader）。
   - **形式化定位**：`ElectionPreVote_nocontact_buggy.tla` 用 TLC 在 `leaderHealthy=TRUE` 时抓到
     `NoDisruptionWhenLeaderHealthy` 违例，把「唯一缺失的那条门禁」精确刻画出来。
   - **修复**：协调器新增时效锚点 `RaftInner::last_leader_contact`（在
     `handle_append_entries` / `handle_install_snapshot` / `become_leader` 刷新），
     `pre_vote()` 条件3 补上「距上次合法 Leader 消息 < `election_timeout_min` → 拒绝」。
     **锚点必须放在协调器**：`pre_vote()` 有两条调用路径（`ElectionManager::handle_request_vote`
     与 `grpc_transport::server` 入站 RPC **直连协调器**），只有下沉才能同时覆盖。
   - **安全性论证（已形式化）**：健康 Leader 能触达多数派 M_L，其中每节点距上次心跳 < min；
     任何 pre-vote 多数派 Q 与 M_L 必有交集（`|M_L|+|Q| > n`），交集中的节点必拒绝 →
     pre-vote 无法过半。前提：心跳间隔 << 最小选举超时（配置约定）。
   - 单元测试锚定：`replication::election::tests` 4 例（窗口内拒 / 窗口过期放行 / 无接触照授 /
     条件1&2 未被破坏）。

## 规约与实现的对应关系（关键）

`RaftMultiSlot.tla` 的每个机制都对应 `crates/pks-deterministic-sim/src/raft.rs` 一段已被仿真验证的逻辑：

| 规约（`RaftMultiSlot.tla`） | 实现（`raft.rs`） | 保护的不变量 |
|---|---|---|
| `AdvanceCommit` 只提交当前任期条目 | 提交规则扫描 `log[n-1].term == current_term` | 不能直接提交旧任期条目 |
| `Recover` 保留 `votedFor`/`currentTerm`，`commitIndex'=0` 由 `leaderCommit` 重建 | 恢复时 `commit_index = 0` | **seed-38**：杜绝 WAL 恢复过提交 → Leader Completeness 违例 |
| `RequestVote` 的 `up_to_date` + 任期匹配 + 选票按任期 | `up_to_date` 投票检查 + 任期门控 | Leader Completeness 的投票侧 / 选举安全 |
| `AppendEntries` 的 `safeTrunc`（不截断已提交条目） | `truncate_after` + `leader_commit` 边界 | 已提交条目永不丢失/覆写 |
| `StateMachineSafety` | `anchored()` 读守卫 + 提交一致性 | 已提交值永不回退/分歧 |

## LeaderLease 规约 ↔ `pks-distributed/leader_lease.rs`

`LeaderLease.tla` 覆盖 `crates/pks-distributed/src/leader_lease.rs` 的读安全性质：

| 规约（`LeaderLease.tla`） | 实现（`leader_lease.rs`） | 保护的不变量 |
|---|---|---|
| `LeaderHeartbeat` 续约：`leaseTerm'=currentTerm`、`leaseLeader'=leader`、`heartbeatAge'=0` | `renew_lease(granted_at, leader_id, term)` + `in_safe_window()`（80% 窗口） | Lease 指向当前 Leader/任期 |
| `LeaderStall` leader 失联、`heartbeatAge` 递增（封顶） | Follower 检测心跳超时、lease age 增长 | 超时后窗口关闭 |
| `CrashLeader` → `ElectNewLeader` 新任期新 Leader，但 `leaseLeader/leaseTerm` 不刷新 | 选举切换后旧 Lease 记录未变；`decide_read_mode` 在窗口内仍返回 `LeaseRead` | 危险窗口（陈旧 Lease 读） |
| `LeaseReadSafety`：`heartbeatAge < LeaseDuration => (leaseLeader=leader /\ leaseTerm=currentTerm)` | `in_safe_window()==true` 时 `ReadMode::LeaseRead` 必须保证 `(leader_id, term)` 一致 | 线性一致读 |

> 模型已验证 `LeaseDuration < ElectionTimeout` 是安全条件（ASSUME 不能写它，否则会掩盖不安全配置）；反例配置（反过来）会被 TLC 抓破。

## Membership 规约 ↔ `pks-distributed/membership.rs`

`Membership.tla` 覆盖 `crates/pks-distributed/src/membership.rs` 的单步成员变更安全性：

| 规约（`Membership.tla`） | 实现（`membership.rs`） | 保护的不变量 |
|---|---|---|
| `ProposeChange` 单步 ±1（`Cardinality(conf Δ newConf)=1`） | `validate_membership_change` + 连续变更串行排队 | 单步才保证 quorum 相交 |
| `CommitChange` 新配置生效 | `apply_membership_change`（Raft 日志条目提交后 apply） | 配置变更原子、按任期提交 |
| `AbortChange` 在途变更回退 | 发起者 Leader 失联时回退到旧配置 | 不残留半生效配置 |
| `QuorumIntersection`：`phase=Transitioning => QuorumIntersect(conf,newConf)` | 模块头的安全性论证 `majority(Cold)∩majority(Cnew)≠∅` | 无两套独立多数派 → 无脑裂 |

> `Membership_buggy.tla` 故意放宽到 ±2，TLC 在首步即抓到 `conf={n1..n5}`→`newConf={n3,n4,n5}` 的不相交多数派，反证单步约束不可或缺。

## ElectionPreVote 规约 ↔ `pks-distributed/election.rs` + `replication/election.rs`

`ElectionPreVote.tla` 覆盖 `crates/pks-distributed/src/election.rs::start_election`（P3 Pre-Vote）与
`src/replication/election.rs::pre_vote` 的选举安全性质：

| 规约（`ElectionPreVote.tla`） | 实现 | 保护的不变量 |
|---|---|---|
| `PreVoteAttempt`：以**当前任期**探票，**不改** term / voted_for / 不 step down | `broadcast_request_vote(pre_vote=true)` → `pre_vote()` | pre-vote 无副作用（防误伤） |
| `candFresh`（条件1&2）→ 授予与否 | 条件1 `term >= current_term`；条件2 Election Restriction `(cand_last_term,cand_last_index) >= (my_last_term,my_last_index)` | 陈旧候选人无票 |
| `inWindow` / `candidate ∉ inWindow` / 授予集 `G ⊆ (Servers \ inWindow) \ {cand}` | **条件3(a)** `if contact.elapsed() < election_timeout_min { return false; }`（`last_leader_contact` 由 `handle_append_entries`/`handle_install_snapshot`/`become_leader` 刷新） | 窗口内节点拒绝授予 → pre-vote 无法过半 |
| `StaleCannotReachQuorum` | 陈旧候选人只拿自己 1 票 < `majority = node_count/2+1` | pre-vote 必失败 |
| `BecomeCandidate`（门禁 = `preVotePassed`） | `if pre_votes < majority { return; }` 之后才 `become_candidate(term+1)` | **任期自增被 pre-vote 门控** |
| `NoStaleTermInflation` | 结合“陈旧无票” ⇒ 陈旧孤立节点无法抬高任期 | Ongaro §9.6 防护 |
| `NoDisruptionWhenLeaderHealthy` | 结合条件3(a) 的窗口算术 ⇒ **健康 Leader 期间任期不会被抬高** | 健康 Leader 不被 pre-vote 打断 |
| `HealthyReachesMajority` | 「健康」定义 = 仍能触达多数派（`|inWindow| >= majority`） | 建模定义锚（兼捕捉笔误） |

> **本轮已落地的修复**：`pre_vote()` 条件3 原文只判 `role != Leader`，与注释声明的语义不符。
> `ElectionPreVote_nocontact_buggy.tla`（= 条件3(a) 缺失）用 TLC 形式化展示了由此产生的缝隙：
> **日志已更新但被分区**的节点可通过 pre-vote 抬高任期、逼健康 Leader 退位
> （可用性扰动窗口，非安全违例）。修复即在 `pre_vote()` 补条件3(a)，时效锚点下沉到协调器
> （覆盖 ElectionManager 与 gRPC 两条调用路径）。修复后安全侧新增
> `NoDisruptionWhenLeaderHealthy`（TLC：448 states，No error）。详见 `SPEC_IMPL_MAP.md` §5.1。

## 运行方式

### 方式一：一键脚本（推荐，自动处理 Java/jar）

```bash
# 机器无 Java 时脚本会自动下载 Zulu JDK 17（cdn.azul.com）+ tla2tools.jar（ghproxy.net 镜像）
bash scripts/run-tlaplus.sh                 # 跑全部（7 安全规约 + 5 负向用例）
bash scripts/run-tlaplus.sh RaftMultiSlot    # 只跑单个（注意大小写 = 模块名）
bash scripts/run-tlaplus.sh LeaderLease      # Lease 读安全
bash scripts/run-tlaplus.sh Membership       # 单步成员变更
bash scripts/run-tlaplus.sh WALRecovery      # WAL 崩溃恢复
bash scripts/run-tlaplus.sh SITransaction    # 快照隔离提交
bash scripts/run-tlaplus.sh ElectionPreVote  # Pre-Vote 选举安全
# 负向用例（期望触发违例，证明敏感性；只有真的见到 is violated 才算通过）：
bash scripts/run-tlaplus.sh --negative Membership_buggy
bash scripts/run-tlaplus.sh --negative WALRecovery_buggy
bash scripts/run-tlaplus.sh --negative SITransaction_buggy
bash scripts/run-tlaplus.sh --negative ElectionPreVote_buggy
bash scripts/run-tlaplus.sh --negative ElectionPreVote_nocontact_buggy
# Windows 原生 PowerShell：
pwsh scripts/run-tlaplus.ps1
pwsh scripts/run-tlaplus.ps1 ElectionPreVote
```

### 方式二：手动（已装 Java + TLA+ Tools）

```bash
# 安装 TLA+ Tools（含 tlc）：https://github.com/tlaplus/tlaplus
java -jar tla2tools.jar RaftSafety.tla        # 单核
java -jar tla2tools.jar RaftMultiSlot.tla     # 多槽全 Raft
java -jar tla2tools.jar LeaderLease.tla       # Lease 读安全
java -jar tla2tools.jar Membership.tla        # 单步成员变更
java -jar tla2tools.jar WALRecovery.tla       # WAL 崩溃恢复
java -jar tla2tools.jar SITransaction.tla     # 快照隔离提交
java -jar tla2tools.jar ElectionPreVote.tla   # Pre-Vote 选举安全
```

### 方式三：CI（每次推送 / PR 自动跑）

见 `.github/workflows/formal-verification.yml`：push/PR 改 `docs/formal-verification/**`（或生产共识/事务源码，见 `paths`）自动触发；外加每周一 UTC 06:00 周期复验。CI 用 `actions/setup-java` 装 JDK 17，然后**直接调用 `bash scripts/run-tlaplus.sh`**（本地与 CI 单一可信来源，含负向测试加固），退出码非 0 即失败。

- TLC 默认 3 节点会穷举选举 / 复制 / 崩溃恢复的全部可达状态，验证 Safety 不变量永不被违反。
- `RaftMultiSlot` 的 `LogBound`/`TermBound` 控制状态空间：`2/2` 分钟级；上调至 `3/3` 证明更强但状态数猛增（千万级）。

## 局限与后续

- 本规约主体只验证 **Safety**（选举 / 状态机 / 日志匹配 / Lease 读 / 成员变更 quorum / WAL 持久性 / SI 提交 / Pre-Vote 任期膨胀防护），不验证 Liveness（Leader 必然选出、日志必然收敛）—— 与实现层仿真的定位一致。
- ✅ **Liveness（进度性）缺口已补（WAL 崩溃恢复）**：`WALRecovery_live.tla` 是 `WALRecovery` 的 Liveness 补强版，在原有 Safety 铁律之上加强公平性 `SF_` 到数据推进链（`Flush`/`Commit`/`Apply`），证明进度性属性 `WALLiveNoStarve == []( (~crashed /\ memLSN > committedLSN) => <>(committedLSN = memLSN) )`——即「已写入日志终将被提交，不会永久饿死」。已接入 `scripts/run-tlaplus.sh` 的 `ALL_SAFE`（CI 与本地同一入口），`LSNBound∈{2,3,4,5,6,8}` 实测全绿。选型要点见该文件头注释：崩溃⇄恢复循环里提交类动作被崩溃态禁用，弱公平性 `WF_` 不触发，必须用强公平性 `SF_`，否则会产生虚假活性违例。
- ✅ **Liveness（进度性）缺口已补（真实多槽 Raft：选主 + 提交）**：`RaftMultiSlot_live.tla` 是 `RaftMultiSlot.tla` 的 Liveness 补强版，证明 `RaftLeaderLive == []( <>(\E s : state[s]=Leader) )`（不会永久无主）与 `RaftTermination == <>( \E s : commitIndex[s] > 0 )`（写入终被提交）。**显式可靠时序假设（诚实建模，对应铁律 13，均已落地为可检查模型约束）**：
  1. **扰动预算 `disruptBudget`（有限）**——崩溃与"推进 term 的超时"仅在扰动期（`disruptBudget>0`）消耗预算；耗尽即 `envStable=TRUE` 且之后不再有崩溃（`CrashL` 要求 `disruptBudget>0`），故 term 永不耗尽（cfg 须 `TermBound > DisruptBound + 1`）。
  2. **`TimeoutL` 三道闸门**（envStable 后生效）：(a) 集群当前无 Leader（有主则跟随心跳，不在稳定主旁抢主占高 term)；(b) 至多一个候选（杜绝并发候选的同 term 分裂投票死锁；真实 Raft 靠随机化选举超时规避，有限模型以"至多一个候选"显式约束等价效果）；(c) 自身日志不少于任何节点 `UpToDateD`（基于持久 `diskLog`）——既禁止落后节点（含从未被复制到的空日志节点）抢主占高 term 焊死集群，又允许日志最新的节点当选。比较须用 `diskLog`：崩溃节点内存日志虽清空、其 WAL 仍保留条目，须据此压制落后节点（仅比在线节点内存日志会漏掉已崩溃者的持久条目）。
  3. **每任期至多一条写**（活性有限化抽象）：`LeaderAppend` 限制 Leader 在其任期内至多追加一条日志条目（`LastTerm(s) # currentTerm[s]`）。真实 Leader 按客户端请求可追加多条，但"按任期提交规则"只需一条本任期条目即可隐式提交其前所有旧任期条目；若不限制，对抗调度可令上一任期 Leader 把整条有界日志填满为未提交旧任期条目，导致新 Leader 无空位追加本任期条目 → 永远无法提交（有限 term/日志模型的本质现象）。该抽象不弱化安全性，仅限制"未提交日志深度"使有限模型可判定。
  - 真实系统靠 64 位 term 永不耗尽 + 网络最终稳定自然满足上述前提；有限模型须显式约束，否则会产生虚假活性违例（本规约的 TLC 复验即验证：在假设成立的前提下，两条进度性属性恒成立）。已接入 `scripts/run-tlaplus.sh` 的 `ALL_SAFE`（`LogBound=2` / `TermBound=4` / `Values={v1}`，实测 19,126 distinct states、4s 绿色）。
- ⚠️ **`pks-distributed` 盲区已闭合**：生产共识路径 `crates/pks-distributed`（`election.rs` / `leader_lease.rs` / `membership.rs`）是**独立实现**，**不**复用 `pks-deterministic-sim/src/raft.rs`。已用三层手段对齐：
  1. **字段级对照文档** `SPEC_IMPL_MAP.md` —— 把 `LeaderLease` / `Membership` / `WALRecovery` / `SITransaction` / `ElectionPreVote` 的变量/动作/不变量逐项对应到生产源码；
  2. **路径触发护栏** —— `.github/workflows/formal-verification.yml` 的 `paths` 含这些生产源码（含 `replication/election.rs`），改动即自动重跑规约；
  3. **Dedicated 选举规约** —— `ElectionPreVote.tla` 显式建模了此前未被任何规约覆盖的 **P3 Pre-Vote 阶段**（盲区残留项已落地）。
- ⚠️ **一个由形式化发现、并已落地的修复**：`replication/election.rs::pre_vote` 条件3 原只判 `role != Leader`（注释却写「heartbeat 在窗口内则拒绝」），故**日志已更新但被分区**的节点仍可通过 pre-vote 抬高任期、逼健康 Leader 退位（可用性扰动窗口，**非安全违例**）。现已补条件3(a)（时效锚点 `last_leader_contact` 下沉到协调器，同时覆盖 ElectionManager 与 gRPC 两条路径），并新增安全侧 `NoDisruptionWhenLeaderHealthy` + 负向 `ElectionPreVote_nocontact_buggy`（回退护栏）。详见 §「模型检查器发现的真实协议 Bug」第 4 条与 `SPEC_IMPL_MAP.md` §5.1。
- ⚠️ **`pre_vote` 门禁的上游前提**：条件3(a) 的窗口取 `election_timeout_min`，其安全性依赖「心跳间隔 << 最小选举超时」（默认 50ms << 150ms）。若把 `heartbeat_interval_ms` 调大到接近 `election_timeout_min_ms`，窗口内节点可能不足多数派 → 保证失效。改 `types.rs` 的这两个常量时必须复核本节（CI `paths` 已含 `types.rs`）。
- 后续路线执行进度：
  - ✅ **字段级对照自动化漂移检测（已落地）**：`scripts/spec-impl-drift-check.py` 解析 `SPEC_IMPL_MAP.md`，逐一核对文档引用的生产 `.rs` 文件与 snake_case 符号（`renew_lease` / `in_safe_window` / `pre_vote` 等）是否仍存在，任一缺失即退出非 0。已接入 `formal-verification.yml`（与 TLC 同触发、同周期），闭合"文档静默漂移"盲区——TLC 重跑只关心规约能否通过，不会发现文档指向的代码已被重命名/删除。
  - ✅ **更大 bound 复验（已执行，7/7 通过）**：见 `docs/formal-verification/deep-bounds/`（`*_deep.cfg` + `run_deep.sh`）。对每个规约放大一档状态空间后用 TLC 复验，Safety 不变量仍全绿：
    - `WALRecovery` LSNBound 3→4、`SITransaction` Tid/Ts 4/5→5/6、`RaftSafety` Term/Values 3/3→4/4、`Membership` Servers 4→5、`LeaderLease` Lease/Election 2/3→3/4、`ElectionPreVote` Servers/Term 3/3→4/4 均直接通过；
    - `RaftMultiSlot` 在 LogBound=3 **且** TermBound=3 下状态空间爆炸（>2.7 亿状态仍未穷尽，属资源/超时问题、**非安全违例**），故受控配置采用克制放大（仅 LogBound 2→3、TermBound 保持 2），44s 干净通过。
    - 复验：`bash docs/formal-verification/deep-bounds/run_deep.sh`（需先经 `scripts/run-tlaplus.sh` 拉起 JDK+jar，或本机已装 Java）。
  - ✅ **补 Liveness 属性（WAL 崩溃恢复，已落地）**：见 `WALRecovery_live.tla` + `WALRecovery_live.cfg`。用强公平性 `SF_`（非弱公平性 `WF_`）钉住数据推进链，证明 `WALLiveNoStarve`（写入不永久饿死）。`LSNBound∈{2,3,4,5,6,8}` 实测全绿，已接入 `scripts/run-tlaplus.sh`（`ALL_SAFE`），随主门禁同跑同周期复验。Raft 类 `LeaderElection` / `Termination` 等更大 Liveness 仍属后续（fairness 假阳性需谨慎处理）。

### 自动化漂移检测用法

```bash
# 校验 SPEC_IMPL_MAP.md 与实现是否漂移（CI 自动跑，本地可手动验证）
python3 scripts/spec-impl-drift-check.py
# 指定文档路径：
python3 scripts/spec-impl-drift-check.py --map docs/formal-verification/SPEC_IMPL_MAP.md
```

设计要点（对齐项目"铁律 13 诚实"）：找不到=漂移（fail），绝不静默放过；规约侧 TLA+ 符号（CamelCase/PascalCase 无下划线）与实现侧 Rust 符号（snake_case）以下划线为硬阈区分，零误报。

### 更大 bound 复验用法

```bash
# 在临时目录逐一对 *_deep.cfg 跑 TLC（-config 指定放大后的常量），输出见 deep_results.txt
bash .tlaplus/deep/run_deep.sh        # 或把 deep-bounds/*.cfg 拷到 docs/formal-verification/deep-bounds/ 后跑
```

### Liveness 进度性验证用法

```bash
# WAL 崩溃恢复 Liveness 概念验证（强公平性 SF_，证明写入不永久饿死）
bash scripts/run-tlaplus.sh WALRecovery_live
# 单独换更大 bound 手验（如 LSNBound=8）：改 WALRecovery_live.cfg 的 LSNBound 后重跑即可
# 真实多槽 Raft Liveness 概念验证（强公平性 SF_，证明不永久无主 + 写入终被提交）
bash scripts/run-tlaplus.sh RaftMultiSlot_live
# 单独调 bound 手验（如 TermBound=5）：改 RaftMultiSlot_live.cfg 的 TermBound 后重跑即可
```

设计要点（WAL）：活性属性写在 `WALRecovery_live.cfg` 的 `PROPERTY WALLiveNoStarve`，TLC 自动检查（无需 `-liveness` 标志，tla2tools 1.8.0 已不支持该标志）。`Flush/Commit/Apply` 必须用**强公平性** `SF_`，因为它们在「崩溃⇄恢复」循环里被崩溃态（`~crashed`）禁用，弱公平性 `WF_` 仅在动作**持续可启用**时强制、会放过这种循环，导致虚假活性违例；`Append/Recover/Resume` 用弱公平性 `WF_` 即可。

设计要点（Raft）：活性属性写在 `RaftMultiSlot_live.cfg` 的 `PROPERTY RaftLeaderLive` / `PROPERTY RaftTermination`，TLC 自动检查。所有推进类动作（`Timeout`/`RequestVote`/`BecomeLeader`/`LeaderAppend`/`AppendEntries`/`AdvanceCommit`/`Recover`）一律用**强公平性** `SF_`（持续可启用则终将发生），`Stabilize` 用弱公平性 `WF_`（扰动预算归零后终将稳定，即"环境最终稳定"假设的落地）。`CrashL` 故意**不**赋公平性——崩溃是环境危害、不应被强制发生。所有推进类动作均包在 `*_L` 包装里以显式维持 `envStable`/`disruptBudget` 的后继值（满足 TLA+ 状态变量的"所有分支必须定义后继"要求）。

