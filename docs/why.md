# 为什么选择 PKS-DB？

> "别人用 SQLite + pgvector + LangChain 搭一套 RAG，PKS-DB 一个 JSON 请求搞定。"

---

## 一句话说清楚

PKS-DB 是世界上第一个**为 AI Agent 原生设计**的嵌入式数据库。它直接执行结构化 JSON 协议（DSQP），不需要 SQL 解析层，内置向量检索、全文检索、混合搜索、Agent 记忆、国密加密——开箱即用，零部署。

---

## 它解决的真实问题

### 问题 1：AI 生成 SQL 容易出错

```
AI 拼 SQL:   "SELECT * FROM users WHERE name = '" + user_input + "'"
风险:        SQL 注入、语法错误、首次正确率 ~80%

AI 构造 DSQP: {"operation": "query", "table": "users", "filters": {"name": user_input}}
风险:        零注入、协议层验证、首次正确率 ~99.5%
```

**DSQP 比 SQL 节省 ~43% Token 消耗**，因为 JSON 天然结构化，不需要 `SELECT...FROM...WHERE...GROUP BY...ORDER BY` 的冗长语法。

### 问题 2：RAG 需要拼装多个工具

```
典型 RAG 技术栈:
  SQLite (存数据) + pgvector/FAISS (向量) + Elasticsearch (全文) + 应用层 RRF 融合

PKS-DB:
  一个 JSON 请求完成 BM25 + HNSW + RRF 混合检索
```

不用选型、不用集成、不用维护多个数据库实例。

### 问题 3：Agent 记忆需要自建

```
自建 Agent 记忆:
  建表 → 建索引 → 写过期逻辑 → 写重要性衰减 → 写语义检索 → 写 TTL 清理

PKS-DB:
  {"operation": "remember", "data": {"content": "..."}, "ttl": 3600}
  {"operation": "recall", "query_text": "..."}
```

Agent 记忆是一等公民，不是应用层 hack。

### 问题 4：嵌入式数据库缺少 AI 能力

SQLite 是世界上最流行的嵌入式数据库，但它为传统应用设计：B-Tree 存储、SQL 查询、无向量检索。加上 sqlite-vec 和 FTS5 后功能碎片化，开发体验割裂。

PKS-DB 从第一天起就把向量、全文、记忆、加密作为核心引擎的一部分——编译进去，开箱即用。

---

## 技术选择：为什么是它？

### vs SQLite

| | PKS-DB | SQLite |
|---|--------|--------|
| **查询语言** | DSQP（JSON，AI 友好） | SQL（字符串，AI 拼写易出错） |
| **向量检索** | 内置 HNSW | 需 sqlite-vec 扩展 |
| **中文全文** | 内置 BM25 + 自适应分词 | FTS5 + 需配置 jieba |
| **混合检索** | 内置 BM25 + HNSW + RRF | 无原生支持 |
| **Agent 记忆** | 内置 remember/recall/forget | 需自建 |
| **加密** | SM4-GCM 国密内置 | 需 SQLCipher（第三方） |
| **AI 首次正确率** | ~99.5% | ~80% |
| **Token 消耗** | 基准 | +43% |
| **成熟度** | 成长中 | 30 年 |

**选 PKS-DB 如果**：你在做 AI Agent、RAG、语义搜索、国密合规

**选 SQLite 如果**：你需要 SQL 关系模型、移动端、已有 SQL 系统

[详细对比 →](comparison/sqlite.md)

### vs Redis

| | PKS-DB | Redis |
|---|--------|-------|
| **调用方式** | 进程内（零网络） | TCP 网络 |
| **延迟** | <5μs | ~100μs-1ms |
| **持久化** | 默认磁盘持久 | 默认内存 |
| **向量检索** | 内置 | 需 RediSearch 模块 |
| **混合检索** | 内置 | 无 |
| **Agent 记忆** | 内置 | 需自建 |
| **适用** | AI Agent 本地数据 | 分布式缓存 |

**选 PKS-DB 如果**：你需要 AI 本地数据 + 零延迟 + 持久化

**选 Redis 如果**：你需要分布式缓存、消息队列、高并发共享

[详细对比 →](comparison/redis.md)

### vs PostgreSQL

PKS-DB 和 PostgreSQL 是互补关系：

```
PostgreSQL（中心层）:  用户账户 / 订单 / 财务 / 复杂分析
PKS-DB（边缘层）:      AI Agent 本地向量 / 记忆 / 混合检索 / 缓存
```

[详细对比 →](comparison/postgresql.md)

### vs Pinecone / Weaviate

| | PKS-DB | Pinecone/Weaviate |
|---|--------|-------------------|
| **定位** | 嵌入式数据库 | 云向量服务 |
| **部署** | 零部署，本地文件 | SaaS，需网络 |
| **延迟** | <5μs（进程内） | ~10-100ms（网络） |
| **全文检索** | 内置 BM25 | 无/有限 |
| **混合检索** | 内置 RRF | 有限 |
| **Agent 记忆** | 内置 | 无 |
| **成本** | 免费开源 | 按量付费 |
| **离线** | 完全离线 | 需网络 |

Pinecone/Weaviate 是纯向量服务，PKS-DB 是完整的嵌入式数据库——除了向量，你还能做 CRUD、全文检索、事务、加密。

---

## 什么时候不用 PKS-DB？

诚实地说，PKS-DB 不适用的场景：

- **需要 SQL**：已有 SQL 生态、需要复杂 JOIN/子查询/窗口函数 → 用 SQLite/PostgreSQL
- **高并发多用户**：数百用户同时读写 → 用 PostgreSQL
- **PB 级数据**：大数据分析、数据仓库 → 用 ClickHouse/Snowflake
- **纯缓存**：不需要持久化，只做缓存 → 用 Redis
- **纯向量**：只需要向量检索，不需要其他数据库能力 → 用 Qdrant/Milvus（PKS-DB 的向量检索是加分项，不是唯一功能）

PKS-DB 的最佳场景：**AI Agent 需要一个能存数据 + 搜向量 + 查全文 + 记对话的本地数据库，最好零部署、零运维、零配置。**

---

## 用户怎么说？PKS-DB 适合谁？

### 如果你是 AI 应用开发者

你正在用 LangChain/LlamaIndex 搭 RAG。通常你需要：Chroma/Qdrant（向量）+ Elasticsearch（全文）+ Redis（缓存）+ PostgreSQL（数据）。现在，一个 PKS-DB 全搞定。

### 如果你是后端工程师

你需要给内部 AI 平台加一个轻量级数据层。不想部署 PostgreSQL 集群，不想维护 Elasticsearch——PKS-DB 一个二进制文件，`cargo build --release` 就能跑。

### 如果你是前端/全栈

你第一次接触数据库。不需要学 SQL，不需要学 ORM。打开 Trae/VS Code，说话就行——AI 自动生成 DSQP，PKS-DB 执行。

### 如果你在国密合规行业

你需要 SM4 加密的数据存储方案。SQLite 用 SQLCipher 是 AES，不符合信创要求。PKS-DB 内置 SM4-GCM，一行配置即可。

---

## 下一步

- 想立即体验？→ [MCP 集成指南](guides/mcp-integration.md)（5 分钟接入编辑器）
- 想理解设计哲学？→ [Thinking in PKS-DB](thinking.md)
- 想动手写代码？→ [渐进式教程](tutorial/index.md)
- 想查 API？→ [完整 API 参考](reference/api.md)
