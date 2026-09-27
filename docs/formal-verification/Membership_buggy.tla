---- MODULE Membership_buggy ----
\*
\* 成员变更安全性 —— “放宽单步约束”的反例变体（用于证明规约敏感性）
\*
\* 该文件是 Membership.tla 的“故意错误”版本：把单步成员变更约束从“一次只增删 1 个节点”
\* 放宽为“一次可增删 2 个节点”。目的是证明 QuorumIntersection 不变量确实在盯着这条铁律——
\* 一旦允许 ±2，TLC 会立刻抓出违例，反证“单步 + 串行排队”必不可少。
\*
\* 危险示例（Servers=5 时可触发）：conf={n1,n2,n3,n4,n5} 一次删掉 {n1,n2} →
\* newConf={n3,n4,n5}。conf 的多数派之一是 {n1,n2,n3}，newConf 的多数派之一是 {n4,n5}，
\* 二者不相交 → 两套独立多数派可各选一个 Leader（脑裂）。这正是必须禁止的。
\*
\* 正式（安全）版本见 Membership.tla；本文件仅供敏感性测试与教学演示。

EXTENDS Naturals, FiniteSets

CONSTANTS
  Servers,    \* 全集候选节点，如 {n1, n2, n3, n4, n5}
  MinSize     \* 配置最小节点数（多数派至少需要 1 个成员；实际生产 >= 3）

ASSUME
  /\ Servers # {}
  /\ Cardinality(Servers) >= 3
  /\ MinSize >= 1

majority(C) == Cardinality(C) \div 2 + 1
\* 配置 C 的“任一多数派”集合（节点子集，大小 >= majority(C)）
Majorities(C) == {M \in SUBSET C : Cardinality(M) >= majority(C)}

\* 两配置的多数派是否必然两两相交（单步成员变更的安全性基石）
QuorumIntersect(C1, C2) ==
  \A M1 \in Majorities(C1), M2 \in Majorities(C2) : M1 \cap M2 # {}

VARIABLES
  conf,       \* 当前已提交配置（活跃集群成员集合）
  newConf,    \* 在途配置（仅 Transitioning 时非空）
  phase       \* "Stable"（稳定）或 "Transitioning"（变更在途）

vars == <<conf, newConf, phase>>

Init ==
  /\ conf = Servers
  /\ newConf = {}
  /\ phase = "Stable"

\* 提出成员变更（BUGGY：放宽单步约束，一次允许增删“两个”节点）。
\* 这是故意引入的不安全变更：对称差 = 2，可越过 quorum 相交安全线。
ProposeChange ==
  /\ phase = "Stable"
  /\ \E S \in SUBSET Servers :
        /\ Cardinality(S) = 2
        /\ newConf' = (conf \ S) \cup (S \ conf)   \* 一次增删 2 个节点（放宽）
  /\ Cardinality((conf \cup newConf') \ (conf \cap newConf')) = 2   \* 放宽：对称差 = 2
  /\ Cardinality(newConf') >= MinSize
  /\ phase' = "Transitioning"
  /\ UNCHANGED conf

\* 变更提交（Raft 日志条目提交并在多数派 apply）：新配置生效。
CommitChange ==
  /\ phase = "Transitioning"
  /\ conf' = newConf
  /\ newConf' = {}
  /\ phase' = "Stable"

\* 放弃在途变更（如发起者 Leader 失联）：回退到旧配置。
AbortChange ==
  /\ phase = "Transitioning"
  /\ newConf' = {}
  /\ phase' = "Stable"
  /\ UNCHANGED conf

Next ==
  \/ ProposeChange
  \/ CommitChange
  \/ AbortChange

Spec == Init /\ [][Next]_vars

\* 类型不变量（封顶，可被 TLC 穷举）
TypeOK ==
  /\ conf \in SUBSET Servers
  /\ Cardinality(conf) >= MinSize
  /\ newConf \in SUBSET Servers
  /\ Cardinality(newConf) >= 0
  /\ phase \in {"Stable", "Transitioning"}
  /\ (phase = "Stable") => (newConf = {})

\* 核心安全不变量：变更在途时，新旧配置的多数派必相交（无两套独立多数派 → 无脑裂）
QuorumIntersection ==
  (phase = "Transitioning") => QuorumIntersect(conf, newConf)

THEOREM Spec => []QuorumIntersection
THEOREM Spec => []TypeOK
====
