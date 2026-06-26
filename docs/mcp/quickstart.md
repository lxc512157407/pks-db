# MCP 快速接入

> PKS-DB 原生支持 MCP 协议。配置 5 分钟，然后通过对话操作数据库——不需要写代码。

---

## 1. 启动 MCP 服务

### 方式一：stdio 模式（推荐）

编辑器直接启动 PKS-DB 进程，通过 stdin/stdout 通信。

```json
// 在编辑器的 mcp.json 中配置
{
  "mcpServers": {
    "pks-db": {
      "command": "pks-db",
      "args": ["--mcp"]
    }
  }
}
```

### 方式二：HTTP 模式

```bash
# 启动本地 HTTP 服务（仅 loopback，无需 API Key）
pks-db --mcp-http 127.0.0.1:3000
```

验证：

```bash
curl http://127.0.0.1:3000/health
# → {"status":"ok","server":"pks-db-mcp"}
```

若需暴露到局域网（需 API Key）：

```bash
$env:PKS_MCP_API_KEY = "your-secret-key"
pks-db --mcp-http 0.0.0.0:8080
```

---

## 2. 编辑器配置

### Trae

在 `.trae/mcp.json`：

```json
{
  "mcpServers": {
    "pks-db": {
      "command": "pks-db",
      "args": ["--mcp"]
    }
  }
}
```

重启 Trae，在对话中直接说："创建一个 users 表"。

### VS Code / Cursor

在 `.vscode/mcp.json` 或 Cursor Settings → MCP：

```json
{
  "mcpServers": {
    "pks-db": {
      "command": "pks-db",
      "args": ["--mcp"]
    }
  }
}
```

### Claude Desktop

```json
{
  "mcpServers": {
    "pks-db": {
      "command": "pks-db",
      "args": ["--mcp"]
    }
  }
}
```

---

## 3. 环境变量

| 变量 | 说明 | 默认值 |
|------|------|--------|
| `PKS_MCP_API_KEY` | HTTP 模式 API Key（非 loopback 必填） | 无 |
| `PKS_MCP_HOST` | HTTP 模式监听地址 | `127.0.0.1` |
| `PKS_MCP_PORT` | HTTP 模式监听端口 | `3000` |
| `PKS_DB_PATH` | 数据存储路径 | `./data` |

---

## 4. 验证 MCP 正常工作

启动后，AI 可以看到 5 个工具。

对话中试试：

| 对话 | 预期效果 |
|------|---------|
| "创建一个 users 表" | AI 调用 `create_table` 工具 |
| "往 users 表插入一条数据" | AI 调用 `dsqp_execute` 工具 |
| "查询 users 表的数据" | AI 查询并返回结果 |
| "当前有哪些表" | AI 调用 `list_tables` 工具 |

---

## 5. 可用的 MCP 工具

| 工具名 | 用途 |
|--------|------|
| `dsqp_execute` | 执行 DSQP 操作（query/insert/update/delete 等全部 9 种） |
| `create_table` | 创建新表 |
| `list_tables` | 列出所有表及 Schema |
| `get_stats` | 获取缓存命中率、存储量等统计 |
| `admin` | 管理操作（备份/恢复） |

> 详见 [MCP 工具详解](tools.md)

---

## 6. 框架接入

PKS-DB 是标准 MCP，所有支持 MCP 的框架开箱即用：

**LangChain**：
```python
from langchain_mcp_adapters.client import MultiServerMCPClient

client = MultiServerMCPClient({
    "pks-db": {
        "command": "pks-db",
        "args": ["--mcp"]
    }
})
tools = client.get_tools()
```

**LlamaIndex**：
```python
from llama_index.tools.mcp import McpToolSpec

tools = McpToolSpec(
    command="pks-db",
    args=["--mcp"]
).to_tool_list()
```

**魔搭（ModelScope）**：在 Agent 配置中添加 MCP Server：
```json
{"mcp_servers": [{"command": "pks-db", "args": ["--mcp"]}]}
```

**CrewAI / AutoGen / Dify / Coze**：同样配置，核心不变——`pks-db --mcp`。

> 详见 [框架集成](frameworks.md)

---

## 下一步

- [基本 CRUD](../user-guide/basic-crud.md) — 对话操作数据库
- [条件过滤](../user-guide/filtering.md)
- [表关联查询](../user-guide/table-relations.md)
