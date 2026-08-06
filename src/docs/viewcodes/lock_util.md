# lock_util 模块审核报告  2026-08-06  审核者: human  基线 commit: master

## 0. 范围与基线
- **审了**：`src/lock_util.rs`（55 行）— std::sync Mutex/RwLock 中毒恢复工具
- **没审**：parking_lot 锁（不中毒，不适用本模块）
- **基线**：master @ 2a0f4de6
- **核验方式**：逐行精读 + grep `lock_or_recover` / `read_or_recover` / `write_or_recover` / `lock_err` 确认使用点

## 1. 保留勿动

| 组件 | file:line | 为什么是对的,不要动 |
|------|-----------|---------------------|
| lock_or_recover 语义 | `lock_util.rs:19-24` | MutexGuard::into_inner() 是 std 推荐的中毒恢复模式，正确 |
| read_or_recover / write_or_recover | `lock_util.rs:27-40` | RwLock 同理，into_inner() 丢弃中毒标记返回内部 guard |
| lock_err | `lock_util.rs:50-54` | 消除 66 处重复 map_err（注释声称），统一错误上下文 |

## 2. 必须修（🔴）

**无。**

## 3. 应该修（🟠）

### 🟠-1 — 降级恢复忽略数据可能不一致

**位置**：`lock_util.rs:20-23`

```rust
lock.lock().unwrap_or_else(|poisoned| {
    tracing::error!("Mutex 中毒...");
    poisoned.into_inner()
})
```

**缺陷**：into_inner() 返回 guard，但 underlying data 可能因持有锁线程 panic 而处于不一致状态。后续读者看到的是**脏数据**。

| 反证 | 结论 |
|------|------|
| 数据库引擎应尽可能保持可用 | 正确，但前提是 data 一致。若 poisoning 发生在写操作中途，脏读可能导致 cascading 错误 |
| report 13 已指出 monitoring/metrics.rs 三个 .unwrap() | 本工具提供标准修复路径，但调用方需自行决定是否 fail-loud |

**修复方向**：对关键数据结构（如 table_generations、txn_journal）提供 `lock_or_recover_and_validate` 变体，恢复后校验 invariants。

## 4. 可以修（🟡）/ 暂不动（⚪）

| ID | 位置 | 说明 |
|----|------|------|
| 🟡-1 | `lock_util.rs:50-54` | `lock_err` 返回 `PksError::Internal`，但 poisoning 恢复路径用 `tracing::error` + `into_inner` 不经过 lock_err — 两套错误风格并存 |
| 🟡-2 | `lock_util.rs:1-11` | 文档说"统一处理"但只覆盖 std::sync，不覆盖 parking_lot（项目大量使用 parking_lot） |

## 5. 系统性观察

- 项目混合使用 `std::sync::{Mutex, RwLock}` 和 `parking_lot::{Mutex, RwLock}`。parking_lot 不中毒，无需本工具；std::sync 的 poisoning 是真实风险。
- grep `map_err(lock_err` → 实际调用点数量待核验（注释声称 66 处，但 cargo check 后可能少于声称）。

## 6. 优先级矩阵

| # | 严重度 | 问题 | 工作量 | ROI |
|---|--------|------|--------|-----|
| 🟠-1 | 🟠 | poisoning 恢复后数据可能脏 | 需按 data structure 逐案评估 | 中 |

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作(具体) | 结果 |
|----------|-----------|----------------|------|
| 🟠-1 | `lock_util.rs:20-23` | 构造场景：写 txn_journal 中途 panic → into_inner() 返回半写 journal → recover_pending_txns 读到损坏 JSON | 推翻失败 → 保留 |
