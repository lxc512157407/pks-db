# top-level-utils 模块审核报告（error / lock_util / metrics / ffi / main）

> 审核基线：`AUDIT-SOP.md`
> 审核日期：2026-08-07
> 审核范围：`src/error.rs` / `src/lock_util.rs` / `src/metrics.rs` / `src/ffi.rs` / `src/main.rs`
> 审核方法：逐文件精读 + grep 全链路调用核验

---

## 0. 范围与基线

### 0.1 模块职责

| 文件 | 职责 |
|------|------|
| `error.rs` | 统一错误类型 `PksError`（20 变体）+ `PksResult<T>` 别名 |
| `lock_util.rs` | `std::sync::Mutex/RwLock` 中毒恢复 + `lock_err` 统一错误映射辅助 |
| `metrics.rs` | 实例级查询指标计数器（`PksMetrics`）+ `MetricsSnapshot` |
| `ffi.rs` | C ABI Handle 模式（`pks_db_open/execute/close`）+ 遗留 `dsqp_*` 单实例 API |
| `main.rs` | CLI 入口（MCP stdio / HTTP server / Compute Node / demo） |

### 0.2 生产接线（已验证）

| 接线点 | 文件:line | 说明 |
|--------|-----------|------|
| `PksError` / `PksResult` | 全项目 | 错误类型统一出口 |
| `lock_or_recover` / `read_or_recover` / `write_or_recover` | `observer.rs:82,101,107,119,128,148,174,179,192,202,211,218,224,230` / `cdc.rs:191` / `dispatch_guard.rs:179` / `tokenizer/adaptive.rs:96-163` | 生产路径使用 |
| `pks_db_execute` / `pks_db_open` / `pks_db_close` | `lib.rs:130-212` + FFI 测试 | C ABI 入口 |
| `store_result` | `lib.rs:142,150` | 遗留 `dsqp_execute` 写结果缓冲 |
| `serve_http` | `main.rs:182,274` | HTTP server 入口 |

---

## 1. 保留勿动（已验证正确）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|---------------------|
| `PksError` 分层设计 | `error.rs:18-118` | 协议/配置/存储/事务/安全/IO 分层清晰；`#[from]` 保留 source 链 |
| `lock_or_recover` 降级语义 | `lock_util.rs:19-24` | 数据库引擎 panic 后继续服务是合理策略 |
| `ffi::pks_db_execute` per-handle 缓冲 | `ffi.rs:119-149` | D2 修复：`HANDLE_STORAGE.get_mut(&handle)` 写本 handle 专属 `result` |
| `ffi::pks_db_close` double-free 防护 | `ffi.rs:200-213` | `storage.remove(&handle)` 第二次返回 None，安全忽略 |
| `main.rs` A-81 S-1 错误处理 | `main.rs:28-40, 211-224` | 移除 `expect`，改用 `tracing::error!` + `process::exit(1)` |

---

## 2. 必须修 (🔴)

**无。**

---

## 3. 应该修 (🟠)

**无。**

---

## 4. 可以修复 (🟡)

### 🟡-1 `PksMetrics` 是死代码（Plan 10 已替换）

**file:line**: `metrics.rs:43-102`

**现象**：全仓 grep `PksMetrics::new()` / `PksMetrics::record_query` / `metrics.snapshot()` **仅出现在 `metrics.rs` 自身和 `storage/metrics_invariant_tests.rs` 测试中**。`executor/state.rs:103` 注释明确写"Plan 10：替换基础 PksMetrics，提供百分位/健康度/日志"——增强监控系统已接管，`PksMetrics` 不再被任何 `DsqpExecutor` 持有或调用。

**验证门（反证失败，结论保留）**：
- grep `PksMetrics` 排除 tests/mod.rs → 仅 `executor/state.rs:103`（注释）
- grep `MetricsSnapshot` 排除 tests/mod.rs → 零命中

**影响面**：🟡 低。代码本身正确，但公开导出死类型给用户造成"可用"假象；占 ~70 行。

**修复方向**：
- 选项 A：删除 `metrics.rs` 及其 `lib.rs` 导出
- 选项 B：标记 `#[deprecated]` 并指向 Plan 10 增强监控

---

### 🟡-2 `lock_err` 是死代码（注释声称消除 66 处重复，实际仅测试使用）

**file:line**: `lock_util.rs:50-54`

**现象**：注释声称"消除全项目 66 处 `map_err(|e| PksError::Internal(format!(...)))` 重复"，但 grep `lock_err(` 全仓仅 `lock_util.rs` 注释 + `lock_util_tests.rs` / `lock_util_bug_hunting_tests.rs` 测试。**生产代码仍使用旧模式**（`backup_v3_sections.rs` 6 处 + `agent_memory.rs` 1 处 + `engine/config.rs` 2 处 + `executor/` 多处）。

**验证门（反证失败，结论保留）**：
- grep `lock_err(` 排除 tests/lock_util.rs → 零命中
- grep `PksError::Internal.*锁失败` → engine/config.rs:142,148 + executor/backup_v3_sections.rs:36,56,70,118,196,251 + executor/agent_memory.rs:135

**影响面**：🟡 低。`lock_err` 本身是正确的抽象，但"已替换 66 处"的注释撒谎；新代码不知道有此工具，继续用重复模式。

**修复方向**：删除误导性注释，或实际调用点替换为 `lock_err`。

---

### 🟡-3 `RESULT_BUFFER` 全局静态仍是 `dsqp_execute` 的返回路径

**file:line**: `ffi.rs:33, 142-150, 290-296`

**现象**：`pks_db_execute` 已改为 per-handle 缓冲（D2 修复），但遗留 `dsqp_execute`（lib.rs:133-153）仍走全局 `store_result` → `RESULT_BUFFER`。全局缓冲意味着：
- 同一进程内两次 `dsqp_execute` 会互相覆盖结果
- `dsqp_result_len` 返回最后一次调用的长度，与调用方 handle 不对应

注释（ffi.rs:287-289）承认"单次有效复用语义不变"，但**未标记 deprecated**，新 C 客户端可能仍用 `dsqp_*` API。

**验证门（反证失败，结论保留）**：
- grep `dsqp_execute` / `dsqp_result_len` / `dsqp_create_table` → lib.rs 定义 + ffi_tests.rs / bughunt17_ffi_boundary_tests.rs 测试
- grep `RESULT_BUFFER` → ffi.rs:33 定义 + ffi.rs:291 使用 + ttl_bridge.rs:5 注释

**影响面**：🟡 低。仅影响使用遗留 C ABI 的客户端；新 Go/Python SDK 已走 `pks_db_*` Handle API。

---

## 5. 暂不动 (⚪)

### ⚪-1 `main.rs` 计算节点模式重复构造 `GrpcNodeClient` / `ShardRouter`

**file:line**: `main.rs:148-159`

**现象**：`PksDbBuilder::memory()` 和 `PksDbBuilder::persistent(dir)` 两分支各自构造 `GrpcNodeClient::new(&runtime_cluster)` + `ShardRouter::new(...)`，代码重复。但 `if let Some(ref dir) = data_dir` 分支仅在用户传 `--data-dir` 时走 persistent，其余走 memory——两条路径语义不同（本地缓存 vs 纯无状态），重复可接受。

---

### ⚪-2 `net_guard.rs` `resolve_and_validate` 返回值在 HTTP 场景未充分利用

**file:line**: `net_guard.rs:125-171` / `call.rs:103-105`

**现象**：`resolve_and_validate` 返回 `Vec<SocketAddr>`（IP pinning），但 `call.rs:105` 只赋值给 `_safe_addrs` 后丢弃，实际连接仍由 reqwest 自行 DNS 解析。注释（call.rs:103）承认"reqwest 自行解析 DNS，无法完全 IP pin"。

这是已知限制（reqwest 不暴露连接前 hook），非 bug。

---

## 6. 系统性观察

### 6.1 `metrics.rs` 与 Plan 10 增强监控的"双轨并行"

`executor/state.rs:103` 注释说"替换基础 PksMetrics"，但 `PksMetrics` 结构体和 `MetricsSnapshot` 仍被 `pub use` 导出到 crate 根（lib.rs）。这造成：
- 外部用户 `pks_db::PksMetrics::new()` 编译通过，但计数器永远不变
- `cargo doc` 展示"实例级查询指标统计"，误导用户以为有效

建议：删除导出或标记 deprecated。

### 6.2 FFI 安全边界已加固但遗留 API 未收口

D2 修复（per-handle 缓冲）解决了并发 UAF，但 `dsqp_execute` / `dsqp_result_len` / `dsqp_create_table` 三个遗留函数仍通过 `GLOBAL_DB` + `RESULT_BUFFER` 提供服务。如果 C 客户端混用 `dsqp_init` + `pks_db_open`，`LAST_HANDLE` 会被覆盖，导致 `dsqp_result_len` 返回错误长度。

---

## 7. 优先级矩阵

| 编号 | 严重度 | 模块 | 工作量 | ROI | 依赖 |
|------|--------|------|--------|-----|------|
| 🟡-1 | 🟡 | PksMetrics 死代码 | 10 分钟 | 中 | 确认 Plan 10 完全替换 |
| 🟡-2 | 🟡 | lock_err 死代码 + 注释撒谎 | 30 分钟 | 中 | 实际替换 8+ 处调用点 |
| 🟡-3 | 🟡 | dsqp_* 遗留 API 未 deprecated | 10 分钟 | 低 | 确认无 C 客户端依赖 |

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作(具体) | 结果 |
|----------|-----------|----------------|------|
| 🟡-1 | metrics.rs:43-102 | grep PksMetrics 排除 tests/mod.rs → 仅 executor/state.rs:103 注释 | 推翻失败 → 保留 |
| 🟡-1 | executor/state.rs:103 | 阅读注释原文 "Plan 10：替换基础 PksMetrics" | 推翻失败 → 保留 |
| 🟡-2 | lock_util.rs:50-54 | grep lock_err( 排除 tests → 零命中 | 推翻失败 → 保留 |
| 🟡-2 | backup_v3_sections.rs:36,56,70... | grep PksError::Internal.*锁失败 → 8 处仍用旧模式 | 推翻失败 → 保留 |
| 🟡-3 | ffi.rs:33,142-150,290-296 | grep dsqp_execute → lib.rs:133 定义 + tests | 推翻失败 → 保留 |
| ⚪-2 | call.rs:103-105 | Read _safe_addrs 赋值后丢弃，reqwest 自行 DNS | 保留（不修） |
