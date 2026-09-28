---- MODULE ElectionPreVote_buggy ----
\*
\* 【负向用例 / 敏感性】ElectionPreVote 的反例：**去掉 Pre-Vote 门禁**。
\*
\* 与 ElectionPreVote.tla 唯一区别：`BecomeCandidate` 不再要求 `preVotePassed`
\* （即回到「无 pre-vote」的经典 Raft 实现）——此时一个陈旧节点只要 election timeout
\* 触发就会立刻自增任期，抬高集群任期、逼健康 Leader 退位（disruptive server）。
\*
\* CI/脚本**期望**本规约触发 `NoStaleTermInflation` 违例；若不触发，说明安全规约已失效。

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

PreVoteAttempt ==
  \E c \in (Servers \ inWindow) :
    \E f \in BOOLEAN :
      \E G \in SUBSET ((Servers \ inWindow) \ {c}) :
        /\ candFresh' = f
        /\ preVoteGrants' = IF f THEN 1 + Cardinality(G) ELSE 1
        /\ UNCHANGED <<currentTerm, leader, leaderTerm, leaderHealthy, inWindow, bumpFresh>>

\* [BUG] 去掉 pre-vote 门禁：不自增前先探票，而是无条件自增任期。
\* 真实代码的对应：删掉 start_election 里 `if pre_votes < majority { return; }` 这一段。
BecomeCandidate ==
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

\* 期望被违反：无门禁时，陈旧候选人也能自增任期（bumpFresh 可为 FALSE 而 currentTerm > 1）。
NoStaleTermInflation ==
  (currentTerm > 1) => bumpFresh

StaleCannotReachQuorum ==
  (candFresh = FALSE) => (preVoteGrants < majority)

THEOREM Spec => []NoStaleTermInflation
THEOREM Spec => []TypeOK
====
