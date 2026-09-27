---- MODULE Membership ----
\*
\* 成员变更安全性 —— 对应 `crates/pks-distributed/src/membership.rs`
\*
\* 背景（`membership.rs` 模块头）：PKS-DB 采用 Ongaro 论文的“单步成员变更”简化版——
\* 一次只允许增删一个节点（连续多次变更需排队），成员变更作为特殊 Raft 日志条目
\* 复制，commit 后生效。其安全性基石是：单步变更下
\*   majority(Cold) ∩ majority(Cnew) ≠ ∅  必然成立，
\* 故不可能出现“新旧两套配置各自凑出多数派、同时选出两个 Leader”的脑裂。
\*
\* 本规约证明的不变量 `QuorumIntersection`：在任意 Transitioning（在途变更）状态下，
\* 当前配置 conf 与新配置 newConf 的任意一对多数派都相交（绝不为空）。
\*
\* 敏感性：若放宽“单步”约束（允许一次增删两个节点），该不变量可被 TLC 抓破——
\* 例如 conf={n1,n2,n3} 与 newConf={n3,n4,n5} 的多数派 {n1,n2} 与 {n4,n5} 不相交。
\* 这正是必须强制“单步变更 + 串行排队”的原因。
\*
\* 说明：完整 joint consensus 的“双阶段 (Cold → Cold,new → Cnew)”由 Raft 复制层保证，
\* 本规约聚焦“单步简化”这一工程化约定的安全性，与 membership.rs 的代码注释直接对应。

EXTENDS Naturals, FiniteSets

CONSTANTS
  Servers,    \* 全集候选节点，如 {n1, n2, n3, n4}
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
  newConf,    \* 在途配置（仅 Transitioning 时非空，单步 ±1 节点）
  phase       \* "Stable"（稳定）或 "Transitioning"（变更在途）

vars == <<conf, newConf, phase>>

Init ==
  /\ conf = Servers
  /\ newConf = {}
  /\ phase = "Stable"

\* 提出成员变更：单步约束——一次只允许增删“一个”节点；结果配置仍需 >= MinSize。
\* 这是单步成员变更的核心安全约束；ProposeChange 只允许 conf 与 newConf 相差 1 个节点。
ProposeChange ==
  /\ phase = "Stable"
  /\ \E s \in Servers :
        \/ /\ s \notin conf
           /\ newConf' = conf \cup {s}
        \/ /\ s \in conf
           /\ newConf' = conf \ {s}
  /\ Cardinality((conf \cup newConf') \ (conf \cap newConf')) = 1   \* 单步：对称差恰为 1 个节点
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

\* 注意：Leader 选举与按任期提交由 RaftMultiSlot.tla 覆盖，本规约不重复建模选举本身，
\* 仅保证“变更期间的配置关系”满足 quorum 相交，使联合共识不会脑裂。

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
