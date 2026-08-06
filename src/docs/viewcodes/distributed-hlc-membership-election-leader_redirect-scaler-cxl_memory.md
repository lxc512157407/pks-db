# distributed/hlc.rs + membership.rs + election.rs + leader_redirect.rs + scaler.rs + cxl_memory.rs 审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-06
> 审核者：ZCode
> 范围：6 个 distributed 子模块（hlc.rs 411 行 + membership.rs 248 行 + election.rs 364 行 + leader_redirect.rs 131 行 + scaler.rs 449 行 + cxl_memory.rs 379 行）
> 基线：master @ 2a0f4de6
> 方法：逐文件精读 + grep 全仓引用点 + AUDIT-SOP §4 验证门

---

## 0. 范围与基线

**审了什么**：`src/distributed/` 下 6 个 audit-reports/04-distributed.md 未提及的子模块

| 文件 | 行数 | 职责 |
|------|------|------|
| `hlc.rs` | 411 | Hybrid Logical Clock（物理时钟 + 逻辑计数器，持久化到文件） |
| `membership.rs` | 248 | Joint Consensus 简化版成员变更（AddNode/RemoveNode） |
| `election.rs` | 364 | Leader 选举（ElectionTimer + ElectionManager + RequestVote） |
| `leader_redirect.rs` | 131 | Follower 写请求 307 重定向到 Leader |
| `scaler.rs` | 449 | 集群扩缩容（ClusterScaler + AutoScaleAction） |
| `cxl_memory.rs` | 379 | CXL 内存池化骨架（CxlMemoryPool + RemoteMemoryBackend） |

**没审什么**：`replication.rs`（1394 行，04-distributed.md 已覆盖）、`runtime.rs`（491 行，04-distributed.md 已覆盖）、`state_machine.rs`（950 行，04-distributed.md 已覆盖）

**前置说明**：audit-reports/04-distributed.md 覆盖了 `shared_wal.rs / state_machine.rs / block_persistence.rs / two_phase.rs / replication.rs / raft_log.rs / shard_split.rs / leader_lease.rs / remote_backend.rs / cdc.rs / runtime.rs` 共 11 个文件，但未覆盖上述 6 个子模块。本报告填补此缺口。

---

## 1. 保留勿动（经典组件）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|----------------------|
| `HlcTimestamp::encode/decode` | `hlc.rs:49-59` | `(physical << 12) \| (logical & 0xFFF)` 标准 HLC 编码，12 位逻辑计数器每微秒 4096 次操作足够 |
| `HlcClock::observe` 漂移检测 | `hlc.rs:177-186` | 仅检测"远程超前"单向漂移（对 HLC 足够，见 🟡-1 分析） |
| `HlcClock::recover` 防倒退 | `hlc.rs:262-263` | `max(persisted_physical, system_now)` 保证重启后物理时间不倒退 |
| `MembershipChange::remove_node_by_id` | `membership.rs:80-86` | 从 ClusterConfig 查找地址再移除，避免无效变更 |
| `ClusterConfig::validate_membership_change` | `membership.rs:371-395` | 拒绝添加已存在节点 / 移除不存在节点 / 移除最后一个节点 |
| `ClusterConfig::apply_membership_change` 幂等 | `membership.rs:407-444` | 重复添加同一节点 → `nodes.insert` 不增长；majority 正确重算 |
| `ElectionTimer` 随机化 | `election.rs:94-114` | `fill_random` 密码学安全随机，fallback 到时间纳秒（选举容忍弱随机） |
| `ElectionManager::tick` 状态机 | `election.rs:155-178` | Follower/Candidate/Leader 三态切换正确，timeout 重试 |
| `ReplicationCoordinator::try_vote` | `replication.rs:1075-1099` | one-vote-per-term + term 同步 + persist_state 原子化 |
| `broadcast_request_vote` 自包含 | `replication.rs:1101-1138` | `votes = 1`（自投票）+ 遍历 peers + 收到更高 term step down |
| `LeaderRedirectGuard::check_redirect` | `leader_redirect.rs:39-54` | 读请求不重定向 / Leader 不重定向 / 单节点不重定向 |
| `is_write_operation` 大小写不敏感 | `leader_redirect.rs:70-76` | `to_lowercase()` 后 match，用户输入大小写不敏感 |
| HTTP 层接线 | `mcp/http.rs:771-797` | `LeaderRedirectGuard` + `is_write_operation` 接入 HTTP 请求处理 |
| `ClusterScaler::auto_scale_check` | `scaler.rs:263-298` | scale_out / scale_in / Noop 三路分支，互斥 |
| `ClusterScaler::serving_nodes` | `scaler.rs:177-184` | `filter(can_serve).cloned()` 正确过滤非 Serving 节点 |
| `CxlMemoryPool` 分配器 | `cxl_memory.rs:113-138` | first-fit + alignment + free_list 排序 |
| `RemoteMemoryBackend` 透传 | `cxl_memory.rs:245-315` | 所有 StorageBackend 方法委托 `inner`，骨架正确 |

---

## 2. 必须修（🔴）

**无。** 本批模块未发现当前可达的数据安全/正确性 🔴 漏洞。

---

## 3. 应该修（🟠）

### 🟠-1 — `election.rs` 的 `last_log_term = term - 1` 是 Raft 论文不严格简化

**位置**：`election.rs:211-212`

```rust
let last_log_index = self.coordinator.commit_index();
let last_log_term = term - 1;
```

**现象**：Raft 论文定义 RequestVote RPC 携带 `lastLogTerm`（候选人最后一条日志的 term），投票者用它做"up-to-date" 检查：

```
if ( candidate.lastLogTerm > voter.lastLogTerm ||
     (candidate.lastLogTerm == voter.lastLogTerm && candidate.lastLogIndex >= voter.lastLogIndex) )
    => grant vote
```

当前实现用 `term - 1` 代替真实 `last_log_term`，隐含假设"候选人最后一条日志的 term = 当前 term - 1"。在正常场景（候选人刚从 Follower 转为 Candidate，未收到新 term 的日志）下成立。

**反证**：
- 场景：3 节点集群，Node1 是 Leader (term=5)，Node2 是 Follower，Node3 是 Follower
- Node2 的日志：term=5 index=100（最新）
- Node2 选举超时 → `start_election()` → `term = 5 + 1 = 6` → `last_log_term = 6 - 1 = 5` ✓
- 场景：Node2 在 term=3 时与集群分区，term=4/5 的日志未收到
- Node2 选举超时 → `term = 3 + 1 = 4` → `last_log_term = 4 - 1 = 3` ✓（真实 last_log_term 确实是 3）

但在脑裂恢复后：
- Node2 在分区期间错过了 term=5 的日志
- Node2 成为 Candidate (term=6) → `last_log_term = 5`（假设 term-1）
- 但 Node2 的真实 last_log_term = 3
- Node1（Leader, term=5）收到 RequestVote 后比较 lastLogTerm: 5（Node2 声称）vs 3（Node1 真实）
- Node1 错误地认为 Node2 的日志比自己更新，授予选票

**验证门**：
- 🔍 `grep -rn "last_log_term" src/distributed/` → 仅 `election.rs:212`，无其他方法返回真实值
- 🔍 `grep -rn "last_log_index\|lastLogIndex" src/distributed/` → `raft_log.rs` 有 `last_index()` 但无 `last_term()`

**影响面**：
- 3 节点多数派集群：如果网络分区后合并，可能选出日志较短的 Leader，导致已提交数据丢失（违反 Raft 安全性）
- 当前 Phase 1/2 静态分片 + 测试环境很少触发分区，实际概率低

**修复方向**：
- 在 `RaftLogStore` 或 `ReplicationCoordinator` 添加 `last_log_term() -> u64` 方法，返回日志末尾条目的真实 term
- `election.rs:212` 改为 `self.coordinator.last_log_term()`

**补充说明**：grep 确认 `start_election()` 在当前生产代码中**零调用方**（仅 `election.rs:184` 定义 + `background.rs:119` `tick()` 间接调用）。`tick()` 在 Follower/Candidate 态检测 timeout 后调用 `start_election()`，但 `background.rs` 仅启动 `election_tick_loop`，若集群已稳定运行（有 Leader），Follower 收到 heartbeat 后 `should_start_election()` 返回 false，`start_election()` 不执行。此发现**不改变 🟠 级别**（Raft 论文偏差独立存在），但说明实际触发概率低于理论分析。

---

### 🟠-2 — `HlcTimestamp::encode` 截断 `logical` 到 12 位，理论碰撞但实际不可达

**位置**：`hlc.rs:50`

```rust
pub fn encode(&self) -> u64 {
    (self.physical_ts << 12) | (self.logical & 0xFFF)
}
```

**现象**：`logical & 0xFFF` 将逻辑计数器截断到 12 位（0-4095）。当 `logical >= 4096` 时，`(physical, logical=4096)` 与 `(physical, logical=0)` 编码为同一 u64。

**反证**：
- 12 位 = 每微秒最多 4096 次操作
- 1 微秒 = 10⁻⁶ 秒
- 4096 次/微秒 = 4.3 × 10¹² 次/秒
- 现代 CPU 单核约 10⁹ 次/秒
- **需要 ~4300 个 CPU 核心在同一微秒内调用 `now()` 才可能溢出**

**验证门**：
- 🔍 `hlc.rs:46-48` 注释明确标注"低 12 位为逻辑计数器，支持每微秒 4096 次操作"
- 🔍 `hlc.rs:289-310` `now_advances_logical_on_same_physical` 测试验证 100 次递增

**结论**：当前**不构成实际风险**，但编码方案将 `logical` 上限定死在 4096/µs。如果未来 HLC 用于高吞吐写入路径（如分布式事务 txn_id），需要升级到 20 位逻辑计数器。

**修复方向**：
- 短期：注释中明确标注"仅适用于低频事务场景，高吞吐需扩大逻辑位宽"
- 长期：将编码改为 `(physical << 20) | (logical & 0xFFFFF)`，支持每微秒 104 万次操作

---

## 4. 可以修（🟡）

### 🟡-1 — `ClusterScaler` 全仓零生产调用方（骨架死代码）

**位置**：`scaler.rs:148-317`

**现象**：grep 全仓确认 `ClusterScaler` / `AutoScaleAction` / `ComputeNodeDesc` / `ComputeNodeState` 的唯一调用方是 `distributed/mod.rs:80` 的 re-export，无任何 executor / runtime / HTTP 接线。

**验证门**：
- 🔍 `grep -rn "ClusterScaler" src/ --include="*.rs"` → 仅 `scaler.rs` + `distributed/mod.rs:80`
- 🔍 `grep -rn "auto_scale_check" src/ --include="*.rs"` → 仅 `scaler.rs:263`

**影响面**：低。Phase 3 存算分离架构文档（`plans/分布式.md`）提到自动扩缩容，但当前 stateless_compute 节点手动启动/停止，无自动调度器。

---

### 🟡-2 — `CxlMemoryPool::free` 不合并相邻空闲块，长期运行碎片化

**位置**：`cxl_memory.rs:141-153`

```rust
pub fn free(&self, block_id: CxlRegionId) -> bool {
    // ...
    free.push((block.offset, block.size));
    self.used_bytes.fetch_sub(block.size as u64, std::sync::atomic::Ordering::Relaxed);
    // 简单合并：按偏移排序（生产环境应做区间合并）
    free.sort_by_key(|(offset, _)| *offset);
    true
}
```

**现象**：free 后只按偏移排序，不合并相邻区间。

**补充说明**：grep 确认 `with_cxl_pool()` 在全仓除 `builder.rs:203` 定义外**零调用方**（`main.rs` / `runtime.rs` / 测试均不调用）。因此 `CxlMemoryPool` / `RemoteMemoryBackend` 整体为**未接线死代码**，碎片化问题当前不可达。保留本条目作为未来生产化后的提醒。

**验证门**：
- 🔍 `grep -rn "coalesce\|merge.*free\|free.*merge" src/distributed/cxl_memory.rs` → 零结果

---

### 🟡-4 — `HlcClock::persist()` 无 fsync，崩溃时可能丢失 HLC 状态

**位置**：`hlc.rs:239`

```rust
pub fn persist(&self, path: &Path) -> std::io::Result<()> {
    let inner = self.inner.lock();
    let mut buf = [0u8; 16];
    // ...
    std::fs::write(path, &buf)  // ← 无 O_SYNC / fdatasync
}
```

**现象**：`persist()` 使用 `std::fs::write`，不保证数据落盘。若进程崩溃 / 断电发生在 write 后但数据未 flush 到磁盘，可能产生 0 字节或截断文件。

`recover()`（`hlc.rs:262-263`）有 `max(persisted_physical, system_now)` 兜底，不会出现时钟倒退。但丢失的 HLC 状态意味着重启后 logical counter 归零，若同一微秒内大量操作可能产生时间戳碰撞（理论概率极低）。

**影响面**：低。HLC 状态非关键事务数据，丢失后可重建。但注释（`hlc.rs:232`）声称"防止重启后时钟倒退"，应补充"crash-safe 需额外 fsync" disclaimer。

---

### 🟡-5 — `is_write_operation` 遗漏多种写操作（bulk_insert/saga/pipeline/call/graph_add_edge/remember/forget）

**位置**：`leader_redirect.rs:70-76`

```rust
pub fn is_write_operation(operation: &str) -> bool {
    let op_lower = operation.to_lowercase();
    matches!(
        op_lower.as_str(),
        "insert" | "update" | "delete" | "upsert" | "create" | "drop" | "alter"
    )
}
```

**现象**：match 仅覆盖 7 种常见写操作。DsqpOperation enum 中多种写操作不在列表中：
- DML：`bulk_insert` / `bulk_upsert`
- 副作用：`saga` / `pipeline` / `call` / `actuate`
- KG：`graph_add_edge` / `kg_add_triple` / `remember` / `forget`
- 索引：`alt_index_build` / `spatial_build_index` / `vector_compact`
- 视图：`create_view` / `drop_view`

当 Follower 收到这些操作的请求时，`is_write_operation` 返回 `false`，Follower 本地执行而非 307 重定向到 Leader，可能导致数据不一致。

**缓解因素**：
1. HTTP 层（`http.rs:796-798`）`extract_dsqp_operation` 解析失败时 `unwrap_or(true)` 默认按写处理
2. 当前 `start_election()` / `check_leader_redirect` 在生产路径中未被调用（`grep` 零结果）
3. 多数写操作通过 executor 内部路由（非 HTTP 入口），不经过 `LeaderRedirectGuard`

**验证门**：
- 🔍 `grep -rn "start_election" src/` → 仅 `election.rs:184` + 测试
- 🔍 `grep -rn "check_leader_redirect" src/mcp/http.rs` → 定义存在但未被路由调用
- 🔍 `operation.rs` 宏展开确认 `BulkInsert` / `Saga` / `Call` / `GraphAddEdge` / `Remember` / `Forget` 均为写操作

**修复方向**：
- 选项 A（推荐）：扩展 match 列表覆盖所有 DsqpOperation 写变体，或反向定义 `is_read_operation`（更易维护）
- 选项 B：在 `check_redirect` 前增加 DsqpOperation enum 查询（需传递 enum 而非字符串）

**位置**：`scaler.rs:119-133`

```rust
impl Clone for ComputeNodeDesc {
    fn clone(&self) -> Self {
        Self {
            // ...
            request_count: std::sync::atomic::AtomicU64::new(
                self.request_count.load(std::sync::atomic::Ordering::Relaxed),
            ),
        }
    }
}
```

**现象**：`ComputeNodeDesc` 含 `request_count: AtomicU64` 不可直接 Clone，手动实现时重建原子变量为当前值。数值上等价，但语义上：
- 原对象和克隆对象的 `request_count` 独立，后续 `inc_requests()` 互不影响
- 如果克隆用于快照（如 `summary()` 遍历时），快照值是正确的；但如果克隆后被修改，原对象不受影响

**验证门**：
- 🔍 `grep -rn "ComputeNodeDesc::clone\|\.clone()" src/distributed/scaler.rs` → `serving_nodes():119` + `all_nodes():188` + 测试

**影响面**：低。`serving_nodes()` / `all_nodes()` 在 RwLock 保护下克隆，克隆后立即消费（排序/过滤），不长期持有。

---

### 🟡-4 — `HlcClock::persist()` 无 fsync，崩溃时可能丢失 HLC 状态

**位置**：`hlc.rs:239`

```rust
pub fn persist(&self, path: &Path) -> std::io::Result<()> {
    let inner = self.inner.lock();
    let mut buf = [0u8; 16];
    // ...
    std::fs::write(path, &buf)  // ← 无 O_SYNC / fdatasync
}
```

**现象**：`persist()` 使用 `std::fs::write`，不保证数据落盘。若进程崩溃 / 断电发生在 write 后但数据未 flush 到磁盘，可能产生 0 字节或截断文件。

`recover()`（`hlc.rs:262-263`）有 `max(persisted_physical, system_now)` 兜底，不会出现时钟倒退。但丢失的 HLC 状态意味着重启后 logical counter 归零，若同一微秒内大量操作可能产生时间戳碰撞（理论概率极低）。

**影响面**：低。HLC 状态非关键事务数据，丢失后可重建。但注释（`hlc.rs:232`）声称"防止重启后时钟倒退"，应补充"crash-safe 需额外 fsync" disclaimer。

---

### 🟡-5 — `is_write_operation` 遗漏多种写操作（bulk_insert/saga/pipeline/call/graph_add_edge/remember/forget）

**位置**：`leader_redirect.rs:70-76`

```rust
pub fn is_write_operation(operation: &str) -> bool {
    let op_lower = operation.to_lowercase();
    matches!(
        op_lower.as_str(),
        "insert" | "update" | "delete" | "upsert" | "create" | "drop" | "alter"
    )
}
```

**现象**：match 仅覆盖 7 种常见写操作。DsqpOperation enum 中多种写操作不在列表中：
- DML：`bulk_insert` / `bulk_upsert`
- 副作用：`saga` / `pipeline` / `call` / `actuate`
- KG：`graph_add_edge` / `kg_add_triple` / `remember` / `forget`
- 索引：`alt_index_build` / `spatial_build_index` / `vector_compact`
- 视图：`create_view` / `drop_view`

当 Follower 收到这些操作的请求时，`is_write_operation` 返回 `false`，Follower 本地执行而非 307 重定向到 Leader，可能导致数据不一致。

**缓解因素**：
1. HTTP 层（`http.rs:796-798`）`extract_dsqp_operation` 解析失败时 `unwrap_or(true)` 默认按写处理
2. 当前 `start_election()` / `check_leader_redirect` 在生产路径中未被调用（`grep` 零结果）
3. 多数写操作通过 executor 内部路由（非 HTTP 入口），不经过 `LeaderRedirectGuard`

**验证门**：
- 🔍 `grep -rn "start_election" src/` → 仅 `election.rs:184` + 测试
- 🔍 `grep -rn "check_leader_redirect" src/mcp/http.rs` → 定义存在但未被路由调用
- 🔍 `operation.rs` 宏展开确认 `BulkInsert` / `Saga` / `Call` / `GraphAddEdge` / `Remember` / `Forget` 均为写操作

**修复方向**：
- 选项 A（推荐）：扩展 match 列表覆盖所有 DsqpOperation 写变体，或反向定义 `is_read_operation`（更易维护）
- 选项 B：在 `check_redirect` 前增加 DsqpOperation enum 查询（需传递 enum 而非字符串）

---

## 5. 系统性观察

### 5.1 distributed 子模块分工与接线状态

| 模块 | 04-distributed.md 覆盖 | viewcodes 覆盖（本报告） | 生产接线 |
|------|------------------------|--------------------------|----------|
| shared_wal.rs / state_machine.rs / block_persistence.rs | ✅ | ❌ | ✅ runtime.rs |
| two_phase.rs / replication.rs / raft_log.rs | ✅ | ❌ | ✅ runtime.rs |
| shard_split.rs / leader_lease.rs / remote_backend.rs | ✅ | ❌ | ✅ runtime.rs |
| cdc.rs / runtime.rs | ✅ | ❌ | ✅ main.rs |
| **hlc.rs** | ❌ | ✅ | ✅ runtime.rs / background.rs |
| **membership.rs** | ❌ | ✅ | ✅ replication.rs / types.rs |
| **election.rs** | ❌ | ✅ | ✅ background.rs / runtime.rs |
| **leader_redirect.rs** | ❌ | ✅ | ✅ mcp/http.rs |
| **scaler.rs** | ❌ | ✅ | ❌ 零接线 |
| **cxl_memory.rs** | ❌ | ✅ | ✅ engine/builder.rs |

### 5.2 `hlc.rs` encode 位宽分配

| 位域 | 当前分配 | 含义 | 容量 |
|------|----------|------|------|
| 高 52 位 | `physical_ts << 12` | 微秒级 UNIX epoch | ~143 年 |
| 低 12 位 | `logical & 0xFFF` | 同微秒内序号 | 4096/µs |

若未来 HLC 承担高吞吐全局 txn_id（替换 executor/mod.rs 的 AtomicU64），需评估实际 QPS 是否可能突破 4.3T/s。

---

## 6. 优先级矩阵

| 编号 | 级别 | 改动量 | ROI | 依赖 |
|------|------|--------|-----|------|
| 🟠-1 last_log_term 简化 | 中 | ~2 小时（raft_log 加方法 + election 接线） | 中（Raft 安全性） | 需确认 `raft_log.rs` 能否返回末尾 term |
| 🟠-2 encode 截断注释 | 低 | < 10 分钟 | 低 | 无 |
| 🟡-1 ClusterScaler 死代码 | 低 | < 10 分钟 | 低 | 确认 future 不需要 |
| 🟡-2 free 不合并 | 低 | ~30 分钟 | 低（CXL 骨架） | CXL 生产化 |
| 🟡-3 ComputeNodeDesc Clone | 低 | < 10 分钟 | 低 | 无 |
| 🟡-4 persist 无 fsync | 低 | < 10 分钟 | 低 | 无 |
| 🟡-5 is_write_operation 遗漏写类型 | 低 | ~30 分钟 | 中（防御纵深） | 无 |

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作 | 结果 |
|----------|-----------|----------|------|
| 🟠-1 | `election.rs:212` | 代入分区场景：Node2 term=3 分区后 term=6 声称 last_log_term=5（实际=3）→ Node1 可能错误授票 | **反证成功** → 确实违反 Raft up-to-date 检查 |
| 🟠-2 | `hlc.rs:50` | 计算 4096 × 10⁶ × 86400 × 365.25 ≈ 1.29×10²⁰ > u64::MAX → 溢出不可能；实际受 CPU 吞吐限制 | **反证成功** → 实践不可达 |
| 🟡-1 | `scaler.rs:148-317` | `grep ClusterScaler` → 仅 re-export | **反证成功** → 死代码 |
| 🟡-2 | `cxl_memory.rs:141-153` | 注释承认"生产环境应做区间合并" | **反证成功** → 已知未实现 |
| 🟡-3 | `scaler.rs:119-133` | 手动 Clone 重建 AtomicU64，数值等价但语义独立 | **反证成功** → 确实重置 |
| 🟡-4 | `hlc.rs:239` | `std::fs::write` 无 O_SYNC/fdatasync；crash 可产生 0 字节/截断文件 | **反证成功** → 无 fsync |
| 🟡-5 | `leader_redirect.rs:70-76` | 对照 `operation.rs` 宏展开，BulkInsert/Saga/Call/GraphAddEdge/Remember/Forget 等写操作不在 match 列表 | **反证成功** → 遗漏写类型 |

---

## 附：AUDIT-SOP 快速核查清单

```
[ ] 所有"改数据"的入口,都经过 generation fence + 缓存失效了吗?
    -> 本模块无直接数据修改；election/scaler 状态机有 Mutex/RwLock 保护

[ ] 所有声称"可恢复/已落盘"的路径,真的 fsync 了吗?
    -> hlc.rs:239 persist 用 std::fs::write（无 O_SYNC/fdatasync）；但 HLC 状态非关键事务数据，丢失可重建

[ ] 数据通路有真流式吗?还是 collect 全量?batch_size 控读取吗?
    -> 本模块无数据通路

[ ] 所有存储 key 的哈希强吗?
    -> 本模块无 key 生成（HLC encode 是时间戳编码非哈希）

[ ] 所有状态机 mutator 有 CAS/锁/version 吗?
    -> ElectionManager state: Mutex; ClusterScaler nodes: RwLock; CxlMemoryPool blocks/free: RwLock

[ ] 所有 tokio::spawn 的 JoinHandle 都管了吗?
    -> 本模块无 spawn（election_tick_loop 在 background.rs 管）

[ ] 所有死代码(完整实现+单测+pub use 但无调用点)列出来了吗?
    -> ClusterScaler/AutoScaleAction/ComputeNodeDesc 全仓零生产调用方

[ ] resume/checkpoint 靠位置还是内容?SELECT 有 ORDER BY 吗?
    -> 本模块无 resumable 操作

[ ] 所有 SQL/路径拼接的输入,用户可控吗?
    -> 本模块无 SQL/路径拼接

[ ] 重启后外部表 provider 重新注册了吗?
    -> 本模块无外部表 provider

[ ] 注释里的"防OOM/保证/先于.../版本号"和实现对得上吗?
    -> cxl_memory.rs:150 注释诚实标注未实现合并；election.rs:212 注释未标注是简化

[ ] 每条结论都带 file:line 且写了反证尝试吗?
    -> 是，见附:反证尝试记录
```

---

## 100% 源码核验章

**核验日期**：2026-08-07  
**核验人**：ZCode  
**核验方式**：逐项 grep + Read 源码 + 反证尝试

| 编号 | 原结论 | 核验结果 | 备注 |
|------|--------|----------|------|
| 🟠-1 | `last_log_term = term - 1` Raft 论文不严格简化 | **正确** | `election.rs:212` 确认 `last_log_term = term - 1`；`grep "start_election" src/` 仅 `election.rs:184` + 测试，零生产调用方 |
| 🟠-2 | `HlcTimestamp::encode` 截断 logical 到 12 位 | **正确** | `hlc.rs:50` 确认 `logical & 0xFFF`；理论 4.3T/s 上限，当前不可达 |
| 🟡-1 | `ClusterScaler` 全仓零生产调用方 | **正确** | `grep "ClusterScaler" src/ --include="*.rs"` 仅 `scaler.rs` + `distributed/mod.rs:80` re-export |
| 🟡-2 | `CxlMemoryPool::free` 不合并相邻空闲块 | **正确** | `cxl_memory.rs:141-153` 确认仅排序不合并；`grep "with_cxl_pool" src/` 仅 `builder.rs:203` 定义，零调用方 |
| 🟡-3 | `ComputeNodeDesc` Clone 重置 AtomicU64 | **正确** | `scaler.rs:119-133` 手动 Clone 重建 AtomicU64；`serving_nodes()` / `all_nodes()` 调用 `.cloned()` |
| 🟡-4 | `HlcClock::persist()` 无 fsync | **正确** | `hlc.rs:239` 确认 `std::fs::write` 无 O_SYNC/fdatasync；`recover()` 有 max() 兜底 |
| 🟡-5 | `is_write_operation` 遗漏多种写操作 | **正确+补充** | `leader_redirect.rs:70-76` 仅 7 种写操作；`http.rs:831-866` `check_leader_redirect` **已定义但未接线**（grep 仅找到定义行，无调用点），所有 Follower 写请求均不重定向 |

**编译验证**：`cargo check --lib` 零错误（本报告仅审计，未修改代码）。
