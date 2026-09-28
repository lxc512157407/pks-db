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
\* pre_vote 的三个条件（replication/election.rs）：
\*   条件1 term >= current_term            不落后于本机任期（但不像 try_vote 那样更新它）
\*   条件2 Election Restriction：候选人日志 >= 本机日志
\*   条件3 (a) 距上次合法 Leader 消息 < election_timeout_min → 拒绝   ← **本次修复补上**
\*        (b) role != Leader（Leader 自己不同意别人的 pre-vote）
\*
\* 本规约证明四条不变量的合取：
\*   HealthyReachesMajority       「健康」= Leader 仍能触达多数派（建模定义，兼捕捉笔误）
\*   NoStaleTermInflation         任期被抬高 ⟹ 该次抬高来自一个**日志足够新**的候选人
\*   StaleCannotReachQuorum       陈旧候选人（条件2 不过）只能拿自己 1 票 < majority
\*   NoDisruptionWhenLeaderHealthy **存在健康 Leader 时，任期不得被抬高**
\*                                —— 即健康 Leader 不会被 pre-vote 打断
\*
\* ── 条件3(a) 的安全性论证（本规约把它形式化为**可穷举的集合关系**，而非直接假设）──
\*   令 inWindow = 距 Leader 上次合法消息 < election_timeout_min 的节点集合。
\*   「Leader 健康」定义为 `Cardinality(inWindow) >= majority`（它仍能触达多数派；
\*   前提：心跳间隔 << 最小选举超时，故窗口内节点确实 ≥ 多数派）。
\*   一个**已与 Leader 失联**的候选人在窗口外（candidate ∉ inWindow），它只能从
\*   窗口外节点拉到授予，即 G ⊆ (Servers \ inWindow) \ {candidate}，于是
\*       preVoteGrants <= 1 + (Cardinality(Servers) - Cardinality(inWindow) - 1)
\*                     =  Cardinality(Servers) - Cardinality(inWindow)
\*                     <= Cardinality(Servers) - majority
\*                     <  majority
\*   故**健康 Leader 期间 pre-vote 永远无法过半**，任期不会被抬高。
\*
\* ── 负向用例（证明上述不变量确实在盯铁律）──
\*   ElectionPreVote_buggy           : 去掉 pre-vote 门禁            → 违反 NoStaleTermInflation
\*   ElectionPreVote_nocontact_buggy : 去掉条件3(a)（只留 role 判断，即**修复前**的实现）
\*                                     → 违反 NoDisruptionWhenLeaderHealthy
\*
\* TLC 实跑（Servers={n1,n2,n3}, TermBound=3）：No error has been found。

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
  leaderHealthy,   \* 当前 Leader 是否「健康」= 存活且仍能触达多数派
  inWindow,        \* 距上次合法 Leader 消息 < election_timeout_min 的节点集合（条件3(a) 的窗口）
  candFresh,       \* 发起 pre-vote 的候选人是否通过条件1&2（日志 >= 本机）
  preVoteGrants,   \* 该轮 pre-vote 拿到的票数（含自己 1 票）
  bumpFresh        \* 历史变量：上一次自增任期时，那个候选人是否“新鲜”（candFresh）

vars == <<currentTerm, leader, leaderTerm, leaderHealthy, inWindow, candFresh, preVoteGrants, bumpFresh>>

\* 对应 `if pre_votes < majority { return; }` 的取反
preVotePassed == preVoteGrants >= majority

Init ==
  /\ currentTerm = 1
  /\ leader = CHOOSE s \in Servers : TRUE
  /\ leaderTerm = 1
  /\ leaderHealthy = TRUE
  /\ inWindow = Servers      \* 刚完成选举：全体都在心跳窗口内
  /\ candFresh = FALSE
  /\ preVoteGrants = 0
  /\ bumpFresh = TRUE        \* 尚无自增，vacuous

\* 环境：健康 Leader 持续发心跳。窗口可收缩（部分节点被分区），但**仍须 >= majority**
\* ——这正是「健康」的定义（Leader 仍能触达多数派）。窗口一变，上一轮探票作废。
ProbeWindow ==
  /\ leaderHealthy
  /\ \E W \in {S \in SUBSET Servers : Cardinality(S) >= majority} :
       /\ inWindow' = W
  /\ preVoteGrants' = 0
  /\ UNCHANGED <<currentTerm, leader, leaderTerm, leaderHealthy, candFresh, bumpFresh>>

\* Pre-Vote 探票：不改 currentTerm / leader（对应 broadcast_request_vote(pre_vote=true)）。
\*   - 候选人必须**自己已在窗口外**（candidate ∉ inWindow）——它确实与 Leader 失联，
\*     否则不会触发 election timeout（真实代码：tick() 仅在 should_start_election 时发起）。
\*   - 授予者只可能是窗口外节点：窗口内节点因条件3(a) 拒绝。
\*   - candFresh=FALSE（条件2 不过）时只拿自己 1 票。
PreVoteAttempt ==
  \E c \in (Servers \ inWindow) :
    \E f \in BOOLEAN :
      \E G \in SUBSET ((Servers \ inWindow) \ {c}) :
        /\ candFresh' = f
        /\ preVoteGrants' = IF f THEN 1 + Cardinality(G) ELSE 1
        /\ UNCHANGED <<currentTerm, leader, leaderTerm, leaderHealthy, inWindow, bumpFresh>>

\* Pre-Vote 通过 → 正式自增任期、成为 Candidate（对应 term = current_term+1; become_candidate）。
\* 历史变量记录“本次自增的候选人是否新鲜”，供不变量 NoStaleTermInflation 检验。
BecomeCandidate ==
  /\ preVotePassed
  /\ currentTerm < TermBound
  /\ currentTerm' = currentTerm + 1
  /\ bumpFresh' = candFresh
  /\ UNCHANGED <<leader, leaderTerm, leaderHealthy, inWindow, candFresh, preVoteGrants>>

\* 当前 Leader 宕机：心跳停止，窗口最终可缩到任意子集（含空集）。
LeaderCrash ==
  /\ leaderHealthy
  /\ leaderHealthy' = FALSE
  /\ \E W \in SUBSET Servers : inWindow' = W
  /\ preVoteGrants' = 0
  /\ UNCHANGED <<currentTerm, leader, leaderTerm, candFresh, bumpFresh>>

\* 无 Leader 期：心跳窗口随时间自然萎缩（节点不再收到任何 Leader 消息）。
\* 这是「election timeout 触发」的前提，也让模型从「刚崩溃仍在窗口内」过渡到可选举。
WindowShrink ==
  /\ ~leaderHealthy
  /\ \E W \in SUBSET Servers :
       /\ Cardinality(W) <= Cardinality(inWindow)
       /\ inWindow' = W
  /\ preVoteGrants' = 0
  /\ UNCHANGED <<currentTerm, leader, leaderTerm, leaderHealthy, candFresh, bumpFresh>>

\* 无 Leader 期结束：新任期选出新 Leader（对应 become_leader(term)）→ 重建全体接触。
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

\* 「健康」的定义：Leader 仍能触达多数派（心跳窗口内节点数 >= majority）。
\* 由构造保证（Init / ProbeWindow / ElectLeader 均满足），列为不变量以捕捉建模笔误。
HealthyReachesMajority ==
  leaderHealthy => (Cardinality(inWindow) >= majority)

\* 核心保证①：任期一旦被抬高（currentTerm > 1），必来自一个“新鲜”候选人（条件1&2 通过）。
\*  —— 反过来说，陈旧候选人永远无法抬高任期。
NoStaleTermInflation ==
  (currentTerm > 1) => bumpFresh

\* 核心保证②：陈旧候选人（条件2 不通过）拿不到多数派 → pre-vote 必失败。
StaleCannotReachQuorum ==
  (candFresh = FALSE) => (preVoteGrants < majority)

\* 核心保证③（条件3(a) 的成果）：存在健康 Leader 时，任期不得被抬高
\* —— 等价「健康 Leader 不会被 pre-vote 打断」。
NoDisruptionWhenLeaderHealthy ==
  leaderHealthy => (currentTerm = leaderTerm)

THEOREM Spec => []HealthyReachesMajority
THEOREM Spec => []NoStaleTermInflation
THEOREM Spec => []StaleCannotReachQuorum
THEOREM Spec => []NoDisruptionWhenLeaderHealthy
THEOREM Spec => []TypeOK
====
