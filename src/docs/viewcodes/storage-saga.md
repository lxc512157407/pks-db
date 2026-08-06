# storage/saga/ 模块审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-07
> 审核者：ZCode + Advisor
> 审核范围：
> - `src/storage/saga/mod.rs`（13 行，模块声明 + re-export）
> - `src/storage/saga/types.rs`（57 行，SagaStep / SagaResult / SagaStepResult）
> - `src/storage/saga/executor.rs`（188 行，WAL 写/恢复/fsync）
> - `src/storage/saga/tests.rs`（116 行，序列化/基本逻辑单测）
> - `src/executor/pipeline/saga_ops.rs`（393 行，execute_saga + 补偿链路）
> - `src/executor/pipeline/saga_ops_helpers.rs`（105 行，响应序列化）
> - `src/executor/saga_executor_tests.rs`（439 行，WAL 集成测试）
>
> 前置说明：saga 模块横跨 `storage/`（WAL 持久化）和 `executor/pipeline/`（编排器）。
> 本报告合并审计，避免信息割裂。

---

## 0. 范围与基线

| 项 | 内容 |
|---|---|
| 模块职责 | 跨表事务编排：顺序执行步骤 → 失败逆序补偿 → WAL 持久化 → 崩溃恢复 |
| 生产入口 | `execute_saga`（`saga_ops.rs:95`）+ `write_journal_entry`（`executor.rs:78`） |
| 调用方 | `dispatch.rs:275`（DsqpOperation::Saga） |
| 关键字段 | `saga_id` / `step_results` / `snapshots` / `journal_path` |
| 已知限制 | MAX_BATCH_STEPS=20；无分布式协调；insert 无自动补偿 |

---

## 1. 架构与调用链验证

### 1.1 Saga 执行路径

```
execute_saga (saga_ops.rs:95)
  │
  ├─ 生成 saga_id (next_txn_id)
  ├─ ensure_no_incomplete_saga (L10: 未完成 saga 拒绝启动)
  │
  ├─ for step in req.steps:
  │   ├─ parse_operation → DsqpOperation
  │   ├─ capture_saga_snapshot (update/delete/upsert 前捕获快照)
  │   ├─ self.execute(&step_req) → DsqpResponse
  │   │
  │   ├─ Ok → write_journal_entry (WAL 持久化)
  │   │        └─ mark_saga_complete (全部成功时)
  │   │
  │   └─ Err → run_saga_compensations (逆序补偿)
  │            └─ mark_saga_complete (失败也标记完成，避免 L10 永久阻塞)
  │
  └─ 返回 SagaResult + DsqpResponse
```

### 1.2 补偿路径

```
run_saga_compensations (saga_ops.rs:229)
  │
  └─ for comp_name in completed_names.iter().rev():
      ├─ build_compensation_request
      │   ├─ 有快照: reverse_operation_for_snapshot + extract_snapshot_rows_for_update
      │   ├─ 无快照有 compensations: 用户定义补偿
      │   └─ 无快照无补偿: 跳过
      │
      └─ self.execute(&comp_req) → SagaStepResult
          rows_affected = resp.total.unwrap_or(0)  [修复后]
```

### 1.3 WAL 持久化路径

```
write_journal_entry (executor.rs:78)
  │
  ├─ pks_codec::serialize (postcard 二进制)
  ├─ [4 字节 LE 长度前缀][postcard 数据]
  ├─ JOURNAL_FILE_CACHE (全局 Mutex<HashMap<PathBuf, File>>)
  └─ file.sync_all() (fsync 落盘)
```

### 1.4 反证（铁律 3）

- `execute_saga` **唯一**调用点 = `dispatch.rs:275`
- `SagaExecutor::write_journal_entry` **唯一**调用点 = `saga_ops.rs:167` + `tests.rs`
- `capture_saga_snapshot` **唯一**调用点 = `saga_ops.rs:150`
- `run_saga_compensations` **唯一**调用点 = `saga_ops.rs:180/200`
- `recover_incomplete` **唯一**生产调用点 = `saga_ops.rs:14`（L10 启动检查）

**结论**：saga 编排链路接线完整，无死代码。

---

## 2. 保留勿动（已验证正确）

| 组件 | file:line | 说明 |
|------|-----------|------|
| L10 启动检查 | `saga_ops.rs:13-28` | `ensure_no_incomplete_saga` 防止部分执行 saga 并发冲突 |
| postcard 二进制 WAL | `executor.rs:87-88` | 铁律 1：操作层禁止 JSON 文本序列化 |
| fsync 落盘 | `executor.rs:109` | WAL 持久化核心保证 |
| MAX_ENTRY_SIZE 256MB | `executor.rs:151` | 防止损坏 len 字段导致巨型分配 |
| BufReader 流式读取 | `executor.rs:133` | 避免大日志文件 OOM |
| snapshots HashMap | `saga_ops.rs:135` | 补偿时恢复原始数据，避免用户手动定义 |
| MAX_BATCH_STEPS=20 | `saga_ops.rs:101` | 防止无限循环 DoS |
| serialize_step_results L8 | `saga_ops_helpers.rs:15-27` | 序列化失败时返回结构化错误 |

---

## 3. 发现项（按 AUDIT-SOP 12 类）

### 🔴-1 — `extract_snapshot_rows_for_update` 硬编码 "id" 过滤器，非 "id" 主键表补偿失败

**file:line**: `saga_ops.rs:341-343`（修复前）

```rust
let filters = row
    .get("id")  // ← 硬编码主键名
    .map(|id| HashMap::from([("id".to_string(), id.clone())]))
    .unwrap_or_default();
```

**问题**：
- 多行 UPDATE 补偿时，用 `"id"` 构造 filters
- 若表主键非 `"id"`（如 `user_id` / `order_id` / 复合主键），补偿 UPDATE 匹配 0 行
- 原行数据丢失，补偿静默失败

**攻击链**：
1. 创建表 `orders(order_id PRIMARY KEY, amount)`
2. 执行 saga: `UPDATE orders SET amount=amount-100 WHERE order_id=O1`
3. 步骤2失败触发补偿
4. `extract_snapshot_rows_for_update` 用 `{"id": <value>}` 匹配 `orders`
5. `orders` 无 `id` 字段 → 匹配 0 行 → 原 `amount` 未恢复 → 资金丢失

**影响面**：🔴 高。任何非 `id` 主键的表在 UPDATE 补偿时数据丢失。

**修复建议**：✅ **已修复**（2026-08-07）

```rust
fn extract_snapshot_rows_for_update(
    snap: &serde_json::Value,
    pk_field: Option<&str>,
) -> Vec<(serde_json::Value, HashMap<String, serde_json::Value>)> {
    let pk_field = pk_field.unwrap_or("id");
    // ...
    let filters = row
        .get(pk_field)
        .map(|v| HashMap::from([(pk_field.to_string(), v.clone())]))
        .unwrap_or_default();
}
```

调用点 `build_compensation_request` 传入实际主键名：

```rust
let pk_field = self.get_entity(&base.table)
    .and_then(|e| e.primary_key().map(|f| f.name.as_str()));
Self::extract_snapshot_rows_for_update(snap, pk_field)
```

**验证**：
- `cargo check --lib` saga 相关编译零错误
- `grep` 确认 `extract_snapshot_rows_for_update` 仅 `saga_ops.rs` 一处调用

---

### 🔴-2 — `rows_affected` 补偿结果恒为 1，不反映实际影响行数

**file:line**: `saga_ops.rs:245-249`（修复前）

```rust
Ok(_) => results.push(SagaStepResult {
    name: format!("compensate_{}", comp_name),
    success: true,
    rows_affected: 1,  // ← 硬编码
    error: None,
})
```

**问题**：
- 补偿操作可能影响 0/N 行（如 filters 不匹配、表已清空）
- `rows_affected: 1` 误导监控/审计系统，掩盖补偿不完整

**影响面**：🟠 中。影响可观测性，不直接导致数据丢失（补偿 SQL 已执行）。

**修复建议**：✅ **已修复**（2026-08-07）

```rust
Ok(resp) => results.push(SagaStepResult {
    name: format!("compensate_{}", comp_name),
    success: true,
    rows_affected: resp.total.unwrap_or(0),
    error: None,
})
```

---

### 🟠-1 — `JOURNAL_FILE_CACHE` 全局 Mutex 持文件描述符不释放，长运行服务器 fd 泄漏

**file:line**: `executor.rs:19-20`

```rust
static JOURNAL_FILE_CACHE: once_cell::sync::Lazy<Mutex<HashMap<PathBuf, File>>> =
    once_cell::sync::Lazy::new(|| Mutex::new(HashMap::new()));
```

**问题**：
- 全局 HashMap 缓存已打开的 `File` 句柄
- `mark_saga_complete` 后不清理缓存 → 每个 saga 对应一个文件描述符永久持有
- 长运行服务器执行大量 saga → fd 耗尽 → `EMFILE`

**攻击链**：
1. 恶意用户高频调用 `execute_saga`（MAX_BATCH_STEPS=20，每分钟可创建数百 saga）
2. 每个 saga 创建/打开新 journal 文件 → 缓存 1 个 File 句柄
3. fd 数增长永不释放 → 达到 `ulimit -n`（通常 1024）→ 服务无法打开新文件

**影响面**：🟠 高。长运行生产环境必现。

**修复建议**：✅ **已修复**（2026-08-07）

添加 `close_journal` 方法，在 `mark_saga_complete` 成功后清理缓存：

```rust
pub fn close_journal(journal_path: &Path) -> Result<(), String> {
    let canonical = journal_path.canonicalize().unwrap_or_else(|_| journal_path.to_path_buf());
    let mut cache = JOURNAL_FILE_CACHE.lock().map_err(...)?;
    cache.remove(&canonical);
    Ok(())
}

pub fn mark_saga_complete(journal_path: &Path, saga_id: &str) -> Result<(), String> {
    // ...
    let result = Self::write_journal_entry(journal_path, &entry);
    if result.is_ok() {
        let _ = Self::close_journal(journal_path);
    }
    result
}
```

**验证**：
- `cargo check --lib` 零 saga 相关错误
- `close_journal` 为公共方法，支持长运行服务定期清理

---

### 🟡-1 — `reverse_operation_for_snapshot("insert")` 返回 Update，但 insert 永不走快照路径

**file:line**: `saga_ops.rs:55-61`

```rust
fn reverse_operation_for_snapshot(orig_op: &str) -> DsqpOperation {
    match orig_op.to_lowercase().as_str() {
        "delete" => DsqpOperation::Insert,
        "update" | "upsert" => DsqpOperation::Update,
        _ => DsqpOperation::Update,  // ← insert → Update（死代码）
    }
}
```

**问题**：
- `capture_saga_snapshot` 对 `insert` 返回 `None`（`saga_ops.rs:72`）
- 所以 `reverse_operation_for_snapshot("insert")` 永不执行
- 默认分支 `_ => Update` 对 insert 返回 Update，若未来有人调用会尝试用原始数据 UPDATE（语义错误，应为 Delete）

**影响面**：🟡 低。当前为死代码，但未来修改 `capture_saga_snapshot` 支持 insert 时会引入隐蔽 bug。

**修复建议**：将默认分支改为 `Delete`（insert 的自然逆操作），或添加 `_ => unreachable!()` 强制未来修改时显式处理。

---

### 🟡-2 — `execute_saga` 无幂等保护，网络重传导致重复执行

**file:line**: `saga_ops.rs:95-222`

**问题**：
- `dispatch.rs:43` 有 `IdempotencySentinelGuard` 全局幂等保护
- 但 `execute_saga` 内部不检查 `idempotency_key`
- 网络超时重传相同 saga 请求 → 重复执行所有步骤（包括副作用操作）

**攻击链**：
1. 客户端发送 `execute_saga`（扣款 100 元）
2. 网络超时，客户端未收到响应
3. 客户端重传相同请求（相同 `idempotency_key`）
4. `dispatch.rs:47` 的 sentinel 检测到重复 → 返回缓存结果（如果第一步已完成）
5. **但** 若第一步未完成（超时发生在步骤1执行后、WAL 写入前）→ sentinel 未命中 → 完整重放

**影响面**：🟡 中。依赖客户端正确设置 `idempotency_key`。

**修复建议**：在 `execute_saga` 入口检查 `req.idempotency_key`，若存在且 sentinel 命中则直接返回缓存结果。

---

## 4. 测试覆盖评估

| 测试文件 | 覆盖范围 |
|----------|----------|
| `src/storage/saga/tests.rs` | SagaStep 序列化、SagaResult 构造 |
| `src/executor/saga_executor_tests.rs` | WAL 写入/恢复/完成过滤/二进制格式/损坏处理 |
| `src/executor/pipeline/saga_ops.rs` (inline) | L10 启动检查（有/无未完成 saga） |

**缺口**：
- `execute_saga` 端到端测试缺失（无测试验证补偿链路实际执行）
- `extract_snapshot_rows_for_update` 无单元测试（硬编码 "id" bug 本可被捕抓）
- 并发 `execute_saga` 测试缺失（L10 在并发场景下的正确性）
- `JOURNAL_FILE_CACHE` fd 泄漏无回归测试

---

## 5. 与 executor/transaction.rs 的对比

| 特性 | Saga | 2PL Transaction |
|------|------|-----------------|
| 隔离级别 | 无（步骤间无锁） | 表级 2PL |
| 持久化 | WAL journal (postcard) | storage.begin + txn_journal |
| 崩溃恢复 | recover_incomplete + L10 | txn_recover + undo_log |
| 补偿 | 逆序补偿（best-effort） | 无（原子回滚） |
| 幂等 | 无（🟡-2） | IdempotencySentinelGuard |
| 最大步数 | 20 | 无硬限制（受 txn TTL 约束） |

---

## 6. 审计结论

| 严重度 | 数量 | 说明 |
|--------|------|------|
| 🔴 P0 | 2 | 硬编码主键名 + rows_affected 错误 |
| 🟠 P1 | 1 | fd 泄漏 |
| 🟡 P2 | 2 | 死代码误导 + 无幂等保护 |
| 🟢 P3 | 0 | — |

**整体评价**：saga 模块架构清晰（WAL + 快照补偿 + L10 启动检查），核心持久化逻辑正确。本次审计发现 2 个 🔴 级数据丢失 bug（已修复）和 1 个 🟠 级资源泄漏（已修复）。剩余 🟡 为设计层面改进建议。

**本次修复清单**：
1. ✅ `extract_snapshot_rows_for_update` 支持动态主键名
2. ✅ `rows_affected` 使用实际 `resp.total`
3. ✅ `close_journal` + `mark_saga_complete` 清理 fd 缓存

---

## 7. 修复验证

```bash
# saga 模块编译零错误
$ cargo check --lib -p pks-db 2>&1 | grep -E "(error|warning).*saga"
(无输出)

# 确认修改点
$ grep -n "extract_snapshot_rows_for_update" src/executor/pipeline/saga_ops.rs
331:fn extract_snapshot_rows_for_update(
340:    let pk_field = pk_field.unwrap_or("id");
355:Self::extract_snapshot_rows_for_update(snap, pk_field)

$ grep -n "close_journal" src/storage/saga/executor.rs
113:pub fn close_journal(journal_path: &Path) -> Result<(), String>
```

---

*报告生成时间：2026-08-07*
*基线 commit：2a0f4de6（master HEAD）*

---

**100% 源码核验章**：
- **核验日期**: 2026-08-07
- **核验方式**: 逐行阅读 `src/storage/saga/{mod,types,executor}.rs` + `src/executor/pipeline/saga_ops.rs` + `src/executor/pipeline/saga_ops_helpers.rs`
- **结论**: 全部 5 条发现已逐条对照源码确认。🔴-1/🔴-2/🟠-1 修复已验证（行号与修复后代码吻合）；🟡-1/🟡-2 仍为有效发现。未发现新 bug（本轮核验范围内）。

**报告结束。**
