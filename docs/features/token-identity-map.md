# Token 身份映射表设计（`__pks_identity_map`）

> **Plan24 P0b**：JWT/OAuth token 面与本地 principal 的绑定层
> **前置**：Plan24 P0a 完成（旧债 closure）；P0 Wave A rmcp adopt 完成
> **铁律**：AGENTS.md — 插件优先、feature 化、认证在 rmcp 之外、不自研轮子

---

## 1. 问题陈述

当前 PKS-DB 有三种认证路径：
- **SM9**（默认，国密节点认证 + 会话）
- **API Key**（简单共享密钥）
- **匿名**（嵌入式默认，PUBLIC 角色）

外部 AI Agent / SaaS 集成需要 **OAuth 2.0 / JWT** 路径：外部 IdP（Keycloak / Auth0 / 自建）签发 token → PKS-DB 接受并映射到本地 principal。

**核心问题**：JWT 的 `iss+sub` 与本地 `Principal { tenant_id, id, roles }` 之间需要一个权威映射层。不能信客户端自报的 `roles`（对齐 sm9_auth.rs:226 "客户端 roles 不可信"先例）。

---

## 2. 设计决策

### 2.1 映射表 schema

```sql
CREATE TABLE __pks_identity_map (
    -- 主键：外部 IdP 的 issuer + subject 复合唯一
    issuer   VARCHAR(256) NOT NULL,
    subject  VARCHAR(256) NOT NULL,
    
    -- 本地映射目标
    principal_id VARCHAR(128) NOT NULL,   -- 映射到哪个本地用户/agent
    tenant_id    VARCHAR(128),            -- 租户隔离（NULL = 默认租户）
    
    -- 元数据
    created_at  TIMESTAMP NOT NULL DEFAULT now(),
    expires_at  TIMESTAMP,                -- token 过期时间（可选，与 JWT exp 互补）
    revoked     BOOLEAN NOT NULL DEFAULT false,
    kid         VARCHAR(128),             -- JWKS key id（用于轮换追踪）
    
    PRIMARY KEY (issuer, subject)
);
```

**设计要点**：
- 主键 = `(issuer, subject)`，与 RFC 7519 `iss+sub` 复合唯一标识对齐
- `revoked` 布尔位支持软删除（吊销审计留痕）
- `kid` 记录签发密钥，支持 JWKS 轮换后批量吊销
- `expires_at` 可选——若 JWT 自带 `exp` 可省略，若外部 IdP 不发 `exp` 则本地兜底

### 2.2 信任模型

```
外部 IdP
   │  signed JWT (iss, sub, aud, exp, ...)
   ▼
PKS-DB 路由层（http.rs）
   │  1. 验证签名（JWKS / 静态公钥）
   │  2. 校验 exp/aud/nbf
   │  3. 查 __pks_identity_map 找 principal_id
   │  4. 构造 Principal { tenant_id, id: principal_id, roles: rbac.lookup(principal_id) }
   │
   ▼
HookRegistry / RBAC（现有路径，零改动）
```

**关键 invariant**：`roles` 从本地 RBAC 查，不来自 JWT claims。JWT 只提供身份（iss+sub → principal_id），权限走现有 RBAC 管线。

### 2.3 撤销与新鲜度

| 机制 | 实现 | 粒度 |
|------|------|------|
| JWT 短 TTL | `exp` ≤ 5 分钟 | 自动过期 |
| SM9 会话吊销 | `session_revocation_set`（现有） | 拒绝续发 |
| 映射表软吊销 | `revoked = true` | 单 token 级 |
| JWKS 轮换 | `kid` 匹配 + 批量吊销旧 kid 签发的 | 密钥级 |
| IdP 不可达 | fail-closed（拒绝所有 Bearer） | 全局 |

### 2.4 Scope 模型（P1，预留）

```
token.scopes = ["db:read", "db:write", "admin:backup"]
rbac(user).privileges = { Table("orders"): Select, Table("users"): Select, ... }

允许 = token.scopes ∩ rbac(user).privileges ≠ ∅
拒绝 = 交集为空 → 403 Step-Up Challenge
```

P0b 不做 scope  enforcement（P0b 只做身份映射），scope 校验留 P1。

---

## 3. 实现路径

### 3.1 Feature 门控

```toml
# Cargo.toml
auth-oauth = ["dep:jsonwebtoken", "dep:rsa", "dep:sha2"]
```

关掉 `auth-oauth` = 现状（SM9/APIKey only），零影响。

### 3.2 依赖选择

| 依赖 | 版本 | 理由 |
|------|------|------|
| `jsonwebtoken` | `=9.3.0` | RustCrypto 系，纯 Rust，无 aws_lc_rs |
| `rsa` | `=0.9` | RSA 公钥解析（JWKS RSA 密钥） |
| `sha2` | 已有 | JWKS 指纹校验 |

**信创评估**：全部 RustCrypto 系，MIT/Apache 双许可，无 C 依赖，可 fork。

### 3.3 路由层接线（已落位：Bearer 提取在 `crates/pks-mcp/src/http_security.rs`，验签在 `JwtAuthHook` = `crates/pks-engine/src/hooks/adapters/jwt.rs`；下述独立 `src/auth/jwt_middleware.rs` 备选方案未采用，该文件从未创建）

```rust
#[cfg(feature = "auth-oauth")]
pub fn authenticate_bearer(token: &str) -> Result<Principal, AuthError> {
    // 1. 解析 JWT（不验签名，只提取 claims）
    let unverified = jsonwebtoken::decode_header::<jsonwebtoken::Header>(token)?;
    let claims = jsonwebtoken::decode::<UnverifiedClaims>(token, &Validation::new(Algorithm::RS256), None)?;
    
    // 2. 查映射表
    let mapping = __pks_identity_map
        .entry((claims.issuer.clone(), claims.subject.clone()))
        .or_insert(...)?;
    
    // 3. 校验 revoked + exp
    if mapping.revoked || mapping.expires_at.map(|t| t < now()).unwrap_or(false) {
        return Err(AuthError::TokenRevoked);
    }
    
    // 4. 构造 Principal（roles 从本地 RBAC 查，不来自 JWT）
    let principal = Principal {
        tenant_id: mapping.tenant_id.clone(),
        id: mapping.principal_id.clone(),
        roles: rbac.lookup(&mapping.principal_id),
    };
    
    Ok(principal)
}
```

**不动现有 SM9/APIKey 分支**：新增大一个 `Bearer` 分支，与 `Sm9`/`ApiKey`/`Anonymous` 并列。

### 3.4 `__pks_identity_map` 系统表

复用 `__pks_identity_links` 全套先例：
- 系统表白名单（`protocol::validate::SYSTEM_TABLES`）
- 超管 DML 便捷 API（`PksDb::link_identity` 同模式）
- 启动加载进内存（builder 尾部）

---

## 4. 攻击矩阵

| 攻击 | 防御 | 状态 |
|------|------|------|
| 重放（ replay 旧 token） | 短 TTL + revoked 位 + jti 幂等缓存 | P0b |
| `alg: none` 降级 | 强制 RS256/ES256，拒绝 `alg: none` | P0b |
| `aud` 混淆 | 校验 `aud = pks-db-{instance_id}` | P0b |
| 过期 token | `exp` + `nbf` 双校验 + `expires_at` 映射表兜底 | P0b |
| 跨租户 subject 碰撞 | 主键 = `(issuer, subject)` + `tenant_id` 隔离 | P0b |
| roles 声明注入 | **不从 JWT 读 roles**，只读 iss+sub，roles 本地 RBAC 查 | P0b |
| 吊销后派生 JWT 存活 | `revoked = true` 即时生效（不依赖 JWT 本身过期） | P0b |
| IdP 私钥泄漏 | JWKS 轮换 + 批量吊销旧 kid | P1 |
| token 盗窃 | 短 TTL 是主防御；P1 加 token binding（tls_unique_cid） | P1 |

---

## 5. 验收标准

| 维度 | 标准 |
|------|------|
| 功能 | Bearer token → Principal 映射正确； revoked token → 拒绝 |
| 回归 | `cargo check --lib` 0 错误；SM9/APIKey 路径不受影响 |
| 安全 | roles 注入攻击矩阵全绿； alg 降级攻击失败 |
| 回滚 | `--no-default-features`（关 auth-oauth）→ 编译通过，功能零损失 |
| 文档 | `docs/features/auth.md` 新增 OAuth 路径节 |

---

## 6. 不发车的场景

| 场景 | 决策 |
|------|------|
| rmcp OAuth 2.1 与自研 Bearer 边界不清 | P0b 延后，等 rmcp Spike 结论 |
| 信创要求禁用 MIT jsonwebtoken | 保留 SM9/APIKey，不开 auth-oauth |
| IdP 不可达fail-open 需求 | 默认 fail-closed，配置项 `oauth.fail_open = true` 留 P2 |

---

## 7. 依赖与前置

| 前置 | 状态 | 备注 |
|------|------|------|
| Plan24 P0a | ✅ 本文件 | 旧债 closure |
| Plan24 P0 Wave A | ⚠️ rmcp adopt 完成 | Bearer 路由挂载需要 http.rs 稳定结构 |
| `__pks_identity_links` 先例 | ✅ 已有 | 超管 DML + 系统表白名单 |
| jsonwebtoken 9.3.0 | 待验证 | 网络不可达时需离线引入 |
