# 3 分钟 Hello World

PKS-DB 是一个 **AI Agent 原生数据库**。它不是一个让你手写 SQL 或手搓 JSON 的传统数据库——它通过 **MCP 协议**把全部能力暴露给 AI Agent，你只需要用自然语言告诉 AI 你要做什么。

## 你将体验什么

1. 启动 PKS-DB MCP 服务
2. 用 Claude Desktop 连接它
3. 对话式完成建表、插入、查询

**全程不写一行 SQL，不拼一个 JSON。**

---

## 第一步：构建并启动 MCP 服务

```bash
git clone https://gitee.com/lxc.com/pks-db.git
cd pks-db
cargo build --release
```

启动 MCP 服务（两种模式任选其一）：

=== "HTTP 模式（推荐新手）"

    ```bash
    # 启动 HTTP MCP 服务，监听 3000 端口
    ./target/release/pks-db --server 0.0.0.0:3000
    ```

    看到以下输出表示启动成功：

    ```
    PKS-DB Unified Server (Streamable HTTP) listening on http://0.0.0.0:3000
      POST /mcp     → AI Agent (MCP protocol)
      POST /dsqp    → Machine/Microservice (DSQP direct)
      POST /sql     → Human/BI Tool (SQL analysis)
      GET  /health  → Health check
    ```

=== "stdio 模式（Claude Desktop 标准方式）"

    ```bash
    # stdio 模式，供 Claude Desktop / MCP Client 直接调用
    ./target/release/pks-db --mcp
    ```

    输出：
    ```
    PKS-DB v0.9.2 — MCP Server (stdio, protocol 2025-11-25)
    ```

    服务进入等待状态，等待 MCP Client 发送 JSON-RPC 指令。

---

## 第二步：连接 Claude Desktop

在 Claude Desktop 的配置文件中添加 PKS-DB MCP 服务。

**配置文件位置**：

| 系统 | 路径 |
|:---|:---|
| macOS | `~/Library/Application Support/Claude/claude_desktop_config.json` |
| Windows | `%APPDATA%\Claude\claude_desktop_config.json` |

**配置内容**（stdio 模式）：

```json
{
  "mcpServers": {
    "pks-db": {
      "command": "/path/to/pks-db/target/release/pks-db",
      "args": ["--mcp"]
    }
  }
}
```

保存后重启 Claude Desktop，你会看到工具栏出现 PKS-DB 的工具。

!!! tip "HTTP 模式连接"
    如果你用的是 HTTP 模式，MCP Client 只需指向 `http://localhost:3000/dsqp` 即可。
    也可以用 curl 直接调用（见下方）。

---

## 第三步：对话式操作

现在打开 Claude，直接用自然语言对话：

### 建表

> **你**：帮我创建一个用户表，包含 id、name、age、city 字段

Claude 会自动调用 PKS-DB 的 `create_table` 工具：

```json
{
  "table_name": "users",
  "fields": [
    {"name": "id", "field_type": "i64", "primary_key": true},
    {"name": "name", "field_type": "string"},
    {"name": "age", "field_type": "i64"},
    {"name": "city", "field_type": "string"}
  ]
}
```

Claude 回复：*"已创建 users 表，包含 id（主键）、name、age、city 四个字段。"*

### 插入数据

> **你**：插入三条数据：Alice 28岁北京，Bob 22岁上海，Charlie 35岁深圳

Claude 自动构造 DSQP 操作：

```json
{"operation": "insert", "table": "users", "data": [
  {"name": "Alice", "age": 28, "city": "北京"},
  {"name": "Bob", "age": 22, "city": "上海"},
  {"name": "Charlie", "age": 35, "city": "深圳"}
]}
```

Claude 回复：*"已插入 3 条用户记录。"*

### 查询数据

> **你**：查一下年龄大于 25 的用户，只要名字和年龄

Claude 自动构造查询：

```json
{
  "operation": "query",
  "table": "users",
  "select": ["name", "age"],
  "filters": {"age": {">": 25}}
}
```

Claude 回复：

> 查到 2 条记录：
> - Alice, 28 岁
> - Charlie, 35 岁

### AI 记忆

> **你**：记住，用户偏好是中文交流

```json
{"operation": "memory", "action": "remember", "key": "language_preference", "value": "中文"}
```

> **你**：用户喜欢什么语言？

```json
{"operation": "memory", "action": "recall", "query_text": "语言偏好"}
```

Claude 回复：*"根据记忆，用户偏好中文交流。"*

---

## 不用 Claude？用 curl 也行

如果你不用 Claude Desktop，也可以直接用 HTTP 调用 MCP 端点：

```bash
# 建表
curl -X POST http://localhost:3000/dsqp \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"create_table","arguments":{"table_name":"users","fields":[{"name":"id","field_type":"i64","primary_key":true},{"name":"name","field_type":"string"},{"name":"age","field_type":"i64"}]}}}'

# 插入
curl -X POST http://localhost:3000/dsqp \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"insert","table":"users","data":{"name":"Alice","age":28}}}}'

# 查询
curl -X POST http://localhost:3000/dsqp \
  -H "Content-Type: application/json" \
  -d '{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"dsqp_execute","arguments":{"operation":"query","table":"users","select":["name","age"],"filters":{"age":{">":25}}}}}'
```

---

## 恭喜！刚才发生了什么？

回顾一下：

1. **你全程只说自然语言**——"建表"、"插入"、"查询"、"记住"
2. **AI Agent 自动构造 DSQP JSON**——你不需要理解 JSON 结构
3. **数据库智能路由**——9 个高层操作自动映射到 60+ 个内部引擎
4. **零 SQL、零注入风险**——结构化 JSON 从根本上杜绝注入

这就是 PKS-DB 的核心价值：**让 AI Agent 像人一样操作数据库，而不是像机器一样拼 SQL。**

---

## 下一步

| 你想了解… | 推荐阅读 |
|:---|:---|
| DSQP v1.5 的 9 个操作详解 | [快速开始](getting-started.md) |
| MCP 工具完整列表 | [MCP 工具参考](reference/mcp-tools.md) |
| 向量检索 / 全文检索 / 混合搜索 | [检索引擎](search/hnsw.md) |
| AI Agent 记忆系统 | [Agent Memory](features/agent-memory.md) |
| 底层存储引擎原理 | [架构设计](architecture.md) |
| Rust / Python 直接调用 | [Rust API](guides/rust-api.md) · [Python SDK](guides/python-sdk.md) |
