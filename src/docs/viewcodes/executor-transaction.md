# executor/transaction.rs 审核报告

> 日期：2026-08-07
> 范围：`src/executor/transaction.rs`（199 行）
> 方法：100% 逐行精读 + grep 全仓调用点验证

---

## 🔴 严重（0）

无。

---

## 🟠 高优先级（0）

无。

---

## 🟡 中低优先级（1）

### 🟡-1 `execute_begin` 不校验目标表是否存在

| 维度 | 内容 |
|------|------|
| **位置** | `transaction.rs:27-47` |
| **问题** | `execute_begin` 直接调用 `self.storage.begin(&txn_id)` 和 `txn_start_times().write().insert(...)`，**不检查 `req.table` 是否在 `entity_graph` 中注册**。 |
| **根因** | 事务是跨表操作，`begin` 本身不操作任何表，设计上无需表存在性检查。 |
| **影响** | 客户端可对不存在的表开启事务 → 后续 DML 操作在 storage 层才报错，延迟错误暴露。不破坏正确性，但用户体验不佳（本应一次性返回"表不存在"）。 |
| **验证** | `grep -rn "execute_begin" src/` — 调用方包括 `route_operation`(dispatch.rs:272)、`execute_saga`、`execute_pipeline` 等。所有路径均依赖后续操作的表校验，无直接风险。 |

**建议**：若产品侧希望"表不存在"前置校验覆盖事务入口，可在 `execute_begin` 加 `verify_entity_table` 调用（代价：DDL 先建表再 BEGIN 的场景需调整顺序）。

---

## ✅ 正面发现

| 组件 | 位置 | 为什么是对的 |
|------|------|-------------|
| TTL 僵尸检测 | `transaction.rs:179-198` | `check_txn_ttl` 在 `execute_commit/rollback` 入口检查，超时事务被拒绝 commit/rollback，避免长时间持有快照/锁。 |
| 锁中毒恢复 | `transaction.rs:180-186` | `txn_start_times().read()` 失败时进入 `Err(poisoned)` 分支，`poisoned.into_inner()` 恢复数据并继续 TTL 检查，不 panic。 |
| 时间清理一致性 | `transaction.rs:89-98` + `:150-155` | commit/rollback 成功后均 `remove(txn_id)`，且锁失败时 `.map_err(...)?` 传播错误（B76 修复），避免僵尸时间残留。 |

---

## 安全扫描（12 类）

| 类别 | 状态 | 说明 |
|------|------|------|
| 1. Use-after-free | ✅ 无 | 无 unsafe |
| 2. Logic-right, Physics-wrong | ⚪ 低 | 无 |
| 3. Built-but-not-wired | ✅ 无 | 全路径存活 |
| 4. Fail-open | ⚪ 低 | execute_begin 不校验表，见 🟡-1 |
| 5. Hash collision | N/A | 无哈希 |
| 6. Fire-and-forget | ✅ 无 | 同步返回 |
| 7. TOCTOU | ⚪ 低 | txn_start_times 读写锁保护，无时间窗口 |
| 8. Resume/Checkpoint | N/A | 无状态操作 |
| 9. Comment deception | ✅ 无 | 注释与实现一致 |
| 10. Injection surface | ✅ 无 | txn_id 服务端生成，无外部输入 |
| 11. Dead code with bugs | ✅ 无 | 无死代码 |
| 12. Resource/Cache lifecycle | ✅ 无 | txn_start_times 自动清理 |

---

## 编译验证

- 本轮仅审计，未修改代码，`cargo check` 未执行。
