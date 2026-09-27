---- MODULE WALRecovery_buggy ----
\*
\* WALRecovery 负向用例：放宽提交约束（commit-before-flush），用于反证规约敏感性。
\* 与 WALRecovery.tla 的唯一差别：新增 CommitUnsafe，允许 committedLSN' = memLSN，
\* 即“未落盘即可确认提交”。此时 WALDurability（committedLSN <= durableLSN）必被 TLC
\* 抓破——证明该不变量确实守住了“先落盘、后提交确认”的 WAL 铁律。

EXTENDS Naturals, FiniteSets

CONSTANTS
  LSNBound

ASSUME
  /\ LSNBound >= 2

VARIABLES
  memLSN, durableLSN, committedLSN, appliedLSN, crashed, recovered

vars == <<memLSN, durableLSN, committedLSN, appliedLSN, crashed, recovered>>

Init ==
  /\ memLSN = 0
  /\ durableLSN = 0
  /\ committedLSN = 0
  /\ appliedLSN = 0
  /\ crashed = FALSE
  /\ recovered = FALSE

Append ==
  /\ ~crashed
  /\ memLSN < LSNBound
  /\ memLSN' = memLSN + 1
  /\ UNCHANGED <<durableLSN, committedLSN, appliedLSN, crashed, recovered>>

Flush ==
  /\ ~crashed
  /\ durableLSN < memLSN
  /\ durableLSN' = memLSN
  /\ UNCHANGED <<memLSN, committedLSN, appliedLSN, crashed, recovered>>

\* 安全提交：仅确认已落盘部分
Commit ==
  /\ ~crashed
  /\ committedLSN < durableLSN
  /\ committedLSN' = durableLSN
  /\ UNCHANGED <<memLSN, durableLSN, appliedLSN, crashed, recovered>>

\* 危险提交（buggy）：允许越过落盘确认提交（commit-before-flush）
CommitUnsafe ==
  /\ ~crashed
  /\ committedLSN < memLSN
  /\ committedLSN' = memLSN
  /\ UNCHANGED <<memLSN, durableLSN, appliedLSN, crashed, recovered>>

Apply ==
  /\ ~crashed
  /\ appliedLSN < committedLSN
  /\ appliedLSN' = committedLSN
  /\ UNCHANGED <<memLSN, durableLSN, committedLSN, crashed, recovered>>

Crash ==
  /\ ~crashed
  /\ memLSN' = durableLSN
  /\ crashed' = TRUE
  /\ UNCHANGED <<durableLSN, committedLSN, appliedLSN, recovered>>

Recover ==
  /\ crashed
  /\ ~recovered
  /\ recovered' = TRUE
  /\ UNCHANGED <<memLSN, durableLSN, committedLSN, appliedLSN, crashed>>

Resume ==
  /\ recovered
  /\ crashed' = FALSE
  /\ recovered' = FALSE
  /\ UNCHANGED <<memLSN, durableLSN, committedLSN, appliedLSN>>

Next ==
  \/ Append \/ Flush \/ Commit \/ CommitUnsafe \/ Apply \/ Crash \/ Recover \/ Resume

Spec == Init /\ [][Next]_vars

TypeOK ==
  /\ memLSN \in 0..LSNBound
  /\ durableLSN \in 0..LSNBound
  /\ committedLSN \in 0..LSNBound
  /\ appliedLSN \in 0..LSNBound
  /\ crashed \in BOOLEAN
  /\ recovered \in BOOLEAN
  /\ durableLSN <= memLSN
  /\ appliedLSN <= committedLSN

WALDurability == committedLSN <= durableLSN
NoApplyUncommitted == appliedLSN <= committedLSN
RecoveryIntegrity == (recovered => (committedLSN <= durableLSN))

THEOREM Spec => []WALDurability
THEOREM Spec => []NoApplyUncommitted
THEOREM Spec => []RecoveryIntegrity
THEOREM Spec => []TypeOK
====
