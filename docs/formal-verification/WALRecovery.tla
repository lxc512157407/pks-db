---- MODULE WALRecovery ----
\*
\* WAL 崩溃恢复持久性 —— 对应 WAL 持久性契约
\* （crates/pks-common/src/wal.rs 的 LSN/TxnId newtype 族 + storage 层
\*  shared_wal / group_commit 的崩溃恢复协议）
\*
\* 背景（wal.rs 模块头与注释）：PKS-DB 的 WAL 遵循 ARIES 式“先写日志、后应用”契约。
\* wal.rs 把跨域共享的线上结构下沉到 common：WalLsn / GlobalLsn / TxnId / ObserveLsn
\* 用 newtype 在**编译期**隔离 4 个独立的 u64 序列号空间（防止 lsn/prev_lsn 静默交换
\* 破坏 ARIES Undo 链），并为每条 WalEntry 计算 CRC32（防撕裂写 / 损坏检测）。
\* 真正的崩溃恢复协议（durable LSN 推进、group commit、replay）位于 storage 层，
\* 本规约在“设计层”建模 WAL 必须守住的两条铁律：
\*
\*   1) WALDurability：被客户端确认“已提交”的 LSN 必须 ≤ 已落盘（fsync）的 LSN，
\*      即“先落盘、后提交确认”（commit 不得越过 flush）。
\*   2) NoApplyUncommitted：被回放到状态机/存储的 LSN（appliedLSN）必须 ≤ 已提交的
\*      LSN（committedLSN），即“绝不回放未提交事务”（防脏读/脏写）。
\*
\* 崩溃语义：Crash 时内存中未落盘的日志（memLSN 超出 durableLSN 的部分）全部丢失，
\* memLSN 回退到 durableLSN；随后 Recover 重放 durable 日志。若此前发生过
\* “commit 越过 flush”（committedLSN > durableLSN），则恢复后该不等式仍成立 ——
\* 即客户端被告知已提交的数据实际已丢失。本不变量在 buggy 变体下被 TLC 抓破。
\*
\* 敏感性：buggy 变体新增 CommitUnsafe，允许 committedLSN' = memLSN（commit-before-flush）。
\* 此时 WALDurability 立即被违反；结合 Crash 可演示“已提交数据丢失”的真实危险。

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

\* 恢复：重放 durable 日志（此处仅标记已恢复；重放本身不改变上述 LSN 关系）
Recover ==
  /\ crashed
  /\ ~recovered
  /\ recovered' = TRUE
  /\ UNCHANGED <<memLSN, durableLSN, committedLSN, appliedLSN, crashed>>

\* 恢复后系统重新上线（内存从 durable 重建），可继续接受新写入。
\* 消除“crashed+recovered”终止态的死锁（有界模型需要出口）。
Resume ==
  /\ recovered
  /\ crashed' = FALSE
  /\ recovered' = FALSE
  /\ UNCHANGED <<memLSN, durableLSN, committedLSN, appliedLSN>>

Next ==
  \/ Append \/ Flush \/ Commit \/ Apply \/ Crash \/ Recover \/ Resume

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

\* 铁律 1：已提交必已落盘（commit 不得越过 flush）
WALDurability == committedLSN <= durableLSN

\* 铁律 2：绝不回放未提交（applied 不得越过 committed）
NoApplyUncommitted == appliedLSN <= committedLSN

\* 恢复完整性：恢复后不得存在“已提交却未落盘”的丢失数据
RecoveryIntegrity == (recovered => (committedLSN <= durableLSN))

THEOREM Spec => []WALDurability
THEOREM Spec => []NoApplyUncommitted
THEOREM Spec => []RecoveryIntegrity
THEOREM Spec => []TypeOK
====
