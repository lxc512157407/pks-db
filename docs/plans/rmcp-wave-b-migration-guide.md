# Plan24 Wave B 迁移指南：registry.rs → `#[tool]` 宏

> ⚠️ **本文档方案已被推翻（2026-08-26 标注）**：Wave B 实际定案走 **ToolRouter + with_route**
> （见 `rmcp-spike-checklist.md` Wave B 段「设计定案」）——registry.rs 保持工具元数据单一事实源，
> rmcp 层经 `registry_tool()` 转换挂路由，**不用 `#[tool]` 宏**（理由：防宏与 registry 双写漂移）。
> 本文的 §2 宏三式/§5 分日迁移路线均未实施且不再实施；§3 业务零改动与 §6 不动清单已按 ToolRouter
> 方案兑现。勿按本文施工。

> **前置**：rmcp Spike Go；Wave A 双轨骨架已建立
> **目标**：`src/mcp/server/registry.rs` 手写 schema → rmcp `#[tool]` 宏自动生成
> **铁律**：产品语义零改动，只改协议层包装

---

## 1. 现状分析

当前 `registry.rs` 定义 5 个工具 + 3 个资源 + 2 个 prompt，全部手写 `serde_json::json!`：

| 工具 | 复杂度 | 迁移难度 | 备注 |
|------|--------|----------|------|
| `dsqp_execute` | 高（`oneOf` 9 种操作） | ★★★★ | 最大工具，description 巨型 |
| `create_table` | 中（字段定义数组） | ★★ | 单 shape，字段枚举清晰 |
| `list_tables` | 低（空 object） | ★ | 零参数 |
| `get_stats` | 低（空 object） | ★ | 零参数 |
| `admin` | 中（action 枚举） | ★★ | action enum 直译 |

**资源**：rmcp 3.x 已 deprecated `resources/*`，改用 `extensions` 或 tool 返回。Wave B 不迁移资源，留 Wave C 决定是否移除。

**Prompt**：同理，rmcp 3.x deprecated `prompts/*`。Wave B 不迁移，留 Wave C。

---

## 2. 迁移模式

### 2.1 简单工具（list_tables / get_stats）

**当前**（registry.rs:193-218）：
```rust
json!({
    "name": "list_tables",
    "description": "列出所有已注册的表（entity）。",
    "inputSchema": { "type": "object", "properties": {} },
})
```

**目标**（#[tool] 宏）：
```rust
#[tool(
    name = "list_tables",
    description = "列出所有已注册的表（entity）。",
    read_only_hint = true,
    destructive_hint = false,
    idempotent_hint = true,
    open_world_hint = false,
)]
fn list_tables() -> String {
    // 复用现有 call_list_tables 逻辑
}
```

### 2.2 枚举型工具（admin）

**当前**（registry.rs:219-245）：
```rust
json!({
    "name": "admin",
    "description": "管理操作：backup / restore。",
    "inputSchema": {
        "type": "object",
        "properties": {
            "action": {
                "type": "string",
                "enum": ["backup", "restore"],
                "description": "管理操作类型"
            }
        },
        "required": ["action"]
    }
})
```

**目标**：
```rust
#[tool(
    name = "admin",
    description = "管理操作：backup（数据库备份）/ restore（从备份恢复）。",
    read_only_hint = false,
    destructive_hint = true,
    idempotent_hint = false,
    open_world_hint = false,
)]
fn admin(args: AdminArgs) -> String {
    // AdminArgs 结构体自动生成 schema
}
```

**AdminArgs 定义**：
```rust
#[derive(serde::Deserialize)]
struct AdminArgs {
    /// 管理操作类型
    action: AdminAction,
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
enum AdminAction {
    Backup,
    Restore,
}
```

### 2.3 复杂工具（dsqp_execute）

**当前**：`oneOf` 9 种操作，每种有独立 required 字段。

**迁移策略**：不拆成 9 个工具（会破坏 DSQP v1.5 统一入口语义），保持单工具 + `operation` 字段路由。

**目标**：
```rust
#[tool(
    name = "dsqp_execute",
    description = "DSQP 统一操作入口...（巨型 description 从 doc comment 迁移）",
    read_only_hint = false,
    destructive_hint = true,
    idempotent_hint = false,
    open_world_hint = true,
)]
fn dsqp_execute(args: DsqpExecuteArgs) -> CallToolResult {
    // 复用现有 call_dsqp 逻辑（tools.rs:34）
    // 返回类型化结果（而非 String）
}
```

**DsqpExecuteArgs 定义**：
```rust
#[derive(serde::Deserialize)]
struct DsqpExecuteArgs {
    /// DSQP 操作类型
    operation: String,
    /// 目标表名
    table: Option<String>,
    /// 数据（insert 时使用）
    data: Option<serde_json::Value>,
    // ... 其余字段保持 Option（DSQP 内部按 operation 路由）
}
```

**description 巨型文本迁移**：从 registry.rs:12-113 的 `json!({ "description": "..." })` 迁移到函数 doc comment：
```rust
/// DSQP v1.5 统一操作入口。通过 operation 指定 9 种操作之一，server 自动路由到最优引擎。
///
/// 各操作所需参数：
/// • insert — table(必填), data(必填, 对象=单条/数组=批量), mode(可选: create|upsert), ttl(可选, 秒)
/// • query — table(必填), select/filters/order_by/page/page_size/...
/// ...
///
/// filters 运算符: > >= < <= = != $in $contains $regex $like $or $and $not
```

---

## 3. 调用链迁移

### 3.1 当前调用链

```text
handle_tools_call (handlers.rs:58)
  ↓ match tool_name
  ↓ "dsqp_execute" => self.call_dsqp(&args)  // tools.rs:34
  ↓ Ok(text) => jsonrpc::success(req.id, json!({ "content": [...], "isError": false }))
```

### 3.2 目标调用链（rmcp）

```text
rmcp Tower service
  ↓ route to #[tool] fn
  ↓ dsqp_execute(args: DsqpExecuteArgs) -> CallToolResult
  ↓ Content::text(result.text) / Content::error(result.error)
```

**关键**：`call_dsqp` / `call_create_table` 等业务逻辑函数**不改名、不移动**，只改上层协议包装。

---

## 4. 测试迁移映射

| 现有测试文件 | 测试内容 | Wave B 迁移动作 |
|-------------|---------|----------------|
| `mcp_server_tools_tests.rs` | `handle_tools_call` 语义 | 改为直调 `#[tool]` fn，断言 `CallToolResult` |
| `mcp_tools_call_dsqp_tests.rs` | `call_dsqp` 各操作 | 不动（业务逻辑层） |
| `mcp_tools_route_tests.rs` | `route_operation` 智能路由 | 不动（DSQP 内部） |
| `mcp_tools_transact_tests.rs` | 事务 saga/pipeline | 不动 |
| `mcp_tools_admin_tests.rs` | admin backup/restore | 改上层调用为直调 `#[tool]` fn |
| `mcp_jsonrpc_tests.rs` | JSON-RPC 协议层 | **删除或改为 rmcp handler 测试** |
| `mcp_protocol_attack_tests.rs` | 协议攻击（畸形 JSON-RPC） | **改为 rmcp 等价攻击测试** |
| `mcp_registry_tests.rs` | registry schema 验证 | **改为 `#[tool]` 宏输出验证** |

---

## 5. 迁移顺序（推荐）

1. **Day 1**：`list_tables` / `get_stats` / `admin`（简单工具，验证 pipeline）
2. **Day 2**：`create_table`（中等复杂度）
3. **Day 3**：`dsqp_execute`（最复杂，description 巨型文本迁移）
4. **Day 4**：攻击测试迁移 + 回归

---

## 6. 不动清单（防蔓延）

- `src/mcp/server/tools.rs` 的 `call_dsqp` / `call_create_table` 等业务函数
- `src/mcp/server/tools_route.rs` 的 `route_operation` 智能路由
- `src/mcp/server/tools_transact.rs` / `tools_translate.rs` / `tools_admin.rs`
- `src/mcp/http.rs` 认证路由层
- `src/mcp/sm9_auth_middleware.rs`

---

## 7. rmcp 类型映射速查

| 自研类型 | rmcp 类型 | 备注 |
|---------|----------|------|
| `JsonRpcResponse` → `json!({ "content":[...], "isError":... })` | `CallToolResult` | `Content::text()` / `Content::error()` |
| `JsonRpcRequest` | `CallToolRequest` | rmcp 自动反序列化 |
| `registry::mcp_tools()` → `Vec<Value>` | `#[tool]` 宏自动生成 `ListToolsResult` | |
| `registry::mcp_resources()` → `Vec<Value>` | **deprecated** | Wave C 移除或转 extensions |
| `registry::mcp_prompts()` → `Vec<Value>` | **deprecated** | Wave C 移除或转 extensions |
| `jsonrpc::success(id, result)` | rmcp 自动处理 | |
| `jsonrpc::error(id, code, msg)` | `McpError` | |
