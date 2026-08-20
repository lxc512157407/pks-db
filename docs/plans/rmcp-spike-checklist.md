# Plan24 rmcp Spike 验收清单

> **前置**：`docs/plans/plan24.md` §P0 Spike + 依赖 pin
> **铁律**：网络/registry 恢复后执行；每项必须人工验证，不能假设 rmcp 行为正确

---

## 环境准备

- [x] 网络恢复（2026-08-20；根因 = Windows 注册表残留死代理 127.0.0.1:7897，cargo libcurl 继承之；`CARGO_HTTP_PROXY=''` 覆盖后恢复）
- [x] `cargo check --lib` 基线通过（Finished 26.76s，2026-08-20）
- [x] `Cargo.toml` 已加 `rmcp = "=3.0.0-beta.1"` + `mcp-sdk = []`（本轮已落地）
- [x] `src/mcp/server/rmcp_engine.rs` 骨架已创建（本轮已落地）

---

## 验证项 1：rmcp 依赖可解析 + feature 名正确 ✅（2026-08-20 已验证）

**命令**：
```bash
cargo check --lib --features mcp-sdk 2>&1 | head -40
```

**通过标准**：
- `rmcp` crate 成功下载并编译
- `transport-streamable-http-server` feature 存在（无 "unknown feature" 错误）
- 如果 feature 名不对：查阅 `docs.rs/rmcp` 或 `rmcp/src/lib.rs` 修正 `Cargo.toml`

**advisor 提醒**：rmcp 3.x 刚发布三周，feature 名可能与文档有偏差。如果 `transport-streamable-http-server` 不存在，常见候选：
- `transport-streamable-http`
- `transport-http`
- `server`
- 查看 `rmcp/Cargo.toml` 的 `[features]` 段确认

**验证结果（2026-08-20）**：
- `cargo check --lib --features mcp-sdk` → Finished，0 error
- Cargo.lock 解析：`rmcp 3.0.0-beta.1`（`registry+https://github.com/rust-lang/crates.io-index`）
- `transport-streamable-http-server` 为有效 feature 名（rmcp-3.0.0-beta.1/Cargo.toml:160，展开 = `transport-streamable-http-server-session` + `server-side-http` + `transport-worker`）
- rmcp 3.x 正式版（3.0.0/3.0.1/3.1.x）已存在；当前 pin `=3.0.0-beta.1` 有效，Wave A 前可评估升级到 `=3.0.1`（Spike 结论记录时再决策）

---

## 验证项 2：Tower service 可挂到现有 hyper 路由

**方法**：
1. 在 `rmcp_engine.rs` 实现 `serve_rmcp(db: Arc<PksDb>) -> Option<()>`
2. 构造 rmcp `Router` / `Server` / `Service`（根据 rmcp API）
3. 在 `http_mcp.rs` 的 `handle_mcp_post` 中加 `#[cfg(feature = "mcp-sdk")]` 分支：
   ```rust
   #[cfg(feature = "mcp-sdk")]
   if let Some(()) = server.serve_rmcp(Arc::clone(&server.db)) {
       return; // rmcp 已处理
   }
   // 否则 fallback 到现有 handle_raw
   ```
4. 启动 HTTP server，发 POST /mcp

**通过标准**：
- `tools/list` 返回 PKS-DB 工具列表（非空）
- `tools/call` 调用 `dsqp_execute` 能返回正确 DSQP 响应
- SM9 认证分支在 rmcp 之前短路（见验证项 4）

---

## 验证项 3：旧客户端互操作（2025-11-25 initialize）

**方法**：
1. 手动构造 2025-11-25 协议 `initialize` 请求：
   ```json
   {
     "jsonrpc": "2.0",
     "id": 1,
     "method": "initialize",
     "params": {
       "protocolVersion": "2025-11-25",
       "capabilities": {},
       "clientInfo": {"name": "test", "version": "1.0"}
     }
   }
   ```
2. 发送到 `POST /mcp`

**通过标准**：
- rmcp 自动版本协商，回落协议版本
- 响应包含 `protocolVersion` 字段（不报错）
- 后续 `tools/list` 正常响应

**no-go 条件**：rmcp 拒绝 2025-11-25 客户端（不兼容）→ 放弃 adopt

---

## 验证项 4：SM9 认证兼容 + rmcp OAuth 可关闭

**方法**：
1. 带 SM9 头的请求发到 `POST /mcp`
2. 检查 `transport-streamable-http-server` feature 的依赖树：
   ```bash
   cargo tree -p rmcp --features transport-streamable-http-server
   ```

**通过标准**：
- SM9 头请求正常通过 `handle_mcp_post` 第一道门（http.rs auth 分支）
- `cargo tree` 输出**不含** `oauth2` / `aws_lc_rs` / `reqwest`
- 如果输出含 `oauth2`：检查 rmcp 是否有 feature flag 关闭 OAuth；如果没有 → no-go

---

## 验证项 5：`server/discover` 返回结构

**方法**：
1. 调用 rmcp 的 `server/discover` 端点（如果存在）
2. 或者检查 rmcp 自动生成的 capabilities 结构

**通过标准**：
- 返回 tools 列表（与 `tools/list` 一致）
- `extensions` 字段可挂 `dsqp_features`
- 不泄露内部 DSQP 实现细节

---

## 验证项 6：依赖体积审计

**命令**：
```bash
cargo tree -p rmcp --features transport-streamable-http-server --depth 1
```

**通过标准**：
- 无 `axum`
- 无 `reqwest`（除非 `transport-streamable-http-server` 内部需要）
- 无 `oauth2`
- 无 `aws_lc_rs`

**如果违反**：评估是否可以通过 feature 组合排除；如果不能 → no-go

---

## 验证项 7：官方 MCP client 连通

**方法**：
1. 用官方 MCP Inspector（如果可达）或 `mcp-client` CLI 连接 `POST /mcp`
2. 执行 `tools/list` + `tools/call dsqp_execute`

**通过标准**：
- tools/list 返回 PKS-DB 工具
- tools/call 执行简单 SELECT 返回正确数据
- 无协议错误

---

## 验证项 8：端到端延迟 baseline

**方法**：
1. 自研引擎 baseline：`time curl -X POST http://localhost:8080/mcp -d '{"jsonrpc":"2.0","id":1,"method":"tools/list"}'`
2. rmcp engine：同一请求，同一机器

**通过标准**：
- `tools/list` P99 不退化超 50%（例如 baseline 2ms → rmcp 不超过 3ms）
- `tools/call dsqp_execute`（简单 SELECT）P99 不退化超 50%

**如果退化超 50%**：分析瓶颈（serde 转换？Tower 层？），记录性能债，不一定是 no-go

---

## Go / No-Go 决策矩阵

| 条件 | 决策 |
|------|------|
| 验证项 1-4 全部通过 + 验证项 6 无 bloat | **Go**：进入 Wave A |
| 验证项 4 SM9 分流必须改 rmcp 内部 | **No-go**：转 Plan B（自研 Wave1+2） |
| 验证项 6 cargo tree 含 axum/reqwest/oauth2/aws_lc_rs 且无法排除 | **No-go**：同上 |
| 验证项 3 旧客户端不兼容 | **No-go**：同上 |
| 验证项 5 server/discover 无法挂 extensions | **降级 Go**：先实现基础 tools/list/call，discover 留 Wave C |

---

## Wave A 前置代码改动清单（Go 后执行）

- [ ] `src/mcp/server/mod.rs`：加 `#[cfg(feature = "mcp-sdk")] pub mod rmcp_engine;`
- [ ] `src/mcp/server/rmcp_engine.rs`：完整实现 rmcp server handler
- [ ] `src/mcp/http_mcp.rs`：`handle_mcp_post` 加 `#[cfg(feature = "mcp-sdk")]` 分发
- [ ] `src/mcp/server/handlers.rs`：现有实现整体搬入 `legacy_engine` 或保留 `#[cfg(not(feature = "mcp-sdk"))]`
- [ ] CI matrix 加 `mcp-sdk` 维度
