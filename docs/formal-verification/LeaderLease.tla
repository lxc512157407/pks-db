---- MODULE LeaderLease ----
\*
\* Leader Lease 读安全 —— 对应 `crates/pks-distributed/src/leader_lease.rs`
\*
\* 背景（`leader_lease.rs` 模块头）：Follower 在 Lease 有效期内可本地读（零 RTT），
\* 但 Lease 必须 ≥ 网络最大延迟 + 时钟漂移余量；否则 Lease 未过期时旧 Leader 已宕机、
\* 新 Leader 在新任期提交新写入，Follower 却用旧 Lease 服务本地读 → 读到过期数据
\* （线性一致违例）。业界经验法则：Lease 有效期 < 选举超时（ElectionTimeout）。
\*
\* 本规约证明的核心理念不变量（Lease Read Safety）：
\*   “只要本 Follower 持有一个未过期的 Lease（heartbeatAge < LeaseDuration），
\*     该 Lease 记录的 (leader, term) 必须等于集群当前的 (leader, term)。”
\* 即：不存在“Lease 仍有效、但其指向的 Leader 已被新任期推翻”的岔路。
\*
\* 关键建模点：
\*   - 一旦新 Leader 在新任期被选出（ElectNewLeader），在它向本 Follower 发出首个
\*     heartbeat 之前，本 Follower 的 lease 仍是旧 Leader 的记录（leaseLeader/leaseTerm
\*     不刷新，heartbeatAge 也不归零）。
\*   - 若 LeaseDuration > ElectionTimeout：旧 Leader 宕机 → 经历 ElectionTimeout 轮后
\*     选出新 Leader，此刻 heartbeatAge(=ElectionTimeout) 仍 < LeaseDuration →
\*     Lease 有效却指向旧 Leader → 不变量被违反（这正是真实危险）。
\*   - 若 LeaseDuration < ElectionTimeout：任何“Lease 有效”的状态都发生在新 Leader
\*     被选出之前（因为选出要求 heartbeatAge >= ElectionTimeout > LeaseDuration），
\*     故 Lease 必已过期 → 安全。
\*
\* TLC 在 LeaseDuration < ElectionTimeout 下证明 LeaseReadSafety 永不被违反；
\* 把 cfg 里两值反过来（LeaseDuration > ElectionTimeout）则会抓出违例，证明确实敏感。

EXTENDS Naturals, FiniteSets

CONSTANTS
  Servers,          \* 节点集合，如 {n1, n2, n3}
  TermBound,        \* 任期上界（选举会自增任期，需封顶以穷举）
  LeaseDuration,    \* Lease 有效期（以“距上次 heartbeat 的轮数”计量）
  ElectionTimeout   \* 选举超时（轮数）：旧 Leader 失联多久后允许选新 Leader

ASSUME
  /\ Servers # {}
  /\ Cardinality(Servers) >= 2
  /\ TermBound >= 1
\* 注：`LeaseDuration < ElectionTimeout` 是我们要证明的“安全条件”，不能写作 ASSUME
\* （否则不安全配置会被 TLC 直接拒绝，无法演示敏感性）。该条件由 Invariant
\* `LeaseReadSafety` 在给定常量下证出：安全配置（LeaseDuration<ElectionTimeout）下
\* 永不被违反；不安全配置下 TLC 会抓出违例，证明规约确实在验证这条铁律。

VARIABLES
  currentTerm,      \* 当前集群任期
  leader,           \* 当前（最近一次）Leader，Servers 之一
  leaderDead,       \* 当前 Leader 是否宕机
  heartbeatAge,     \* 本 Follower 距上次收到 heartbeat 的轮数（封顶 ElectionTimeout+1）
  leaseTerm,        \* 最近一次续约时记录的任期
  leaseLeader       \* 最近一次续约时记录的 Leader

vars == <<currentTerm, leader, leaderDead, heartbeatAge, leaseTerm, leaseLeader>>

Init ==
  /\ currentTerm = 0
  /\ leader = CHOOSE s \in Servers : TRUE
  /\ leaderDead = FALSE
  /\ heartbeatAge = 0
  /\ leaseTerm = 0
  /\ leaseLeader = leader

\* Leader 存活且发出 heartbeat：本 Follower 续约 Lease（记录当前 leader/term，age 归零）
LeaderHeartbeat ==
  /\ ~leaderDead
  /\ heartbeatAge' = 0
  /\ leaseTerm' = currentTerm
  /\ leaseLeader' = leader
  /\ UNCHANGED <<currentTerm, leader, leaderDead>>

\* Leader 已宕机、未发 heartbeat：age 递增（封顶，避免状态空间无限）
LeaderStall ==
  /\ leaderDead
  /\ heartbeatAge' = IF heartbeatAge + 1 <= ElectionTimeout
                        THEN heartbeatAge + 1
                        ELSE ElectionTimeout + 1
  /\ UNCHANGED <<currentTerm, leader, leaderDead, leaseTerm, leaseLeader>>

\* 当前 Leader 宕机（age 自此开始增长，直至触发选举）
CrashLeader ==
  /\ ~leaderDead
  /\ leaderDead' = TRUE
  /\ UNCHANGED <<currentTerm, leader, heartbeatAge, leaseTerm, leaseLeader>>

\* 新 Leader 在新任期被选出。注意：此刻它尚未向本 Follower 发心跳，
\* 故 leaseLeader/leaseTerm 仍记着旧 Leader，heartbeatAge 也不归零 —— 这正是危险窗口。
ElectNewLeader ==
  /\ leaderDead
  /\ heartbeatAge >= ElectionTimeout
  /\ currentTerm < TermBound
  /\ leader' = CHOOSE s \in Servers : s # leader
  /\ currentTerm' = currentTerm + 1
  /\ leaderDead' = FALSE
  /\ UNCHANGED <<heartbeatAge, leaseTerm, leaseLeader>>

Next ==
  \/ LeaderHeartbeat
  \/ LeaderStall
  \/ CrashLeader
  \/ ElectNewLeader

Spec == Init /\ [][Next]_vars

\* 类型不变量（封顶，可被 TLC 穷举）
TypeOK ==
  /\ currentTerm \in 0..TermBound
  /\ leader \in Servers
  /\ leaderDead \in BOOLEAN
  /\ heartbeatAge \in 0..(ElectionTimeout + 1)
  /\ leaseTerm \in 0..TermBound
  /\ leaseLeader \in Servers

\* 核心安全不变量：Lease 有效 ⇒ 其记录的 leader/term 与集群当前一致（无陈旧 Lease 读）
LeaseReadSafety ==
  (heartbeatAge < LeaseDuration) => (leaseLeader = leader /\ leaseTerm = currentTerm)

THEOREM Spec => []LeaseReadSafety
THEOREM Spec => []TypeOK
====
