# MCP 集成

> PKS-DB 的核心交互方式——通过 MCP 协议直接在 AI 对话中操作数据库。

---

## 章节导航

| 章节 | 内容 |
|------|------|
| [快速接入](quickstart.md) | 5 分钟配置，对话操作数据库 |
| [MCP 工具详解](tools.md) | 5 个工具的完整参数和使用方法 |
| [框架集成](frameworks.md) | LangChain、LlamaIndex、魔搭、CrewAI 等 |

---

## 为什么 MCP first？

PKS-DB 是 AI Agent 原生数据库。MCP 是 AI 与工具通信的开放标准。

```
传统方式：用户 → 代码 → SDK → 数据库
PKS-DB：  用户 → 对话 → MCP → 数据库
```

不需要写 `db.query("SELECT * FROM users")`，直接说_"查询所有用户"_。

---

## 工作原理

```
┌──────────┐    MCP 协议     ┌──────────┐    DSQP 协议    ┌──────────┐
│  AI 模型  │ ←───────→ │  PKS-DB  │ ←─────────→ │ 存储引擎  │
│ (Claude) │  JSON-RPC  │  MCP Svr │  Bitcask/   │ (HNSW/   │
│          │            │          │  HNSW/BM25 │ BM25/PAX) │
└──────────┘            └──────────┘             └──────────┘
```

1. 用户在对话中说_"查询年龄大于 20 的用户"_
2. AI 模型调用 MCP 工具 `dsqp_execute`
3. PKS-DB 执行 DSQP 查询，返回结果
4. AI 模型将结果展示给用户

---

## 两种模式

| 模式 | 启动命令 | 适用场景 |
|------|---------|----------|
| stdio | `pks-db --mcp` | 编辑器内置（Trae/VS Code/Cursor） |
| HTTP | `pks-db --mcp-http 127.0.0.1:3000` | 远程服务、框架接入 |

---

## SDK 是底层

PKS-DB 的 Rust/Python SDK 是为 MCP Server 和嵌入式场景服务的**底层 API**。对于 90% 的用户，不需要直接使用 SDK。

```
MCP（推荐，90% 用户）
  └── Rust SDK（MCP Server 底层）
  └── Python SDK（ctypes 调用 Rust DLL）
```

> 需要使用 SDK 的场景：嵌入式集成、自定义 MCP Server、性能敏感的直接调用。
> 详见 [Rust API](../guides/rust-api.md) / [Python SDK](../guides/python-sdk.md)
