---- MODULE ElectionPreVote_nocontact_buggy ----
\*
\* 【负向用例 / 敏感性】ElectionPreVote 的反例：**去掉 pre_vote 条件3(a)**。
\*
\* 与 ElectionPreVote.tla 唯一区别：`PreVoteAttempt` 不把授予者限制在心跳窗口之外，
\* 即窗口内节点也照授——**这正是修复前 `replication/election.rs::pre_vote` 的实现**
\* （条件3 只判 `role != NodeRole::Leader`，跟随者恒真，故窗口内跟随者也会授予）。
\*
\* 后果（本规约形式上展示）：一个**日志已更新但被分区**的节点（条件1&2 均通过、
\* candidate ∉ inWindow）能拉到全体授予 → pre-vote 过半 → 自增任期 →
\* 在 `leaderHealthy = TRUE`（Leader 仍能触达多数派）时抬高任期 → **打断健康 Leader**。
\*
\* CI/脚本**期望**本规约触发 `NoDisruptionWhenLeaderHealthy` 违例；若不触发，
\* 说明 ElectionPreVote.tla 的安全侧（条件3(a) 门禁）已失效。
\*
\* 注意：这是「条件3(a) 唯一缺失」的最小模型——其余动作与安全规约逐字相同，
\* 因此它的违例是对「回退条件3(a) 的实现」的精确写照，而不仅是人造反例。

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
  inWindow,
  candFresh,
  preVoteGrants,
  bumpFresh

vars == <<currentTerm, leader, leaderTerm, leaderHealthy, inWindow, candFresh, preVoteGrants, bumpFresh>>

preVotePassed == preVoteGrants >= majority

Init ==
  /\ currentTerm = 1
  /\ leader = CHOOSE s \in Servers : TRUE
  /\ leaderTerm = 1
  /\ leaderHealthy = TRUE
  /\ inWindow = Servers
  /\ candFresh = FALSE
  /\ preVoteGrants = 0
  /\ bumpFresh = TRUE

ProbeWindow ==
  /\ leaderHealthy
  /\ \E W \in {S \in SUBSET Servers : Cardinality(S) >= majority} :
       /\ inWindow' = W
  /\ preVoteGrants' = 0
  /\ UNCHANGED <<currentTerm, leader, leaderTerm, leaderHealthy, candFresh, bumpFresh>>

\* [BUG] 去掉条件3(a)：授予者可为**任意**节点（含窗口内节点）。
\* 真实代码的对应：`pre_vote()` 里
\*   `if let Some(contact) = inner.last_leader_contact && contact.elapsed() < ... { return false; }`
\* 这一条不存在（修复前只有末尾的 `inner.role != NodeRole::Leader`）。
PreVoteAttempt ==
  \E c \in Servers :
    \E f \in BOOLEAN :
      \E G \in SUBSET (Servers \ {c}) :
        /\ candFresh' = f
        /\ preVoteGrants' = IF f THEN 1 + Cardinality(G) ELSE 1
        /\ UNCHANGED <<currentTerm, leader, leaderTerm, leaderHealthy, inWindow, bumpFresh>>

BecomeCandidate ==
  /\ preVotePassed
  /\ currentTerm < TermBound
  /\ currentTerm' = currentTerm + 1
  /\ bumpFresh' = candFresh
  /\ UNCHANGED <<leader, leaderTerm, leaderHealthy, inWindow, candFresh, preVoteGrants>>

LeaderCrash ==
  /\ leaderHealthy
  /\ leaderHealthy' = FALSE
  /\ \E W \in SUBSET Servers : inWindow' = W
  /\ preVoteGrants' = 0
  /\ UNCHANGED <<currentTerm, leader, leaderTerm, candFresh, bumpFresh>>

WindowShrink ==
  /\ ~leaderHealthy
  /\ \E W \in SUBSET Servers :
       /\ Cardinality(W) <= Cardinality(inWindow)
       /\ inWindow' = W
  /\ preVoteGrants' = 0
  /\ UNCHANGED <<currentTerm, leader, leaderTerm, leaderHealthy, candFresh, bumpFresh>>

ElectLeader ==
  /\ ~leaderHealthy
  /\ currentTerm > leaderTerm
  /\ \E l \in Servers : leader' = l
  /\ leaderTerm' = currentTerm
  /\ leaderHealthy' = TRUE
  /\ inWindow' = Servers
  /\ preVoteGrants' = 0
  /\ UNCHANGED <<currentTerm, candFresh, bumpFresh>>

Next ==
  \/ ProbeWindow
  \/ PreVoteAttempt
  \/ BecomeCandidate
  \/ LeaderCrash
  \/ WindowShrink
  \/ ElectLeader

Spec == Init /\ [][Next]_vars

TypeOK ==
  /\ currentTerm \in 1..TermBound
  /\ leader \in Servers
  /\ leaderTerm \in 1..TermBound
  /\ leaderTerm <= currentTerm
  /\ leaderHealthy \in BOOLEAN
  /\ inWindow \in SUBSET Servers
  /\ candFresh \in BOOLEAN
  /\ preVoteGrants \in 0..Cardinality(Servers)
  /\ bumpFresh \in BOOLEAN

HealthyReachesMajority ==
  leaderHealthy => (Cardinality(inWindow) >= majority)

NoStaleTermInflation ==
  (currentTerm > 1) => bumpFresh

StaleCannotReachQuorum ==
  (candFresh = FALSE) => (preVoteGrants < majority)

\* 期望被违反：条件3(a) 缺失时，健康 Leader 期间任期也能被抬高（被打断）。
NoDisruptionWhenLeaderHealthy ==
  leaderHealthy => (currentTerm = leaderTerm)

THEOREM Spec => []TypeOK
THEOREM Spec => []HealthyReachesMajority
====
