-------------------------- MODULE RaftMultiSlot --------------------------
(***************************************************************************)
(* PKS-DB 复制层安全规约（多槽全 Raft）—— 天花板差距 #10 的"规约层"正式版    *)
(*                                                                         *)
(* 本文件与 `RaftSafety.tla`（single-decree 最小核）互补，把规约从"单槽单值"  *)
(* 升级为**真实多槽 Raft**，与 `crates/pks-deterministic-sim/src/raft.rs` 中    *)
(* 已实现并经验证的协议同构：                                                *)
(*   - 多槽复制日志（log / diskLog = WAL）                                    *)
(*   - Leader 选举（任期 + 多数派投票 + up_to_date 投票规则）                  *)
(*   - 日志复制（AppendEntries + prevIndex/prevTerm 一致性，冲突截断+重发）    *)
(*   - **按任期提交规则**（只直接提交当前任期条目，隐式提交其前）              *)
(*   - **WAL 持久化 + 崩溃/恢复**：恢复时 commitIndex 重置为 0，由新 Leader   *)
(*     经 leaderCommit 重建（对应 raft.rs 的 seed-38 修复，杜绝 Leader         *)
(*     Completeness 违例）                                                    *)
(*   - 读安全锚定（锚定 = 已提交前缀含本任期条目）由仿真层保证，本规约聚焦     *)
(*     Safety（选举安全 + 状态机安全 + 日志匹配），不验证 Liveness。           *)
(*                                                                         *)
(* 要证明的 Safety 不变量（TLC 检查，永不成立违例）：                          *)
(*   1. ElectionSafety    —— 同一 term 至多一个 Leader。                     *)
(*   2. StateMachineSafe  —— 同一 index 的已提交条目值在所有节点一致（已提交   *)
(*      值永不回退/分歧），即 Leader Completeness 的可达性表达。              *)
(*   3. LogMatchingLite   —— 两条日志若在 index i 处 term 相同，则 value 相同 *)
(*      （Raft LogMatching 性质的弱化但可检查形式）。                         *)
(*                                                                         *)
(* 运行：tlc RaftMultiSlot.tla   （需 TLA+ Tools / Java 运行时）              *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets, Sequences

CONSTANTS Servers,       \* 节点集合，如 {n1, n2, n3}
          Values,        \* 可被写入的值集合（有限，如 {v1, v2, v3}）
          LogBound,      \* 日志长度上限（有限模型用，TLC 可行性）
          TermBound      \* term 上限（有限模型用）

ASSUME /\ Servers # {}
       /\ Cardinality(Servers) >= 3
       /\ Values # {}
       /\ LogBound \in Nat
       /\ TermBound \in Nat

\* 日志项：term + value。
Entry      == [term : 0..TermBound, val : Values]
\* 长度受 LogBound 约束的日志序列集合（保证有限状态空间）。
EntrySeq   == { sq \in Seq(Entry) : Len(sq) <= LogBound }

VARIABLES state,          \* 每节点：{Follower, Candidate, Leader}
          currentTerm,    \* 每节点当前 term
          votedFor,       \* 每节点本 term 投给谁（或 Nil）
          log,           \* 每节点内存日志（崩溃时清空）
          diskLog,       \* 每节点 WAL（持久；崩溃保留，恢复时重载）
          commitIndex,   \* 每节点已提交前缀长度（0..LenLog）
          matchIndex,    \* Leader 视角：每 Follower 已匹配长度
          nextIndex,     \* Leader 视角：每 Follower 下次发送起点
          alive          \* 每节点是否在线

vars == <<state, currentTerm, votedFor, log, diskLog,
          commitIndex, matchIndex, nextIndex, alive>>

Nil == "Nil"
Follower == "Follower"
Candidate == "Candidate"
Leader == "Leader"

(***************************************************************************)
(* 辅助函数                                                                  *)
(***************************************************************************)
LenLog(s)   == Len(log[s])
LastTerm(s) == IF log[s] = <<>> THEN 0 ELSE log[s][LenLog(s)].term
Majority    == Cardinality(Servers) \div 2 + 1
Live        == {s \in Servers : alive[s]}
MaxSet(S)   == CHOOSE x \in S : \A y \in S : y <= x
MinSet(S)   == CHOOSE x \in S : \A y \in S : y >= x

(***************************************************************************)
(* 类型不变量（给 TLC 收敛 + 文档化合法状态空间）。                          *)
(***************************************************************************)
TypeOK ==
  /\ state \in [Servers -> {Follower, Candidate, Leader}]
  /\ currentTerm \in [Servers -> 0..TermBound]
  /\ votedFor \in [Servers -> (Servers \cup {Nil})]
  /\ log \in [Servers -> EntrySeq]
  /\ diskLog \in [Servers -> EntrySeq]
  /\ commitIndex \in [Servers -> 0..LogBound]
  /\ matchIndex \in [Servers -> [Servers -> 0..LogBound]]
  /\ nextIndex \in [Servers -> [Servers -> 1..(LogBound + 1)]]
  /\ alive \in [Servers -> BOOLEAN]

(***************************************************************************)
(* 初始化：所有节点 Follower，term=0，空日志，未提交，在线。                   *)
(***************************************************************************)
Init ==
  /\ state = [s \in Servers |-> Follower]
  /\ currentTerm = [s \in Servers |-> 0]
  /\ votedFor = [s \in Servers |-> Nil]
  /\ log = [s \in Servers |-> <<>>]
  /\ diskLog = [s \in Servers |-> <<>>]
  /\ commitIndex = [s \in Servers |-> 0]
  /\ matchIndex = [s \in Servers |-> [u \in Servers |-> 0]]
  /\ nextIndex = [s \in Servers |-> [u \in Servers |-> 1]]
  /\ alive = [s \in Servers |-> TRUE]

(***************************************************************************)
(* 动作 1：超时 → Candidate，自增 term，投自己一票。                           *)
(***************************************************************************)
Timeout(s) ==
  /\ alive[s]
  /\ state[s] \in {Follower, Candidate}
  /\ currentTerm[s] < TermBound
  /\ currentTerm' = [currentTerm EXCEPT ![s] = currentTerm[s] + 1]
  /\ state' = [state EXCEPT ![s] = Candidate]
  /\ votedFor' = [votedFor EXCEPT ![s] = s]
  /\ UNCHANGED <<log, diskLog, commitIndex, matchIndex, nextIndex, alive>>

(***************************************************************************)
(* 动作 2：RequestVote —— 候选 s 向 t 拉票。                                  *)
(*   - up_to_date 投票规则：候选日志不落后于投票人（LastTerm 更高，或同 term   *)
(*     且长度不更短）才可得票 —— 这是 Leader Completeness 的投票侧保证。        *)
(*   - 见到更高 term 的候选 → t 退位 Follower 并跟随该 term。                  *)
(***************************************************************************)
RequestVote(s, t) ==
  /\ alive[s] /\ alive[t]
  /\ s # t
  /\ state[s] = Candidate
  /\ state[t] \in {Follower, Candidate}
  /\ currentTerm[s] >= currentTerm[t]
  /\ (LastTerm(s) > LastTerm(t) \/ (LastTerm(s) = LastTerm(t) /\ LenLog(s) >= LenLog(t)))
  /\ IF currentTerm[s] > currentTerm[t]
       THEN /\ currentTerm' = [currentTerm EXCEPT ![t] = currentTerm[s]]
            /\ state' = [state EXCEPT ![t] = Follower]
            /\ votedFor' = [votedFor EXCEPT ![t] = s]   \* 任期前进：重置（旧任期票失效）并投给 s
       ELSE /\ UNCHANGED <<currentTerm, state>>
            /\ IF votedFor[t] \in {Nil, s}
                 THEN /\ votedFor' = [votedFor EXCEPT ![t] = s]   \* 同任期未投过 → 授权
                 ELSE /\ UNCHANGED votedFor                    \* 已投他人 → 不重复投票（选举安全）
  /\ UNCHANGED <<log, diskLog, commitIndex, matchIndex, nextIndex, alive>>

(***************************************************************************)
(* 动作 3：多数派选票 → 成为 Leader，初始化 match/next 视图。                  *)
(***************************************************************************)
BecomeLeader(s) ==
  /\ alive[s]
  /\ state[s] = Candidate
  /\ LET voters == {u \in Servers : votedFor[u] = s /\ currentTerm[u] = currentTerm[s]}
     \* 仅统计"本任期"投给 s 的票：votedFor[u]=s 必然伴随 currentTerm[u]=currentTerm[s]
     \* （节点自投票后未推进任期），杜绝用旧任期选票在更高任期凑齐多数 → 双 Leader。
     IN Cardinality(voters \cap Live) >= Majority
  /\ state' = [state EXCEPT ![s] = Leader]
  /\ nextIndex' = [nextIndex EXCEPT ![s] =
        [u \in Servers |-> IF u = s THEN 1 ELSE LenLog(s) + 1]]
  /\ matchIndex' = [matchIndex EXCEPT ![s] =
        [u \in Servers |-> IF u = s THEN LenLog(s) ELSE 0]]
  /\ UNCHANGED <<currentTerm, votedFor, log, diskLog, commitIndex, alive>>

(***************************************************************************)
(* 动作 4：Leader 追加客户端写（仅 Leader 调）。                              *)
(***************************************************************************)
LeaderAppend(s, v) ==
  /\ alive[s]
  /\ state[s] = Leader
  /\ LenLog(s) < LogBound     \* 模型日志长度上限，避免状态空间无限；提交发生在界内
  /\ LET newE == [term |-> currentTerm[s], val |-> v]
         lenAfter == LenLog(s) + 1
     IN /\ log' = [log EXCEPT ![s] = Append(log[s], newE)]
        /\ diskLog' = [diskLog EXCEPT ![s] = Append(diskLog[s], newE)]
        /\ matchIndex' = [matchIndex EXCEPT ![s] =
              [matchIndex[s] EXCEPT ![s] = lenAfter]]
        /\ nextIndex' = [nextIndex EXCEPT ![s] =
              [nextIndex[s] EXCEPT ![s] = lenAfter + 1]]
  /\ UNCHANGED <<state, currentTerm, votedFor, commitIndex, alive>>

(***************************************************************************)
(* 动作 5：AppendEntries —— Leader s 向 Follower t 复制（含心跳）。            *)
(*   一致性：prevIndex/prevTerm 必须匹配 t 的日志（含"不截断已提交条目"守卫）。*)
(*   成功则截断冲突、追加、用 leaderCommit 推进 t 的 commitIndex（单调、不回退）。*)
(*   失败（term 落后 / 冲突 / 越过提交点）则 t 拒绝，s 回退 nextIndex 重试。   *)
(***************************************************************************)
AppendEntries(s, t) ==
  /\ alive[s] /\ alive[t]
  /\ s # t
  /\ state[s] = Leader
  /\ IF currentTerm[s] < currentTerm[t]
       THEN /\ state' = [state EXCEPT ![s] = Follower]   \* s 落后 → 退位
            /\ UNCHANGED <<currentTerm, votedFor, log, diskLog,
                           commitIndex, matchIndex, nextIndex, alive>>
       ELSE
         /\ state' = [state EXCEPT ![t] = Follower]      \* t 跟随 Leader，退为 Follower
         /\ currentTerm' = [currentTerm EXCEPT ![t] = currentTerm[s]]
         /\ UNCHANGED <<votedFor>>
         /\ LET ni        == nextIndex[s][t]
                prevIndex == ni - 1
                prevTerm  == IF prevIndex = 0 THEN 0
                             ELSE log[s][prevIndex].term
                entries   == SubSeq(log[s], ni, LenLog(s))
                consistent == \/ prevIndex = 0
                              \/ (prevIndex <= LenLog(t)
                                  /\ log[t][prevIndex].term = prevTerm)
                safeTrunc == prevIndex >= commitIndex[t]  \* 不截断已提交条目
            IN /\ IF consistent /\ safeTrunc
                   THEN LET newLog == SubSeq(log[t], 1, prevIndex) \o entries
                            lenNew == Len(newLog)
                            proposed == MinSet({commitIndex[s], lenNew})
                        IN /\ log' = [log EXCEPT ![t] = newLog]
                           /\ diskLog' = [diskLog EXCEPT ![t] = newLog]
                           /\ commitIndex' = [commitIndex EXCEPT ![t] =
                                 MaxSet({commitIndex[t], proposed})]
                           /\ matchIndex' = [matchIndex EXCEPT ![s][t] = lenNew]
                           /\ nextIndex' = [nextIndex EXCEPT ![s][t] = lenNew + 1]
                           /\ UNCHANGED alive
                   ELSE /\ nextIndex' = [nextIndex EXCEPT ![s][t] =
                                 MaxSet({1, prevIndex})]   \* 回退重试
                        /\ UNCHANGED <<log, diskLog, commitIndex,
                                       matchIndex, alive>>

(***************************************************************************)
(* 动作 6：AdvanceCommit —— Leader 按**任期提交规则**推进 commitIndex。        *)
(*   只直接提交"当前任期"的条目；提交一个当前任期条目会隐式提交其前所有条目。  *)
(*   绝不直接提交旧任期条目（否则可能违反 Leader Completeness）。              *)
(***************************************************************************)
AdvanceCommit(s) ==
  /\ alive[s]
  /\ state[s] = Leader
  /\ LET cand == { n \in 1..LenLog(s) :
                     log[s][n].term = currentTerm[s]
                     /\ Cardinality({ u \in Servers : matchIndex[s][u] >= n })
                        >= Majority }
         proposed == IF cand = {} THEN commitIndex[s]
                     ELSE MaxSet(cand \cup {commitIndex[s]})
     IN commitIndex' = [commitIndex EXCEPT ![s] = proposed]
  /\ UNCHANGED <<state, currentTerm, votedFor, log, diskLog,
                 matchIndex, nextIndex, alive>>

(***************************************************************************)
(* 动作 7：崩溃 / 恢复。                                                      *)
(*   崩溃：清内存日志、重置提交与选票；diskLog（WAL）保留。                    *)
(*   恢复：从 diskLog 重载日志；**commitIndex 重置为 0**（不持久化），由新     *)
(*         Leader 经 leaderCommit 重建 —— 对应 raft.rs seed-38 修复。          *)
(*         同时复位其余 Leader 对该节点的 match/next 视图（陈旧）。           *)
(***************************************************************************)
Crash(s) ==
  /\ alive' = [alive EXCEPT ![s] = FALSE]
  /\ state' = [state EXCEPT ![s] = Follower]
  /\ log' = [log EXCEPT ![s] = <<>>]
  /\ commitIndex' = [commitIndex EXCEPT ![s] = 0]
  /\ matchIndex' = [u \in Servers |->
        IF u = s THEN [x \in Servers |-> 0]
        ELSE [matchIndex[u] EXCEPT ![s] = 0]]
  /\ nextIndex' = [u \in Servers |->
        IF u = s THEN [x \in Servers |-> 1]
        ELSE [nextIndex[u] EXCEPT ![s] = 1]]
  /\ UNCHANGED <<currentTerm, diskLog, votedFor>>

Recover(s) ==
  /\ ~alive[s]                                \* 仅可对"已崩溃"节点做恢复；禁止对在线节点重置
  /\ alive' = [alive EXCEPT ![s] = TRUE]
  /\ log' = [log EXCEPT ![s] = diskLog[s]]      \* 从 WAL 重载
  /\ state' = [state EXCEPT ![s] = Follower]
  /\ commitIndex' = [commitIndex EXCEPT ![s] = 0]   \* 关键：提交点不持久化
  \* votedFor / currentTerm 持久化（稳定存储），崩溃恢复后保持 —— 与 RaftSafety 一致，
  \* 否则恢复节点会遗忘本任期已投的票，进而在同任期改投他人 → 双 Leader（选举安全违例）。
  /\ matchIndex' = [u \in Servers |->
        IF u = s THEN [x \in Servers |-> 0]
        ELSE [matchIndex[u] EXCEPT ![s] = 0]]
  /\ nextIndex' = [u \in Servers |->
        IF u = s THEN [x \in Servers |-> 1]
        ELSE [nextIndex[u] EXCEPT ![s] = 1]]
  /\ UNCHANGED <<currentTerm, diskLog, votedFor>>

(***************************************************************************)
(* 下一状态关系：任意使能动作皆可发生（非确定性 = 穷举所有可能交错）。          *)
(***************************************************************************)
Next ==
  \/ \E s \in Servers : Timeout(s)
  \/ \E s, t \in Servers : RequestVote(s, t)
  \/ \E s \in Servers : BecomeLeader(s)
  \/ \E s \in Servers, v \in Values : LeaderAppend(s, v)
  \/ \E s, t \in Servers : AppendEntries(s, t)
  \/ \E s \in Servers : AdvanceCommit(s)
  \/ \E s \in Servers : Crash(s)
  \/ \E s \in Servers : Recover(s)

(***************************************************************************)
(* Safety 不变量（TLC 检查：这些永不成立违例）。                              *)
(***************************************************************************)

\* 1. 选举安全：同一 term 不会同时有两个 Leader。
ElectionSafety ==
  \A t \in 0..TermBound :
    Cardinality({s \in Servers : state[s] = Leader /\ currentTerm[s] = t}) <= 1

\* 2. 状态机安全：同一 index 的"已提交"条目在所有节点值一致 —— 已提交值
\*    永不回退/分歧（Leader Completeness 的可达性表达）。
StateMachineSafety ==
  \A s, t \in Servers : \A i \in 1..LogBound :
    (i <= commitIndex[s] /\ i <= commitIndex[t]
     /\ i <= LenLog(s) /\ i <= LenLog(t))
    => log[s][i].val = log[t][i].val

\* 3. 日志匹配（弱化可检查形式）：两条日志在 index i 处 term 相同 ⇒ value 相同。
LogMatchingLite ==
  \A s, t \in Servers : \A i \in 1..LogBound :
    (i <= LenLog(s) /\ i <= LenLog(t) /\ log[s][i].term = log[t][i].term)
    => log[s][i].val = log[t][i].val

(***************************************************************************)
(* 顶层规约：Init 且永远 Next，且三条 Safety 不变量恒成立。                    *)
(***************************************************************************)
Spec == Init /\ [][Next]_vars

THEOREM Spec => []ElectionSafety
THEOREM Spec => []StateMachineSafety
THEOREM Spec => []LogMatchingLite

=============================================================================
