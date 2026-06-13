# AI Agent 记忆系统案例

本案例演示如何使用 PKS-DB 构建一个具备持久化记忆能力的 AI Agent。AI Agent 通过 MCP（Model Context Protocol）与 PKS-DB 交互，使用 DSQP v1.5 的 `memory` 操作实现记忆的存储（remember）、召回（recall）与遗忘（forget），无需任何外部向量数据库或缓存服务。

!!! info "为什么用 PKS-DB 做 Agent 记忆"
    传统 AI Agent 的记忆栈通常是：**Redis**（短期会话）+ **PostgreSQL**（持久化）+ **Milvus/Pinecone**（向量召回）。
    PKS-DB 把这三件事合并到一个嵌入式引擎中：TTL 管短期记忆、Bitcask 管持久化、HNSW 管语义召回。通过 MCP 协议，AI Agent 无需安装任何 SDK 即可直接操作。

---

## 1. 架构总览

```
┌──────────────────────────────────────────────────────┐
│              AI Agent (LLM + 业务逻辑)                 │
│                                                      │
│  用户输入 → 构造 DSQP JSON → 通过 MCP 调用 PKS-DB     │
├──────────────────────────────────────────────────────┤
│              MCP Server (PKS-DB)                      │
│                                                      │
│  memory(action=remember)  │  memory(action=recall)   │
│  + TTL 管短期记忆          │  + BM25+HNSW 混合召回    │
├──────────────────────────────────────────────────────┤
│  memory(action=forget)    │  query(数据检索)          │
│  过期/失效记忆自动清理     │  结构化数据过滤查询       │
└──────────────────────────────────────────────────────┘
```

| 记忆类型 | DSQP 操作 | 过期策略 | 召回方式 |
|:---|:---|:---|:---|
| 短期记忆 | `memory` + `action: "remember"` + `ttl` | 会话结束自动过期 | 关键词匹配 |
| 长期记忆 | `memory` + `action: "remember"`（无 ttl） | 不过期 | 语义相似度 + BM25 |
| 上下文记忆 | `memory` + `action: "remember"` | 按重要性衰减 | 重要性评分排序 |

---

## 2. 启动 MCP Server

AI Agent 通过 MCP 协议与 PKS-DB 交互。首先启动 PKS-DB 的 MCP Server：

```bash
# 启动 MCP Server（stdio 模式，供 AI Agent 通过 MCP 协议调用）
pks-db-mcp serve --transport stdio --db-path ./data/agent-memory
```

在 AI Agent 的 MCP 配置中注册 PKS-DB：

```json
{
  "mcpServers": {
    "pks-db": {
      "command": "pks-db-mcp",
      "args": ["serve", "--transport", "stdio", "--db-path", "./data/agent-memory"]
    }
  }
}
```

!!! tip "MCP 是主要接口"
    MCP 是使用 PKS-DB 的主要方式。AI Agent 通过 MCP 工具调用发送 DSQP JSON 请求，无需安装 Python SDK 或 Rust 库。Rust API 和 Python SDK 是面向需要直接嵌入的开发者的次要接口。

注册后，AI Agent 可调用 `dsqp` 工具，传入 DSQP v1.5 JSON：

```
工具调用: dsqp
参数:
{
  "operation": "memory",
  "action": "remember",
  "key": "session:abc:context",
  "value": "用户正在调试一个 Rust 编译错误",
  "ttl": 3600
}
```

---

## 3. Schema 设计

记忆数据通过 `memory` 操作自动管理。如果需要额外的结构化记忆表（用于 `query` 操作检索），可以显式创建：

=== "DSQP JSON（通过 MCP）"

    ```json
    {
      "operation": "create_table",
      "table_name": "agent_memory",
      "fields": [
        {"name": "id", "field_type": "i64", "primary_key": true},
        {"name": "content", "field_type": "string"},
        {"name": "embedding", "field_type": "vector", "dimension": 128},
        {"name": "scope", "field_type": "string"},
        {"name": "importance", "field_type": "f64"},
        {"name": "created_at", "field_type": "i64", "zone_map": true}
      ],
      "relations": {}
    }
    ```

=== "Python SDK"

    ```python
    from pksdb import PksDb

    db = PksDb()

    db.create_table({
        "table_name": "agent_memory",
        "fields": [
            {"name": "id", "field_type": "i64", "primary_key": True},
            {"name": "content", "field_type": "string"},
            {"name": "embedding", "field_type": "vector", "dimension": 128},
            {"name": "scope", "field_type": "string"},       # session / agent / user
            {"name": "importance", "field_type": "f64"},     # 0.0 ~ 1.0
            {"name": "created_at", "field_type": "i64", "zone_map": True},
        ],
        "relations": {}
    })
    ```

!!! tip "memory 操作 vs query 操作"
    - `memory` 操作：内置的高层记忆抽象，自动管理向量化、TTL、语义索引。AI Agent 优先使用此操作。
    - `query` 操作：对显式创建的表进行结构化检索，适合需要复杂过滤条件的场景。

---

## 4. 记住用户偏好（memory + remember + TTL）

当用户在对话中透露偏好时，AI Agent 构造 DSQP JSON 并通过 MCP 发送：

### 4.1 短期记忆（带 TTL）

```json
{
  "operation": "memory",
  "action": "remember",
  "key": "session:abc:debug_context",
  "value": "用户正在调试一个 Rust 编译错误，与生命周期有关",
  "metadata": {
    "scope": "session",
    "importance": 0.6
  },
  "ttl": 3600
}
```

### 4.2 长期记忆（持久化）

```json
{
  "operation": "memory",
  "action": "remember",
  "key": "user:123:profile",
  "value": "用户是一名全栈工程师，偏好使用 Python 和 Rust",
  "metadata": {
    "scope": "user",
    "importance": 0.9
  }
}
```

!!! info "TTL 工作原理"
    `ttl` 参数基于 moka 缓存的过期机制实现。查询时自动检查过期状态并跳过已过期记录，无需手动清理。TTL 仅对 `memory` 的 `remember` 操作有效。

---

## 5. 召回相关记忆（memory + recall + 语义搜索）

当 Agent 需要回答用户问题时，通过 `recall` 检索最相关的记忆：

```json
{
  "operation": "memory",
  "action": "recall",
  "query_text": "用户用什么编程语言",
  "top_k": 5
}
```

召回流程内部执行混合检索（BM25 文本 + HNSW 向量 + RRF 融合）：

```
用户查询："用户用什么编程语言"
    │
    ├── BM25 全文检索 → 匹配包含"编程语言"的记忆
    ├── HNSW 向量搜索 → 语义相似的记忆（如"偏好 Python"）
    └── RRF 融合排序 → 综合排名 Top 5
```

!!! tip "混合召回的优势"
    纯文本检索会漏掉语义相同但用词不同的记忆（如"喜欢写代码"匹配不到"编程语言"）。
    PKS-DB 的 `recall` 同时走 BM25 + HNSW 两路检索，通过 RRF 融合，召回率显著高于单一方式。

---

## 6. 遗忘过期信息（memory + forget）

清理不再需要的记忆：

```json
// 删除特定 key 的记忆
{
  "operation": "memory",
  "action": "forget",
  "key": "session:abc:debug_context"
}
```

```json
// 删除重要性过低且过期的记忆（使用数学运算符过滤）
{
  "operation": "memory",
  "action": "forget",
  "filters": {
    "importance": {"<": 0.3},
    "created_at": {"<": 1718290000}
  }
}
```

---

## 7. 数据检索（query 操作）

当 Agent 需要从结构化表中检索数据时，使用 `query` 操作（而非旧的 `select`）：

```json
// 查询重要性大于 0.7 的用户级记忆
{
  "operation": "query",
  "table": "agent_memory",
  "select": ["content", "scope", "importance"],
  "filters": {
    "scope": "user",
    "importance": {">=": 0.7}
  },
  "order_by": [{"field": "importance", "dir": "desc"}],
  "page": 1,
  "page_size": 10
}
```

!!! warning "过滤运算符使用数学符号"
    DSQP v1.5 使用数学运算符：`>`、`>=`、`<`、`<=`、`=`、`!=`。
    **不要**使用 `$gt`、`$gte`、`$lt`、`$lte` 等 MongoDB 风格的前缀。

---

## 8. 自然语言 → DSQP 映射

AI Agent 的核心能力是将用户的自然语言意图转化为 DSQP v1.5 JSON。以下是典型映射：

| 用户意图（自然语言） | DSQP v1.5 JSON |
|:---|:---|
| "记住用户喜欢 Python" | `{"operation": "memory", "action": "remember", "key": "user:X:pref", "value": "喜欢 Python"}` |
| "用户之前说过什么？" | `{"operation": "memory", "action": "recall", "query_text": "用户说过的话", "top_k": 5}` |
| "忘记这次会话的临时记忆" | `{"operation": "memory", "action": "forget", "filters": {"scope": "session"}}` |
| "查找所有高优先级的记忆" | `{"operation": "query", "table": "agent_memory", "filters": {"importance": {">=": 0.8}}}` |
| "最近 10 条记忆" | `{"operation": "query", "table": "agent_memory", "order_by": [{"field": "created_at", "dir": "desc"}], "page": 1, "page_size": 10}` |

### 映射流程示例

```
用户: "帮我记住，我偏好用 Rust 写后端"
         │
         ▼
AI Agent 理解意图 → 存储记忆
         │
         ▼
构造 DSQP:
{
  "operation": "memory",
  "action": "remember",
  "key": "user:123:lang_preference",
  "value": "偏好用 Rust 写后端",
  "metadata": {"scope": "user", "importance": 0.85}
}
         │
         ▼
通过 MCP 发送给 PKS-DB → 返回成功

用户: "根据我的偏好推荐一门新语言"
         │
         ▼
AI Agent 理解意图 → 先召回记忆
         │
         ▼
构造 DSQP:
{
  "operation": "memory",
  "action": "recall",
  "query_text": "用户编程语言偏好",
  "top_k": 3
}
         │
         ▼
PKS-DB 返回相关记忆 → AI Agent 基于记忆生成回复
```

---

## 9. 完整对话流程示例

以下是一个完整的 AI Agent 对话流程，通过 Python SDK 构造 DSQP v1.5 请求（底层仍通过 MCP/FFI 与 PKS-DB 通信）：

```python
from pksdb import PksDb
import time

class MemoryAgent:
    """基于 PKS-DB 的记忆增强 AI Agent"""

    def __init__(self):
        self.db = PksDb()
        self.session_id = "session:abc"
        self.user_id = "user:123"

    def chat(self, user_input: str) -> str:
        timestamp = int(time.time())

        # 1. 召回相关记忆，构建上下文
        memories = self.db.execute({
            "operation": "memory",
            "action": "recall",
            "query_text": user_input,
            "top_k": 5
        })

        context = "\n".join(
            f"- {m.get('value', m.get('content', ''))}"
            for m in memories.get("data", [])
        )

        # 2. 基于上下文生成回复（这里用模拟逻辑）
        reply = self._generate_reply(user_input, context)

        # 3. 从对话中提取值得记忆的信息
        self._extract_and_remember(user_input, reply, timestamp)

        return reply

    def _generate_reply(self, user_input: str, context: str) -> str:
        if "喜欢" in user_input and "语言" in user_input:
            return "根据你的偏好，我推荐你尝试 Rust 的异步编程。"
        if context:
            return f"根据之前的记忆（{context[:30]}...），我认为..."
        return f"关于「{user_input}」，我来帮你分析一下。"

    def _extract_and_remember(self, user_input: str, reply: str, ts: int):
        # 简单规则：检测用户偏好并存储为长期记忆
        if "我喜欢" in user_input:
            self.db.execute({
                "operation": "memory",
                "action": "remember",
                "key": f"{self.user_id}:preference",
                "value": user_input,
                "metadata": {"scope": "user", "importance": 0.85}
            })
        # 短期上下文记忆（1 小时后过期）
        self.db.execute({
            "operation": "memory",
            "action": "remember",
            "key": f"{self.session_id}:ctx_{ts}",
            "value": f"用户问: {user_input}",
            "metadata": {"scope": "session", "importance": 0.4},
            "ttl": 3600
        })

    def query_memories(self, scope: str = "user", min_importance: float = 0.5):
        """使用 query 操作检索结构化记忆数据"""
        return self.db.execute({
            "operation": "query",
            "table": "agent_memory",
            "select": ["content", "scope", "importance"],
            "filters": {
                "scope": scope,
                "importance": {">=": min_importance}
            },
            "order_by": [{"field": "importance", "dir": "desc"}],
            "page": 1,
            "page_size": 20
        })

    def cleanup_session(self):
        """会话结束时清理短期记忆"""
        self.db.execute({
            "operation": "memory",
            "action": "forget",
            "filters": {"scope": "session"}
        })


# --- 运行示例 ---
agent = MemoryAgent()

print(agent.chat("我喜欢用 Python 写后端"))
# 输出: 根据你的偏好，我推荐你尝试 Rust 的异步编程。

print(agent.chat("帮我推荐一门新语言"))
# 输出: 根据之前的记忆（- 我喜欢用 Python 写后端...），我认为...

agent.cleanup_session()
```

---

## 10. 替代传统技术栈

本案例展示了 PKS-DB 如何用一个嵌入式引擎替代传统 AI Agent 的多组件记忆栈：

| 传统方案 | 组件 | 职责 | PKS-DB 替代 |
|:---|:---|:---|:---|
| Redis | 独立进程 | 短期会话缓存（TTL） | `memory` + `action: "remember"` + `ttl` |
| PostgreSQL | 独立进程 | 持久化结构化存储 | Bitcask 引擎（内置） |
| Milvus / Pinecone | 独立进程 | 向量语义召回 | HNSW 索引（内置） |
| LangChain Memory | 应用层库 | 记忆编排逻辑 | DSQP `memory` 操作 |

!!! tip "架构简化收益"
    - **部署**：从 3 个独立服务（Redis + PostgreSQL + 向量库）简化为 1 个 MCP Server。
    - **延迟**：跨服务网络往返（~5ms/跳）消除，记忆读写 < 1ms。
    - **运维**：无需维护 3 套数据同步、备份、监控。

!!! warning "适用边界"
    PKS-DB 是嵌入式单机数据库。如果你的 Agent 需要多节点共享记忆（分布式场景），需要在上层增加同步机制，或等待 PKS-DB 的 CRDT 多副本特性成熟。

---

## 11. 性能参考

基于 PKS-DB v0.8.1 的典型性能指标：

| 操作 | 延迟 | 说明 |
|:---|:---|:---|
| `memory` + `remember`（写入） | < 5µs | Bitcask 追加写入 |
| `memory` + `recall`（HNSW 搜索） | ~243µs @ 10K 记忆 | 向量近似最近邻 |
| `memory` + `recall`（BM25 搜索） | ~303µs @ 10K 记忆 | 全文倒排索引 |
| `memory` + `forget`（删除） | < 5µs | 逻辑删除 |
| `query`（结构化检索） | < 5µs（点查） | Bitcask 哈希查找 |

---

## 下一步

- [语义搜索引擎案例](semantic-search.md) — 深入了解混合检索（BM25 + HNSW + RRF）
- [Python SDK 使用](../guides/python-sdk.md) — Python SDK 完整 API 参考
- [Schema 定义](../guides/schema.md) — 字段类型与表关系设计
