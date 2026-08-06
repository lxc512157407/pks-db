# AUDIT-REPORT: src/executor/dispatch_guard.rs

## 范围与基线

| 项目 | 内容 |
|---|---|
| 模块 | `src/executor/dispatch_guard.rs` |
| 文件 | `dispatch_guard.rs`(234L) |
| 总行数 | 234 |
| 审计方法 | 100% 源码精读 + AUDIT-SOP 12 类 + grep 全调用点核验 |
| 调用点核验 | `check_sandbox` → dispatch.rs:56, dispatch_optimized.rs:160 / `authorize` → dispatch.rs:59 / `crypto_pre_check` → dispatch.rs:62, dispatch_optimized.rs:161 / `resolve_principal` → dispatch_guard.rs:127 — 全部存活 |

## 调用点核验

```text
check_sandbox
├── src/executor/dispatch.rs:56            (execute_dispatch 主链路)
└── src/executor/dispatch_optimized.rs:160 (并行优化路径)

authorize
└── src/executor/dispatch.rs:59            (execute_dispatch 主链路)

crypto_pre_check
├── src/executor/dispatch.rs:62            (execute_dispatch 主链路)
└── src/executor/dispatch_optimized.rs:161 (并行优化路径)

resolve_principal
└── src/executor/dispatch_guard.rs:127     (authorize 内部回退)
```

## 审计发现

### 🟡-1 resolve_principal 无条件信任 req.via（跨路径差异）

- **文件**: `dispatch_guard.rs:30-59`
- **代码**:
  ```rust
  fn resolve_principal(req: &DsqpRequest) -> Principal {
      let Some(id) = req.via.get("_verified_principal_id") else {
          return Principal::anonymous();
      };
      let kind = req.via.get("_verified_kind")...;
      let roles = req.via.get("_verified_roles")...;
      let tenant_id = req.via.get("_verified_tenant").cloned();
      Principal { id, kind, tenant_id, roles, enabled: true }
  }
  ```
- **问题**: `resolve_principal` 从 `req.via` 直接读取 `_verified_*` 字段构造 `Principal`，无任何签名/HMAC/来源校验。注释声称"必须由已通过 L0 认证的边界写入"，但代码层面无法区分：
  - HTTP/gRPC 边界认证后写入（可信）
  - FFI `db.execute(&req)` 直接构造（可能绕过边界）
  - `engine/mod.rs:309` 进程内构造 `DsqpRequest`（完全可信）
  - `pipeline/saga_ops.rs` 子步骤执行（内部重放）
- **AUDIT-SOP 归类**: Logic-right, Physics-wrong（假设所有路径都经过边界认证，但 FFI 和内部路径不经过）
- **影响**: 若 FFI 调用方构造 `req.via` 并填入 `_verified_principal_id: "root"` / `_verified_roles: "super_admin"`，可伪造任意身份绕过 RBAC。`authorize` 对 FFI 路径不感知 `via` 来源。
- **建议**: 在 `DsqpRequest` 中增加 `auth_source: Option<AuthSource>` 枚举（BoundaryHttp / BoundaryGrpc / Ffi / Internal），`resolve_principal` 仅接受 `BoundaryHttp/BoundaryGrpc`；FFI 路径显式标注 `Internal` 并赋予最小权限；或在 FFI 层清空 `_verified_*` 字段

### 🟡-2 sm3_integrity_hash 仅哈希表名而非数据

- **文件**: `dispatch_guard.rs:169-185`
- **代码**:
  ```rust
  fn sm3_integrity_hash(&self, req: &DsqpRequest) {
      let guard = match self.crypto_guard.lock() { ... };
      if let Some(ref crypto) in *guard {
          let hash = crypto.hash_data(req.table.as_bytes());
          *crate::lock_util::write_or_recover(&self.last_integrity_hash) = hash;
      }
  }
  ```
- **问题**: 注释声称"SM3 数据完整性哈希（Insert/Update）——这是数据完整性用途"，但实现仅对 `req.table.as_bytes()`（表名字节串）计算哈希。Insert 的 `req.data` 和 Update 的 `req.filters + patch` 均不参与哈希。
- **AUDIT-SOP 归类**: Comment deception（注释声称数据完整性但实际是表名哈希）
- **影响**: `last_integrity_hash()` 返回的值不能检测数据篡改。若攻击者修改内存中的 `req.data` 后调用 Insert，SM3 哈希值不变，完整性校验形同虚设。
- **建议**: 若意图是"表级操作指纹"，重命名为 `sm3_table_touch_hash` 并更新注释；若意图是"数据完整性"，改为 `crypto.hash_data(serialize(&req.data))` 或 `crypto.hash_data(serialize(req.filters + patch))`

### 🟡-3 _verified_kind 非法值静默降级为 User

- **文件**: `dispatch_guard.rs:36-45`
- **代码**:
  ```rust
  let kind = req.via.get("_verified_kind")
      .and_then(|s| match s.as_str() {
          "user" => Some(PrincipalKind::User),
          "service" => Some(PrincipalKind::ServiceAccount),
          "agent" => Some(PrincipalKind::Agent),
          "node" => Some(PrincipalKind::Node),
          _ => None,
      })
      .unwrap_or(PrincipalKind::User);
  ```
- **问题**: `_verified_kind` 为非法字符串（如 `"admin"`、`"root"`、`"superuser"`）时，`match` 返回 `None`，`unwrap_or` 降级为 `PrincipalKind::User`。
- **AUDIT-SOP 归类**: Fail-open（非法输入静默降级而非拒绝）
- **影响**: 若边界认证逻辑变更产生新的 kind 值（如 `"api_key"`），授权器将其视为普通 `User`，可能错误拒绝（若 User 无权限）或错误放行（若 User 有通用读权限）。
- **建议**: 增加 `tracing::warn!` 记录降级事件；或改为 `match` 返回 `Result`，未知 kind 触发 `Principal::anonymous()` 让授权器决定

### 🟡-4 authorize 不感知 Pipeline/Saga 子操作

- **文件**: `dispatch_guard.rs:120-147`
- **代码**:
  ```rust
  let ctx = crate::auth::AuthorizationContext {
      operation: req.operation.clone(),  // 顶层操作
      table: req.table.clone(),
  };
  match authorizer.authorize(&principal, &ctx)? { ... }
  ```
- **问题**: Pipeline/Saga 执行时，`pipeline_serial.rs`/`saga_ops.rs` 内部会生成子请求（如 `Select → Insert → Update`）并递归调用 `self.execute()`。每个子请求都会经过 `authorize`，但授权上下文仅包含**子操作**和**子表**，不包含**父 Pipeline/Saga 的意图**。
- **AUDIT-SOP 归类**: Logic-right, Physics-wrong（单步授权正确但多步事务语义缺失）
- **影响**: 用户可能被授权执行 Pipeline（如"数据迁移"），但 Pipeline 内的 `DropTable` 子步骤如果用户无 DropTable 权限会被拒绝。反之，用户可能绕过"仅允许 SELECT"的限制，通过 Pipeline 嵌套实现 UPDATE。
- **建议**: 在 `AuthorizationContext` 中增加 `parent_operation: Option<DsqpOperation>` 和 `pipeline_id: Option<String>`，授权器可据此实现事务级策略；或 Pipeline 执行前进行整体授权，子步骤继承父权限

## 安全扫描（12 类）

| 类别 | 状态 | 说明 |
|---|---|---|
| 1. Use-after-free | ✅ 无 | 无 unsafe / 裸指针；Mutex poisoning 已恢复 |
| 2. Logic-right, Physics-wrong | 🟡 🟡-2 | SM3 注释声称数据完整性但仅哈希表名 |
| 3. Built-but-not-wired | ✅ 无 | check_sandbox/authorize/crypto_pre_check 均接入 dispatch |
| 4. Fail-open | 🟡 🟡-3 | _verified_kind 非法值降级为 User |
| 5. Hash collision | ✅ 无 | SM3 为加密哈希 |
| 6. Fire-and-forget | ✅ 无 | sm3_integrity_hash 同步执行 |
| 7. TOCTOU | ✅ 无 | 授权在路由前完成，无时间窗口 |
| 8. Resume/Checkpoint | N/A | 无状态操作 |
| 9. Comment deception | 🟡 🟡-2 | sm3 注释与实现不符 |
| 10. Injection surface | 🟡 🟡-1 | req.via 伪造 Principal 绕过 RBAC |
| 11. Dead code with bugs | ✅ 无 | 所有方法均被 dispatch 调用 |
| 12. Resource/Cache lifecycle | ✅ 无 | last_integrity_hash 使用 write_or_recover |

## 结论

`dispatch_guard.rs` 是 pks-db 的授权中枢，整体架构合理（L0 边界认证 → via 传递 → authorize 决策）。核心风险是 **via 跨路径信任差异**（🟡-1）——FFI 和内部路径可伪造 `_verified_*` 字段，使 RBAC 形同虚设。`sm3_integrity_hash` 的注释/实现不匹配（🟡-2）是第二优先级问题。`_verified_kind` 降级（🟡-3）和 Pipeline 子操作授权（🟡-4）属于边界行为细化。

**建议修复优先级**: 🟡-1 > 🟡-2 > 🟡-3 > 🟡-4
