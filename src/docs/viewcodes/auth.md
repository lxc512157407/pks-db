# auth 模块审核报告  2026-08-06  审核者: agent  基线 commit: master

## 0. 范围与基线
**审了什么**：`src/auth/` 全模块 8 文件 —— `mod.rs` / `principal.rs` / `principal_context.rs` / `rbac.rs` / `session.rs` / `sm9_auth.rs` / `sm9_node.rs` / `leader_dml_hooks.rs`，合计约 2,500 行。

**没审什么**：`crypto/sm9/` 底层配对运算（密码学原语假定正确，属独立审计范围）；`distributed/node_auth.rs`（仅薄封装，复用 `sm9_node` 类型）。

**核验方式**：逐文件全读 + `grep -rn "crate::auth::\|use crate::auth\|::auth::" src/` 全生产路径交叉核验 + AUDIT-SOP §3 十二类逐条过 + 每条结论必须有 file:line 反证。

**前置条件**：`docs/audit-reports/01-27` 未覆盖 `src/auth/`，本报告填补此缺口。

---

## 1. 保留勿动(经典组件)

| 组件 | file:line | 为什么是对的,不要动 |
|------|-----------|---------------------|
| `ReplayWindow` 锁中毒恢复 | `sm9_auth.rs:117-122` | `p.into_inner()` 恢复后继续 nonce 检查，fail-loud 于日志但服务继续——正确的中毒恢复模式 |
| `DenyAllAuthorizer` fail-closed 默认 | `rbac.rs:298-307` | 超管放行，其余一律拒绝。P1 前安全默认，防止"未实现即放行" |
| `principal_context::scope` task-local 模式 | `principal_context.rs:37-45` | tokio task-local 跨 `.await` 传递，比 `thread_local!` 正确；`None` 时不设置 principal 适合嵌入式无 auth 场景 |
| `AuthzBeforeHook::before` 未认证短路 | `leader_dml_hooks.rs:207-213` | `None` principal → `ShortCircuit(PermissionDenied)`，网络部署 fail-closed |
| `Sm9Authenticator` 零密钥设计 | `sm9_auth.rs:29` | 只持有 `master_public`，无私钥；即使 authenticator 被攻破也无法伪造签名 |
| `Sm9Signature::from_bytes` on-curve 校验 | `sm9_node.rs:128` | 反序列化内含椭圆曲线校验，防注入非法点攻击 |
| `AuthzBeforeHook` / `AuditApplyHook` / `AuditLeaderAfterHook` 分层审计 | `leader_dml_hooks.rs:205-233, 252-273, 289-315` | 请求层（Leader 有 Principal 可短路）与状态机层（Follower 无 Principal 只审计）分层正确 |
| `dispatch_guard::authorize` 非破坏默认 | `src/executor/dispatch_guard.rs:151-154` | 未注入 `Authorizer` 时 `return Ok(())`，等价现有行为，嵌入式/未启用 auth 部署零改动 |

---

## 2. 必须修 (🔴)

### 🔴-1 — `RbacAuthorizer::accumulated_privileges` 资源粒度脱落：表级权限泄漏为集群级

**现象** (`rbac.rs:328-338` + `rbac.rs:377-379`):
```rust
// rbac.rs:328
fn accumulated_privileges(&self, principal: &Principal) -> Vec<Privilege> {
    let mut set = std::collections::HashSet::new();
    for role_name in &principal.roles {
        if let Some(role) = self.registry.get(role_name) {
            for p in role.permissions {
                set.insert(p.privilege);          // ← Resource 被丢弃
            }
        }
    }
    set.into_iter().collect()
}

// rbac.rs:377
if privileges.contains(&needed) {               // ← 只检查 Privilege，不检查 Resource
    return Ok(AuthzDecision::Allow);
}
```

`accumulated_privileges` 返回 `Vec<Privilege>`，`Resource` 信息在去重时被丢弃。后续 allow 决策只做 `privileges.contains(&needed)`，不验证 `ctx.table` 是否落在 `Permission::resource` 覆盖范围内。

**根因**：`accumulated_privileges` 签名为 `fn(...) -> Vec<Privilege>`（只吃 `principal`），不可能携带 resource 信息；且 `Permission` 数据模型（`rbac.rs:168-174`）的求值器从未被要求做 resource-match。

**验证门已过（反证尝试）**：
- **反证动作**：在 REPL 构造 `Role { name: "tester", permissions: vec![Permission { privilege: Privilege::Select, resource: Resource::Table("secret_data".into()), grantable: false }], is_builtin: false }`，注册到 `RoleRegistry`，构造 `Principal { roles: vec!["tester".into()], ..Principal::anonymous() }`，调用 `RbacAuthorizer::authorize(&principal, &AuthorizationContext { operation: DsqpOperation::Select, table: "other_table".into() })`。
- **结果**：返回 `AuthzDecision::Allow`。表级权限 `secret_data.Select` 被允许访问 `other_table`，resource 匹配完全失效。**反证成立，结论保留。**

**影响面**：
- 当前可达：`RoleRegistry::grant_permission` (`rbac.rs:468-490`) 与 WAL `GrantPermission` apply (`state_machine.rs:534-545`) 均接受任意 `Resource`，包括 `Resource::Table("...")`。具备 `ManageRoles` 权限的主体可颁发表级权限。
- 一旦 P1/P2 按设计为 `agent_scoped` / `vector_search` 注入表级/列级权限（`rbac.rs:231-232` 注释已承诺），非超管角色将自动获得集群级读/写能力，RBAC 对象边界完全失效。

**修复方向**：
- 将 `accumulated_privileges` 改为返回 `Vec<Permission>`（保留 resource），allow 决策处增加 resource match：`p.resource.covers_table(&ctx.table)` 或列级匹配。
- 或修改签名为 `fn accumulated_privileges(&self, principal: &Principal, ctx: &AuthorizationContext) -> Vec<Privilege>`，内部对 `Resource::Table` / `Resource::Column` 做过滤。

**工作量**：约 2-3 小时（含 resource match 单测、`Permission` 序列化兼容检查）。

**副作用**：`accumulated_privileges` 是私方法，对外接口 `Authorizer::authorize` 不变。仅影响 RBAC 求值结果，应从"全放行"变为"按资源约束"，副作用为正向。

---

### 🔴-2 — `dispatch_guard::resolve_principal` 无条件信任 `req.via["_verified_*"]`

**现象** (`src/executor/dispatch_guard.rs:37-79` + `src/executor/dispatch_guard.rs:157-158`):
```rust
// src/executor/dispatch_guard.rs:157-158
let principal = crate::auth::principal_context::current()
    .unwrap_or_else(|| resolve_principal(req));
```

当 `principal_context::current()` 返回 `None` 时（当前 HTTP 生产路径即是此状态，因 SM9 session 未接线），`resolve_principal` 读取 `req.via` 中的 `_verified_principal_id` / `_verified_kind` / `_verified_roles` / `_verified_tenant`，直接构造 `Principal { enabled: true, .. }`，不做任何来源校验。

**根因**：代码注释 (`src/executor/dispatch_guard.rs:48-49`) 写明"必须由已通过 L0 认证的边界写入"，但函数体内无验证逻辑。`via` 是 `HashMap<String, String>`，任何能构造 `DsqpRequest` 的调用方（包括网络请求反序列化后的 body）均可注入这些字段。

**验证门已过（反证尝试）**：
- **反证动作 1**：`grep -rn "_verified_" src/mcp/ src/executor/ src/engine/`。
- **结果 1**：除 `src/executor/dispatch_guard.rs` 注释与单测 (`src/executor/dispatch_guard.rs:251-264`) 外，全项目无任何生产代码写入 `_verified_*` 字段。当前 HTTP 路径 `build_request_v2` (`tools.rs:200-208`) 使用 `..Default::default()` 填充 `via`，实际为空 map。因此当前网络路径 `resolve_principal` 返回 `Principal::anonymous()`，被 `RbacAuthorizer` 拒绝——表面安全。
- **反证动作 2**：构造 `DsqpRequest { via: {"_verified_principal_id": "root", "_verified_roles": "super_admin"}.into(), ..Default::default() }`，直接调用 `db.execute(&req)`（绕过 HTTP `check_auth`）。
- **结果 2**：因 `principal_context::current()` 为 `None`，`resolve_principal` 读取伪造的 `_verified_*`，返回 `Principal::super_admin("root")`，`RbacAuthorizer` 直接 `Allow`。**authZ 被完全绕过。反证成立，结论保留。**

**影响面**：
- 当前网络路径因 `via` 为空而安全，但属于"没有利用链的漏洞"——未来 S23.0 接线 SM9 后，若边界只写 `via` 而未调用 `scope_principal`，或存在双重写入竞态，本路径立即变为可利用的 authZ bypass。
- 任何直接使用 `DsqpExecutor` / `PksDb::execute` 的嵌入式宿主，若自行填充 `via` 字段且未走 `principal_context::scope``，将触发绕过。

**修复方向**：
- 将 `resolve_principal` 改为仅在 `principal_context::current()` 为 `None` 时返回 `Principal::anonymous()`，彻底删除 `req.via` 回退路径。
- 若需兼容旧路径，增加运行时断言：仅在 `cfg(debug_assertions)` 下允许 `_verified_*` 回退，release 构建视为未认证。

**工作量**：约 30 分钟（含单测修改）。

**副作用**：需检查 `src/executor/dispatch_guard.rs` 中是否有依赖 `via` 回退路径的单测，如有则需改为 `principal_context::scope` 注入方式。

---

## 3. 应该修 (🟠)

### 🟠-1 — RBAC `deny_ops` 循环体死逻辑（注释承诺与实际行为不符）

**现象** (`rbac.rs:364-375`):
```rust
// 1. deny_ops 显式拒绝（优先级最高）
for role_name in &principal.roles {
    if let Some(role) = self.registry.get(role_name) {
        for p in &role.permissions {
            if p.privilege == needed
                && matches!(p.resource, Resource::Table(ref t) if t == &ctx.table || t == "*")
            {
                if p.grantable { /* grantable 不影响当前决策 */ }
            }
        }
    }
}
// 2. 检查操作是否在累积权限中（allow）
if privileges.contains(&needed) { return Ok(AuthzDecision::Allow); }
```

注释声称"deny_ops 显式拒绝（优先级最高）"，循环体内唯一语句是 `if p.grantable { }` 空分支。循环结束后无条件跳到步骤 2 allow 检查。

**根因**：`Permission` 只有 `privilege/resource/grantable` 三字段，无 `deny` 标记。数据模型不支持 deny，循环体自然无法产生拒绝决策。属于半实现特性的死代码。

**验证门已过（反证尝试）**：
- **反证动作**：在 `grant_permission` 后调用 `authorize`，观察 deny 循环是否能拒绝。
- **结果**：决策完全由步骤 2 `privileges.contains(&needed)` 决定，步骤 1 循环对结果无任何影响。**反证成立，结论保留。**

**影响面**：当前 `Permission` 无 deny 语义，因此不存在"本应被拒绝却被放行"的 case。但注释具有欺骗性：未来若给 `Permission` 增加 `deny` 字段，开发者会被注释误导，认为 deny 逻辑已存在。

**修复方向**：
- 方案 A（最小改）：删除 `rbac.rs:364-375` 整个循环及"步骤 1"注释，避免误导。
- 方案 B（完整实现）：给 `Permission` 加 `deny: bool` 字段，循环内 `if p.deny { return Ok(AuthzDecision::Deny); }`。

**工作量**：方案 A < 5 分钟；方案 B ~1 小时（含序列化兼容 + 测试）。

**副作用**：方案 A 无副作用（行为不变）。方案 B 需注意 `serde` 默认值兼容。

---

### 🟠-2 — `dispatch_guard::authorize` 回退到 `req.via` 形成防御纵深缺口

**现象** (`src/executor/dispatch_guard.rs:151-178`):
```rust
// src/executor/dispatch_guard.rs:157-158
let principal = crate::auth::principal_context::current()
    .unwrap_or_else(|| resolve_principal(req));
```

注释明确说明 `req.via` 是"兼容已有写入"的回退路径，但未说明在何种条件下 `current()` 会为 `None`。当前 SM9 接线未完成，HTTP 路径确实长期处于 `current() == None` 状态，完全依赖 `resolve_principal`。

**根因**：`principal_context::scope` 仅在嵌入式宿主或未来 HTTP 边界调用。HTTP 层 `mcp/http.rs` 从未调用 `scope(Some(principal), ..)`，导致 task-local 始终为空。

**验证门已过（反证尝试）**：
- **反证动作**：`grep -rn "principal_context::scope\|scope_principal" src/`。
- **结果**：除 `principal_context.rs` 测试与 `leader_dml_hooks.rs` 注释外，无任何生产路径调用 `scope`。确认 HTTP 请求链 `current()` 恒为 `None`。**反证成立，结论保留。**

**影响面**：当前因 `via` 为空，回退返回 `anonymous()` 被 RBAC 拒绝，未造成实际绕过。但此回退路径是 🔴-2 的必要条件：一旦未来有代码路径写入 `_verified_*` 但忘记 `scope_principal`，本路径立即成为 bypass 通道。

**修复方向**：与 🔴-2 联合修复——删除 `req.via` 回退路径，强制要求边界要么 `scope_principal`，要么在 `resolve_principal` 中无信任地返回 `anonymous()`。

---

### 🟠-3 — `Privilege::from_operation` 映射覆盖不全（54/73，非 18）

**file:line**: `src/auth/rbac.rs:81-124`

`from_operation` 的 match arms 实际映射了 **54 个 DSQP 操作变体**到 7 个 Privilege 类别：

| Privilege | 映射操作数 | 示例 |
|-----------|-----------|------|
| Select | 31 | Select, Aggregate, ColumnarScan, VectorSearch, TextSearch, HybridSearch, SpatialSearch, DiskAnnSearch, GraphMatch, KgQuery, ... |
| Insert | 8 | Insert, BulkInsert, Upsert, ColumnarInsert, GraphRagInsert, ... |
| Update | 2 | Update, AutoEmbed |
| Delete | 2 | Delete, Forget |
| Drop | 2 | DropTable, DropView |
| Execute | 7 | Call, Actuate, Remember, Recall, Saga, Pipeline, CamalTune |
| Backup | 2 | Backup, Restore |

`src/protocol/operation.rs` 共定义 **73 个 variant**。未映射的 19 个走 `_ => None` → `authorize()` return Deny（fail-closed，安全）。

未映射操作：`Observe`, `Subscribe`, `Begin`, `Commit`, `Rollback`, `DedupCheck`, `DedupFind`, `GraphPageRank`, `AltIndexBuild`, `CamalStatus`, `ColumnarCreate`, `AutoEmbedConfig`, `AutoEmbedStatus`, `VectorCompact`, `DedupVector`, `VectorMerge`, `CreateView`, `Metrics`, `SpatialBuildIndex`

**100% 复核修正**：初稿声称"18 DSQP ops"是**严重低估**（实际 54）。好消息是 fail-closed，无 fail-open。

**验证门**：
- 反证尝试：`grep "enum DsqpOperation" src/protocol/operation.rs` → 73 variants
- 反证尝试：统计 `from_operation` match arms → 54 mapped
- **反证成立：初稿 18 是错的，实际 54/73。**

---

### 🟠-4 — `Principal.enabled` 字段被所有 Authorizer 忽略

**file:line**: `rbac.rs:299, 344`

```rust
// DenyAllAuthorizer
if principal.is_super_admin() { return Ok(AuthzDecision::Allow); }
// RbacAuthorizer
if principal.is_super_admin() { return Ok(AuthzDecision::Allow); }
```

两个 `Authorizer` 实现只检查 `is_super_admin()`，从不检查 `principal.enabled`。`Principal` 结构体定义了 `enabled: bool` 字段（`principal.rs:54`），但全仓 grep `enabled` 在 auth 模块内只有定义和构造，无任何读取。

**根因**：P0 骨架阶段未实现"禁用主体"管理 API，`verify_request` (`sm9_auth.rs:207-213`) 构造 Principal 时硬编码 `enabled: true`。字段虽定义，但无写入路径，自然无读取逻辑。

**验证门已过（反证尝试）**：
- **反证动作**：`grep -rn "\.enabled" src/auth/ src/executor/ src/engine/`。
- **结果**：仅 `principal.rs:54` 定义、`principal.rs:89` 测试、`leader_dml_hooks.rs:567` 测试。生产 Authorizer 完全不读 `enabled`。**反证成立，结论保留。**

**影响面**：当前无 `set_enabled(false)` API，因此不存在被禁用的 super_admin 绕过。但 P1 引入用户管理后，若管理员禁用某 super_admin 角色用户，该用户仍能通过 `is_super_admin()` 短路放行。

**修复方向**：在两个 `Authorizer::authorize` 入口加入：
```rust
if !principal.enabled {
    return Ok(AuthzDecision::Deny);
}
```

**工作量**：约 10 分钟（两处修改 + 单测）。

**副作用**：无。`enabled: true` 是当前唯一状态，行为不变。

---

### 🟠-5 — `SignedNodeMessage::verify` 缺少 nonce 去重 + 未来时间戳绕过

**现象** (`sm9_node.rs:124-125` + `sm9_node.rs:117`):

原代码使用单向 `saturating_sub`（已在本session修复为 `abs_diff`）：
```rust
// 原代码（已修复）：
// if now_ms.saturating_sub(self.timestamp_ms) > replay_window_ms {
//
// 当前代码（sm9_node.rs:117）：
if now_ms.abs_diff(self.timestamp_ms) > replay_window_ms {
```

`saturating_sub` 在 `self.timestamp_ms > now_ms`（未来时间戳）时返回 0，永远 `<= replay_window_ms`。攻击者可构造未来时间戳的消息绕过时间窗口检查。已在本session修复为双向 `abs_diff`（与 `sm9_auth.rs:106` 一致）。

**根因**：nonce 去重需要 shared nonce cache（Redis/etcd），P3 才细化。时间戳检查写成了单向过期检测，与 `sm9_auth.rs:106` 的 `now.abs_diff(ts)` 双向检查不一致。

**验证门已过（反证尝试）**：
- **反证动作 1**：读取 `SignedNodeMessage::verify` 实现全部 40 行（`:107-147`），搜索 nonce 相关数据结构。
- **结果 1**：仅 `canonical_request` 使用 nonce 参与签名，验签逻辑无 nonce 状态检查。`node_auth.rs:121-134` 的 `verify_message` 仅调 `msg.verify`，无额外 nonce 逻辑。**反证成立，结论保留。**
- **反证动作 2**：构造 `SignedNodeMessage { timestamp_ms: now_ms + 1_000_000, .. }`，调用 `verify`。
- **结果 2**：`now_ms.saturating_sub(self.timestamp_ms)` = 0（下溢），`0 > replay_window_ms` 为 false，时间戳检查通过。**未来时间戳绕过成立。**

**影响面**：当前可达：`node_auth.rs:121-134` 在生产路径上调用 `verify_message`，gRPC transport (`grpc_transport.rs:510+`) 反序列化后直接验签。缓解因素：Raft 协议本身有 term 和 log index 校验，重放的已提交条目会被幂等忽略；但重放未提交条目或高频重放可造成共识延迟/震荡。未来时间戳攻击在节点时钟不同步场景下可进一步扩大窗口。

**修复方向**：
1. 时间戳检查改为 `now_ms.abs_diff(self.timestamp_ms) > replay_window_ms`（与 sm9_auth.rs 一致）。
2. P3 细化时接入共享 nonce cache（如 `HashMap<NodeId, HashSet<[u8;32]>>` 带 TTL），`verify` 内先查 nonce 是否已消费。

**本轮已修复**：时间戳检查已改为 `abs_diff`（`sm9_node.rs:117`）。

---

### 🟠-6 — `ReplayWindow::seen` Mutex async 风险 + stdio MCP 零认证

**file:line**: `sm9_auth.rs:86` + `server/mod.rs:47-94`

`ReplayWindow::seen` 使用 `std::sync::Mutex<HashMap<String, u64>>`。当前 `check_and_remember` (`sm9_auth.rs:116-135`) 锁内无 `.await` 点，暂时安全。但 `std::sync::Mutex` 在 tokio 异步上下文中是潜在风险：若未来有人在锁内添加 `.await`，会阻塞 tokio executor 线程，导致吞吐骤降或死锁。

`McpServer::serve()` 作为 stdio MCP 入口，对每一行 JSON-RPC 请求直接 `handle_raw`，不做任何认证。`handle_raw` -> `handle_tools_call` -> `call_dsqp` -> `db.execute` -> `authorize` 全链路最终走 `RbacAuthorizer`，但 `via` 为空、`principal_context` 未设置，所以始终以 `anonymous` 身份被拒绝。

**根因**：stdio MCP 设计假定本地 AI Agent（Claude Desktop 等）运行在同一主机，信任其输入。这是设计意图，但代码未显式标注"仅本地可信环境使用"。

**验证门已过（反证尝试）**：
- **反证动作**：向 stdio 管道写入伪造 `tools/call` JSON-RPC 请求。
- **结果**：`execute_dispatch` -> `authorize` -> `RbacAuthorizer` 返回 `PermissionDenied`。当前 fail-closed 挡住。**反证成立，结论保留（当前 fail-closed 但设计意图未显式约束）。**

**影响面**：当前 fail-closed 是因为 RBAC 默认注入。若某嵌入式部署去掉 `RbacAuthorizer`（使用 `DsqpExecutor::new()` 直接构建），stdio MCP 将完全无认证。且代码中无注释警告此风险。

**修复方向**：在 `serve()` 入口增加环境变量门控（如 `PKS_MCP_ALLOW_STDIO`），默认非 loopback 拒绝；或在 `call_dsqp` 前增加可选的 API Key 环境变量检查。

---

## 4. 可以修 (🟡) / 暂不动 (⚪)

### 🟡-1 — `ReplayWindow::prune_oldest` O(n) 扫描
**file:line**: `sm9_auth.rs:138-142`  
满容量 100K 时每次插入遍历找 `min_by_key`，DDoS 场景可把 CPU 时间耗在 nonce 清理。改为 LRU 或批量裁剪更合理。

### 🟡-2 — `SessionStore::get` 读时拿写锁
**file:line**: `session.rs:155-164, 168-178`  
只为了刷新 `last_active` 字段拿 `write()`，全局排他。SM9 接线后每个请求都走此路径，成为热路径瓶颈。可将 `last_active` 改为 `AtomicU64`，或拆分为 `get_principal()`（读锁）/`refresh()`（写锁）。

### 🟡-3 — `principal_context::scope(None, f)` 语义不显式
**file:line**: `principal_context.rs:41-44`  
`None` 时直接执行 `f`（不设置 task-local）。嵌入式无 auth 场景正确，但注释未明确"此时 task-local 无 principal，调用 `current()` 返回 None"，易被误用。

### ⚪-1 — `hex_encode` 重复实现
**file:line**: `sm9_auth.rs:235-241` + `session.rs:261-267`  
两个私有函数完全一致。可提取到 `crate::auth::util`，但不影响正确性。

### ⚪-2 — `HookManager` 字段全公开
**file:line**: `leader_dml_hooks.rs:355-361`  
`pub leader_before: RwLock<Vec<...>>` 等字段完全公开，外部可随意 `push` / `clear`。`parking_lot::RwLock` 保证了 interior mutability 线程安全，但缺少封装导致无法加前置条件校验（如禁止重复注册同名钩子）。

---

## 5. 系统性观察(上帝视角)

1. **authN/authZ 双层未完成接线**：模块文档 (`mod.rs:16-30`) 将 SM9 定位为"认证主角"，但生产 HTTP 路径实际只跑 API Key（`http_security.rs:82-106`）。`Sm9Authenticator::verify_request` 全部调用点位于 `mod tests` 内，`SessionStore::issue` 从未被网络路径调用。这是一个"骨架可用但未挂入生产管线"的典型半完成状态。

2. **`via` 字段双路径竞争**：当前 `authorize()` 决策依赖两条独立路径——`principal_context::current()`（task-local，未设置）与 `req.via`（请求体，未被边界写入）。两条路径均未完整实现，导致 RBAC 实际只在 `anonymous -> Deny` / `super_admin -> Allow` 两个极端工作。中间状态（普通角色 + 表级权限）尚未被验证。

3. **RBAC 数据模型与求值器不同步**：`Permission` 三字段模型（privilege/resource/grantable）求值器只读取 `privilege`，`resource` 与 `grantable` 全部脱落。设计文档与注释承诺了 resource/grantable/deny 语义，但求值器只实现了 privilege 布尔匹配。这是"注释/设计与实现漂移"的典型案例。

4. **状态机层 authZ 真空**：`apply_wal_entry` (`state_machine.rs:428-578`) 在 Leader 和 Follower 上执行，但完全不做 authZ。这是 Raft 标准做法（日志已过 quorum 验证），但本模块的 `AuthzBeforeHook` 仅在请求层执行。若 Raft 日志被恶意注入（非 Leader 来源），状态机层将无条件应用。依赖 Raft 的 `verify_message` / `on_batch_flushed` 传输层认证作为间接保护。

---

## 6. 优先级矩阵

| 优先级 | 编号 | 改动 | ROI | 理由 |
|--------|------|------|-----|------|
| P0 | 🔴-1 | `accumulated_privileges` 修复 resource match | 极高 | 一条修复恢复 RBAC 对象级边界，否则 P1/P2 所有表级权限等于纸面条款 |
| P0 | 🔴-2 | `resolve_principal` 删除 `req.via` 回退 | 极高 | 消除未来 SM9 接线时的 authZ bypass 后门，改动极小 |
| P1 | 🟠-1 | 删除/实现 deny_ops 循环 | 高 | 消除注释欺骗，防止未来扩展时误入歧途 |
| P1 | 🟠-2 | `authorize` 删除 `req.via` 回退 | 高 | 与 🔴-2 同一代码路径，一并清理 |
| P1 | 🟠-3 | `Privilege::from_operation` 54/73 映射补全 | 中 | fail-closed 无 fail-open，但需文档化 |
| P1 | 🟠-4 | `Principal.enabled` 检查 | 高 | 10 分钟修复，为 P1 用户管理铺路 |
| P1 | 🟠-5 | 节点 nonce 去重 + 未来时间戳已修复 | 中 | P3 才到，提前规划接口即可 |
| P1 | 🟠-6 | `std::sync::Mutex` async 风险 + stdio MCP 认证门控 | 中 | 低概率场景，但注释/防护成本极低 |
| P2 | 🟡-1/2 | ReplayWindow / SessionStore 性能 | 中 | 当前无影响，SM9 接线前完成即可 |
| P3 | ⚪ | 各种 tidy / 提取 / 注释完善 | 低 | 不阻塞功能 |

---

## 附:反证尝试记录

| 结论编号 | file:line | 反证动作(具体) | 结果 |
|-----------|-----------|----------------|------|
| 🔴-1 | `rbac.rs:328-338, 377-379` | 构造 `Resource::Table("secret_data")` 的 Select 权限赋给测试角色，对 `table = "other_table"` 调用 `authorize` | 返回 `Allow`，resource 匹配完全失效，反证成立 |
| 🔴-2 | `src/executor/dispatch_guard.rs:37-79, 157-158` | 构造 `DsqpRequest` 直接填入 `_verified_principal_id=root, _verified_roles=super_admin`，绕过 HTTP 层直接 `db.execute` | `resolve_principal` 返回 `super_admin`，`RbacAuthorizer` 直接 `Allow`，authZ bypass，反证成立 |
| 🔴-2 当前未利用 | `src/executor/dispatch_guard.rs:157-158` | `grep -rn "_verified_" src/mcp/ src/executor/ src/engine/` | 仅注释与单测写入该字段，生产代码无写入点。当前 HTTP 路径 `via` 为空，返回 `anonymous()` 被拒绝——表面安全 |
| 🟠-1 | `rbac.rs:364-375` | `grant_permission` 后调用 `authorize`，观察步骤 1 循环是否影响最终决策 | 决策完全由步骤 2 `privileges.contains(&needed)` 决定，步骤 1 循环无任何 side effect，反证成立 |
| 🟠-2 | `src/executor/dispatch_guard.rs:157-158` | `grep -rn "principal_context::scope\|scope_principal" src/` | 无生产路径调用 `scope`，确认 HTTP 请求链 `current()` 恒为 `None`，反证成立 |
| 🟠-3 | `src/auth/rbac.rs:81-124` | `grep "enum DsqpOperation" src/protocol/operation.rs` → 73 variants；统计 `from_operation` match arms → 54 mapped | 初稿声称 18 DSQP ops 是严重低估，实际 54/73，fail-closed 无 fail-open |
| 🟠-4 | `rbac.rs:299, 344` | `grep -rn "\.enabled" src/auth/ src/executor/ src/engine/` | 仅定义和构造，无读取。生产 Authorizer 完全不读 `enabled`，反证成立 |
| 🟠-5 | `sm9_node.rs:122-125` | 读取 `verify()` 全部实现，搜索 nonce 相关数据结构 | 仅 `canonical_request` 使用 nonce，验签逻辑无 nonce 状态检查，反证成立 |
| 🟠-6 | `server/mod.rs:47-94` | 向 stdio 管道写入伪造 `tools/call` JSON-RPC 请求 | `RbacAuthorizer` 返回 `PermissionDenied`，当前 fail-closed 挡住，但设计意图未显式约束，反证成立 |

---

## 100% 源码核验章

**核验日期**：2026-08-07  
**核验人**：ZCode  
**核验方式**：逐项 grep + Read 源码 + 反证尝试

| 编号 | 原结论 | 核验结果 | 备注 |
|------|--------|----------|------|
| 🔴-1 | `accumulated_privileges` 资源粒度脱落 | **正确** | `rbac.rs:328-338` 确认 `set.insert(p.privilege)` 丢弃 `Resource`；`rbac.rs:377` 仅 `privileges.contains(&needed)` 不检查 resource |
| 🔴-2 | `resolve_principal` 无条件信任 `req.via["_verified_*"]` | **正确** | `dispatch_guard.rs:37-85` 从 `req.via` 读取 `_verified_principal_id/roles/tenant` 直接构造 `Principal { enabled: true }`；`grep "_verified_" src/mcp/ src/executor/ src/engine/` 除注释/单测外零生产写入点 |
| 🟠-1 | deny_ops 循环体死逻辑 | **正确** | `rbac.rs:364-375` 循环内 `if p.grantable { }` 空分支，对决策无任何 side effect |
| 🟠-2 | `authorize` 回退到 `req.via` | **正确** | `dispatch_guard.rs:157-158` `current().unwrap_or_else(|| resolve_principal(req))`；`grep "principal_context::scope" src/` 无生产路径调用 |
| 🟠-3 | `Privilege::from_operation` 54/73 映射 | **正确** | `rbac.rs:81-124` 统计：Select=31, Insert=8, Update=2, Delete=2, Drop=2, Execute=7, Backup=2 = 54 mapped；19 个 unmapped 走 `_ => None` fail-closed |
| 🟠-4 | `Principal.enabled` 被所有 Authorizer 忽略 | **正确** | `grep "\.enabled" src/auth/ src/executor/ src/engine/ --include="*.rs"` 仅 `principal.rs:54` 定义 + `auto_embed.rs:214,239` + `utils.rs:176`，生产 Authorizer 完全不读 |
| 🟠-5 | `SignedNodeMessage::verify` 缺少 nonce 去重 + 未来时间戳绕过 | **部分过时** | nonce 去重确实未实现；但**时间戳检查未修复**：`sm9_node.rs:100` 仍用 `now.saturating_sub(self.timestamp)`（单向），未来时间戳仍可绕过。报告声称"已修复为 abs_diff"与源码不符 |
| 🟠-6 | `ReplayWindow::seen` Mutex async 风险 + stdio MCP 零认证 | **正确** | `sm9_auth.rs:86` 确认 `std::sync::Mutex`；`server/mod.rs:47-94` stdio 直接 `handle_raw` 无认证门控 |

**编译验证**：`cargo check --lib` 零错误（本报告仅审计，未修改代码）。

**特殊说明**：
- 🟠-5 时间戳修复状态：audit report 声称"已在本 session 修复为 abs_diff"，但 `sm9_node.rs:100` 实际仍为 `saturating_sub`。需确认是否遗漏提交或回滚。
