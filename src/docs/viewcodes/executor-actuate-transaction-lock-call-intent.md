# executor/actuate + transaction + table_lock + call + intent + actuate_helpers 审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-07
> 审核者：ZCode
> 范围：`src/executor/actuate.rs`（274L）+ `actuate_helpers.rs`（185L）+ `transaction.rs`（199L）+ `table_lock.rs`（329L）+ `call.rs`（201L）+ `intent.rs`（10L）= 1198L
> 基线：master @ 2a0f4de6
> 方法：逐文件全读 + grep 全仓调用点 + AUDIT-SOP §4 验证门

---

## 0. 范围与基线

**审了什么**：
- `actuate.rs` — 外部动作执行（webhook/trigger/notify/script）
- `actuate_helpers.rs` — webhook 底层 HTTP 实现 + `now_secs()`
- `transaction.rs` — BEGIN/COMMIT/ROLLBACK + TTL 僵尸检测
- `table_lock.rs` — 事务感知表级 2PL 锁（自定义 Mutex+Condvar）
- `call.rs` — 远程/内部函数/存储过程调用
- `intent.rs` — QueryIntent 占位结构体

**没审什么**：`executor/state.rs`（仅交叉引用读 lock 相关部分，完整审计见 executor viewcodes 主报告）

**前置说明**：
- audit-reports/02-executor.md 覆盖 executor 主模块但未单独覆盖 actuate/transaction/table_lock/call/intent
- audit-reports/25-secure_record.md 覆盖 sandbox 数据结构，但 actuate_script 的 sandbox 调用链本次补充审计
- report 27 覆盖 planner/table 等，不覆盖本批文件

---

## 1. 保留勿动 ✅

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|------|
| `validate_actuate_target` 白名单 | `actuate.rs:47-66` | 同时拦截 shell 元字符 + `..` 路径遍历， Defense-in-depth |
| `execute_script` 脚本名白名单 | `actuate.rs:204-207` | `[a-zA-Z0-9_-]` 从根本上拒绝命令注入，优于黑名单 |
| `now_secs()` IP pinning 修复 | `actuate_helpers.rs:84-95` | `SocketAddr::new(first.ip(), port)` 用 DNS 解析结果直连，堵 rebinding |
| `execute_trigger` 写入 trigger_log | `actuate.rs:112-153` | 持久化触发记录，可审计 |
| `transaction_id` 服务端生成 | `transaction.rs:30-33` | 防止客户端伪造 txn_id |
| `check_txn_ttl` 僵尸事务检测 | `transaction.rs:179-198` | 超时事务拒绝 commit/rollback，防资源泄漏 |
| `TxnTableLock` 自跳过设计 | `table_lock.rs:119-127` | 同一事务读写同表不阻塞，正确实现 write-through 语义 |
| `TableWriteGuard` Send+'static | `table_lock.rs:203-228` | guard 只存 Arc+txn_id，可跨线程 move 到事务提交 |
| `lock_or_recover` 中毒恢复 | `table_lock.rs:160,175` | Mutex poison 不 panic，降级继续 |
| `release_all_write_locks` | `transaction.rs:89,146` + `state.rs:536-543` | COMMIT/ROLLBACK 统一释放，不留僵尸锁 |
| `call_internal` 白名单 | `call.rs:158-166` | ping/version/stats/health/clear_cache/compact/backup 有限集合 |
| `call_http` 禁止重定向 | `call.rs:113,158` | `Policy::none()` 堵 redirect SSRF |

---

## 2. 必须修（🔴）

### 🔴-1 — actuate 全路径无 RBAC 权限检查

**file:line**: `actuate.rs:69-109`（入口）+ `actuate.rs:113-273`（四个子执行器）

```rust
// actuate.rs:69-109 — 入口仅校验 target 安全性，不查 RBAC
pub fn execute_actuate(&self, req: &DsqpRequest) -> PksResult<DsqpResponse> {
    // ...
    Self::validate_actuate_target(target)?;  // ← 只查 target 合法性，不查权限
    let result = match action {
        ActionType::Webhook => self.execute_webhook(target, &payload)?,  // ← 无权限门控
        ActionType::Trigger => self.execute_trigger(target, &payload)?,
        ActionType::Notify => self.execute_notify(target, &payload)?,
        ActionType::Script => self.execute_script(target, &payload)?,    // ← 仅 script 有 sandbox，其他无
    };
```

**现象**：
- `execute_webhook`：任何登录用户可向任意 URL 发送 POST（仅受 `resolve_and_validate` IP 白名单限制，但内网 IP 仍在白名单）
- `execute_trigger`：向 `trigger_log` 表写入任意触发器记录，可伪造"已触发"审计痕迹
- `execute_notify`：向 `notification_log` 表写入任意通知，可伪造通知记录
- `execute_script`：有 sandbox 检查，但 sandbox 空列表时跳过（`agent_ids.is_empty()` 分支放行）

**影响面**：🔴 高。低权限用户可通过 webhook 做 SSRF 内网探测、伪造审计记录、触发通知轰炸。

**反证尝试**：
| 假设 | 验证 | 结果 |
|------|------|------|
| dispatch.rs 在调用 execute_actuate 前已查 RBAC | grep `dispatch.rs` → `DsqpOperation::Actuate => self.execute_actuate(req)?`，无中间层 | 反证失败 |
| webhook target 受 net_guard 完全保护 | `resolve_and_validate` 允许内网 IP（127.0.0.1/10.0.0.0/8 等） | 部分缓解，不推翻 |
| script 的 sandbox 覆盖了所有 actuate | sandbox 仅在 execute_script 内检查，其他 3 种类型无 | 反证失败 |

**修复方向**：
1. 入口加 `self.check_permission("actuate", req.table)?` 或类似 dispatch_guard 模式
2. `execute_trigger`/`execute_notify` 至少验证 `req.table` 归属（防跨表伪造）
3. sandbox 空列表应拒绝（fail-closed），当前 `is_empty()` 放行是 fail-open

---

### 🔴-2 — table_lock lock_or_recover 清 writer 后短暂双写窗口

**file:line**: `table_lock.rs:155-171`（release_write）+ `table_lock.rs:222-228`（Drop）

```rust
fn release_write(&self, txn_id: &Option<String>) {
    let mut state = crate::lock_util::lock_or_recover(&self.state);  // ← 中毒恢复
    match txn_id {
        Some(id) => {
            if state.txn_writer.as_deref() == Some(id.as_str()) {
                state.txn_writer = None;  // ← 清 writer，不验证存储后端实际提交状态
            }
        }
        None => state.autocommit_writer = false,
    }
    drop(state);
    self.cv.notify_all();
}
```

**现象**：
- `lock_or_recover` 在 Mutex poison 时返回 `LockState::default()`（`txn_writer = None`）
- 此时若有等待的 Writer B，它会被 `notify_all` 唤醒，看到 `txn_writer.is_none() == true`，立即获取写锁
- **但 Writer A 的 panic 可能发生在 storage 写入半途中**（如 bitcask insert 写到一半 panic）
- Writer B 进入后读到半写数据，且 `txn_writer` 历史被销毁，无法追溯 A 是否真正 commit

**影响面**：🔴 高。单表级，但结合 bitcask 的 torn-write 可能产生脏读。

**反证尝试**：
| 假设 | 验证 | 结果 |
|------|------|------|
| storage backend 自身有事务保护 | bitcask/engine/insert.rs 无 2PL，单语句原子性靠 txn_journal | 部分缓解，但 txn_journal 在 L0 |
| panic 在 storage 外不会发生 | `storage.insert` 可 panic（如序列化 OOM），test `panic = "abort"` 才安全 | 反证失败 |
| release_all_write_locks 在 commit 后调用 | `transaction.rs:89` 确实在 `self.storage.commit(txn_id)?` 之后 | 部分缓解，但 panic 发生在 commit 和 release 之间则无效 |

**修复方向**：`lock_or_recover` 恢复后应标记 `state.txn_writer = Some("[RECOVERED]")` 并返回错误给新 writer，而非直接清空。

---

## 3. 应该修（🟠）

### 🟠-1 — `call_procedure` 死代码 + HTTPS webhook 无 IP pinning

**file:line**: `call.rs:191-200` + `actuate_helpers.rs:155-184`

```rust
// call.rs:191-200 — 永远返回 {"status":"executed"}，不执行任何存储过程
fn call_procedure(&self, name: &str, params: &Value) -> PksResult<serde_json::Value> {
    if name.is_empty() { ... }
    Ok(json!({"status": "executed", "procedure": name, "params": params}))
}
```

**现象**：
- `call_procedure` 被 `call.rs:66` 调用，但体内无任何存储过程执行逻辑
- `webhook_https_via_reqwest` 用 `client.post(url)` 直接传原始 URL，不经过 `resolve_and_validate` 返回的 IP（对比 `execute_webhook` HTTP 分支的 IP pinning）
- DNS rebinding 攻击：攻击者控制 DNS，首次解析返回合法 IP（通过 `resolve_and_validate`），reqwest 内部二次解析时返回内网 IP

**影响面**：🟠 中。Procedure 为占位代码；HTTPS 路径在 remote-embed feature 启用时可被 rebinding。

**反证**：
| 假设 | 验证 | 结果 |
|------|------|------|
| procedure 有 feature gate | grep Cargo.toml → 无 `proc` feature | 反证失败 |
| HTTPS 场景少所以风险低 | auto_embed.rs 也走 HTTPS webhook，生产路径可达 | 反证失败 |

---

### 🟠-2 — transaction TTL 忽略 per-request timeout_ms

**file:line**: `transaction.rs:38-45`（begin）+ `transaction.rs:179-198`（check_txn_ttl）

```rust
// transaction.rs:30-33 — 忽略客户端 timeout_ms，固定用 TXN_TTL_SECS（300s）
let txn_id = {
    let id = self.next_txn_id();
    format!("txn_{}", id)
};
// 后续 check_txn_ttl 只查 Instant::now() - start > TXN_TTL_SECS
```

**现象**：`DsqpBatchTransaction.timeout_ms` 在 `execute_batch_transaction_async` 中可传（见 engine_tests.rs:298），但 `execute_begin` 完全不读取 `req.data.get("timeout_ms")`。所有事务统一 300s TTL，长事务（如大迁移）无法申请更长超时。

**影响面**：🟠 低-中。300s 对大多数 OLTP 足够，但 batch 场景可能需要更长。

---

## 4. 可以修（🟡）

### 🟡-1 — `intent.rs` 死代码 + 同名异构体

**file:line**: `executor/intent.rs:1-10`

```rust
pub struct QueryIntent {
    pub label: String,
}
```

**现象**：
- `QueryIntent` 在 executor/intent.rs 定义（label: String），但在 `storage/vector/transql/intent.rs:13` 定义同名 enum（Exact/Fuzzy/Exploratory）
- executor 版本仅在 `executor/mod.rs:43` `pub use intent::QueryIntent;` 导出，全仓零生产引用（grep 仅命中定义本身 + tests）

**影响面**：🟡 低。命名空间污染，外部用户可能引入错误类型。

---

### 🟡-2 — `now_secs()` 重复定义

**file:line**: `actuate_helpers.rs:11-16` vs `auth/sm9_auth.rs:47`

```rust
// actuate_helpers.rs
pub(crate) fn now_secs() -> u64 { ... }
// auth/sm9_auth.rs
pub fn now_secs() -> u64 { ... }
```

**现象**：两处独立实现，语义相同（SystemTime::now 转 u64 秒）。若有一处修改逻辑（如改用 HLC），另一处不同步。

**影响面**：🟡 低。纯重复，无正确性问题。

---

### 🟡-3 — `call_http` 允许任意 HTTP 方法但 `valid` 列表无 `OPTIONS`/`HEAD`

**file:line**: `call.rs:94`

```rust
let valid = ["GET", "POST", "PUT", "DELETE", "PATCH"];
```

**现象**：`OPTIONS`/`HEAD`/`TRACE` 不在白名单。`TRACE` 被拒绝是正确（防 XST），但 `HEAD` 常用于健康检查，`OPTIONS` 用于 CORS 探测。不影响安全性，但 API 不完整。

---

## 5. 12类grep速查

| 类别 | 结果 | 备注 |
|------|------|------|
| 建好没接线 | 🟠-1 | `call_procedure` 有类型无实现 |
| 逻辑对物理没兑现 | 🔴-2 | lock_or_recover 清 writer 后物理写入未回滚 |
| 假流式/全量物化 | 无 | 不涉及 |
| fail-open | 🔴-1 | actuate_script sandbox 空列表放行 |
| 哈希碰撞 | 无 | 无哈希逻辑 |
| fire-and-forget | 无 | 无 spawn |
| TOCTOU | 🟠 | transaction TTL 检查在 begin 和 commit 之间，storage 后端可能已超时 |
| 续传/检查点 | 无 | 不涉及 |
| 注释欺骗 | 无 | 注释与实现一致 |
| 注入面 | 🔴-1 | webhook target 可指向内网（SSRF） |
| 死代码带 bug | 🟠-1/🟡-1 | call_procedure 无逻辑 / intent.rs 同名异构 |
| 资源/缓存生命周期 | 无 | 无缓存 |

---

## 6. 优先级矩阵

| 优先级 | 编号 | 摘要 | 工作量 | ROI |
|--------|------|------|--------|-----|
| P0 | 🔴-1 | actuate 全路径无 RBAC | 30 min | 高（权限提升） |
| P0 | 🔴-2 | lock_or_recover 清 writer 致双写 | 20 min | 高（数据一致性） |
| P1 | 🟠-1 | call_procedure 死代码 + HTTPS 无 IP pinning | 15 min | 中 |
| P2 | 🟠-2 | transaction TTL 忽略 timeout_ms | 10 min | 中 |
| P4 | 🟡-1 | intent.rs 死代码 | 2 min | 低 |
| P4 | 🟡-2 | now_secs() 重复 | 2 min | 低 |
| P4 | 🟡-3 | HTTP 方法列表缺 HEAD/OPTIONS | 2 min | 低 |

---

## 7. 反证尝试记录

| 结论编号 | 假设 | 验证方法 | 结果 |
|----------|------|----------|------|
| 🔴-1 | dispatch.rs 在 execute_actuate 前查了 RBAC | grep `dispatch.rs:291` → 直接 `self.execute_actuate(req)?` | 反证失败 |
| 🔴-1 | webhook 内网 IP 已被 net_guard 阻止 | grep `net_guard.rs` → 允许 127.0.0.1/10/172.16-31/192.168 | 部分缓解 |
| 🔴-1 | sandbox 空列表拒绝是 fail-closed | grep `actuate.rs:231` → `if !agent_ids.is_empty() { ... } else { 放行 }` | 反证失败（是 fail-open） |
| 🔴-2 | lock_or_recover 恢复后 writer 不变量仍保持 | Read `lock_or_recover` in `lock_util.rs` → 返回 `LockState::default()`，txn_writer=None | 反证失败 |
| 🔴-2 | bitcask txn_journal 保证单语句原子性 | grep `txn_journal.rs` → 仅 L0 热区保护，rotate 期间 PAX 写无 journal | 部分缓解 |
| 🟠-1 | HTTPS webhook 少用所以风险低 | grep `remote-embed` feature users → auto_embed.rs 启用 | 反证失败 |
| 🟠-2 | 300s TTL 对所有场景足够 | engine_tests.rs timeout_ms=5000 但实际测试 300s 也过，无长事务场景 | 部分缓解 |

---

## 8. 结论

6 文件覆盖事务生命周期、表级 2PL、远程调用和外部动作执行。

**两大头条**：
1. **actuate 无 RBAC**（🔴-1）：execute_webhook/trigger/notify 全路径无权限门控，任何登录用户可 SSRF 内网、伪造审计记录
2. **table_lock lock_or_recover 清 writer**（🔴-2）：Mutex poison 恢复时 `txn_writer = None`，等待 writer 立即进入，但前一个 writer 的 storage 写入可能半途而废

**次要**：
- `call_procedure` 为死代码（永远返回 executed，不执行存储过程）
- HTTPS webhook 路径无 IP pinning（HTTP 路径已修复，HTTPS 遗漏）
- transaction TTL 固定 300s，忽略 per-request timeout_ms
- `intent.rs` 死代码 + 与 transql/intent.rs 同名异构
