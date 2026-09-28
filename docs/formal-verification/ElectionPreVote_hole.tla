---- MODULE ElectionPreVote_hole ----
\*
\* 【负向用例 / 缝隙展示】条件3「简化版」带来的 disruptive 窗口 —— 形式化展示。
\*
\* 场景（与 election.rs 的代码一致，非放宽——因此这是**真实发现**，不是人造反例）：
\*   集群 {n1(Leader), n2, n3}，Leader n1 健康。n3 的日志**已更新**（条件1&2 通过）
\*   但与 n1 之间发生分区（不再收到 heartbeat，election timeout 触发）；n3 仍能联系 n2。
\*   n3 发起 pre-vote（term = 当前任期，不自增）：
\*     - n2：条件1 通过、条件2 通过、条件3 `role != Leader` 为真（n2 是 Follower）→ **授予**
\*     - n3：自己 1 票
\*   票数 = 2 = majority(3) → pre-vote **通过** → n3 自增任期 → 发 RequestVote(term+1)
\*     → n1 收到更高任期 → `step_down_to_follower(term+1)` → **健康 Leader 被打断**。
\*
\* 根因：`replication/election.rs:200-202` 的注释写「本节点认为当前 Leader 还活着
\*   （heartbeat 在窗口内）→ 拒绝」，但实现只做了 `inner.role != NodeRole::Leader`
\*   （只有 Leader 自己拒绝）。缺失「最近收到过 Leader heartbeat → 拒绝」这一条，
\*   使**日志已更新但被分区**的节点也能通过 pre-vote。这正是完整 Raft §9.6 pre-vote 要防的。
\*
\* 本规约用强不变量 `NoDisruptionWhenLeaderHealthy`（存在健康 Leader 时任期不得抬高）
\* 形式化该缝隙；TLC 会抓到违例（CI/脚本期望）。
\* 修复方向：在 pre_vote 里补「最近 heartbeat 在窗口内 → 拒绝」检查（需 coordinator 暴露
\*   heartbeat/leader-contact 时效），即可让本规约的安全侧成立。见 SPEC_IMPL_MAP.md §5。

EXTENDS Naturals, FiniteSets

CONSTANTS
  Servers,
  TermBound

ASSUME
  /\ Servers # {}
  /\ Cardinality(Servers) >= 3
  /\ TermBound >= 2

majority == Cardinality(Servers) \div 2 + 1

VARIABLES
  currentTerm,
  leader,
  leaderTerm,
  leaderHealthy,
  candFresh,
  preVoteGrants,
  bumpFresh

vars == <<currentTerm, leader, leaderTerm, leaderHealthy, candFresh, preVoteGrants, bumpFresh>>

preVotePassed == preVoteGrants >= majority

Init ==
  /\ currentTerm = 1
  /\ leader = CHOOSE s \in Servers : TRUE
  /\ leaderTerm = 1
  /\ leaderHealthy = TRUE
  /\ candFresh = FALSE
  /\ preVoteGrants = 0
  /\ bumpFresh = TRUE

\* 与 ElectionPreVote 一致：candFresh 可自由取真（代表「日志已更新」的候选人，
\* 其条件1&2 通过，按简化条件3 跟随者会授予）。
PreVoteAttempt ==
  /\ \E f \in BOOLEAN :
       /\ candFresh' = f
       /\ preVoteGrants' = IF f THEN Cardinality(Servers) ELSE 1
  /\ UNCHANGED <<currentTerm, leader, leaderTerm, leaderHealthy, bumpFresh>>

BecomeCandidate ==
  /\ preVotePassed
  /\ currentTerm < TermBound
  /\ currentTerm' = currentTerm + 1
  /\ bumpFresh' = candFresh
  /\ UNCHANGED <<leader, leaderTerm, leaderHealthy, candFresh, preVoteGrants>>

LeaderCrash ==
  /\ leaderHealthy
  /\ leaderHealthy' = FALSE
  /\ UNCHANGED <<currentTerm, leader, leaderTerm, candFresh, preVoteGrants, bumpFresh>>

ElectLeader ==
  /\ ~leaderHealthy
  /\ currentTerm > leaderTerm
  /\ leader' = CHOOSE s \in Servers : TRUE
  /\ leaderTerm' = currentTerm
  /\ leaderHealthy' = TRUE
  /\ UNCHANGED <<currentTerm, candFresh, preVoteGrants, bumpFresh>>

Next ==
  \/ PreVoteAttempt
  \/ BecomeCandidate
  \/ LeaderCrash
  \/ ElectLeader

Spec == Init /\ [][Next]_vars

TypeOK ==
  /\ currentTerm \in 1..TermBound
  /\ leader \in Servers
  /\ leaderTerm \in 1..TermBound
  /\ leaderTerm <= currentTerm
  /\ leaderHealthy \in BOOLEAN
  /\ candFresh \in BOOLEAN
  /\ preVoteGrants \in 0..Cardinality(Servers)
  /\ bumpFresh \in BOOLEAN

\* 强不变量（完整 Raft §9.6 pre-vote 能保证；本代码的简化条件3 不能）：
\* 只要存在健康 Leader，任期就不得被抬高。TLC 会在此抓到违例。
NoDisruptionWhenLeaderHealthy ==
  leaderHealthy => (currentTerm = leaderTerm)

THEOREM Spec => []NoDisruptionWhenLeaderHealthy
====
