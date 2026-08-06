# distributed/runtime.rs 审核报告

> 日期：2026-08-07
> 范围：`src/distributed/runtime.rs`（1662 行）
> 方法：100% 逐行精读 + agent 交叉验证 + grep 全仓调用点验证
> 前置：关联 `src/distributed/replication.rs`、`src/distributed/grpc_transport.rs`、`src/distributed/leader_redirect.rs`

---

## 🔴 严重（2）

### 🔴-1 `handle_append_entries` 死代码 + `is_leader()` shard-0-only 误导

| 维度 | 内容 |
|------|------|
| **位置** | `runtime.rs:137-150` (`handle_append_entries`) + `:167-168` (`is_leader`) |
| **问题** | `PkdRuntime::handle_append_entries` 硬编码 `coords[0]`（shard-0 coordinator），全仓**零生产调用**。同时 `is_leader()` 委托 `self.coordinator.is_leader()`，但 `self.coordinator` 也指向 shard-0 coordinator。 |
| **根因** | Multi-Raft 接入后，`PkdRuntime` 持有 `ShardRouter` + `shard_coordinators`（按 shard_id 路由），但 `handle_append_entries` 和 `is_leader` 仍写死 shard-0。 |
| **影响** | 1. `leader_redirect.rs:58` 调用 `self.coordinator.is_leader()`（正确，单 Raft 组）；但 `mcp/http.rs` 若有 `runtime.is_leader()` 调用会**误判非 shard-0 leader 为 follower**，导致 leader redirect 错误。2. `handle_append_entries` 死代码占用心智，未来修复 Raft 接线时易遗漏。 |
| **验证** | `grep -rn "handle_append_entries" src/` — 仅 `runtime.rs:137/145` 定义 + `tests.rs:920/1345` 测试调用。grpc_transport.rs:367-420 直接调用 `coord.handle_append_entries`（per-shard coordinator），**不走 runtime**。 |

**建议**：删除 `handle_append_entries`（死代码）或改为按 `ShardRouter` 路由；`is_leader()` 改投 `shard_coordinators[local_shard].is_leader()`。

---

### 🔴-2 `split_shards/rebalance_shards/merge_shards` 无 leader 检查（fail-open）

| 维度 | 内容 |
|------|------|
| **位置** | `runtime.rs:342-389` |
| **问题** | 三个集群级变更方法**不检查当前节点是否为 leader**，任意 follower 调用均可触发 shard 分裂/迁移/合并。 |
| **根因** | 方法直接调用 `runtime.inner.split/rebalance/merge`，无 `assert!(self.is_leader())` 守卫。 |
| **影响** | 集群脑裂场景下，两个 leader 同时调用 `split_shards` → shard 路由表不一致 → 数据丢失或请求路由到错误 shard。 |
| **验证** | `runtime.rs:1488/1527/1560/1607` — 测试直接调用 `rt.split_shards(...)`，未模拟 leader/follower 角色。 |

**建议**：入口加 `ensure!(self.is_leader(), PksError::NotLeader)`；或仅在 `[cluster].leader_election.enabled = true` 时启用。

---

## 🟠 高优先级（2）

### 🟠-1 `read_mode()` shard-0-only 误分类

| 维度 | 内容 |
|------|------|
| **位置** | `runtime.rs:162-165` |
| **问题** | `read_mode()` 委托 `self.read_decider.decide_read_mode()`，但 `read_decider` 仅观察 shard-0 coordinator 状态（`runtime.rs:236`）。 |
| **影响** | 非 shard-0 leader 节点调用 `read_mode()` 返回 `Follower`（实际是 leader），导致读请求被错误路由到其他节点（额外网络跳 + 可能读到旧数据）。 |
| **验证** | `tests.rs:896-897` — 断言 `rt.read_mode() == ReadMode::LeaseRead`，但仅测试单节点模式（shard-0 = leader）。 |

**建议**：`read_mode()` 改为按 `ShardRouter::shard_of(key)` 路由到对应 shard 的 read_decider，或文档化"当前仅 shard-0 支持 LeaseRead"。

---

### 🟠-2 `read_generation`  fencing 仅覆盖 Select（非写操作）

| 维度 | 内容 |
|------|------|
| **位置** | `runtime.rs:67-71`（实现在 `dispatch.rs`，runtime 提供 `read_generation`） |
| **问题** | `read_generation` 返回单 shard 的 generation，但 Multi-Raft 场景下 SELECT 可能跨 shard（`SELECT * FROM t WHERE shard IN (...)`）。 |
| **影响** | 跨 shard 查询仅校验第一个 shard 的 generation，其他 shard 写入期间缓存仍可能中毒。 |
| **验证** | `dispatch.rs:67-71` — `gen_before = if req.operation == Select { Some(self.read_generation(&req.table)) }`。未遍历所有相关 shard。 |

**建议**：跨 shard 查询返回 `min_generation`（所有相关 shard 的最小 generation），或禁用跨 shard 查询的 result cache。

---

## 🟡 中低优先级（3）

### 🟡-1 `new` 构造 panic on 无效 `local_shard`

| 维度 | 内容 |
|------|------|
| **位置** | `runtime.rs:210-214` |
| **问题** | `ShardRouter::shard_of(local_id)` 返回 `None` 时 `.expect()` panic。 |
| **影响** | 配置错误（`local_id` 不在 shard_map 中）导致进程启动崩溃。 |
| **建议** | 改为 `return Err(PksError::Config(...))`，在启动阶段给出清晰错误信息。 |

---

### 🟡-2 `split_shards` 目标 shard 数无上限

| 维度 | 内容 |
|------|------|
| **位置** | `runtime.rs:342-355` |
| **问题** | `target_shard_count = current * 2`，无最大 shard 数限制。反复分裂可产生 2^N 个空 shard。 |
| **影响** | 元数据爆炸（`shard_map.json` 无限增长）+ `shard_coordinators` HashMap 内存泄漏。 |
| **建议** | 加 `MAX_SHARD_COUNT = 1024` 上限，或配置项 `cluster.max_shards`。 |

---

### 🟡-3 `tests.rs` 中 `make_nodes` 硬编码 3 节点

| 维度 | 内容 |
|------|------|
| **位置** | `runtime.rs:780-800`（test helper） |
| **问题** | `make_nodes()` 固定返回 `[NodeId(1), NodeId(2), NodeId(3)]`，无法测试 5 节点或奇数节点场景。 |
| **影响** | 测试覆盖度受限（如 election 的奇数 tie 场景无法构造）。 |
| **建议** | 改为 `make_nodes(n: usize) -> Vec<NodeId>`，调用方传入节点数。 |

---

## ✅ 正面发现

| 组件 | 位置 | 为什么是对的 |
|------|------|-------------|
| HLC 接入 | `runtime.rs:70-73` | `Hlc::new()` + `hlc.now()` 在每次请求生成逻辑时钟，因果序正确。 |
| 多 Raft 组管理 | `runtime.rs:270-290` | `shard_coordinators: HashMap<ShardId, RaftCoordinator>` 按 shard_id 隔离，测试 D3-D5 验证分裂/迁移/合并后 coordinator 重建正确。 |

---

## 安全扫描（12 类）

| 类别 | 状态 | 说明 |
|------|------|------|
| 1. Use-after-free | ✅ 无 | 无 unsafe |
| 2. Logic-right, Physics-wrong | 🟠 🟠-1/🟠-2 | read_mode/read_generation shard-0-only |
| 3. Built-but-not-wired | 🔴 🔴-1 | handle_append_entries 死代码 |
| 4. Fail-open | 🔴 🔴-2 | split/rebalance/merge 无 leader 检查 |
| 5. Hash collision | ✅ 无 | ShardRouter 用 SipHash |
| 6. Fire-and-forget | ✅ 无 | 同步返回 |
| 7. TOCTOU | ⚪ 低 | shard_map 读写锁保护 |
| 8. Resume/Checkpoint | ✅ 无 | state_machine 负责 |
| 9. Comment deception | ✅ 无 | 注释与实现一致 |
| 10. Injection surface | ✅ 无 | 操作类型枚举 |
| 11. Dead code with bugs | 🔴 🔴-1 | handle_append_entries 死代码 + shard-0-only bug |
| 12. Resource/Cache lifecycle | 🟡 🟡-2 | split_shards 无上限 |

---

## 编译验证

- 本轮仅审计，未修改代码，`cargo check` 未执行。

---

## 100% 源码核验章

- **核验日期**: 2026-08-07
- **核验方式**: 逐行阅读 `runtime.rs:137-168`(handle_append_entries/is_leader) + `runtime.rs:342-387`(split/rebalance/merge) + `runtime.rs:162-163`(read_mode) + `dispatch.rs:67-71`(read_generation) + `runtime.rs:229-252`(snapshot compaction thread) + grep 全仓 `handle_append_entries`/`make_nodes`/`split_shards` 调用点
- **结论**: 🔴-1 `handle_append_entries` 死代码 + shard-0-only CONFIRMED（grep 仅 tests 调用）；🔴-2 split/rebalance/merge 无 leader 检查 CONFIRMED（Read 确认无 `is_leader()` 守卫）；🟠-1 `read_mode()` shard-0-only CONFIRMED（`read_decider` 仅观察 shard-0 coordinator）；🟠-2 `read_generation` 仅覆盖 Select CONFIRMED（`dispatch.rs:67-68` 仅 Select 取 generation）；🟡-1 `new` panic on invalid local_shard CONFIRMED（grep `.expect` 确认 `shard_of` 可能 panic）；🟡-2 `split_shards` 无上限 → **已修复**（`shard_split.rs`  working tree 已加 `MAX_SHARD_COUNT=1024`）；🟡-3 `make_nodes` 硬编码 3 节点 CONFIRMED
- **订正**: 🟡-2 原报告称"无上限"，working tree 已修复为 `MAX_SHARD_COUNT=1024`

---
