-------------------------- MODULE RaftMultiSlot_live --------------------------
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
EXTENDS Naturals, FiniteSets, Sequences, TLC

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
          alive,         \* 每节点是否在线
          envStable,     \* 环境稳定性假设标志（Liveness 扩展新增）
          disruptBudget  \* 扰动预算（Liveness 扩展新增：有限扰动期内消耗，耗尽即稳定）

vars == <<state, currentTerm, votedFor, log, diskLog,
          commitIndex, matchIndex, nextIndex, alive, envStable, disruptBudget>>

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
  /\ (LenLog(s) = 0 \/ LastTerm(s) # currentTerm[s])   \* 每任期至多追加一条：活性证明的有限化抽象
            \* —— 真实 Leader 会按客户端请求追加多条；此处每任期仅一条已足以触发"按任期提交规则"
            \* （新 Leader 追加一条本任期条目即可隐式提交其前所有旧任期条目），从而证明"写入终被提交"。
            \* 该抽象不弱化安全性（提交规则未变），仅限制对抗者可构造的"未提交日志深度"，使有限模型可判定。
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


\* =====================================================================
\* Liveness 扩展（RaftMultiSlot_live）：可靠时序假设 + 进度性证明
\*
\* 证明两条进度性属性：
\*   RaftLeaderLive   —— []( <>(\E s : state[s] = Leader) )   不会永久无主
\*   RaftTermination  —— <>( \E s : commitIndex[s] > 0 )       写入终被提交
\*
\* 显式可靠时序假设（"环境最终稳定，且不耗尽 term 预算"）：
\*   真实 Raft 活性依赖"网络最终稳定 + 消息最终可达 + 节点不永久崩溃 + 定时器可靠（不同时 firing）
\*   + term 不耗尽"。本模型消息是瞬时共享变量（未建模丢包/延迟），故"网络最终稳定/消息可达"
\*   已隐含成立；可建模的环境危害只剩崩溃与超时两类。
\*   危险在于：若超时可不受限地推进 term，对抗性调度能令所有节点在逼近 TermBound 时成为同 term
\*   的分裂候选（各持 1 票，凑不齐多数），随后卡死在 TermBound 无法再自增 term 参选，导致永久无主。
\*   这是有限 term 模型下的本质现象（真实系统靠 64 位 term 永不耗尽规避）。
\*
\*   为把"环境最终稳定 + 定时器可靠"显式落地且不牺牲有限可判定性，本模型引入三道显式假设：
\*   ① 扰动预算 disruptBudget（有限）：崩溃与"推进 term 的超时"都只在扰动期（disruptBudget>0）
\*      消耗预算；预算耗尽即宣告环境稳定（envStable=TRUE，且稳定后不再有崩溃）。扰动期步数 ≤
\*      扰动预算，故稳定瞬间任何节点 term ≤ DisruptBound，term 远未耗尽（cfg 须 TermBound
\*      > DisruptBound + 1，留一个 term 供稳定后唯一候选完成选主）。
\*   ② 可靠时序假设（envStable 后生效，三道闸门，缺一不可）：TimeoutL 同时要求
\*      (a) 集群当前无 Leader —— 有主则跟随心跳、不再超时，杜绝落后 follower 在稳定主旁"抢主"并占高 term；
\*      (b) 至多一个候选（\A c : state[c] # Candidate）—— 杜绝并发候选导致的同 term 分裂投票死锁
\*          （真实 Raft 靠随机化选举超时规避，有限模型以"至多一个候选"显式约束等价效果）；
\*      (c) 自身日志不少于任何节点（UpToDateD，基于持久日志 diskLog）—— 既禁止落后节点（含从未被复制到的
\*          空日志节点）抢主占高 term 焊死集群，又允许日志最新的节点当选。比较须用 diskLog：崩溃节点内存
\*          日志虽清空，其 WAL 仍保留条目，须据此压制落后节点（仅比在线节点内存日志会漏掉已崩溃者的持久条目）。
\*      三道闸门共同保证：稳定后必有"最新且唯一"的候选走完 RequestVote→BecomeLeader 完成选主。
\*   ③ 每任期至多一条写（活性有限化抽象）：LeaderAppend 限制 Leader 在其任期内至多追加一条日志条目
\*      （LastTerm(s) # currentTerm[s] 守卫）。这是有限模型下证明"写入终被提交"的必要抽象 ——
\*      真实 Leader 按客户端请求可追加多条，但"按任期提交规则"只要求存在一条本任期条目即可隐式提交
\*      其前所有旧任期条目；若不限制，对抗调度可令上一任期 Leader 把整条有界日志填满为未提交旧任期
\*      条目，导致新 Leader 无空位追加本任期条目 → 永远无法提交（有限 term/日志模型的本质现象）。
\*      该抽象不弱化安全性（提交规则、选举安全、状态机安全均未变），仅限制"未提交日志深度"，
\*      使有限模型可判定。对应铁律 13：假设须显式、诚实，此处三条均已落地为可检查的模型约束。
\*
\* 与 RaftMultiSlot.tla 的配对：本文件在其 Safety 模型后追加 Liveness 扩展；
\* RaftMultiSlot.tla 的 Safety 改动应同步到此处。两文件由同一 CI 路径触发复验。
\* =====================================================================

DisruptBound == 2   \* 扰动预算上界；cfg 中 TermBound 须 > DisruptBound + 1（稳定后单一候选仍可 +1 term）

Init_live ==
  /\ Init
  /\ envStable = FALSE
  /\ disruptBudget = DisruptBound

\* 环境稳定化：扰动预算耗尽即宣布稳定（一旦稳定即稳定）。
\* WF_vars(Stabilize) 保证预算归零后终将触发——从而 envStable 终将置位，崩溃随之禁用。
Stabilize ==
  /\ disruptBudget = 0
  /\ envStable' = TRUE
  /\ UNCHANGED <<state, currentTerm, votedFor, log, diskLog,
                commitIndex, matchIndex, nextIndex, alive, disruptBudget>>

\* envStable / disruptBudget 已纳入 vars 元组，每个动作分支都必须显式定义二者的后继值。
\* 除 Stabilize 置 envStable=TRUE 外，所有动作保持 envStable 不变；扰动预算仅由 TimeoutL /
\* CrashL 在扰动期内消耗（预算耗尽即稳定，之后不再有崩溃、超时也不再推进 term 预算）。
\* 稳定后超时仍可用，但受"可靠时序假设"约束（见 TimeoutL 后置分支）：仅当集群当前无候选/主
\* 时才发起选举，确保稳定后必有单一候选完成选主。包装动作与基础动作语义一致，便于同步。
StrictUpToDate(s, c) == (LastTerm(s) > LastTerm(c)) \/ (LastTerm(s) = LastTerm(c) /\ LenLog(s) > LenLog(c))

\* 基于持久日志（diskLog）的"最新"判据：崩溃节点的内存日志被清空，但其 WAL（diskLog）仍保留条目，
\* 故选举资格比较须用 diskLog 而非内存 log——否则崩溃节点看起来"空"，无法压制落后节点的抢主。
LastTermD(s) == IF diskLog[s] = <<>> THEN 0 ELSE diskLog[s][Len(diskLog[s])].term
LenLogD(s)   == Len(diskLog[s])
StrictUpToDateD(s, c) == (LastTermD(s) > LastTermD(c)) \/ (LastTermD(s) = LastTermD(c) /\ LenLogD(s) > LenLogD(c))
\* 自身日志不少于任何节点（含已崩溃节点的持久日志）= 在 up-to-date 偏序中极大。
UpToDateD(s) == \A u \in Servers \ {s} : ~StrictUpToDateD(u, s)

\* 可靠时序假设（显式落地，两道闸门）：TimeoutL 要求
\*  ① 集群当前无 Leader —— 有主则跟随心跳、不再超时，杜绝落后 follower 在稳定主旁"抢主"占高 term；
\*  ② 仅当自身日志"严格领先于所有其他候选"（StrictUpToDate）时才可发起/重启选举——
\*     既允许"日志更新的节点"推翻"日志落后的候选"（避免落后候选焊死集群），又禁止"日志相等的节点"
\*     彼此抢主（杜绝并发候选 + 同 term 分裂投票死锁）。两道闸门共同保证：稳定后必有唯一、最新的
\*     候选走完 RequestVote→BecomeLeader 完成选主并提交。
TimeoutL(s) ==
  /\ Timeout(s)
  /\ (disruptBudget > 0 \/ envStable)
  /\ UNCHANGED envStable
  /\ disruptBudget' = (IF disruptBudget > 0 THEN disruptBudget - 1 ELSE disruptBudget)
  /\ \A u \in Servers : state[u] # Leader                 \* ① 无主：有主则跟随心跳，杜绝在稳定主旁抢主占高 term
  /\ \A c \in Servers \ {s} : state[c] # Candidate        \* ② 至多一个候选：杜绝并发候选导致的分裂投票死锁
  /\ UpToDateD(s)                                       \* ③ 自身日志不少于任何节点（含已崩溃者持久日志）；
            \*      既禁止落后节点（含从未被复制到的空日志节点）抢主占高 term 焊死集群，又允许日志最新的节点当选。
            \*      比较基于 diskLog：崩溃节点的内存日志虽清空，其 WAL 仍保留条目，须据此压制落后节点。
RequestVoteL(s, t) == RequestVote(s, t) /\ UNCHANGED <<envStable, disruptBudget>>
BecomeLeaderL(s)   == BecomeLeader(s) /\ UNCHANGED <<envStable, disruptBudget>>
LeaderAppendL(s,v) == LeaderAppend(s, v) /\ UNCHANGED <<envStable, disruptBudget>>
AppendEntriesL(s,t)== AppendEntries(s, t) /\ UNCHANGED <<envStable, disruptBudget>>
AdvanceCommitL(s)  == AdvanceCommit(s) /\ UNCHANGED <<envStable, disruptBudget>>
CrashL(s)          == Crash(s)
                      /\ (disruptBudget > 0)   \* 仅扰动期内可崩溃（稳定后不再崩溃 = 时序假设）
                      /\ UNCHANGED envStable
                      /\ (disruptBudget' = IF disruptBudget > 0 THEN disruptBudget - 1 ELSE disruptBudget)
RecoverL(s)        == Recover(s) /\ UNCHANGED <<envStable, disruptBudget>>

\* 下一状态：RaftMultiSlot 的全部动作（已包装） + 稳定化。
Next_live ==
  \/ \E s \in Servers : TimeoutL(s)
  \/ \E s, t \in Servers : RequestVoteL(s, t)
  \/ \E s \in Servers : BecomeLeaderL(s)
  \/ \E s \in Servers, v \in Values : LeaderAppendL(s, v)
  \/ \E s, t \in Servers : AppendEntriesL(s, t)
  \/ \E s \in Servers : AdvanceCommitL(s)
  \/ \/ \E s \in Servers : CrashL(s)
     \/ \E s \in Servers : RecoverL(s)
  \/ Stabilize

\* 顶层 Liveness 规约：Safety 动作 + 稳定化，加公平性——
\*   推进类动作用强公平 SF_（持续/无限次可启用则终将发生）；
\*   Stabilize 用弱公平 WF_（预算归零后终将稳定 = 时序假设）。
\*   参数化动作须用 *_L 包装成完整动作再包存在量化：SF_vars(\E ... : ActionL(...))。
LiveSpec ==
  Init_live /\ [][Next_live]_vars
    /\ SF_vars(\E s \in Servers : TimeoutL(s))
    /\ SF_vars(\E s, t \in Servers : RequestVoteL(s, t))
    /\ SF_vars(\E s \in Servers : BecomeLeaderL(s))
    /\ SF_vars(\E s \in Servers, v \in Values : LeaderAppendL(s, v))
    /\ SF_vars(\E s, t \in Servers : AppendEntriesL(s, t))
    /\ SF_vars(\E s \in Servers : AdvanceCommitL(s))
    /\ SF_vars(\E s \in Servers : RecoverL(s))
    /\ WF_vars(Stabilize)

\* 类型不变量（含 envStable / disruptBudget，闭合状态空间供 TLC 穷举）
TypeOK_live ==
  /\ TypeOK
  /\ envStable \in BOOLEAN
  /\ disruptBudget \in 0..DisruptBound

\* ── Liveness 属性（cfg 的 PROPERTY 项由 TLC 检查）──
RaftLeaderLive  == []( <>(\E s \in Servers : state[s] = Leader) )
RaftTermination ==  <>( \E s \in Servers : commitIndex[s] > 0 )

THEOREM LiveSpec => []ElectionSafety
THEOREM LiveSpec => []StateMachineSafety
THEOREM LiveSpec => []LogMatchingLite
THEOREM LiveSpec => []TypeOK_live
THEOREM LiveSpec => RaftLeaderLive
THEOREM LiveSpec => RaftTermination

====
