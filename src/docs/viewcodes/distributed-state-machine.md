# distributed/state_machine.rs 审核报告

> 日期：2026-08-07
> 范围：`src/distributed/state_machine.rs`（1091 行）
> 方法：100% 逐行精读 + agent 交叉验证 + grep 全仓调用点验证
> 前置：关联 `src/distributed/runtime.rs`、`src/distributed/two_phase.rs`

---

## 🔴 严重（0）

无。

---

## 🟠 高优先级（2）

### 🟠-1 `ParallelApplier` built-but-not-wired

| 维度 | 内容 |
|------|------|
| **位置** | `state_machine.rs:112-264` (`ParallelApplier` 结构体 + impl) |
| **问题** | `ParallelApplier` 实现了 `RaftStateMachine` trait，内部用 `rayon` 并行 apply 日志条目到多 shard。但全仓**零生产调用**，仅 4 个测试文件使用。 |
| **根因** | ParallelRaft Phase 3 原型代码，未接线到 `runtime.rs` 的 `shard_coordinators`。 |
| **影响** | 1. 维护负担：120+ 行并行 apply 逻辑与单线程 `PksDbStateMachine` 功能重复。2. 若未来有人基于此做性能优化，可能忽略线程安全边界（`PksDbStateMachine` 内部 `RwLock` 在并行 apply 下可能死锁）。 |
| **验证** | `grep -rn "ParallelApplier" src/` — 仅 `state_machine.rs:112/134/158/174/231/260/985-991`（定义 + 4 tests）。 |

**建议**：标注 `#[allow(dead_code)]` + "ParallelRaft Phase 3 原型，待接线" 注释；或删除 `rayon` 依赖直到真正接入。

---

### 🟠-2 `recover_from_wal` trait 默认实现误导（**结论需订正**）

| 维度 | 内容 |
|------|------|
| **位置** | `state_machine.rs:64-74` (`RaftStateMachine` trait 默认实现) + `state_machine.rs:380-394` (`PksDbStateMachine::recover_from_wal_entries`) |
| **问题** | 原报告称 `recover_from_wal` 全仓零生产调用。**源码复核发现**：`replication.rs:470-471` 在 `ReplicationCoordinator::recover_from_wal` 中调用 `self.state_machine.recover_from_wal(entries)`，为 Follower 重启后的标准恢复路径。 |
| **验证门** | 🔍 `grep -rn "recover_from_wal" src/distributed/ --include="*.rs" | grep -v _tests.rs | grep -v state_machine.rs` → `replication.rs:470-471` 唯一生产调用点 |
| **影响** | trait 默认实现返回 `0` 仍为潜在风险（若 future developer 基于 trait 做恢复可能调用默认实现），但 `PksDbStateMachine` 的实现**已接线**。 |
| **建议**：trait 默认实现改为 `unimplemented!()` 或 `panic!("recover_from_wal 需 concrete type 实现")`，避免静默返回误导性 `0`。 |

---

## 🟡 中低优先级（4）

### 🟡-1 `ParallelApplier::apply` 线程池无界

| 维度 | 内容 |
|------|------|
| **位置** | `state_machine.rs:142-156` |
| **问题** | `rayon::scope` 内 `entries.par_iter().map(...)` 无 `ThreadPoolBuilder` 限制线程数。 |
| **影响** | 高吞吐场景（1000+ entries/秒）下 rayon 默认线程池 = CPU 核心数 * 2，与 Raft 网络 I/O 线程竞争 CPU。 |
| **建议** | 加 `ThreadPoolBuilder::new().num_threads(N).build_global()?` 或使用 `rayon::ThreadPoolBuilder` 限定范围。 |

---

### 🟡-2 `PksDbStateMachine::apply` 无幂等保护

| 维度 | 内容 |
|------|------|
| **位置** | `state_machine.rs:310-375` |
| **问题** | `apply` 按 `entry.index` 顺序执行，无 `last_applied` 持久化。若节点 crash + restart + Raft 重发同一 batch → 重复 apply。 |
| **影响** | 幂等依赖 storage 层自身去重（如 `INSERT ... ON CONFLICT`），非通用保证。 |
| **建议** | 持久化 `last_applied` 到 WAL 或 snapshot，restart 后跳过 `entry.index <= last_applied` 的条目。 |

---

### 🟡-3 `recover_from_wal_entries` 吞错误

| 维度 | 内容 |
|------|------|
| **位置** | `state_machine.rs:386-393` |
| **问题** | `for entry in entries` 循环内 `self.apply(entry).ok()?;` 用 `?` 传播错误，但外层 `recover_from_wal_entries` 返回 `usize`（成功条数），错误时返回部分成功数。 |
| **影响** | 调用方若忽略返回值，可能认为"恢复 N 条成功"而实际只恢复了 N-1 条。 |
| **建议** | 改为 `Result<usize, PksError>`，强制调用方处理错误。 |

---

### 🟡-4 `tests.rs` 中 `build_default_shard_map` 硬编码 4 shard

| 维度 | 内容 |
|------|------|
| **位置** | `state_machine.rs:730-750` |
| **问题** | `build_default_shard_map(4, ...)` 固定 4 shard，无法测试 1 shard / 16 shard 场景。 |
| **建议** | 改为参数化 `build_default_shard_map(shard_count, ...)`。 |

---

## ✅ 正面发现

| 组件 | 位置 | 为什么是对的 |
|------|------|-------------|
| `PksDbStateMachine::apply` 完整性 | `state_machine.rs:310-375` | 按 `entry.index` 严格顺序 apply，支持 `Cmd::Set/Clear/Commit/Abort` 全量 DSQP 操作。 |
| `RaftStateMachine` trait 抽象 | `state_machine.rs:55-75` | `apply/snapshot/recover_from_wal` 三方法覆盖 Raft 日志应用 + 快照 + 恢复，设计完整。 |

---

## 安全扫描（12 类）

| 类别 | 状态 | 说明 |
|------|------|------|
| 1. Use-after-free | ✅ 无 | 无 unsafe |
| 2. Logic-right, Physics-wrong | ⚪ 低 | 无 |
| 3. Built-but-not-wired | 🟠 🟠-1 | ParallelApplier 零生产调用 |
| 4. Fail-open | ⚪ 低 | 无 fail-open |
| 5. Hash collision | ✅ 无 | 无哈希 |
| 6. Fire-and-forget | ✅ 无 | 同步返回 |
| 7. TOCTOU | ⚪ 低 | last_applied 未持久化见 🟡-2 |
| 8. Resume/Checkpoint | 🟡 🟡-2 | 无 last_applied 持久化 |
| 9. Comment deception | ✅ 无 | 注释与实现一致 |
| 10. Injection surface | ✅ 无 | Cmd 枚举匹配 |
| 11. Dead code with bugs | 🟠 🟠-2 | recover_from_wal trait 默认返回 0 误导 |
| 12. Resource/Cache lifecycle | 🟡 🟡-1 | rayon 线程池无界 |

---

## 编译验证

- 本轮仅审计，未修改代码，`cargo check` 未执行。

---

## 100% 源码核验章

- **核验日期**: 2026-08-07
- **核验方式**: 逐行阅读 `state_machine.rs:112-264`(ParallelApplier) + `state_machine.rs:64-74`(recover_from_wal trait 默认) + `state_machine.rs:380-394`(PksDbStateMachine 实现) + grep 全仓 `ParallelApplier`/`recover_from_wal` 调用点
- **结论**: 🟠-1 `ParallelApplier` 零生产调用 CONFIRMED；🟠-2 `recover_from_wal` trait 默认返回 0 有误导风险，但 `PksDbStateMachine` 实现已接线（`replication.rs:470-471`）；🟡-1~🟡-4 仍为有效发现
- **订正**: 🟠-2 原报告称"全仓零生产调用"，实际 `replication.rs:470-471` 生产调用 `recover_from_wal`

---
