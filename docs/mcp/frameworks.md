# 框架集成指南

> **PKS-DB 是一个标准 MCP Server。** 只要框架支持 MCP，就能直接用。你不需要装任何 PKS-DB 插件——配一个 MCP 连接地址即可。

---

## 适用范围

PKS-DB 支持任何 MCP 兼容的 AI 框架，接入方式只有两种：

| 接入方式 | 配置 | 适用场景 |
|----------|------|----------|
| **stdio** | `command: "pks-db", args: ["--mcp"]` | 本地开发，框架启动子进程 |
| **HTTP** | `url: "http://127.0.0.1:3000/dsqp"` | 远程/多客户端共享（需 `http-server` feature） |

不管用哪个框架，AI 能调用的工具都一样：

| MCP 工具 | 能力 |
|----------|------|
| `dsqp_execute` | 执行所有 DSQP 操作（CRUD/向量检索/全文检索/混合搜索/Agent 记忆/事务/图） |
| `create_table` | 建表 |
| `list_tables` | 查看所有表结构 |
| `get_stats` | 运行统计（缓存命中率等） |
| `admin` | 备份/恢复 |

---

## LangChain

### 方式一：langchain-mcp-adapters（推荐）

```bash
pip install langchain-mcp-adapters
```

```python
from langchain_mcp_adapters.client import MultiServerMCPClient

client = MultiServerMCPClient({
    "pks-db": {
        "command": "pks-db",
        "args": ["--mcp"],
        "transport": "stdio"
    }
})

# 加载 MCP 工具
tools = client.get_tools()

# 给 Agent 用
from langgraph.prebuilt import create_react_agent
agent = create_react_agent(llm, tools)

agent.invoke({"messages": [
    {"role": "user", "content": "帮我创建一个学生表，插入 5 条测试数据，然后查成绩大于 80 的"}
]})
```

Agent 会自动把自然语言翻译为 `dsqp_execute` / `create_table` 工具调用。

### 方式二：作为 LangChain Tool 手动注册

```python
from langchain.tools import tool
import requests

@tool
def pksdb_dsqp(query: dict) -> str:
    """执行 DSQP 操作。query 字段必须包含 operation 和 table。
    支持：query/insert/update/delete/transact/memory/watch/graph/actuate"""
    resp = requests.post("http://127.0.0.1:3000/dsqp", json={
        "jsonrpc": "2.0", "method": "tools/call",
        "params": {"name": "dsqp_execute", "arguments": query}
    })
    return resp.json()["result"]
```

---

## LlamaIndex

```bash
pip install llama-index-tools-mcp
```

```python
from llama_index.tools.mcp import McpToolSpec

# stdio 模式
mcp_spec = McpToolSpec(
    command="pks-db",
    args=["--mcp"]
)
tools = mcp_spec.to_tool_list()

# 或 HTTP 模式
mcp_spec = McpToolSpec(url="http://127.0.0.1:3000/dsqp")
tools = mcp_spec.to_tool_list()

# 嵌入 Agent 使用
from llama_index.core.agent import FunctionCallingAgent
agent = FunctionCallingAgent.from_tools(tools, llm=llm)

response = agent.chat("在知识库里搜索 Rust 异步编程相关文档")
```

---

## ModelScope（魔搭）

ModelScope 的 Agent 框架支持 MCP 工具注册：

```python
from modelscope_agent.agent import Agent
from modelscope_agent.tools.mcp_tool import MCPTool

# 注册 PKS-DB 为 MCP 工具
pksdb = MCPTool(
    name="pks-db",
    cfg={
        "command": "pks-db",
        "args": ["--mcp"]
    }
)

agent = Agent(
    llm=llm,
    tools=[pksdb],
    system_prompt="你可以使用 PKS-DB 数据库，支持向量检索、全文搜索和 Agent 记忆"
)

agent.run("帮我记住用户的偏好，然后搜索相关文档")
```

---

## CrewAI

```python
from crewai import Agent, Task, Crew
from crewai_tools import MCPTool

pksdb_tool = MCPTool(
    server_command="pks-db",
    server_args=["--mcp"]
)

researcher = Agent(
    role="数据研究员",
    goal="从知识库中检索和分析数据",
    tools=[pksdb_tool],
    llm=llm
)

task = Task(
    description="搜索 PKS-DB 知识库中关于向量检索的文档，总结前 3 条",
    agent=researcher
)
```

---

## AutoGen（Microsoft）

```python
from autogen_ext.tools.mcp import McpToolAdapter

# stdio 连接
pksdb_adapter = McpToolAdapter(
    server_params={
        "command": "pks-db",
        "args": ["--mcp"]
    }
)

# 注册给 Agent
await pksdb_adapter.register()

# Agent 自动获取 dsqp_execute / create_table 等工具
```

---

## Dify

在 Dify 中通过 MCP 插件接入：

1. Dify 后台 → 插件 → MCP 插件市场
2. 添加 PKS-DB MCP Server：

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

3. 在工作流中直接使用 PKS-DB 工具节点

Dify 的 LLM 会自动将用户意图翻译为 PKS-DB 工具调用。

---

## Coze / 扣子

扣子支持自定义 MCP 插件：

1. 扣子控制台 → 插件 → 新建 MCP 插件
2. 配置 stdio 类型：`pks-db --mcp`
3. 发布后在 Bot 中引用

---

## 自建 Agent（任意 SDK）

任何自己写的 Agent 都可以通过标准 MCP 协议调用 PKS-DB：

```python
import json, subprocess

class PksDbClient:
    """任何 Python 代码都能用的最小 PKS-DB MCP 客户端"""

    def __init__(self, server_url="http://127.0.0.1:3000/dsqp"):
        self.url = server_url

    def _call(self, tool: str, args: dict):
        import requests
        resp = requests.post(self.url, json={
            "jsonrpc": "2.0",
            "method": "tools/call",
            "params": {"name": tool, "arguments": args}
        })
        return resp.json()["result"]

    def execute(self, dsqp: dict):
        """执行任意 DSQP 操作"""
        return self._call("dsqp_execute", dsqp)

    def create_table(self, schema: dict):
        """建表"""
        return self._call("create_table", schema)

    def list_tables(self):
        """列出所有表"""
        return self._call("list_tables", {})


# 使用
db = PksDbClient()
db.create_table({
    "table_name": "users",
    "fields": [
        {"name": "id", "type": "integer", "primary_key": True},
        {"name": "name", "type": "string"},
        {"name": "score", "type": "float"}
    ]
})

result = db.execute({
    "operation": "insert",
    "table": "users",
    "data": [
        {"id": 1, "name": "Alice", "score": 92.5},
        {"id": 2, "name": "Bob", "score": 78.0}
    ]
})
```

---

## 接入对比

| 框架 | 需要安装 | 接入方式 | 复杂度 |
|------|---------|---------|--------|
| LangChain | `langchain-mcp-adapters` | stdio / HTTP | 低 |
| LlamaIndex | `llama-index-tools-mcp` | stdio / HTTP | 低 |
| ModelScope | 内置 | stdio | 低 |
| CrewAI | `crewai-tools` | stdio | 低 |
| AutoGen | `autogen-ext[mcp]` | stdio | 中 |
| Dify | 内置插件 | stdio 配置 | 低 |
| Coze | 内置 | stdio 配置 | 低 |
| 自建 Agent | `requests` | HTTP | 中 |

---

## 工作原理

无论哪个框架，接入后都走同一套流程：

```
用户的自然语言请求
        │
        ▼
  框架的 LLM Agent（LangChain / LlamaIndex / ...）
        │
        │  自动识别：这是一个数据库操作
        │  自动生成：dsqp_execute 工具调用的 arguments
        │
        ▼
  MCP 协议（JSON-RPC 2.0 over stdio or HTTP）
        │
        ▼
  PKS-DB MCP Server
        │
        │  智能路由：query → Select / VectorSearch / TextSearch / HybridSearch
        │  智能融合：BM25 + HNSW + RRF
        │
        ▼
  返回结构化结果
```

**精髓**：你只需要配一次 MCP 连接，所有框架共享同一套 PKS-DB 能力。不需要每个框架单独开发适配器。

---

## 下一步

- 接入编辑器？→ [MCP 集成指南](mcp-integration.md)
- 想学习如何跟 AI 对话操作数据库？→ [渐进式教程](../tutorial/index.md)
- 手动调 DSQP？→ [DSQP API 参考](../reference/api.md)
