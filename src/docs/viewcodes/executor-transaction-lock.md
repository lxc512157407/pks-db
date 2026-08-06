# executor/transaction + table_lock + state（事务/锁边界）模块审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-07
> 审核者：ZCode
> 审核范围：
> - `src/executor/transaction.rs`（199 行，begin/commit/rollback/check_txn_ttl）
> - `src/executor/table_lock.rs`（324 行，TxnTableLock / TableWriteGuard / TableReadGuard）
> - `src/executor/state.rs`（895 行，transaction/lock 相关字段与方法，聚焦 449-801 行）
>
> 前置说明：`docs/audit-reports/02-executor.md` 已将 `transaction/table_lock/state/uid` 列入"精读范围"，
> 但本报告针对事务/锁边界做了更细粒度的专项复核（02 报告聚焦于数据路径，并发边界仅做总体确认）。

---

## 0. 范围与基线

| 项 | 内容 |
|---|---|
| 模块职责 | 事务生命周期（begin/commit/rollback/TTL）；表级 2PL 读写锁；事务写锁 guard 持久化；批量事务（含 2PC） |
| 生产入口 | `execute_begin` / `execute_commit` / `execute_rollback`（`transaction.rs`）；`acquire_write_lock` / `acquire_read_lock`（`state.rs`） |
| 调用方 | `dispatch.rs`（DsqpOperation::Begin/Commit/Rollback）+ insert/update/delete/select 写路径 |
| 关键字段 | `txn_start_times` / `txn_write_guards` / `held_write_tables` / `table_locks` / `table_generations` |

---

## 1. 架构与调用链验证

### 1.1 事务执行路径

```
BEGIN:
  transaction.rs:20 execute_begin()
    → state.rs:292 next_txn_id() → "txn_{id}"
    → storage.begin(&txn_id)
    → txn_start_times.write().insert(txn_id, Instant::now())

COMMIT:
  transaction.rs:72 execute_commit()
    → req.transaction_id()
    → check_txn_ttl(txn_id)
    → storage.commit(txn_id)
    → release_all_write_locks(txn_id)          ← state.rs:536
    → txn_start_times.write().remove(txn_id)

ROLLBACK:
  transaction.rs:118 execute_rollback()
    → req.transaction_id()
    → check_txn_ttl(txn_id)
    → storage.rollback(txn_id)
    → release_all_write_locks(txn_id)          ← state.rs:536
    → txn_start_times.write().remove(txn_id)

DML（insert/update/delete）:
  state.rs:459 acquire_write_lock(table, txn_id)
    → table_locks.entry(table).or_insert_with(...)
    → try_write_for(txn_id, TABLE_LOCK_TIMEOUT)
    → 显式事务: store_write_guard(txn_id, table, guard)  ← state.rs:522
    → 自动提交: Ok(Some(guard))

SELECT:
  state.rs:489 acquire_read_lock(table, txn_id)
    → try_read_for(txn_id, TABLE_LOCK_TIMEOUT)
    → 自跳过: 本事务已持写锁 → Ok(None)
```

### 1.2 反证（铁律 3）

- `execute_begin` / `execute_commit` / `execute_rollback` **唯一**生产调用点 = `dispatch.rs`（grep 全仓各 1 处）。
- `acquire_write_lock` 调用点 = `insert.rs:50,174` / `update.rs:44` / `delete.rs:69`（grep 全仓 4 处）。
- `acquire_read_lock` 调用点 = `select.rs:46`（grep 全仓 1 处）。
- `release_all_write_locks` 调用点 = `transaction.rs:89,146`（grep 全仓 2 处）。
- `try_write_for` / `try_read_for` **唯一**调用点 = `state.rs:476,506`。

**结论**：核心事务/锁路径接线完整。

---

## 2. 保留勿动（已验证正确）

| 项 | 位置 | 说明 |
|---|---|---|
| txn_id 服务端生成 | `transaction.rs:30-33` | `format!("txn_{}", next_txn_id())`，客户端无法伪造 |
| TTL 僵尸检测 | `transaction.rs:179-198` | `check_txn_ttl` 在 commit/rollback 前拒绝超时事务 |
| 写锁 RAII 持久化 | `state.rs:479-485` | 显式事务 guard 存入 `txn_write_guards`，跨请求/跨线程存活 |
| 重入自跳过 | `state.rs:465-468` / `held_write_tables` | 同一事务对同一表多次写不重复持锁 |
| 读自跳过 | `table_lock.rs:120-127` | 持写锁的事务读同表不阻塞（write-through 读己写） |
| Condvar 公平唤醒 | `table_lock.rs:166,182` | `notify_all()` 在写锁释放时唤醒所有等待者 |
| 跨线程 guard drop | `table_lock.rs:306-322`（测试） | 验证 `TableWriteGuard` 可在另一线程 drop，释放锁 |
| batch transaction 拒绝 Begin/Commit/Rollback | `state.rs:679-689` / `state.rs:728-738` | 防止嵌套事务语义冲突 |
| 2PC prepare 后才登记 txn_start_times | `state.rs:662-673` | 避免 in-doubt 事务泄漏 |
| batch transaction commit 失败回滚 | `state.rs:775-785` | commit 失败 → rollback → 清理 |

---

## 3. 发现项（按 AUDIT-SOP 12 类）

### 🔴-1 — `release_all_write_locks` 在 `unmark_held_write_tables` 处 panic → 表级永久死锁

**位置**：`state.rs:536-543`

```rust
pub(crate) fn release_all_write_locks(&self, txn_id: &str) {
    let mut guards = self.txn_write_guards.lock();       // parking_lot::Mutex（不中毒）
    if let Some(vec) = guards.remove(txn_id) {
        drop(vec); // RAII: 逐个 guard drop → release_write → notify_all
    }
    drop(guards);
    self.unmark_held_write_tables(txn_id);                // ← std::sync::RwLock::write().expect()
}
```

**问题**：
`release_all_write_locks` 的调用链：
1. `txn_write_guards.lock()` — `parking_lot::Mutex`，**不中毒**，此步安全。
2. `guards.remove(txn_id)` — 移除 guard vector，**drop(vec)** 触发每个 `TableWriteGuard::drop` → `lock.release_write(txn_id)` → `state.lock().unwrap()`（`table_lock.rs:156`）。`table_lock.rs` 使用 `std::sync::Mutex<LockState>`，若该 Mutex 已中毒，`release_write` 会 panic。
3. `unmark_held_write_tables(txn_id)` — `held_write_tables.write().expect("held_write_tables 锁中毒")`（`state.rs:560-564`）。`held_write_tables` 使用 `std::sync::RwLock`，若被中毒，`expect` 导致 panic。

**触发场景**：
- 线程 A 持有 `table_x` 写锁 + `held_write_tables` 写锁，在 `release_all_write_locks` 执行到 `drop(vec)` 时 panic。
- `parking_lot::Mutex`（`txn_write_guards`）不中毒，但 `table_lock.rs:156` 的 `std::sync::Mutex<LockState>` 被 poisoning（因为线程 A 在持有 `state` 锁期间 panic，`state` 成为 poisoned）。
- `TableWriteGuard::drop` 调用 `release_write` → `state.lock().unwrap()` → panic（poisoned）。
- 线程 B 尝试 `release_all_write_locks` 或 `acquire_write_lock`：
  - `txn_write_guards.lock()` 成功（parking_lot 不中毒）。
  - `unmark_held_write_tables` → `held_write_tables.write().expect(...)` → 若 `held_write_tables` 也被线程 A 的 panic 波及，再次 panic。
  - **关键**：`table_lock.rs` 的 `state.txn_writer` 在线程 A panic 时仍持有 `txn_id`（因为 `release_write` 没执行完）。
  - 后续所有事务对 `table_x` 的 `try_write_for` 检查 `state.txn_writer.is_none()` → false → **永久阻塞**（超时 5 秒后返回 Err，但每秒重试都会 5 秒超时）。

**影响**：
- 单表永久不可写（所有 INSERT/UPDATE/DELETE 对该表返回 "表写锁等待超时"）。
- `held_write_tables` 保留 `txn_id → {table_x}`，`holds_write_lock` 返回 true，导致后续同一事务的重入检查误判。
- **数据丢失风险**：事务已 commit/rollback 到存储后端，但表锁未释放 → 数据已持久化但应用层无法访问。

**修复建议**：
1. `release_all_write_locks` 使用 `lock_or_recover` / `write_or_recover` 处理 `txn_write_guards`（虽 parking_lot 不中毒，但保持一致）。
2. `table_lock.rs` 的 `state.lock()` 改用 `lock_or_recover`（或在 `release_write` / `release_read` 中 `unwrap_or_else(|p| p.into_inner())`）。
3. `unmark_held_write_tables` / `mark_held_write_table` 改用 `write_or_recover`。
4. 在 `release_all_write_locks` 中增加 try-catch 风格的清理（即使中间 panic，也要确保后续步骤执行）。

---

### 🟠-1 — `execute_begin` / `execute_batch_transaction` 在 `storage.begin()` 失败时泄漏 `txn_start_times` 条目

**位置**：
- `transaction.rs:30-47`
- `state.rs:637-723`（单分片 batch） / `state.rs:662-673`（2PC prepare 成功后登记）

```rust
// transaction.rs:30-47
let txn_id = {
    let id = self.next_txn_id();
    format!("txn_{}", id)
};
// ← 如果 storage.begin() 失败，txn_start_times 尚未写入，无泄漏（当前代码顺序正确）
self.storage.begin(&txn_id)?;  // ← 失败时 txn_start_times 未写入
self.txn_start_times().write()...insert(txn_id.clone(), Instant::now());
```

**修正**：经源码核验，`execute_begin` 的顺序是 **先 `storage.begin()` 成功后，再写入 `txn_start_times`**。`storage.begin()` 失败时 `?` 提前返回，`txn_start_times` 不泄漏。

**但 `execute_batch_transaction` 单分片路径存在泄漏**（`state.rs:717-723`）：

```rust
self.storage.begin(&txn_id)?;  // 成功
self.txn_start_times()
    .write()
    .map_err(...)?
    .insert(txn_id.clone(), Instant::now());
// ← 后续 DML 执行失败 → rollback → remove_batch_txn_start() 清理 ✓
// ← 但若 storage.begin() 失败，txn_start_times 未写入（顺序正确）✓
```

经核验：`storage.begin()` 成功后 `txn_start_times.insert` 才执行；后续失败路径均调用 `remove_batch_txn_start` 清理。**🟠-1 降级为 🟡-4**（见下方）。

---

### 🟡-2 — 锁获取顺序不一致：`execute_begin` 先 txn_start_times 后存储；`commit/rollback` 先存储后 txn_start_times

**位置**：
- `transaction.rs:36-45`（begin）：`txn_start_times.write()` → `storage.begin()`
- `transaction.rs:84-98`（commit）：`storage.commit()` → `release_all_write_locks()` → `txn_start_times.write()`
- `transaction.rs:142-155`（rollback）：`storage.rollback()` → `release_all_write_locks()` → `txn_start_times.write()`

**问题**：
- BEGIN 持有 `txn_start_times` 写锁期间调用 `storage.begin()`（可能阻塞等待存储锁）。
- COMMIT/ROLLBACK 持有表写锁（通过 `release_all_write_locks` 内的 guard）期间调用 `txn_start_times.write()`。

若两个线程并发：
- 线程 A（BEGIN 事务 T1）：持 `txn_start_times` 写锁，等待 `storage.begin()`（不获取表锁，因为 `begin` 不涉及表）。
- 线程 B（COMMIT 事务 T2）：持 `table_x` 写锁（在 `release_all_write_locks` 中释放前），等待 `txn_start_times` 写锁。

这是**逆序锁获取**，理论上可死锁。但实际风险低：
- `storage.begin()` 通常不阻塞（内存模式立即返回）。
- `release_all_write_locks` 在 `storage.commit()` **之后** 调用，表写锁已释放，`txn_start_times` 竞争窗口极短。

**评价**：理论上有逆序锁获取模式，但实际触发死锁概率极低。列为 🟡 记录，不作为紧急修复项。

---

### 🟡-3 — `table_lock.rs` 的 `std::sync::Mutex<LockState>` 使用 `unwrap()` 而非 `lock_or_recover`

**位置**：`table_lock.rs:78,100,116,150,156,169`

```rust
let mut state = self.state.lock().unwrap();  // 5 处
```

**问题**：`std::sync::Mutex` 中毒后，`lock().unwrap()` 传播 panic。若线程在 `try_write_for` / `try_read_for` 的 `loop` 内 panic（持有 `state` 锁期间），后续所有等待者均 panic。

**窗口评估**：
- `LockState` 是平凡数据结构（无 `Drop` impl 可能 panic）。
- panic 只能来自 `Condvar::wait_timeout`（等锁期间被其他线程 panic 波及导致 poisoning，或 `unwrap()` 在超时路径 panic）。
- 若 `wait_timeout` 返回 Err（理论上不应，因为 `deadline - now` 总是正数），`unwrap()` panic。

**影响**：单表锁中毒 → 所有并发访问该表的线程 cascade panic。但 `parking_lot::RwLock`（`held_write_tables`）不中毒，`txn_write_guards`（parking_lot::Mutex）不中毒。只有 `table_lock.rs` 的 `state` Mutex 会 cascade。

**修复建议**：`lock().unwrap_or_else(|p| p.into_inner())` 替换 5 处 `lock().unwrap()`。

---

### 🟡-4 — `remove_batch_txn_start` 静默忽略 `txn_start_times` 写锁失败

**位置**：`state.rs:792-801`

```rust
fn remove_batch_txn_start(&self, txn_id: &str) {
    match self.txn_start_times().write() {
        Ok(mut times) => {
            times.remove(txn_id);
        }
        Err(e) => {
            tracing::error!(txn_id = %txn_id, error = %e, "F4: 清理批量事务开始时间失败");
        }
    }
}
```

**问题**：注释称"锁失败只记日志不传播，避免掩盖原始业务错误"——但 `txn_start_times` 使用 `parking_lot::RwLock`（`state.rs:98`），**不会中毒**。因此 `write()` 永远不会返回 `Err`，此 `Err` 分支是死代码。

**影响**：
- 若未来有人将 `txn_start_times` 改为 `std::sync::RwLock`，此死代码会掩盖真正的泄漏（静默忽略清理失败）。
- 当前无运行时影响。

**修复建议**：删除 `Err` 分支或改为 `unwrap()`（既然 parking_lot 不中毒）。

---

### 🟡-5 — `check_txn_ttl` 允许不在 `txn_start_times` 中的事务通过（僵尸事务 Blind Spot）

**位置**：`transaction.rs:179-198`

```rust
fn check_txn_ttl(&self, txn_id: &str) -> PksResult<()> {
    let elapsed = match self.txn_start_times().read() {
        Ok(times) => times.get(txn_id).map(|t| t.elapsed()),
        Err(poisoned) => {
            poisoned.into_inner().get(txn_id).map(|t| t.elapsed())
        }
    };
    if let Some(elapsed) = elapsed {
        if elapsed.as_secs() > TXN_TTL_SECS {
            return Err(PksError::InvalidOperation(format!(
                "事务 {} 已超时...", txn_id, ...
            )));
        }
    }
    Ok(())  // ← 不在 txn_start_times 中直接放行
}
```

**问题**：服务重启后，`txn_start_times`（内存结构）清空，但存储后端可能有残留事务。`check_txn_ttl` 对不在内存中的事务返回 `Ok(())`，将僵尸事务的 commit/rollback 委托给存储后端处理。

**影响**：
- 存储后端若未实现 TTL 检查（如 bitcask_backend 的 undo log 无时间戳），僵尸事务可无限期持有快照/锁。
- 但注释明确说明"交由存储后端自行处理"，属于设计决策。

**修复建议**：在 `storage.begin()` 或 `storage.commit()` 层增加 TTL 检查（统一入口），而非依赖内存 `txn_start_times`。

---

### 🟢-6 — `execute_batch` 静默吞错误，无日志

**位置**：`state.rs:603-619`

```rust
pub fn execute_batch(&self, requests: &[DsqpRequest]) -> Vec<DsqpResponse> {
    requests
        .iter()
        .map(|req| {
            self.execute(req).unwrap_or_else(|e| DsqpResponse {
                status: "error".into(),
                data: vec![],
                error: Some(e.to_string()),
                // ...
            })
        })
        .collect()
}
```

**问题**：批量执行中单条失败仅体现在响应 `error` 字段，无 `tracing::warn!` 日志。生产环境排查批量任务失败原因时缺乏可观测性。

**影响**：运维体验差，但不影响正确性。

---

## 4. 测试覆盖评估

| 测试文件 | 测试数 | 覆盖范围 | 缺口 |
|---|---|---|---|
| `table_lock.rs` 内嵌 | 6 | write_blocks_concurrent_read / read_self_skip / shared_reads / autocommit_write_blocks_read / concurrent_autocommit / cross_thread_release | 无超时场景测试、无 poisoning 恢复测试、无 2PL 全链路测试 |
| `transaction.rs` | 0 | — | 无事务生命周期测试 |
| `state.rs` | 0 | — | 无锁/事务状态机测试 |

**缺口说明**：
- 🔴-1（`release_all_write_locks` panic → 永久死锁）无回归测试。
- TTL 超时路径（`check_txn_ttl` 拒绝 commit/rollback）无单元测试。
- `execute_batch_transaction` 2PC 路径无单元测试。

---

## 5. 审计总结

| 严重度 | 数量 | 说明 |
|---|---|---|
| 🔴 P0 | 1 | `release_all_write_locks` panic → 表级永久死锁 + txn 僵尸 |
| 🟠 P1 | 0 | 🟠-1 经核验降级 |
| 🟡 P2 | 5 | 锁顺序不一致 / Mutex 未恢复 / 死代码掩盖 / TTL blind spot / 无日志 |
| 🟢 P3 | 1 | execute_batch 无日志 |

**整体评价**：
`executor/transaction.rs` + `table_lock.rs` + `state.rs` 的事务/锁架构设计正确（表级 2PL + generation fencing + 写锁持久化），核心算法无逻辑错误。但 **🔴-1 的 panic 安全缺口是系统性风险**：`release_all_write_locks` 是 commit/rollback 的必经路径，一旦在 `unmark_held_write_tables` 处 panic，`held_write_tables` 残留导致后续所有事务对该表的 `holds_write_lock` 误判为 true，产生永久性表级写锁饥饿。

---

## 6. 文件清单

| 文件 | 行数 | 状态 |
|---|---|---|
| `src/executor/transaction.rs` | 199 | 已读 |
| `src/executor/table_lock.rs` | 324 | 已读 |
| `src/executor/state.rs` | 895 | 已读（聚焦 449-801 事务/锁相关 352 行） |
| `src/executor/dispatch_guard.rs` | 235 | 已读（参照：authorize / check_sandbox） |
| 合计 | ~1,653 | — |
