# Plan 23：权限系统（统一身份认证 + 授权引擎）

> **状态**：🔄 进行中（S23.0 骨架搭建中）
> **优先级**：P0（安全红线，地基漏洞）
> **依赖**：[Plan 14](plan14.md)（安全红线）、[Plan 16](plan16.md)（SM9 已 Full）、[crypto-strategy-2026.md](../docs/crypto-strategy-2026.md)、[权限系统设计.md](../docs/权限系统设计.md)
> **预估任务数**：5 个 Section（S23.0 – S23.4）
> **预计周期**：4 – 5 周（P0 地基 1 周，P1 RBAC 1.5 周，P2 RLS 1 周，P3 分布式 1 周，P4 插件 0.5 周）
> **对标**：PostgreSQL RLS / Oracle VPD（内置）、Amazon Cedar / Google Zanzibar / OpenFGA（插件）、GB/T 38635 SM9-IBC（认证）
> **设计文档**：[权限系统设计.md](../docs/权限系统设计.md)（本 Plan 是其落地执行）

> **触发原因**：
> 1. **地基漏洞**：[`dispatch_guard.rs:40`](../src/executor/dispatch_guard.rs) 的 `agent_id` 来自 `req.via`，客户端自报、未验证——任何授权基于它都是摆设。
> 2. **SM9 用错**：[`dispatch_guard.rs:115`](../src/executor/dispatch_guard.rs) 自签自验（服务端主密钥签了再验），不认证调用方，且白白消耗一次配对运算。
> 3. **缺统一授权**：沙箱（默认关闭）+ 向量库 RBAC（opt-in，仅向量）+ 字段脱敏（展示层），无统一 RBAC/RLS/列级。

---

## 0. 前置说明

### 0.1 铁律映射

| 铁律 | 本 Plan 应用 |
|------|-------------|
| 铁律 10（死代码清理）| SM9 自签自验路径移除后不留残骸 |
| 铁律 11（源码为准）| 所有"现有代码位置"均已 Read 确认 |
| 铁律 17（测试可见性）| `authorize` 等用 `#[doc(hidden)] pub` 支持集成测试 |
| 铁律 22（验收单一来源）| 每 Section 末尾给出明确验收条件 |

### 0.2 非破坏原则

- 不改 DSQP 协议格式（`DsqpRequest` 只加可选字段或复用 `via`）
- 不改 Bitcask 存储格式（系统目录表用保留 `ns_id`，普通 KV）
- 全局 `PKS_SERVER_API_KEY` 保留为 bootstrap 超管，旧客户端零改动
- 嵌入式库 API 保持无 auth（宿主负责）

### 0.3 现有可复用资产

| 资产 | 位置 | 复用方式 |
|------|------|---------|
| SM9 全实现 | [`crypto/sm9/`](../src/crypto/sm9/) `key.rs`/`sign.rs` | P0 认证直接用 `Sm9Signature::verify` |
| SM3 哈希 | [`crypto/sm3`](../src/crypto/sm3) | API Key / 请求规范化 |
| SM4-GCM | [`crypto/sm4`](../src/crypto/sm4) | 凭证落盘加密 |
| 沙箱 | [`sandbox.rs`](../src/storage/sandbox.rs) | P1 泛化为 `agent_scoped` 角色 |
| 向量 RBAC | [`vector/rbac.rs`](../src/storage/vector/rbac.rs) | P1 折叠进统一模型 |
| 字段脱敏 | [`field_security.rs`](../src/executor/field_security.rs) | P2 升级为列级权限 |
| `ct_eq` 常量时间比较 | [`http_security.rs:82`](../src/mcp/http_security.rs) | API Key 校验 |
| `PksError::PermissionDenied` | [`error.rs:89`](../src/error.rs) | 统一拒绝错误 |
| `AuditEntry` | [`audit_log.rs`](../src/protocol/audit_log.rs) | 记真实 Principal |
| `SecurityPolicyPlugin` 占位 | [`plugin/security.rs`](../src/plugin/security.rs) | P4 填实 |
| dispatch 钩子 | [`dispatch.rs:56`](../src/executor/dispatch.rs) | 单点拦截 |

---

## S23.0 — 认证地基（P0，第一刀）

> **目标**：把"身份自报"变成"身份可证"。最小、最关键、非破坏。

### S23.0.1 Principal / Credential 模型

新增 [`src/auth/principal.rs`](../src/auth/principal.rs)：

```rust
pub enum PrincipalKind { User, ServiceAccount, Agent, Node }

pub struct Principal {
    pub id: String,
    pub kind: PrincipalKind,
    pub tenant_id: Option<String>,
    pub roles: Vec<String>,
    pub enabled: bool,
}

pub enum CredentialKind { ApiKey, Sm2Signed, Sm9Signed, Password, Jwt }

pub struct Credential {
    pub principal_id: String,
    pub kind: CredentialKind,
    pub key_hash: Option<[u8; 32]>,     // SM3(api_key)，绝不存明文
    pub expires_at: Option<u64>,
}
```

### S23.0.2 SM9 IBC 认证器

新增 [`src/auth/sm9_auth.rs`](../src/auth/sm9_auth.rs)，封装 [`crypto/sm9`](../src/crypto/sm9)：

```rust
pub struct Sm9Authenticator {
    master_public: EcPoint2,        // KGC 主公钥（信任锚，公开）
    replay_window: ReplayWindow,    // 时间戳 + nonce 防重放
}

impl Sm9Authenticator {
    /// 验证客户端 SM9 签名请求 → 返回已验证 Principal
    /// 替换 dispatch_guard.rs:100 的自签自验
    pub fn verify_request(
        &self, id: &str, canonical_req: &[u8],
        sig: &Sm9Signature, timestamp: u64, nonce: &str,
    ) -> PksResult<Principal>;
}
```

关键：服务端**只需 master_public + id + msg + sig** 即可验签（IBC 特性），无需在线 KGC、无需查公钥表。

### S23.0.3 请求规范化

`canonical_request = METHOD \n PATH \n timestamp \n nonce \n SM3(body)`，用 [`crypto/sm3`](../src/crypto/sm3)。

### S23.0.4 会话层（认证结果缓存，避开热路径配对）

新增 [`src/auth/session.rs`](../src/auth/session.rs)：`SessionStore`（session_id → Principal，带 TTL + 每用户配额 + 懒过期）。

**分层铁律**：`Sm9Authenticator` 只返回 `Principal`，不创建会话；`SessionStore::issue(principal)` 是上层独立关注点。首次请求 SM9 验签 → 颁发 `session_id`；后续请求凭 `session_id` 命中缓存，**零配对**。`REVOKE` 即时生效走 `invalidate_all_for`。

**仅网络路径（HTTP/gRPC）用会话**；嵌入式库 API 无会话（宿主直接构造 `Principal`）。

### S23.0.5 绑入 via + 审计

HTTP 边界认证（或会话命中）后，把**已验证** Principal 注入 `req.via`（`via["_verified_principal_id"]` / `via["_verified_kind"]` / `via["_session_id"]`），审计记录从自报 `agent_id` 改为已验证身份。

> **注意**：本轮已搭 `src/auth/` 模块（Principal/Credential + SM9 认证器真实实现 + 会话层 + RBAC 骨架），全部带单元测试且编译通过。**暂不改 dispatch.rs / http_security.rs 现有逻辑**，集成留到 S23.0 验收时打开，避免破坏当前构建。集成点已在 [`dispatch_guard.rs:100`](../src/executor/dispatch_guard.rs) 和 [`http_security.rs:82`](../src/mcp/http_security.rs) 标注 TODO。

### S23.0 验收

- [x] `src/auth/` 模块编译通过（`cargo check --lib` 全绿，零 auth 警告）
- [x] SM9 认证器：合法签名通过，篡改 body/timestamp/id 任一项即拒绝
- [x] 防重放：相同 nonce 在窗口内第二次拒绝
- [x] `Sm9Authenticator` 不持有任何私钥（仅 master_public），证明服务端零密钥依赖
- [x] 会话层：issue/get/invalidate/配额淘汰/吊销全 Principal 测试通过
- [ ] 现有 `cargo build --release` 不回归（待最终集成验证）

---

## S23.1 — RBAC 主干（P1）

### S23.1.1 权限矩阵与角色

新增 [`src/auth/rbac.rs`](../src/auth/rbac.rs)：

```rust
pub enum Privilege {
    // 系统权限
    CreateTable, Drop, Alter, Truncate, CreateNamespace,
    ManageUsers, ManageRoles, ClusterAdmin, Backup, Export,
    // 对象权限
    Select, Insert, Update, Delete, References, Usage, Execute,
}

pub struct Permission { pub privilege: Privilege, pub resource: Resource, pub grantable: bool }
pub enum Resource { Cluster, Tenant(String), Namespace(String), Table(String), TablePattern(String), Column(String,String) }

pub struct Role { pub name: String, pub permissions: Vec<Permission>, pub is_builtin: bool }
```

### S23.1.2 内置角色

`super_admin` / `dba` / `read_write` / `read_only` / `public` / `agent_scoped` / `vector_search`。

### S23.1.3 授权单点

在 [`dispatch.rs:56`](../src/executor/dispatch.rs) `check_sandbox` 后插入 `authorize(principal, req)`：

```rust
self.check_sandbox(req)?;       // 既有
self.authorize(&principal, req)?;  // 新增
```

### S23.1.4 沙箱泛化 + 向量 RBAC 折叠

`SandboxPolicy` 适配成 `agent_scoped` 角色的内存缓存；[`vector/rbac.rs`](../src/storage/vector/rbac.rs) 改为调用统一 `Role` 模型。

### S23.1.5 系统表默认拒绝（元数据保护）

`Resource` 增加 `SystemTable(SystemTableName)` 变体；`authorize` 对 `_pks_*` 前缀强制走系统表策略。普通主体默认无任何权限，仅 `super_admin` / `dba`（只读）/ `audit_admin` 按表细分（见设计文档 §7.3）。

### S23.1 验收

- [ ] 9 个 DSQP 操作 × 角色 = 权限矩阵覆盖测试
- [ ] `read_only` 角色执行 `insert` → `PermissionDenied`
- [ ] 旧沙箱 policy 注册后行为不变（向后兼容）
- [ ] 向量库操作走统一 RBAC，旧 `enable_rbac()` 仍可用

---

## S23.2 — 行/列安全（P2，多租户）

### S23.2.1 RLS policy（自动注入 filter）

```rust
pub struct RlsPolicy { pub table: String, pub using: FilterExpr, pub with_check: Option<FilterExpr> }
```

`authorize` 末尾对 `req.filters` 注入 `tenant_id` 过滤（复用 [`protocol/filter.rs`](../src/protocol/filter.rs)）。

### S23.2.2 列级权限

[`field_security.rs`](../src/executor/field_security.rs) 从"展示脱敏"升级为"按角色隐藏/脱敏"。

### S23.2.3 审计链防篡改（合规红线）

`_pks_audit` 增加链式 SM3 哈希 + 系统签名（`AuditChain { entry, prev_hash, hash, signature }`）；`_pks_audit` 对 `audit_admin` 只读且禁 DELETE/TRUNCATE。落盘叠加 append-only + 不可变属性（见设计文档 §10.1）。**与 S23.1 并行**。

### S23.2 验收

- [ ] tenant1 的查询自动加 `tenant_id=tenant1`，看不到 tenant2 的行
- [ ] 写入校验 `with_check`，跨租户写入拒绝
- [ ] 列级：某角色查 `users` 表，`phone` 列按策略脱敏/隐藏

---

## S23.3 — 分布式身份（P3）

### S23.3.0 背景：分布式形态的内部跨节点通信是真实缺口

> 纠正（r3）：设计文档 §15 原把"内部组件令牌"笼统驳回，遗漏了分布式形态下的跨节点内部调用。本 Section 精确覆盖。

分布式形态下"组件间通信"分三类边界，**不能一刀切**：

| 边界 | 形态 | 跨网络？ | 认证方式 |
|------|------|---------|---------|
| 查询引擎→存储→WAL→事务管理器 | 嵌入式/传统/AI | 否（同进程函数调用） | Capability + Principal 沿调用链传递（无 mTLS） |
| **Raft 跨节点复制** | 分布式 | **是**（当前明文 reqwest） | 节点级 SM9 身份 + mTLS（本节） |
| **RemoteBackend 跨节点存储调用** | 分布式 | **是**（当前明文 reqwest） | 节点级 SM9 身份 + mTLS（本节） |
| 插件执行 | 全形态 | 否（同进程） | 插件继承调用者 Principal，权限 ≤ 调用者（P1/P4） |

**现状缺口（核验确认）**：
- [`grpc_node_client.rs:47`](../src/distributed/grpc_node_client.rs) Raft 复制用共享 `PKS_SERVER_API_KEY` bearer，明文
- [`remote_backend.rs:67-120`](../src/distributed/remote_backend.rs) 的 `remote_get/remote_insert/remote_prepare/...` 走明文 reqwest
- `Cargo.toml` **无任何 TLS 依赖**；`SecurityConfig.tls_min_version` 是未接线的死配置字段

**关键设计决策**：跨节点通信的主体是**节点**（`node-<id>@cluster-<id>`），不是"查询引擎服务""存储引擎服务"各自一张令牌。因此认证粒度是**节点级**，复用 S23.0 的 SM9 IBC（节点 id 即公钥）+ mTLS 传输加密，而非引入 per-component `ServiceIdentity` 令牌体系。

### S23.3.1 节点 SM9 身份 + mTLS

- 每个节点持有 KGC 颁发的 SM9 私钥（id = `node-<id>@cluster-<id>`），启动时加载
- [`grpc_node_client.rs:47`](../src/distributed/grpc_node_client.rs) 共享 API Key → 节点 SM9 签名请求
- RemoteBackend 调用（[`remote_backend.rs:67-120`](../src/distributed/remote_backend.rs)）同样带节点签名
- 传输层上 mTLS：节点互验证书（证书主体 = 节点 id），同时加密链路（修复当前全明文）

### S23.3.2 跨节点授权传播

请求跨节点时携带**已签名 Principal + delegation depth**（防无限委派）。节点 B 验签后，用同一 Principal 在本地走 `authorize`，权限不放宽。

### S23.3.3 ACL 一致性

`_pks_grants` / `_pks_principals` 走现有 Raft 日志流（[`distributed`](../src/distributed)）多副本一致。`REVOKE` 经 Raft commit 后，所有节点 `SessionStore::invalidate_all_for` 即时生效。

### S23.3.4 传输完整性（顺带修复响应签名缺口）

> 设计文档 §15 r3 纠正：响应完整性当前未保护（全明文），解法是传输层 mTLS，非应用层签名。

S23.3 的 mTLS 一次性保护请求 + 响应双向完整性，无需应用层每响应签名开销。应用层签名仅留作 P4 niche 场景（离线验证、AI Agent 可证实响应）。

### S23.3 验收

- [ ] 节点仿冒（错误 master_pub 签名 / 错误 mTLS 证书主体）被拒绝
- [ ] Raft 复制与 RemoteBackend 流量均加密（无明文）
- [ ] delegation depth 耗尽即拒绝转发
- [ ] ACL 变更在多数节点一致可见；`REVOKE` 后跨节点会话即时失效

---

## S23.4 — 策略插件（P4，长尾）

### S23.4.1 扩展 SecurityPolicyPlugin

[`plugin/security.rs`](../src/plugin/security.rs) 占位 trait 填实，支持多模型：

```rust
pub trait SecurityPolicyPlugin: Send + Sync {
    fn evaluate(&self, principal: &Principal, op: &DsqpOperation, resource: &Resource) -> AuthzDecision;
}
```

### S23.4.2 官方插件实现

- `CedarAbacPlugin`（Cedar 风格 ABAC）
- `ZanzibarRebacPlugin`（关系元组，对接 AI memory/graph）
- `JitGrantPlugin`（时间盒临时授权）
- `MacaroonPlugin`（能力令牌委派）

### S23.4.3 可选 SQL DCL

`sqlparser` 已在依赖，[`sql_compat/translator.rs`](../src/sql_compat/translator.rs) 补 `CREATE ROLE` / `GRANT` / `REVOKE` 转译。

### S23.4 验收

- [ ] ABAC 插件：`principal.dept=='finance'` 规则正确放行/拒绝
- [ ] ReBAC 插件：owner → editor → viewer 关系链解析正确
- [ ] JIT 插件：临时 grant 过期后自动失效
- [ ] SQL `GRANT select ON messages TO agent_role` 生效

---

## 依赖与并行度

```text
S23.0 (地基) ──┬─→ S23.1 (RBAC) ──→ S23.2 (RLS/列级)
              │
              └─→ S23.3 (分布式身份)
                                  ──→ S23.4 (插件，最后)
```

- **第一波**：S23.0（必须先完成，地基）
- **第二波**：S23.1 + S23.3 可并行（RBAC 主干 vs 分布式身份，正交）
- **第三波**：S23.2（依赖 S23.1 的角色模型）
- **第四波**：S23.4（依赖前面所有层稳定）

---

## 风险与对策

| 风险 | 概率 | 对策 |
|------|------|------|
| SM9 配对运算慢（单次 ~ms）拖累热路径 | 中 | 仅机器主体用 SM9；认证结果带 TTL 缓存（session token）；批量验签已有 [`batch_verify`](../src/crypto/sm9/sign.rs) |
| KGC 单点（master 私钥泄露 = 全域沦陷） | 低 | master 私钥仅部署时用，之后 KGC 下线；master_pub 公开分发；P3 走 Raft 多副本 master（门限方案可选） |
| 破坏现有全局 API Key 客户端 | 低 | bootstrap 超管 = 现有 key，零改动 |
| 沙箱老用户行为变化 | 低 | sandbox 保留为 `agent_scoped` 角色缓存，API 不变 |

## 变更日志

| 日期 | 版本 | 变更 |
|------|------|------|
| 2026-08-06 | v0.1 | 初版：5 个 Section，S23.0 骨架搭建中 |
