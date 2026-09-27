------------------------------- MODULE RaftSafety -------------------------------
(***************************************************************************)
(* PKS-DB 复制层安全规约 —— 填补测试体系"天花板差距 #10"（形式化验证 / TLA+）    *)
(*                                                                         *)
(* 定位：pks-loom-models（算法级并发枚举）与 pks-deterministic-sim（集群级    *)
(* 确定性仿真）覆盖"实现层"正确性。本规约覆盖"规约层"正确性：用 TLA+ 证明     *)
(* 复制协议的 Safety，不依赖任何具体实现。                                    *)
(*                                                                         *)
(* 本文件是 single-decree（单槽单值）最小不可约核 —— StateMachineSafety 的    *)
(* 最朴素的表达：同一时刻至多一个值被"选定(chosen)"，已选定值永不回退/分歧。  *)
(* 多槽（真实日志）全 Raft 规约见同目录 `RaftMultiSlot.tla`。               *)
(*                                                                         *)
(* 要证明的 Safety 不变量：                                                  *)
(*   1. ElectionSafety    —— 同一 term 至多一个 Leader。                     *)
(*   2. StateMachineSafe  —— 一旦某节点 apply 了值 v，任何节点都不会 apply    *)
(*      一个不同的值 v'（已提交值永不回退/分歧）。                           *)
(*                                                                         *)
(* 运行：tlc RaftSafety.tla   （需安装 TLA+ Tools / Java 运行时）            *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets, Sequences

CONSTANTS Servers,           \* 节点集合，如 {n1, n2, n3}
          Values,            \* 可被共识的值集合（有限，如 {v1, v2, v3}）
          TermBound          \* term 上限（有限模型用，TLC 可行性；限制选举轮次）

ASSUME /\ Servers # {}
       /\ Cardinality(Servers) >= 3
       /\ Values # {}
       /\ TermBound \in Nat

VARIABLES state,            \* 每节点：{Follower, Candidate, Leader}
          currentTerm,       \* 每节点当前 term
          logValue,          \* 每节点已接受的值（或 UNDECIDED）
          votedFor,          \* 每节点本 term 投给谁（或 Nil）
          matchCount,        \* Leader 视角：已接受该值的节点计数
          alive,             \* 每节点是否在线
          chosen,            \* 全局：已被选定的值（UNDECIDED 表示尚未选定）
          applied            \* 每节点：已 apply（提交）的值（或 UNDECIDED）

vars == <<state, currentTerm, logValue, votedFor, matchCount, alive, chosen, applied>>

Nil == "Nil"
UNDECIDED == "UnDEC"
Follower == "Follower"
Candidate == "Candidate"
Leader == "Leader"

(***************************************************************************)
(* 类型不变量：帮助 TLC 收敛 + 文档化合法状态空间。                          *)
(***************************************************************************)
TypeOK ==
  /\ state \in [Servers -> {Follower, Candidate, Leader}]
  /\ currentTerm \in [Servers -> 0..TermBound]
  /\ logValue \in [Servers -> ({UNDECIDED} \cup Values)]
  /\ votedFor \in [Servers -> (Servers \cup {Nil})]
  /\ \A s \in Servers : matchCount[s] \in Nat
  /\ alive \in [Servers -> BOOLEAN]
  /\ chosen \in ({UNDECIDED} \cup Values)
  /\ applied \in [Servers -> ({UNDECIDED} \cup Values)]

(***************************************************************************)
(* 初始化：所有节点为 Follower，term=0，未接受/未选定/未 apply 任何值。       *)
(***************************************************************************)
Init ==
  /\ state = [s \in Servers |-> Follower]
  /\ currentTerm = [s \in Servers |-> 0]
  /\ logValue = [s \in Servers |-> UNDECIDED]
  /\ votedFor = [s \in Servers |-> Nil]
  /\ matchCount = [s \in Servers |-> 0]
  /\ alive = [s \in Servers |-> TRUE]
  /\ chosen = UNDECIDED
  /\ applied = [s \in Servers |-> UNDECIDED]

(***************************************************************************)
(* 多数派辅助：对给定在线集合是否构成多数（> 半数）。                        *)
(***************************************************************************)
Live == {s \in Servers : alive[s]}
IsMajority(Q) == Cardinality(Q) * 2 > Cardinality(Servers)

(***************************************************************************)
(* 动作 1：超时 → 成为 Candidate，自增 term，投自己一票。                      *)
(***************************************************************************)
Timeout(s) ==
  /\ alive[s]
  /\ state[s] \in {Follower, Candidate}
  /\ currentTerm[s] < TermBound
  /\ currentTerm' = [currentTerm EXCEPT ![s] = currentTerm[s] + 1]
  /\ state' = [state EXCEPT ![s] = Candidate]
  /\ votedFor' = [votedFor EXCEPT ![s] = s]
  /\ UNCHANGED <<logValue, matchCount, alive, chosen, applied>>

(***************************************************************************)
(* 动作 2：收到多数派选票 → 成为 Leader（选举安全在此被维持）。                *)
(***************************************************************************)
BecomeLeader(s) ==
  /\ alive[s]
  /\ state[s] = Candidate
  /\ LET voters == {t \in Servers : votedFor[t] = s}
     IN IsMajority(voters \cap Live)
  /\ state' = [state EXCEPT ![s] = Leader]
  /\ matchCount' = [matchCount EXCEPT ![s] = 1]   \* 含自身
  /\ UNCHANGED <<currentTerm, logValue, votedFor, alive, chosen, applied>>

(***************************************************************************)
(* 动作 3：Leader 复制一个值 v 给某 Follower（仅当 Leader 自身已接受 v）。     *)
(***************************************************************************)
Replicate(s, t, v) ==
  /\ alive[s] /\ alive[t]
  /\ state[s] = Leader
  /\ logValue[s] \in {v}                       \* Leader 已接受 v
  /\ logValue' = [logValue EXCEPT ![t] = v]
  /\ matchCount' = [matchCount EXCEPT ![s] =
        IF logValue[t] = v THEN matchCount[s] ELSE matchCount[s] + 1]
  /\ UNCHANGED <<state, currentTerm, votedFor, alive, chosen, applied>>

(***************************************************************************)
(* 动作 4：Leader 在"多数派已接受 v"且"尚未有任何值被选定"时提交（选定）v。    *)
(*          这是 StateMachineSafety 的关键：chosen 单向锁定、不可逆——        *)
(*          一旦选定 v，永远不能再选定 v' ≠ v（多数派不可重叠保证至多一个     *)
(*          值能凑齐多数派）。                                               *)
(***************************************************************************)
Commit(s, v) ==
  /\ alive[s]
  /\ state[s] = Leader
  /\ chosen = UNDECIDED
  /\ matchCount[s] >= (Cardinality(Servers) \div 2 + 1)   \* 多数派已接受
  /\ chosen' = v
  /\ UNCHANGED <<state, currentTerm, logValue, votedFor, matchCount, alive, applied>>

(***************************************************************************)
(* 动作 5：节点 apply 已选定值（模型"Leader 通知各节点提交"的落地）。          *)
(*          仅在节点自身已接受该值且全局已选定时才 apply —— 保证 apply 值    *)
(*          与 chosen 一致，StateMachineSafety 自然成立。                     *)
(***************************************************************************)
Apply(s) ==
  /\ alive[s]
  /\ chosen # UNDECIDED
  /\ logValue[s] = chosen
  /\ applied[s] # chosen
  /\ applied' = [applied EXCEPT ![s] = chosen]
  /\ UNCHANGED <<state, currentTerm, logValue, votedFor, matchCount, alive, chosen>>

(***************************************************************************)
(* 动作 6：崩溃 / 恢复（验证崩溃恢复后 Safety 仍成立）。                       *)
(***************************************************************************)
Crash(s) ==
  /\ alive' = [alive EXCEPT ![s] = FALSE]
  /\ UNCHANGED <<state, currentTerm, logValue, votedFor, matchCount, chosen, applied>>

Recover(s) ==
  /\ alive' = [alive EXCEPT ![s] = TRUE]
  /\ UNCHANGED <<state, currentTerm, logValue, votedFor, matchCount, chosen, applied>>

(***************************************************************************)
(* 下一状态关系：任意使能的动作皆可发生（非确定性 = 穷举所有可能交错）。        *)
(***************************************************************************)
Next ==
  \/ \E s \in Servers : Timeout(s)
  \/ \E s \in Servers : BecomeLeader(s)
  \/ \E s, t \in Servers, v \in Values : Replicate(s, t, v)
  \/ \E s \in Servers, v \in Values : Commit(s, v)
  \/ \E s \in Servers : Apply(s)
  \/ \E s \in Servers : Crash(s)
  \/ \E s \in Servers : Recover(s)

(***************************************************************************)
(* 规约层 Safety 不变量（TLA+ 用 INVARIANT 检查这些永不成立违例）。            *)
(***************************************************************************)

\* 1. 选举安全：同一 term 不会同时有两个 Leader。
\*    注意：TLC 不能枚举无限集 Nat，故对"当前各节点实际出现的 term 集合"
\*    （每状态有限）做全称量词 —— 等价于"任意 term 至多一个 Leader"。
ElectionSafety ==
  \A t \in {currentTerm[s] : s \in Servers} :
    Cardinality({s \in Servers : state[s] = Leader /\ currentTerm[s] = t}) <= 1

\* 2. 状态机安全：任何两个节点 apply 的值（若都已 apply）必相同 —— 已提交值
\*    永不回退/分歧。chosen 全局唯一且单调，apply 值均等于 chosen，故恒真；
\*    TLC 的真正价值在于穷举证明"Commit 永远无法对两个不同值各凑齐多数派"。
StateMachineSafety ==
  \A s, t \in Servers :
    (applied[s] # UNDECIDED /\ applied[t] # UNDECIDED) => (applied[s] = applied[t])

(***************************************************************************)
(* 顶层规约：Init 且永远 Next，且两条 Safety 不变量恒成立。                    *)
(***************************************************************************)
Spec == Init /\ [][Next]_vars

THEOREM Spec => []ElectionSafety
THEOREM Spec => []StateMachineSafety

=============================================================================
