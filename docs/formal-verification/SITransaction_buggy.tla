---- MODULE SITransaction_buggy ----
\*
\* SITransaction 负向用例：提交时跳过 FCW 冲突检测（直接提交），用于反证规约敏感性。
\* 与 SITransaction.tla 的唯一差别：Commit 移除了写写冲突检测。此时两个写入同一 key
\* 且区间重叠的事务都可进入 Committed 集合，NoWriteWriteConflict 必被 TLC 抓破——
\* 证明该不变量确实守住了“先提交者胜、写写冲突必 abort”的 SI 安全属性。

EXTENDS Naturals, FiniteSets

CONSTANTS
  Keys, TidBound, TsBound

ASSUME
  /\ Keys # {}
  /\ TidBound >= 2
  /\ TsBound >= 3

VARIABLES
  clock, Active, Committed

vars == <<clock, Active, Committed>>

Ids(S) == {r.id : r \in S}

Init ==
  /\ clock = 0
  /\ Active = {}
  /\ Committed = {}

Begin ==
  /\ clock < TsBound
  /\ \E id \in 1..TidBound, k \in Keys :
       /\ id \notin Ids(Active) \cup Ids(Committed)
       /\ Active' = Active \cup {[id |-> id, begin |-> clock, key |-> k]}
       /\ UNCHANGED <<Committed, clock>>

\* 危险提交（buggy）：跳过 FCW 冲突检测，直接提交
Commit ==
  /\ \E T \in Active :
       LET c == clock + 1
       IN  /\ c <= TsBound
           /\ Committed' = Committed \cup
                {[id |-> T.id, begin |-> T.begin, commit |-> c, key |-> T.key]}
           /\ Active' = Active \ {T}
           /\ clock' = c

Abort ==
  /\ \E T \in Active :
       /\ Active' = Active \ {T}
       /\ UNCHANGED <<Committed, clock>>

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

NoWriteWriteConflict ==
  \A C1, C2 \in Committed :
    (C1.id # C2.id) =>
      (C1.key # C2.key \/ ~(C1.begin < C2.commit /\ C2.begin < C1.commit))

THEOREM Spec => []NoWriteWriteConflict
THEOREM Spec => []TypeOK
====
