# PKS-DB

**AI Agent 原生数据库** — Rust 实现，MCP 协议，DSQP v1.5

## 这是什么

PKS-DB 是一个为 AI Agent 场景设计的**主存储数据库**。它通过 **MCP 协议**把全部能力暴露给 AI Agent——你只需要用自然语言告诉 AI 你要做什么，AI 自动构造 DSQP JSON，数据库智能路由到最优引擎。

**你不需要写 SQL。你不需要手搓 JSON。你只需要说话。**

## 核心定位

**PKS-DB 是主存储，不是缓存。**

| 组件 | 角色 | 说明 |
|------|------|------|
| **PKS-DB** | 主存储 | 完整数据、向量索引、文本索引、事务日志 |
| **传统数据库** | 备份 | 数据备份、未命中查询回退、数据恢复 |

```
用户应用 → PKS-DB（主存储）
    │
    ├─ 向量搜索（HNSW）
    ├─ 文本搜索（BM25）
    ├─ 混合搜索（RRF）
    └─ 异步同步到 MySQL/PG（备份）
```

## 工作原理

```
用户说话                    AI Agent                   PKS-DB
  │                          │                          │
  │ "查年龄大于25的用户"       │                          │
  │ ───────────────────────► │                          │
  │                          │ 构造 DSQP JSON            │
  │                          │ {"operation":"query",     │
  │                          │  "table":"users",         │
  │                          │  "filters":{"age":{">":25}}} │
  │                          │ ───────────────────────► │
  │                          │                          │ 智能路由 → 60+ 引擎
  │                          │                          │ Bitcask + HNSW + BM25
  │                          │  返回结果                  │
  │                          │ ◄─────────────────────── │
  │  "找到2条：Alice, Charlie" │                          │
  │ ◄─────────────────────── │                          │
```

## 为什么不直接用 SQL

| 维度 | SQL 数据库 | PKS-DB |
|:---|:---|:---|
| 谁构造查询 | AI 拼 SQL 字符串 | AI 构造结构化 JSON |
| 注入风险 | SQL 注入 | 无（协议层验证） |
| 向量检索 | 需要插件（pgvector） | 内置 HNSW |
| 全文检索 | 需要插件（pg_trgm） | 内置 BM25 + 中文分词 |
| Agent 记忆 | 无 | 内置 remember / recall |
| 事务编排 | 应用层实现 | 内置 Saga / Pipeline |
| 错误修正 | 报错码 | 返回修正建议 |
| 加密 | 需要扩展 | 内置 SM4-GCM |

## MCP 连接方式

PKS-DB 同时支持两种 MCP 传输层：

=== "stdio（Claude Desktop）"

    ```bash
    pks-db --mcp
    ```

    Claude Desktop 配置：
    ```json
    {
      "mcpServers": {
        "pks-db": {
          "command": "/path/to/pks-db",
          "args": ["--mcp"]
        }
      }
    }
    ```

=== "HTTP（远程 / Web）"

    ```bash
    pks-db --server 0.0.0.0:3000
    ```

    启动后，AI Client 连接到 `http://localhost:3000/mcp`（MCP 协议端点）。

连接后，AI Agent 自动获得 5 个 MCP 工具：

| 工具 | 用途 |
|:---|:---|
| `dsqp_execute` | 统一操作入口（9 个 DSQP 操作） |
| `create_table` | 创建表（定义 schema） |
| `list_tables` | 列出所有表 |
| `get_stats` | 数据库统计信息 |
| `admin` | 备份 / 恢复 |

## DSQP v1.5：9 个操作

AI Agent 只需要理解 9 个操作，就能驱动 60+ 个底层引擎：

| 操作 | 什么时候用 |
|:---|:---|
| `query` | 查 / 搜 / 统计（含全文检索、向量检索、混合检索） |
| `insert` | 添加 / 插入（含批量、upsert、TTL） |
| `update` | 修改 / 更新 |
| `delete` | 删除 / 移除 |
| `transact` | 事务（saga 补偿、pipeline 工作流） |
| `memory` | AI 记忆（remember / recall / forget） |
| `watch` | 实时订阅（数据变更通知） |
| `graph` | 图查询 / 知识图谱 |
| `actuate` | 控制设备 / 触发外部服务 |

## 技术指标

| 指标 | 数值 |
|:---|:---|
| MCP 协议版本 | 2025-11-25 |
| DSQP 协议版本 | v1.5 |
| 底层引擎数 | 60+ |
| 存储模块 | 15+ |
| 测试用例 | 865+ |
| 查询延迟（10K 数据） | ~442µs |
| 混合检索延迟（50K 数据） | ~2.4ms |
| 加密开销 | 28 bytes/record |
| 语言 | Rust（内存安全，零 GC） |

## 快速开始

```bash
git clone https://gitee.com/lxc.com/pks-db.git
cd pks-db
cargo build --release

# 启动 MCP 服务
./target/release/pks-db --mcp
```

→ [3 分钟 Hello World](hello-world.md)

→ [快速开始](getting-started.md)
