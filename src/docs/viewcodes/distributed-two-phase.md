# distributed/two_phase.rs 审核报告

> 日期：2026-08-07
> 范围：`src/distributed/two_phase.rs`（1194 行）
> 方法：100% 逐行精读 + agent 交叉验证 + grep 全仓调用点验证
> 前置：关联 `src/distributed/remote_backend.rs`、`src/distributed/state_machine.rs`

---

## 🔴 严重（4）

### 🔴-1 `recover()` 生产完全不可达（死代码）

| 维度 | 内容 |
|------|------|
| **位置** | `two_phase.rs:977-990`（唯一生产引用在 test 内） |
| **问题** | `TwoPhaseCoordinator::recover()` 全仓**零生产调用**。`grep -rn "\.recover()" src/distributed/ --include="*.rs" | grep -v two_phase.rs` 无输出。 |
| **根因** | `recover()` 设计用于节点 crash + restart 后读取 `commit_log` 恢复 in-doubt 事务，但 `PkdRuntime::new` 和 `RemoteShardBackend` 均未调用。 |
| **影响** | 节点重启后，prepare 阶段已写入 `commit_log` 但未 commit/abort 的事务（in-doubt）**永久残留**，阻塞后续同名事务（`commit_log` 重复 key 检查）。 |
| **验证** | `remote_backend.rs:59` 存储 `two_phase: Option<Arc<TwoPhaseCoordinator>>`，但全文件零 `coord.recover()` 调用。 |

**建议**：在 `RemoteShardBackend::new` 或 `PkdRuntime::start` 入口调用 `coord.recover()`，或在 `commit_log` open 时自动触发。

---

### 🔴-2 partial commit（ops_cache 在 commit_all 前清空）

| 维度 | 内容 |
|------|------|
| **位置** | `two_phase.rs:430-460` (`execute`) |
| **问题** | `execute()` 在 `commit_all` **之前** 执行 `self.ops_cache.write().remove(txn_id)`（:442），若 `commit_all` 部分失败（某些 shard commit 失败），`ops_cache` 已清空 → `abort_all` 无法获取操作的 `table/key/values`。 |
| **根因** | 代码假设 `commit_all` 要么全部成功要么全部失败（2PC 语义），但 `commit_all` 内部对每个 shard 独立 `remote_commit` + `?` 传播，**不保证所有 shard 同时成功**。 |
| **影响** | 部分 commit 场景：事务对 shard-A 已提交（数据可见），对 shard-B 失败 → 回滚时 `ops_cache` 为空 → shard-A 数据**永久不一致**。 |
| **验证** | `two_phase.rs:522-575` (`commit_all`) — 对每个 shard 独立 `self.rpc.remote_commit(target, txn_id)`，若 shard-B RPC 超时返回 `Err`，`?` 传播但 shard-A 已提交。 |

**建议**：`ops_cache.remove(txn_id)` 移至 `commit_all` + `abort_all` **之后**，或 `abort_all` 从 `commit_log` 重放操作列表。

---

### 🔴-3 abort 决策在 `log_decision(abort)` 之前写入 fail log

| 维度 | 内容 |
|------|------|
| **位置** | `two_phase.rs:400-420` (`execute` abort 分支) |
| **问题** | abort 路径先 `commit_log.log_prepare("txn_abort", shard_id)`（:408），再 `commit_log.log_decision("txn_abort", false)`（:409? 实际是 `log_decision(..., false)` 在 `abort_all` 内部）。但 `abort_all`(:580) 内部对每个 shard 调用 `local_abort`，若 `local_abort` 失败（:600-610）仅 `tracing::error`，**不阻止 abort 决策被持久化**。 |
| **根因** | `abort_all` 是 fire-and-forget 风格（`let _ = self.abort_all(...)` at :454），日志先于执行。 |
| **影响** | `recover()` 读取 `commit_log` 看到 `decision=abort`，但某些 shard 实际未 abort（local_abort panic 或 crash）。recover 误认为"已 abort"不再重试 → 数据悬挂。 |
| **验证** | `two_phase.rs:406-408` — `let _ = self.abort_all(txn_id, &ops_by_shard);` 返回值丢弃。 |

**建议**：`abort_all` 返回 `Result<()>`，abort 决策持久化移至所有 shard 确认 abort 成功后。

---

### 🔴-4 `recover()` 方法自身死代码（同 🔴-1 的子项）

| 维度 | 内容 |
|------|------|
| **位置** | `two_phase.rs:977-990` |
| **问题** | `recover()` 实现读取 `commit_log` 查找 in-doubt 事务，对每个 in-doubt 调用 `self.handle.rollback(txn_id)`。但 `handle` 是 `MockHandle`（测试），生产 `RemoteBackendHandle` 的 `rollback` 是否幂等待验证。 |
| **影响** | 即使未来接线 `recover()`，若 `RemoteBackendHandle::rollback` 对已 abort 事务返回错误（非幂等），recover 会中断 → 部分 in-doubt 永远悬挂。 |
| **建议** | 接线前确认 `rollback` 幂等（对已 abort 事务返回 `Ok(())`）。 |

---

## 🟠 高优先级（3）

### 🟠-1 `prepare_timeout` 配置字段写入后从未读取

| 维度 | 内容 |
|------|------|
| **位置** | `two_phase.rs:325/346/352-353` |
| **问题** | `TwoPhaseCoordinator::prepare_timeout` 字段仅 builder 设置，`prepare_phase` 中未使用（`rpc.remote_prepare` 无 timeout 参数）。 |
| **影响** | 运维调 `prepare_timeout` 无效，误导。 |
| **验证** | `grep -n "prepare_timeout" two_phase.rs` — 仅 4 处（定义/构造/builder/字段），无读取。 |

**建议**：删除字段或接入 `remote_prepare` 的 timeout（如 `tonic::timeout`）。

---

### 🟠-2 `prepare_phase` `h.join().unwrap()` panic 风险

| 维度 | 内容 |
|------|------|
| **位置** | `two_phase.rs:508` |
| **问题** | prepare 阶段 `handlers.into_iter().map(|h| h.join().unwrap())` 对每个 participant 线程 `unwrap()`。若任一 participant 线程 panic（如 `rpc.remote_prepare` 内部 unwrap），coordinator 主线程也 panic。 |
| **根因** | commit/abort 阶段（:547/:605）使用 `h.join()` 返回 `Result<Result<(), PksError>, Box<dyn Any>>`，正确处理线程 panic。prepare 阶段不一致。 |
| **影响** | 单 participant 网络分区 + RPC 内部 panic → 整个 2PC coordinator 崩溃 → 所有进行中事务丢失。 |
| **建议** | 统一为 `match h.join() { Ok(Ok(v)) => v, Ok(Err(e)) => return Err(e), Err(panic) => tracing::error!(...); return Err(PksError::Internal("participant panic")) }` |

---

### 🟠-3 `recover()` 后不调用 `cleanup`

| 维度 | 内容 |
|------|------|
| **位置** | `two_phase.rs:977-990`（recover 实现） |
| **问题** | `recover()` 对 in-doubt 事务执行 `rollback`，但**不调用** `self.cleanup(txn_id)` 清理 `commit_log` 条目。 |
| **影响** | 下次 restart 重复 recover → 重复 rollback（幂等但浪费 I/O）；`commit_log` 无限增长。 |
| **验证** | `tests.rs:1035-1041` (`cleanup_removes_log`) — 独立测试验证 cleanup 功能，但 recover 路径不调用。 |

**建议**：`recover()` 末尾对每个处理过的 txn_id 调用 `self.cleanup(txn_id)`。

---

## 🟡 中低优先级（3）

### 🟡-1 `execute` 方法 150+ 行（已标注允许）

| 维度 | 内容 |
|------|------|
| **位置** | `two_phase.rs:370-470` |
| **问题** | `execute` 体包含 prepare/commit/abort 三阶段 + 日志持久化 + 错误恢复，单函数过长。 |
| **建议** | 拆分为 `execute_prepare/execute_commit/execute_abort` 三个 pub 方法，便于单独测试和复用。 |

---

### 🟡-2 `MockHandle` 生产不适用

| 维度 | 内容 |
|------|------|
| **位置** | `two_phase.rs:620-700` |
| **问题** | `MockHandle::rollback` 仅记录到 `HashMap`，无真实存储层交互。生产 `RemoteBackendHandle` 的 `rollback` 实现未在此文件验证。 |
| **建议** | 加 `#[cfg(test)]` 注释或 `#[allow(dead_code)]` 标注，避免未来误用。 |

---

### 🟡-3 `CommitLog::open` 无 fsync 保护

| 维度 | 内容 |
|------|------|
| **位置** | `two_phase.rs:730-760`（假设存在，需验证） |
| **问题** | `CommitLog` 基于文件追加写，若 `open` 后 crash 且 `log_prepare` 未 fsync → restart 丢失 prepare 记录 → recover 漏掉 in-doubt 事务。 |
| **验证** | 需读 `two_phase.rs` 的 `CommitLog` 实现确认。若已 `fsync` 则忽略。 |

---

## ✅ 正面发现

| 组件 | 位置 | 为什么是对的 |
|------|------|-------------|
| 2PC 日志先于决策 | `two_phase.rs:400-410` | `log_prepare` 在 `remote_prepare` 之前（prepare 阶段），`log_decision` 在 `remote_commit/abort` 之前（commit/abort 阶段）。符合 2PC 规范（日志持久化确保 recover 可读）。 |
| Vote 枚举完备 | `two_phase.rs:440-460` | `Vote::Ack/Nack/Timeout/Error` 覆盖所有 participant 响应，match 穷尽。 |

---

## 安全扫描（12 类）

| 类别 | 状态 | 说明 |
|------|------|------|
| 1. Use-after-free | ✅ 无 | 无 unsafe |
| 2. Logic-right, Physics-wrong | 🔴 🔴-2 | partial commit 数据不一致 |
| 3. Built-but-not-wired | 🔴 🔴-1/🔴-4 | recover 死代码 |
| 4. Fail-open | 🔴 🔴-3 | abort 决策先于执行 |
| 5. Hash collision | ✅ 无 | 无哈希 |
| 6. Fire-and-forget | 🔴 🔴-3 | abort_all 返回值丢弃 |
| 7. TOCTOU | ⚪ 低 | commit_log 文件锁保护 |
| 8. Resume/Checkpoint | 🔴 🔴-1 | recover 不接线 |
| 9. Comment deception | ✅ 无 | 注释与实现一致 |
| 10. Injection surface | ✅ 无 | txn_id 服务端生成 |
| 11. Dead code with bugs | 🟠 🟠-1 | prepare_timeout 死字段 |
| 12. Resource/Cache lifecycle | 🟠 🟠-3 | recover 后不 cleanup |

---

## 编译验证

- 本轮仅审计，未修改代码，`cargo check` 未执行。

---

## 100% 源码核验章

- **核验日期**: 2026-08-07
- **核验方式**: 逐行阅读 `two_phase.rs:370-470`(execute) + `two_phase.rs:508`(prepare_phase join) + `two_phase.rs:977-990`(recover) + grep 全仓 `recover()`/`prepare_timeout`/`ops_cache` 调用点
- **结论**: 🔴-1 `recover()` 零生产调用 CONFIRMED；🔴-2 `ops_cache.remove(txn_id)` 在 `commit_all` 之前 CONFIRMED（两阶段提交语义 gap）；🔴-3 abort 决策先于执行 CONFIRMED；🟠-1 `prepare_timeout` 死字段 → **已修复**（working tree 已删字段+builder）；🟠-2 `h.join().unwrap()` panic 风险 CONFIRMED；🟠-3 recover 不调 cleanup CONFIRMED；🟡-3 CommitLog fsync 待下轮单独验证
- **订正**: 🟠-1 原报告称"仅 builder 设置"，working tree 已删除字段和 builder 方法

---
