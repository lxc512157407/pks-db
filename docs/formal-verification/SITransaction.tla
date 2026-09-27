---- MODULE SITransaction ----
\*
\* 快照隔离（Snapshot Isolation）提交安全性 —— 对应 crates/pks-common/src/transaction.rs
\*
\* 背景（transaction.rs 模块头）：W7 方案 C 简化 MVCC——为 Transaction 增加
\* begin_ts / commit_ts 时间戳，不做版本链，仅做提交时序判断，支撑 Snapshot Isolation 语义。
\* 其契约（transaction_commit_ts_transition 测试）："提交时间戳必须晚于开始时间戳"
\* （commit_ts > begin_ts）。
\*
\* 本规约证明 SI 的核心安全不变量——先提交者胜（First-Commiter-Wins，FCW）：
\*   任意两个“已提交”事务，若写入了同一 key，则它们的时间区间 [begin_ts, commit_ts)
\*   必须不重叠（可串行化），否则其中一个必须被 abort。否则会出现写写冲突
\*   （write-write conflict）：两个并发事务都认为自己提交了同一 key 的不同值 →
\*   丢失其中一个的更新（SI 写偏斜/丢失更新异常）。
\*
\* 建模说明：每个事务写入恰好一个 key（Keys 集合）；commit_ts = clock + 1 保证
\* commit_ts > begin_ts（与实现契约一致）。Commit 时执行 FCW 冲突检测：若存在已提交
\* 事务 C 与本事务 T 写同一 key 且区间重叠（T.begin < C.commit /\ C.begin < T.commit），
\* 则本事务不可提交（须先 Abort）。
\*
\* 敏感性：buggy 变体在 Commit 时跳过 FCW 冲突检测（直接提交），TLC 即可抓出
\* NoWriteWriteConflict 违例——两个写入同一 key 且区间重叠的事务都进入 Committed 集合。

EXTENDS Naturals, FiniteSets

CONSTANTS
  Keys,        \* 受管键集合（冲突发生在同 key）
  TidBound,    \* 事务 id 上界（封顶事务数量）
  TsBound      \* 逻辑时钟上界（commit_ts = clock+1，clock 封顶）

ASSUME
  /\ Keys # {}
  /\ TidBound >= 2
  /\ TsBound >= 3

\* 事务记录（Active）：[id, begin, key]
\* 事务记录（Committed）：[id, begin, commit, key]
VARIABLES
  clock,       \* 逻辑时钟；begin_ts 取当前 clock，commit_ts = clock+1
  Active,      \* 活跃（已开始未结束）事务集合
  Committed    \* 已提交事务集合

vars == <<clock, Active, Committed>>

Ids(S) == {r.id : r \in S}

Init ==
  /\ clock = 0
  /\ Active = {}
  /\ Committed = {}

\* 开始一个事务：分配 id 与 begin_ts = 当前 clock，并选定其写入 key
Begin ==
  /\ clock < TsBound
  /\ \E id \in 1..TidBound, k \in Keys :
       /\ id \notin Ids(Active) \cup Ids(Committed)
       /\ Active' = Active \cup {[id |-> id, begin |-> clock, key |-> k]}
       /\ UNCHANGED <<Committed, clock>>

\* 提交一个事务（SI 先提交者胜）：仅当与已提交集合无写写冲突时才提交
Commit ==
  /\ \E T \in Active :
       LET c == clock + 1
       IN  /\ c <= TsBound
           /\ \A C \in Committed :
                \/ C.key # T.key
                \/ ~(T.begin < C.commit /\ C.begin < c)   \* FCW：区间不重叠
           /\ Committed' = Committed \cup
                {[id |-> T.id, begin |-> T.begin, commit |-> c, key |-> T.key]}
           /\ Active' = Active \ {T}
           /\ clock' = c

\* 中止一个活跃事务（如冲突检测失败后由上层主动 abort）
Abort ==
  /\ \E T \in Active :
       /\ Active' = Active \ {T}
       /\ UNCHANGED <<Committed, clock>>

\* 系统空闲（无进展）：消除有界模型在事务 id / 时钟耗尽时的终止态死锁。
\* 不影响安全不变量（Active / Committed 不变）。
Idle ==
  UNCHANGED <<clock, Active, Committed>>

Next ==
  \/ Begin \/ Commit \/ Abort \/ Idle

Spec == Init /\ [][Next]_vars

TypeOK ==
  /\ clock \in 0..TsBound
  /\ Active \in SUBSET {[id |-> i, begin |-> b, key |-> k] :
                         i \in 1..TidBound, b \in 0..TsBound, k \in Keys}
  /\ Committed \in SUBSET {[id |-> i, begin |-> b, commit |-> c, key |-> k] :
                            i \in 1..TidBound, b \in 0..TsBound,
                            c \in 1..(TsBound+1), k \in Keys}
  /\ \A C \in Committed : C.commit > C.begin

\* 核心安全不变量：任意两个已提交事务，若写同一 key，则时间区间必不重叠
NoWriteWriteConflict ==
  \A C1, C2 \in Committed :
    (C1.id # C2.id) =>
      (C1.key # C2.key \/ ~(C1.begin < C2.commit /\ C2.begin < C1.commit))

THEOREM Spec => []NoWriteWriteConflict
THEOREM Spec => []TypeOK
====
