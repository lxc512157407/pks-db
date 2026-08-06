# error 模块审核报告  2026-08-06  审核者: agent  基线 commit: master

## 0. 范围与基线

**审了什么**：`src/error.rs` 全文件（121 行）+ 跨模块调用链（`from_error` 调用点、各变体构造点、`net_guard` 调用方）+ 协议映射 `src/protocol/response.rs:177-188` / `src/protocol/response_error_code.rs`。
**没审什么**：未审计所有 `map_err(|e| PksError::Xxx(format!(...)))` 的语义正确性（数量太大，属系统性观察）。
**核验方式**：逐行 Read error.rs + grep 全仓变体引用 + 反证尝试（自审自证伪）。

---

## 1. 保留勿动（经典组件）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|---------------------|
| `#[from]` 链式变体设计 | `error.rs:37-50, 99-109` | `ConfigParse` / `ConfigSerialize` / `Postcard` / `Json` / `Io` 使用 `#[from]` 保留完整 source 链，符合铁律 19。`config_boundary_tests.rs:38-45` 已通过 source 链不断裂验证。 |
| `PksResult<T>` 类型别名 | `error.rs:120` | 全项目统一的错误返回类型，无问题。 |
| `TypeMismatch` 命名字段结构体 | `error.rs:62-67` | 用 `{field, expected, actual}` 而非扁平 String，Display 模板清晰且字段不可混序。虽当前无生产构造点，但类型设计本身正确。 |

---

## 2. 必须修 (🔴)

无。所有发现均为 🟠 及以下级别。最高严重度为 🟠（错误码映射缺失 + poisoned lock 静默吞错），均不造成数据丢失/可利用安全漏洞。

---

## 3. 应该修 (🟠)

### 🟠-1: `DsqpResponse::from_error` 仅映射 4 个变体，其余全部降级为 `ENGINE_ERROR`

**【现象】** `protocol/response.rs:179-185`:
```rust
let code = match e {
    PksError::TableNotFound(_) => DsqpErrorCode::TableNotFound,
    PksError::PermissionDenied(_) => DsqpErrorCode::ActionNotAllowed,
    PksError::InvalidOperation(_) => DsqpErrorCode::OperationNotSupported,
    PksError::ValidationError(_) => DsqpErrorCode::InvalidRequest,
    _ => DsqpErrorCode::EngineError,
};
```

**【根因】** 变体枚举共 20 个，仅 4 个有协议码映射。其余 16 个（含 `CapacityExceeded`、`TransactionError`、`Internal`、`CryptoError`、`StorageError` 等）全部走 `_ => EngineError` 兜底。

**【验证门已过（反证尝试）】**

| 变体 | 生产构造点 | 是否可达 `from_error` | 结论 |
|------|-----------|----------------------|------|
| `CapacityExceeded` | `executor/backup_ops.rs:195-198`、`executor/backup_helpers.rs:111-254` | **不可达** — backup 路径构造 `DsqpResponse` 时未使用 `from_error`（grep `from_error` 全仓仅 `select.rs:222` + 测试） | **推翻成功**：当前 backup 不走 `from_error`，实际不会降级为 ENGINE_ERROR |
| `TransactionError` | `distributed/two_phase.rs:413` | **不可达** — 同上，仅 `select.rs:222` 调用 `from_error` | **推翻成功** |
| `StorageError` | `datafusion/copy_engine.rs` 等 20+ 处 | **不可达** — copy/migration 路径均自行构造 `DsqpResponse` 或向上传播 | **推翻成功** |
| `Internal` | `distributed/remote_backend.rs` 等 30+ 处 | **不可达** — 同上 | **推翻成功** |

**反证结论**：虽然映射表看起来严重缺失，但当前生产代码中 `from_error` 实际只被 `select.rs:222` 使用。`select.rs` 的错误分支主要为 `TableNotFound` / `PermissionDenied` / `InvalidOperation` / `ValidationError`，这 4 个恰好全部在映射表中。因此 **当前实际影响为 0**。

**【影响面】** 理论上有 16 个变体映射缺失，但当前 `from_error` 唯一生产调用点 `select.rs:222` 只触发已映射的 4 个变体。若未来新增 executor 路径使用 `from_error`，将继承此缺陷。

**【修复方向】** 补全映射表，至少覆盖：`CapacityExceeded` → `CAPACITY_EXCEEDED`、`TransactionError` → `TRANSACTION_TIMEOUT`/`TRANSACTION_CONFLICT`（需区分）、`Internal` → `INTERNAL_ERROR`、`CryptoError` → `ENGINE_ERROR`、`DatabaseError` → `ENGINE_ERROR`。或改用 derive macro 自动映射。

**【工作量】** 小（10-15 行 match 分支）。

**【副作用】** 无。仅影响客户端看到的错误码，不改变内部错误传播。

---

### 🟠-2: `PksError` 缺少 `SsrfBlocked` 变体，SSRF 拒绝被编码为 `INVALID_REQUEST`

**【现象】** `net_guard.rs:253-256`、`:263-267`、`:281-284` 等返回 `PksError::ValidationError`。但 `protocol/response_error_code.rs` 定义了 `DsqpErrorCode::SsrfBlocked`（line 30），`from_error` 不匹配 `SsrfBlocked`，`PksError` 也没有该变体。

**【根因】** SSRF 拦截语义上属于"安全策略拒绝"，与"请求格式无效"（INVALID_REQUEST）不同。但 `net_guard.rs` 只能返回 `ValidationError`，走 `from_error` 后映射到 `INVALID_REQUEST`。

**【验证门已过（反证尝试）】**

- 反证：是否有其他路径将 SSRF 拦截映射到 `SsrfBlocked`？
- grep `SsrfBlocked` 全仓，仅 `protocol/` 和 `storage/` 的测试文件使用，**无任何生产代码返回 `SsrfBlocked`**。
- `mcp/admin/import.rs:225-229` 在 `validate_db_host` 失败时直接构造 HTTP 400 响应，不经过 `from_error`，所以 **MCP import 路径当前不受影响**。
- 但 `DsqpRequest` 路径（如外部表注册）若触发 `validate_db_host` 失败，向上传播为 `ValidationError`，经 `from_error` 映射为 `INVALID_REQUEST`。

**结论**：反证失败。SSRF 拦截确实被编码为 `INVALID_REQUEST`，语义丢失。但当前 MCP 路径绕过 `from_error`，实际影响限于 DSQP 协议路径。

**【影响面】** 中。DSQP 客户端收到 `INVALID_REQUEST` 无法区分"请求写错了"和"被 SSRF 策略拦截"。但当前 `from_error` 调用点稀少，实际触发概率低。

**【修复方向】** 添加 `PksError::SsrfBlocked(String)` 变体，在 `net_guard.rs` 使用之，并在 `from_error` 中映射到 `DsqpErrorCode::SsrfBlocked`。

**【工作量】** 小（5-10 行）。

**【副作用】** 无。新增变体不影响现有 match（有 `_` 兜底）。

---

### 🟠-3: `RoleRegistry`  poisoned lock 静默吞错，RBAC 状态可能不一致

**【现象】** `auth/rbac.rs:413-415`（register）、`:441-448`（create_role）、`:459-463`（drop_role）、`:474-489`（grant_permission）、`:499-505`（revoke_permission）全部使用 `if let Ok(mut roles) = self.roles.write()` 模式。若 `RwLock` 被 poison（前一个线程 panic 时持有写锁），后续所有写操作静默跳过。

**【根因】** `RwLock::write()` 返回 `PoisonError<RwLockWriteGuard<'_, T>>`。`if let Ok(...)` 模式在 poisoned 时跳过整个 if 块，函数返回 `Ok(())`（对 `create_role`/`drop_role` 等）或静默不增删权限（对 `grant_permission`）。

**【验证门已过（反证尝试）】**

- 反证：`lock_util.rs:36` 有标准 recovery 模式 `unwrap_or_else(|poisoned| poisoned.into_inner())`，是否被 `rbac.rs` 使用？
- grep `lock_util` in `rbac.rs` → **无引用**。`rbac.rs` 独立处理锁，未复用 `lock_util.rs` 的 recovery 模式。
- 反证：`RwLockWriteError` 是否可能发生？`RoleRegistry` 的 `roles` 是 `RwLock<HashMap>`，写操作仅在 `register/create_role/drop_role/grant_permission/revoke_permission` 时发生。这些方法在 WAL apply / HTTP handler 调用路径上，若任一线程在持有锁时 panic（如 `tracing::debug!` 极罕见 panic），锁即被 poison。
- 反证：`get()/len()` 使用 `read().ok()` / `unwrap_or(0)`， poisoned 时返回空/0，调用方无法区分"真的空"和"锁中毒"。

**结论**：反证失败。`rbac.rs` 确实在 poisoned 时静默返回成功，RBAC 状态机可能停留在不一致状态（如 create_role 实际未写入，但返回 Ok）。

**【影响面】** 中。需要"持有锁的线程 panic"+"后续有写操作"同时发生。panic 后下游请求若依赖该角色会得到错误结果（权限检查基于过期的 in-memory 状态）。

**【修复方向】** 
- 对写操作使用 `lock_util.rs` 的 `write_or_recover` 模式，或
- 在 `if let Ok(mut roles)` 的 else 分支记录错误日志并恢复（`poisoned.into_inner()`）。

**【工作量】** 中（5 个方法 x 2 行改动）。

**【副作用】** 无。恢复 poisoned 锁不会丢失数据，仅继续未完成的操作。

---

## 4. 可以修 (🟡) / 暂不动 (⚪)

### 🟡-1: `IoError(String)` / `JsonError(String)` 与 `#[from]` 变体并存，caller 不统一

`error.rs:95-109` 同时定义了 `IoError(String)` + `Io(#[from] std::io::Error)`、`JsonError(String)` + `Json(#[from] serde_json::Error)`。按铁律 19，带 source 链的应使用 `#[from]`，但大量 caller 使用 `IoError(format!("... {}", e))` 拍平错误链（如 `entity_persist.rs:49-53`、`graph_store/persist.rs:72-104` 等 30+ 处）。

**影响**：`source()` 链断裂，调试时丢失底层 `std::io::Error` 的 `kind()` / `raw_os_error()`。
**修复方向**：逐步将 `map_err(|e| PksError::IoError(format!("ctx: {}", e)))` 改为直接 `?`（依赖 `#[from]`），或用 `map_err(|e| PksError::IoError(e).context("ctx"))` 需新增 context 支持。

### 🟡-2: `TableDefinitionError` / `DatabaseError` / `TransactionError` / `PluginError` 无 `#[from]` 且无生产构造

`error.rs:60-85` 定义，但 grep 显示：
- `TableDefinitionError`：仅 `error.rs` 自身 + 测试引用，**无生产构造点**。
- `DatabaseError`：`engine/mod.rs:640,769` 使用，有生产构造。
- `TransactionError`：`distributed/two_phase.rs:413` 使用，有生产构造。
- `PluginError`：`engine/builder.rs:680` 使用，有生产构造。

`TableDefinitionError` 为死变体（类别 1），但 `entity_def.rs` 的 schema 校验错误实际用 `FieldNotFound` 而非 `TableDefinitionError`。不紧急，可后续补充表级校验时使用。

### 🟡-3: `InvalidFilter` 变体有协议码但无生产构造

`PksError::InvalidFilter`（`error.rs:28`）+ `DsqpErrorCode::InvalidFilter` 均存在，但全仓 grep 仅测试引用。过滤器解析失败时实际用 `ValidationError` 或 `StorageError`。语义上有区分价值（"语法错误" vs "语义无效"），但当前无客户端依赖，不急。

### ⚪-4: `NotImplemented` 默认实现正确

`storage/core.rs:38-53`、`plugin/index.rs:71-106` 用 `NotImplemented` 作为 trait 默认实现，设计合理。调用方必须显式覆盖，否则返回明确错误。不改。

---

## 5. 系统性观察（上帝视角）

### 5.1 `from_error` 是唯一的协议映射瓶颈

全仓库仅 `DsqpResponse::from_error`（`protocol/response.rs:177`）一个 `PksError → DsqpErrorCode` 映射点。但大量 executor 路径（`copy_engine`、`migration_executor`、`verification`、`backup_ops` 等）自行构造 `DsqpResponse` 或使用 `err_simple` + 手写 `error_code`，绕过统一映射。这导致：

- 新增 executor 路径容易忘记映射新变体（🟠-1 的根源）。
- `select.rs:222` 是唯一走 `from_error` 的生产代码，其他路径的 error_code 映射是零散的 `DsqpErrorCode::TableNotFound` / `ActionNotAllowed` 硬编码。

**建议**：将 `from_error` 推广为唯一入口，或至少用 exhaustive match 编译期检查覆盖所有变体。

### 5.2 String 变体 vs `#[from]` 变体并存是设计正确但使用失范

铁律 19 的设计意图清晰：`#[from]` 保留链，String 用于叶子。但 caller 侧普遍使用 `IoError(format!("ctx: {}", e))` 而非 `?` + `#[from]`，导致 String 变体成为"拍平错误链"的快捷方式，违背设计初衷。这不是 error.rs 本身的 bug，而是使用规范的缺失。

### 5.3 Poisoned lock 处理哲学分裂

`lock_util.rs` 提供 `write_or_recover/read_or_recover`（`lock_util.rs:20-36`），但 `auth/rbac.rs` 不用，自行 `if let Ok` 吞错。类似模式可能存在于其他 `RwLock` 使用者。建议 grep 全仓 `if let Ok.*write()` + `RwLock` 确认是否有同类问题。

---

## 6. 优先级矩阵

| 编号 | 结论 | 级别 | 影响面 | 工作量 | ROI | 依赖 |
|------|------|------|--------|--------|-----|------|
| 🟠-1 | `from_error` 映射表补全 | 🟠 | 理论 16 变体，实际当前 0（仅 select.rs 走 from_error） | 小 | 中（预防性） | 无 |
| 🟠-2 | 新增 `PksError::SsrfBlocked` 并映射 | 🟠 | DSQP 协议路径；MCP 路径绕过 | 小 | 中 | 无 |
| 🟠-3 | `rbac.rs` poisoned lock 恢复 | 🟠 | 需 panic + 写操作同时发生 | 中 | 中 | 无 |
| 🟡-1 | 统一 `IoError`/`JsonError` 为 `#[from]` 用法 | 🟡 | 调试体验 | 大 | 低 | 无 |
| 🟡-2 | `TableDefinitionError` 死变体 | 🟡 | 无 | 小 | 低 | 无 |
| 🟡-3 | `InvalidFilter` 生产接入 | 🟡 | 无 | 小 | 低 | 无 |

---

## 附:反证尝试记录

| 结论编号 | file:line | 反证动作(具体) | 结果 |
|----------|-----------|----------------|------|
| 🟠-1 | `protocol/response.rs:179-185` | grep `from_error` 全仓仅 `select.rs:222` + 测试；grep `CapacityExceeded` 仅在 `backup_ops.rs:195, backup_helpers.rs:111-254`；backup 路径 grep `DsqpResponse::err_simple` 确认自行构造响应 | **推翻成功**：当前 `CapacityExceeded`/`TransactionError`/`StorageError`/`Internal` 均不经过 `from_error`，实际映射表完整覆盖了唯一生产调用点 select.rs |
| 🟠-2 | `net_guard.rs:253, mcp/admin/import.rs:225` | grep `SsrfBlocked` 全仓仅 `protocol/` + `storage/` 测试；`mcp/admin/import.rs:225-229` 直接 `if let Err(e) = validate_db_host` 构造 HTTP 400，不走 `from_error`；但 DSQP 路径（外部表注册）向上传播为 `ValidationError` 后经 `from_error` 映射为 `INVALID_REQUEST` | **推翻失败**：SSRF 拦截确实被编码为 INVALID_REQUEST，语义丢失 |
| 🟠-3 | `auth/rbac.rs:413-425, lock_util.rs:20-36` | grep `lock_util` in `rbac.rs` → 无引用；`if let Ok(mut roles) = self.roles.write()` 在 poisoned 时跳过整个 if 块并返回 `Ok(())`；`get()/len()` 用 `read().ok()/unwrap_or(0)` poisoned 时返回空 | **推翻失败**：rbac.rs 确实在 poisoned 时静默返回成功，与 lock_util.rs 的 recovery 模式分裂 |
