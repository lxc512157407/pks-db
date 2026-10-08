# MCP 协议深度解析

> 面向研究者和高级开发者。本文档深入剖析 PKS-DB 的 MCP（Model Context Protocol）服务端实现，涵盖架构设计、JSON-RPC 2.0 协议、DSQP v1.5 智能路由层、Streamable HTTP 传输及完整工具/资源/提示定义。

---

## 目录

- [MCP Server 架构总览](#mcp-server-架构总览)
- [协议版本与核心特性](#协议版本与核心特性)
- [DSQP v1.5 智能路由层](#dsqp-v15-智能路由层)
- [5 个 MCP 工具](#5-个-mcp-工具)
- [3 个 MCP 资源](#3-个-mcp-资源)
- [2 个 MCP 提示模板](#2-个-mcp-提示模板)
- [Streamable HTTP 传输](#streamable-http-传输)
- [启动方式](#启动方式)

---

## MCP Server 架构总览

**源码位置**: [`src/mcp`](../../crates/pks-mcp/src/)

PKS-DB 自研了轻量级 MCP 服务端，零额外依赖（仅 serde_json + tokio + hyper），将全部 DSQP 能力暴露给 AI Agent。

### 模块结构

```
src/mcp/
├── mod.rs              # 模块导出（stdio 默认 + HTTP feature-gated）
├── server/
│   ├── mod.rs          # McpServer 主结构，JSON-RPC over stdin/stdout
│   ├── handlers.rs     # 方法处理器（initialize/tools/resources/prompts）
│   ├── registry.rs     # Tool/Resource/Prompt 静态定义
│   ├── tools.rs        # DSQP v1.5 路由层（9 ops → 65+ 内部操作）
│   ├── tools_route.rs  # 9 个 DSQP 操作 → DsqpOperation 智能路由
│   ├── tools_translate.rs # 过滤器翻译、select 解析、聚合函数解析
│   ├── tools_transact.rs  # 事务（saga/pipeline）字段填充
│   ├── tools_admin.rs     # 管理工具（create_table/list_tables/get_stats/admin）
│   └── jsonrpc.rs      # JSON-RPC 2.0 类型
├── http.rs             # Streamable HTTP 传输（POST/GET/DELETE /dsqp）
├── http_session.rs     # 会话管理（Mcp-Session-Id）
└── http_sse.rs         # SSE（Server-Sent Events）流式响应
```

### McpServer 主结构

[`server/mod.rs`](../../crates/pks-mcp/src/server/mod.rs) 中的 `McpServer` 是核心入口：

```rust
pub struct McpServer {
    pub(crate) db: Arc<PksDb>,
}
```

stdio 模式下，`serve()` 方法逐行读取 stdin 的 JSON-RPC 请求，处理后逐行写回 stdout：

```rust
pub fn serve(&self) {
    loop {
        line.clear();
        stdin.lock().read_line(&mut line);
        let response = self.handle_raw(trimmed);
        writeln!(stdout, "{}", json_str);
    }
}
```

`handle_raw()` 是统一分发入口（同时被 stdio 和 HTTP 调用），根据 `method` 字段路由：

| JSON-RPC 方法 | 处理 |
|---------------|------|
| `initialize` / `initialized` | 握手 |
| `tools/list` | 列出所有工具 |
| `tools/call` | 调用工具 → DSQP 操作 |
| `resources/list` + `resources/read` | 表 schema / 统计信息 |
| `prompts/list` + `prompts/get` | 预设查询模板 |

---

## 协议版本与核心特性

PKS-DB MCP 服务端实现 **2025-11-25** 协议版本，相比旧版 2024-11-05 的主要升级：

| 特性 | 说明 |
|------|------|
| **结构化工具输出** | `isError` 字段明确区分成功/失败，而非靠异常推断 |
| **工具注解 (Annotations)** | `readOnlyHint`、`destructiveHint`、`idempotentHint`、`openWorldHint` 帮助 AI Agent 预判操作影响 |
| **Streamable HTTP 传输** | 替代旧版 HTTP+SSE 双端点，统一为单一 `/mcp` 端点 |
| **会话管理** | 通过 `Mcp-Session-Id` Header 管理有状态会话 |

工具注解示例（来自 [`registry.rs`](../../crates/pks-mcp/src/server/registry.rs)）：

```json
"_meta": {
    "annotations": {
        "readOnlyHint": false,
        "destructiveHint": true,
        "idempotentHint": false,
        "openWorldHint": true
    }
}
```

---

## DSQP v1.5 智能路由层

**源码位置**: [`server/tools/`](../../crates/pks-mcp/src/server/tools/) · [`tools_route.rs`](../../crates/pks-mcp/src/server/tools_route.rs) · [`tools_translate.rs`](../../crates/pks-mcp/src/server/tools_translate.rs)

这是 MCP 层最核心的设计：将 AI 友好的 9 个高层操作智能路由到 65+ 个内部 `DsqpOperation`。

### 统一入口：`call_dsqp`

```rust
pub fn call_dsqp(&self, args: &Value) -> Result<String, String> {
    let op_str = args.get("operation").and_then(|v| v.as_str())?;
    let is_v2 = matches!(op_str, "insert"|"query"|"update"|"delete"|"transact"|"memory"|"watch"|"graph"|"actuate");
    let req = if is_v2 {
        self.build_request_v2(args, op_str)?  // v2 智能路由
    } else {
        self.build_request_legacy(args)?      // legacy 直通（向后兼容）
    };
    let resp = self.db.execute(&req)?;
    serde_json::to_string_pretty(&resp)
}
```

### 路由与翻译流程

`build_request_v2` 完成以下转换：

1. **操作路由**：`route_operation(op, args)` 将 9 个高层操作映射到内部 `DsqpOperation`
2. **过滤器翻译**：数学运算符 `>` → `$gt`、`>=` → `$gte`、`<` → `$lt` 等
3. **select 解析**：点号跨表语法 → 内部 `fields HashMap`
4. **公共字段填充**：top_k、query_text、vector、pagination、order_by、aggregate 等

```rust
// 过滤器翻译：> >= < <= = != → $gt $gte $lt $lte $eq $ne
let filters = translate_filters(&f);

// select 点号语法解析：["name", "orders.amount"] → fields HashMap
let fields = parse_select(arr, &table);
```

### 9 个 DSQP 高层操作

| 操作 | 路由目标 | 说明 |
|------|----------|------|
| `insert` | Insert / BatchInsert | 写入（对象=单条，数组=批量） |
| `query` | Select / VectorSearch / TextSearch | 查询（支持向量/全文/混合） |
| `update` | Update | 条件更新 |
| `delete` | Delete | 条件删除 |
| `transact` | Saga / Pipeline | 事务编排 |
| `memory` | Remember / Recall / Forget | Agent 记忆 |
| `watch` | Subscribe / Poll | 实时变更订阅 |
| `graph` | KG 操作 | 知识图谱 |
| `actuate` | 系统维护 | 执行动作 |

!!! tip "调试模式"
    设置环境变量 `PKS_MCP_DEBUG=1` 可打印完整的 DSQP → DsqpRequest 翻译链路。

---

## 5 个 MCP 工具

完整定义见 [`registry.rs`](../../crates/pks-mcp/src/server/registry.rs)。

| 工具 | 说明 | 注解 |
|------|------|------|
| `dsqp_execute` | DSQP v1.5 统一入口，支持全部 9 种操作 | destructive, openWorld |
| `create_table` | 注册实体 schema（table_name + fields） | idempotent |
| `list_tables` | 列出所有已注册的表 | readOnly, idempotent |
| `get_stats` | 缓存命中率、表列表、内存使用统计 | readOnly, idempotent |
| `admin` | 数据库备份（backup）/ 恢复（restore） | destructive |

`dsqp_execute` 使用 JSON Schema `oneOf` 定义 9 个子操作的参数 schema，AI Agent 可根据 schema 自动生成正确参数。

---

## 3 个 MCP 资源

| 资源 URI | 名称 | 内容 |
|----------|------|------|
| `pks://info` | PKS-DB 信息 | 版本、DSQP 版本、支持的操作列表 |
| `pks://schema` | 表 Schema | 所有已注册表的 schema 定义 |
| `pks://audit` | 审计日志 | 最近 100 条写操作审计记录 |

---

## 2 个 MCP 提示模板

| 提示名 | 说明 | 参数 |
|--------|------|------|
| `search_similar` | 搜索相似文档（向量 + 全文混合检索） | `table`, `query` |
| `insert_and_remember` | 插入数据并同步存入 Agent 记忆 | `table`, `data` |

---

## Streamable HTTP 传输

**源码位置**: [`http/`](../../crates/pks-mcp/src/http/) · [`http_session.rs`](../../crates/pks-mcp/src/http_session.rs) · [`http/handle.rs`](../../crates/pks-mcp/src/http/http_handle_request.rs)

基于 Hyper 1.x 实现的 2025-11-25 Streamable HTTP 传输，替代旧版 HTTP+SSE 双端点模式。

### 端点设计

| 方法 | 路径 | 功能 |
|------|------|------|
| `POST` | `/mcp` | JSON-RPC 请求（同步 JSON 或 SSE 流式响应） |
| `GET` | `/mcp` | SSE 通知流（服务端推送） |
| `DELETE` | `/mcp` | 关闭会话 |
| `GET` | `/health` | 健康检查 |

### 响应模式协商

`POST /dsqp` 根据 `Accept` Header 选择响应模式：

```rust
let want_sse = accept.contains("text/event-stream");
if want_sse {
    http_sse::build_sse_response(body_str, is_batch, server, &session_id)
} else {
    // 同步 JSON 响应
    let response = server.handle_raw(body_str);
    session_json_response(StatusCode::OK, &val, &session_id)
}
```

### 会话管理

首次请求自动创建会话，通过 `Mcp-Session-Id` Header 返回。后续请求携带此 Header 复用会话：

```rust
fn extract_or_create_session(req, sessions) -> String {
    if let Some(id) = req.headers().get("mcp-session-id") {
        if sessions.has(id) { return id; }
    }
    sessions.create()  // 创建新会话
}
```

### 批量请求

`POST /dsqp` 支持批量 JSON-RPC（数组形式），每条请求独立处理后聚合返回：

```rust
fn handle_batch(body_str: &str, server: &McpServer) -> Value {
    let requests: Vec<Value> = serde_json::from_str(body_str)?;
    let responses = requests.iter()
        .map(|r| server.handle_raw(&r.to_string()))
        .collect();
    Value::Array(responses)
}
```

### 健康检查

```json
GET /health
→ {
    "status": "ok",
    "server": "pks-db-mcp",
    "protocolVersion": "2025-11-25"
}
```

---

## 启动方式

**源码位置**: [`src/main.rs`](../../src/main.rs)

| 模式 | 命令 | 适用场景 |
|------|------|----------|
| **stdio** | `pks-db --mcp` | CLI / Agent 子进程（逐行 JSON-RPC） |
| **Streamable HTTP** | `pks-db --server 0.0.0.0:3000` | 网络服务 / 多客户端 / SSE 流式 |

stdio 模式零网络开销，适合作为 AI Agent 的子进程嵌入；HTTP 模式支持远程连接、会话管理和 SSE 流式推送，适合生产部署。

!!! note "Feature Gate"
    HTTP 传输通过 `http-server` feature 门控启用，stdio 模式始终可用。零额外依赖（除 hyper 外）。
