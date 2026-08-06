# mcp/http* 审计报告

> **审核日期**: 2026-08-07
> **审核范围**: `src/mcp/http.rs`, `src/mcp/http_dsqp.rs`, `src/mcp/http_helpers.rs`, `src/mcp/http_mcp.rs`, `src/mcp/http_security.rs`, `src/mcp/http_session.rs`, `src/mcp/http_sse.rs`, `src/mcp/sm9_auth_middleware.rs`, `src/mcp/http_sql.rs`
> **审核方法**: AUDIT-SOP.md 逐文件源码精读 + 交叉引用路由注册
> **总行数**: ~1,200 行

---

## 模块概览

HTTP 传输层，实现 DSQP Streamable HTTP 协议（2025-11-25）。所有文件共用 `src/mcp/http.rs` 中的 `serve_http` 主循环和 `handle_request` 路由表。

| 文件 | 职责 |
|------|------|
| `http.rs` | 主路由 `serve_http` + `handle_request`（~995L）+ 2PC RPC + LeaderRedirect |
| `http_dsqp.rs` | DSQP 协议端点（POST/GET/DELETE `/dsqp`） |
| `http_mcp.rs` | MCP 协议端点（POST/GET/DELETE `/mcp`）+ SM9 中间件调用点 |
| `http_helpers.rs` | JSON/SSE/401/404/429 响应构建器 |
| `http_security.rs` | API Key 认证 `check_auth` + CORS 策略 |
| `http_session.rs` | SessionManager（DashMap + CSPRNG UUID） |
| `http_sse.rs` | SSE 流式响应构建 |
| `sm9_auth_middleware.rs` | SM9 身份认证中间件（**死代码**，见 🔴-1） |
| `http_sql.rs` | SQL 兼容性端点（`simd_json` 解析） |

---

## 发现

### ⚪-1: `sm9_auth_middleware.rs` 已接线且可编译（原 🔴-1 结论已过时）

**位置**: `src/mcp/sm9_auth_middleware.rs:34` + `src/mcp/http_security.rs:113-139`

```rust
// http_security.rs:113-139
pub enum AuthMethod { ApiKey, Sm9, None }
pub fn classify_auth<B>(req: &Request<B>) -> AuthMethod { ... }
```

```rust
// sm9_auth_middleware.rs:34 — use 语句正确
use super::http_security::{AuthMethod, classify_auth};
```

**验证**：
- 🔍 `grep "enum AuthMethod\|fn classify_auth" src/mcp/http_security.rs` → `:113` / `:127` 确认存在
- 🔍 `grep "dispatch_sm9" src/mcp/http.rs` → `:252` 确认在 POST + SM9 scheme 时调用
- ✅ `cargo check --lib` 零错误，`sm9_auth_middleware.rs` 编译通过

**结论**：原报告声称"引用不存在的符号，整个模块不可编译"在代码基线 `2a0f4de6` 上已不成立。SM9 中间件已接线且可编译，但**未在生产路径中实际触发**（需客户端发送 `Authorization: SM9 ...` 头）。

---

### 🔴-2 (pre-existing): `build_sse_response` 每次请求新建 `SessionManager`

**位置**: `src/mcp/http_sse.rs:29`

```rust
pub fn build_sse_response(..., session_id: &str) -> ... {
    let session_mgr = super::http_session::SessionManager::new();  // ← 每请求新建
    if !session_mgr.has(session_id) { ... }  // ← 永远 falsesession_id 来自上一个请求的 SessionManager
}
```

每次请求创建全新 `SessionManager`（空 DashMap），`has()` 必然返回 `false`。合法 SSE 请求恒被拒绝为 401。

**状态**：已知缺陷（previous audit 已记录），本次仅复核确认。

---

### 🟡-1: `handle_sse_events` 真实现式是死代码

**位置**: `src/mcp/http.rs:929-988` vs `src/mcp/http_dsqp.rs:169-174`

`http.rs` 实现了完整的 SSE 事件推送逻辑（`drain_push_events` + `ChangeEvent::to_value`），但 `handle_request` 路由表中 `/dsqp/events/` 实际调用的是 `http_dsqp::handle_sse_events`，后者是仅返回心跳的空 stub：

```rust
// http_dsqp.rs:169-174
pub async fn handle_sse_events(...) -> ... {
    Ok(sse_heartbeat_response())  // 永远返回心跳，不推送事件
}
```

`http.rs:929` 的完整实现**恒不被执行**。若未来需要真 SSE 推送，需将路由指向 `http.rs` 版本或删除死代码。

---

### 🟡-2: `format_sse_event` 未转义 `data:` 行内换行

**位置**: `src/mcp/http_sse.rs:79-88`

```rust
pub fn format_sse_event(event: &str, data: &str) -> String {
    let data_lines: Vec<&str> = data.split('\n').collect();
    let mut result = format!("event: {}\n", event);
    for line in data_lines {
        result.push_str(&format!("data: {}\n", line));
    }
    result.push('\n');
    result
}
```

SSE 规范要求多行 `data:` 字段每行加 `data:` 前缀，当前实现**确实做了逐行前缀**，符合规范。但 `data:` 行内的 `\r`（回车）未处理——若 JSON  payload 含 `\r\n`，SSE 帧边界会被破坏。

**建议**：`data` 中的 `\r` 替换为 `\\r` 或移除。

---

### 🟡-3: `handle_batch` 无 batch 内单条失败隔离

**位置**: `src/mcp/http.rs:740-748`

```rust
let responses: Vec<serde_json::Value> = requests
    .iter()
    .map(|r| {
        serde_json::to_value(server.handle_raw(&r.to_string()))
            .unwrap_or_else(|_| json!({"error": "serialization failed"}))
    })
    .collect();
```

批量请求中若单条请求 panic（`handle_raw` 内部异常），`unwrap_or_else` 会捕获序列化错误，但**不会隔离原始 panic**。若 `handle_raw` 发生 `panic!`，整个批量请求崩溃。

**缓解**：当前 `handle_raw` 内部无 `panic!`（仅 `match` + `format!`），风险低。

---

### 🟡-4: `extract_or_create_session` 对伪造/无效 session ID 静默创建新 session

**位置**: `src/mcp/http.rs:752-766`

```rust
pub(super) fn extract_or_create_session<B>(req, sessions) -> String {
    if let Some(id) = req.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()) {
        if sessions.has(id) { return id.to_string(); }
    }
    sessions.create()  // 无效/伪造 ID → 静默创建新 session
}
```

攻击者可发送任意 `Mcp-Session-Id` 头，若不存在则自动创建新 session。这本身不直接危害（新 session 仍需 API Key 认证），但可能导致 session  ID 预测攻击（若 CSPRNG 故障返回空字符串则跳过认证检查）。

---

## 已确认安全的设计

1. **Body 大小限制全覆盖**：`http_dsqp.rs:28-76` + `http_mcp.rs:26-77` + `http_sql.rs:29-66` 均实现 Content-Length 预检 + collect 后双重校验（32MB）。
2. **RateLimiter**：`http.rs` 层面对 `/mcp`, `/dsqp`, `/sql` 及部分 `/api/*` 端点限流。
3. **LeaderRedirect**：写请求在 Follower 节点返回 307 重定向到 Leader，防止脑裂。
4. **2PC RPC 内联**：`handle_2pc_rpc` 直接操作 `StorageBackend` 事务接口，不走 DSQP 执行路径，避免递归 + 误拦截。
5. **API Key 常量时间比较**：`http_security.rs:105` 使用 `subtle::ConstantTimeEq` 防计时侧信道。
6. **Session ID CSPRNG**：`http_session.rs:133` 使用 `crypto::rng::fill_random` 128 位随机值。
7. **CORS 白名单**：默认仅 localhost，配置 `PKS_SERVER_ALLOWED_ORIGINS` 后按白名单回显，不发 `Allow-Credentials`。

---

## 统计

| 严重度 | 数量 | 说明 |
|--------|------|------|
| 🔴 | 0 | SM9 中间件已接线且可编译（原 🔴-1 结论已过时，降级为 ⚪） |
| 🟠 | 0 | — |
| 🟡 | 4 | 死代码/转义/隔离/session 创建策略 |

---

## 修复记录

（本轮无代码修复，仅校正过时结论。）

---

## 100% 源码核验章

**核验日期**：2026-08-07  
**核验人**：ZCode  
**核验方式**：逐项 grep + Read 源码 + cargo check --lib

| 编号 | 原结论 | 核验结果 | 备注 |
|------|--------|----------|------|
| ⚪-1 (原🔴-1) | `sm9_auth_middleware.rs` 引用不存在的符号 | **结论过时** | `http_security.rs:113-139` 定义了 `AuthMethod` + `classify_auth`；`http.rs:252` 已接线 `dispatch_sm9`；`cargo check --lib` 零错误 |
| 🟡-1 | `handle_sse_events` 私有实现是死代码 | **正确** | `http.rs:323` 路由到 `http_dsqp::handle_sse_events`（心跳 stub）；`http.rs:977` 完整实现恒不执行 |
| 🟡-2 | `format_sse_event` 未处理 `\r` | **正确** | `http_sse.rs:79-88` 仅 split `\n`，`\r\n` 会破坏 SSE 帧边界 |
| 🟡-3 | `handle_batch` 无 panic 隔离 | **正确** | `http.rs:117-123` `handle_raw` 在 map 内，panic 会传播至整个批量请求 |
| 🟡-4 | `extract_or_create_session` 伪造 ID 静默创建新 session | **正确** | `http.rs:752-766` 无效 ID 走 `sessions.create()` |

**编译验证**：`cargo check --lib` 零错误（本报告仅校正结论，未修改代码）。
