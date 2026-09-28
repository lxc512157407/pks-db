---- MODULE WALRecovery_live ----
\*
\* WAL 崩溃恢复 —— Liveness（进度性）概念验证
\*
\* 本文件是 WALRecovery.tla 的 Liveness 补强版：在原有 Safety 铁律之上，
\* 增加「公平性」注解到推进类动作，并加一条进度性不变量，证明“写入不会永久饿死”：
\*
\*   WALLiveNoStarve == []( (~crashed /\ memLSN > committedLSN) => <>(committedLSN = memLSN) )
\*
\* 语义：只要系统在线且内存里还有未提交日志，系统最终必把它们提交（不会永久卡住）。
\* 仅靠 Safety 规约无法表达这种“最终会推进”的保证，必须靠 Liveness + 公平性。
\*
\* 公平性选型（关键坑）：
\*   - Append/Recover/Resume 用弱公平性 WF_：这些是“偶发/一次性”动作，只在持续可启用
\*     时才须发生（如恢复生命周期终将发生一次）。
\*   - Flush/Commit/Apply 用强公平性 SF_：它们是数据推进链（durable→committed→applied），
\*     但在「在线⇄崩溃→恢复→重新上线」的循环里，崩溃态会禁用它们（~crashed 不满足）。
\*     若用 WF_，弱公平性仅在“持续可启用”时强制——而循环里被崩溃态反复打断，故 WF_
\*     永远不触发，系统可在“在线但不提交”与“崩溃/恢复”间无限循环，committedLSN 永不
\*     追上 memLSN，制造虚假活性违例。改用 SF_（在“无限次可启用”时强制发生）才正确。
\*
\* 为何独立成文件：避免扰动 WALRecovery.tla 已验证的 Safety 契约与 CI 安全门禁；
\* 本文件是 Liveness 能力的示范，后续可按此范式扩展到其它规约。
\*
\* 运行：java -jar tla2tools.jar -workers auto -fp 128 WALRecovery_live.tla
\*       （活性属性写在 cfg 的 PROPERTY 项，TLC 自动检查，无需 -liveness 标志）

EXTENDS Naturals, FiniteSets

CONSTANTS
  LSNBound        \* 内存日志 LSN 上界（封顶以穷举）

ASSUME
  /\ LSNBound >= 2

VARIABLES
  memLSN,         \* 内存日志最高 LSN（已 append，未必落盘）
  durableLSN,     \* 已 fsync 落盘的最高 LSN（连续，durableLSN <= memLSN）
  committedLSN,   \* 已向客户端确认提交的最高 LSN（committedLSN <= durableLSN）
  appliedLSN,     \* 已回放至状态机的最高 LSN（appliedLSN <= committedLSN）
  crashed,        \* 是否已崩溃
  recovered       \* 是否已恢复

vars == <<memLSN, durableLSN, committedLSN, appliedLSN, crashed, recovered>>

Init ==
  /\ memLSN = 0
  /\ durableLSN = 0
  /\ committedLSN = 0
  /\ appliedLSN = 0
  /\ crashed = FALSE
  /\ recovered = FALSE

\* 写一条新日志到内存（未落盘）
Append ==
  /\ ~crashed
  /\ memLSN < LSNBound
  /\ memLSN' = memLSN + 1
  /\ UNCHANGED <<durableLSN, committedLSN, appliedLSN, crashed, recovered>>

\* 落盘：把内存中全部未落盘记录 fsync（durable 最多追到 memLSN，连续）
Flush ==
  /\ ~crashed
  /\ durableLSN < memLSN
  /\ durableLSN' = memLSN
  /\ UNCHANGED <<memLSN, committedLSN, appliedLSN, crashed, recovered>>

\* 提交确认：仅可确认已落盘的部分（committedLSN 最多追到 durableLSN）
Commit ==
  /\ ~crashed
  /\ committedLSN < durableLSN
  /\ committedLSN' = durableLSN
  /\ UNCHANGED <<memLSN, durableLSN, appliedLSN, crashed, recovered>>

\* 回放：把已提交记录应用到状态机（appliedLSN 最多追到 committedLSN）
Apply ==
  /\ ~crashed
  /\ appliedLSN < committedLSN
  /\ appliedLSN' = committedLSN
  /\ UNCHANGED <<memLSN, durableLSN, committedLSN, crashed, recovered>>

\* 崩溃：内存中未落盘部分丢失，memLSN 回退到 durableLSN；committed/durable 不变
Crash ==
  /\ ~crashed
  /\ memLSN' = durableLSN
  /\ crashed' = TRUE
  /\ UNCHANGED <<durableLSN, committedLSN, appliedLSN, recovered>>

\* 恢复：重放 durable 日志（此处仅标记已恢复）
Recover ==
  /\ crashed
  /\ ~recovered
  /\ recovered' = TRUE
  /\ UNCHANGED <<memLSN, durableLSN, committedLSN, appliedLSN, crashed>>

\* 恢复后系统重新上线（内存从 durable 重建），可继续接受新写入。
Resume ==
  /\ recovered
  /\ crashed' = FALSE
  /\ recovered' = FALSE
  /\ UNCHANGED <<memLSN, durableLSN, committedLSN, appliedLSN>>

Next ==
  \/ Append \/ Flush \/ Commit \/ Apply \/ Crash \/ Recover \/ Resume

\* 公平性：
\*   - Append/Recover/Resume 用弱公平性 WF_：偶发/一次性动作，仅在持续可启用时须发生。
\*   - Flush/Commit/Apply 用强公平性 SF_：数据推进链；在崩溃⇄恢复循环里被禁用，必须
\*     用强公平性（无限次可启用即强制发生）才能证明 “committed 终将追上 mem”。
\*     Crash/Recover/Resume 本身不加 SF_（不强制其无限次发生），仅 Recover/Resume 加 WF_
\*     保证“崩溃后终将恢复并重新上线”这一生命周期活性。
Spec == Init /\ [][Next]_vars
             /\ WF_vars(Append)
             /\ SF_vars(Flush)
             /\ SF_vars(Commit)
             /\ SF_vars(Apply)
             /\ WF_vars(Recover)   \* 崩溃后系统终将恢复（恢复生命周期活性）
             /\ WF_vars(Resume)    \* 恢复后终将重新上线

TypeOK ==
  /\ memLSN \in 0..LSNBound
  /\ durableLSN \in 0..LSNBound
  /\ committedLSN \in 0..LSNBound
  /\ appliedLSN \in 0..LSNBound
  /\ crashed \in BOOLEAN
  /\ recovered \in BOOLEAN
  /\ durableLSN <= memLSN
  /\ appliedLSN <= committedLSN

\* 铁律 1：已提交必已落盘（commit 不得越过 flush）
WALDurability == committedLSN <= durableLSN

\* 铁律 2：绝不回放未提交（applied 不得越过 committed）
NoApplyUncommitted == appliedLSN <= committedLSN

\* 恢复完整性：恢复后不得存在“已提交却未落盘”的丢失数据
RecoveryIntegrity == (recovered => (committedLSN <= durableLSN))

\* Liveness（进度性）：只要系统在线且内存里还有未提交日志，最终必把它们提交，
\* 不会永久饿死。推进链 Flush→Commit→Apply 用强公平性 SF_ 保证：只要这些动作被
\* 无限次启用，就必被无限次执行，从而 committedLSN 终将追上 memLSN。崩溃态属定义上
\* 无法推进的瞬态，故从 antecedent 中排除（崩溃丢失的未落盘部分本就不可恢复）。
WALLiveNoStarve == []( (~crashed /\ memLSN > committedLSN) => <>(committedLSN = memLSN) )

THEOREM Spec => []WALDurability
THEOREM Spec => []NoApplyUncommitted
THEOREM Spec => []RecoveryIntegrity
THEOREM Spec => []TypeOK
THEOREM Spec => WALLiveNoStarve
====
