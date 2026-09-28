---- MODULE ElectionPreVote ----
\*
\* Leader 选举 Pre-Vote 安全性 —— 对应 `crates/pks-distributed/src/election.rs`
\* 及其调用的 `crates/pks-distributed/src/replication/election.rs::pre_vote`。
\*
\* 背景（election.rs::start_election + replication/election.rs::pre_vote + broadcast_request_vote）：
\*   P3 Pre-Vote：候选人在**自增任期之前**，先以「当前任期」发一轮 pre-vote 探票；
\*   只有 pre_votes >= majority（node_count/2+1）才执行 `become_candidate(current_term + 1)`。
\*   pre-vote 请求在任何分支都**不改** current_term / voted_for、不 step down。
\*   目的：防止「被分区/重启的孤立节点」用旧日志反复发起选举、把集群任期抬高，
\*         迫使健康 Leader 退位（disruptive server，Ongaro 论文 §9.6）。
\*
\* pre_vote 的三个条件（replication/election.rs:182-203）：
\*   条件1 term >= current_term          （不落后于本机任期；但不像 try_vote 那样更新它）
\*   条件2 Election Restriction：候选人日志 >= 本机日志（(cand_last_term,cand_last_index) >= (my_last_term,my_last_index)）
\*   条件3 role != Leader                （⚠️ 简化版：只有 Leader 自己拒绝）
\*
\* 本规约证明的安全保证 `NoStaleTermInflation`（正是 §9.6 要防的场景）：
\*   「集群任期被抬高 ⟹ 该次抬高来自一个**日志足够新**（条件1&2 通过）的候选人。」
\*   结合「陈旧候选人只拿到自己 1 票 < majority」（见不变量 `StaleCannotReachQuorum`），
\*   即得：**日志陈旧的孤立节点无法抬高任期，因而无法打断健康 Leader**。
\*
\* ⚠️ 本规约**不**证明「任意候选人都不打断健康 Leader」——因为条件3 是简化版，
\*   一个**日志已更新但被分区**的节点仍可通过 pre-vote 抬高任期（其条件1&2 均通过，
\*   且跟随者按简化条件3 会授予）。该缝隙由 `ElectionPreVote_hole.tla` 形式化展示
\*   （TLC 会抓到 `NoDisruptionWhenLeaderHealthy` 违例）。见 SPEC_IMPL_MAP.md §5。
\*
\* 抽象：`candFresh` 抽象「候选人是否通过条件1&2」——通过则全体对端授予 pre-vote，
\*   不通过则只拿自己 1 票（对应 broadcast_request_vote 里 `let mut votes = 1;` + 对端授予累加）。
\*   这忠实于代码：对端为 Follower 时条件3 恒真，故「是否授予」只取决于条件1、条件2。

EXTENDS Naturals, FiniteSets

CONSTANTS
  Servers,     \* 节点集合，如 {n1, n2, n3}
  TermBound    \* 任期上界（封顶以穷举）

ASSUME
  /\ Servers # {}
  /\ Cardinality(Servers) >= 3   \* 保证 majority >= 2，故“陈旧候选人只得 1 票”必然 < majority
  /\ TermBound >= 2

\* 多数派阈值，对应 election.rs 的 `let majority = self.node_count / 2 + 1;`
majority == Cardinality(Servers) \div 2 + 1

VARIABLES
  currentTerm,     \* 集群当前任期（coordinator.current_term()）
  leader,          \* 当前 Leader（known_leader）
  leaderTerm,      \* 当前 Leader 当选时的任期
  leaderHealthy,   \* 当前 Leader 是否存活、仍在发 heartbeat
  candFresh,       \* 发起 pre-vote 的候选人是否通过条件1&2（日志 >= 多数派）
  preVoteGrants,   \* 该轮 pre-vote 拿到的票数（含自己 1 票）
  bumpFresh        \* 历史变量：上一次自增任期时，那个候选人是否“新鲜”（candFresh）

vars == <<currentTerm, leader, leaderTerm, leaderHealthy, candFresh, preVoteGrants, bumpFresh>>

\* 对应 `if pre_votes < majority { return; }` 的取反
preVotePassed == preVoteGrants >= majority

Init ==
  /\ currentTerm = 1
  /\ leader = CHOOSE s \in Servers : TRUE
  /\ leaderTerm = 1
  /\ leaderHealthy = TRUE
  /\ candFresh = FALSE
  /\ preVoteGrants = 0
  /\ bumpFresh = TRUE     \* 尚无自增，vacuous

\* Pre-Vote 探票：不改 currentTerm / leader（对应 broadcast_request_vote(pre_vote=true)）。
\* 条件全通过（candFresh）→ 全体对端授予（票 = |Servers|）；否则只拿自己 1 票。
PreVoteAttempt ==
  /\ \E f \in BOOLEAN :
       /\ candFresh' = f
       /\ preVoteGrants' = IF f THEN Cardinality(Servers) ELSE 1
  /\ UNCHANGED <<currentTerm, leader, leaderTerm, leaderHealthy, bumpFresh>>

\* Pre-Vote 通过 → 正式自增任期、成为 Candidate（对应 term = current_term+1; become_candidate）。
\* 历史变量记录“本次自增的候选人是否新鲜”，供不变量 NoStaleTermInflation 检验。
BecomeCandidate ==
  /\ preVotePassed
  /\ currentTerm < TermBound
  /\ currentTerm' = currentTerm + 1
  /\ bumpFresh' = candFresh
  /\ UNCHANGED <<leader, leaderTerm, leaderHealthy, candFresh, preVoteGrants>>

\* 当前 Leader 宕机（此后才允许以新任期选出新 Leader）。
LeaderCrash ==
  /\ leaderHealthy
  /\ leaderHealthy' = FALSE
  /\ UNCHANGED <<currentTerm, leader, leaderTerm, candFresh, preVoteGrants, bumpFresh>>

\* 无 Leader 期结束：新任期选出新 Leader（对应 become_leader(term)）。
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

\* 核心保证①：任期一旦被抬高（currentTerm > 1），必来自一个“新鲜”候选人（条件1&2 通过）。
\*  —— 反过来说，陈旧候选人永远无法抬高任期。
NoStaleTermInflation ==
  (currentTerm > 1) => bumpFresh

\* 核心保证②：陈旧候选人（条件2 不通过）拿不到多数派 → pre-vote 必失败。
StaleCannotReachQuorum ==
  (candFresh = FALSE) => (preVoteGrants < majority)

THEOREM Spec => []NoStaleTermInflation
THEOREM Spec => []StaleCannotReachQuorum
THEOREM Spec => []TypeOK
====
