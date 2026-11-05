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

> **定位口径（2026-11-06 统一）**：传统数据库能力（通用 OLTP）与原生多模态/向量能力必须在**同一个库内都成立**——只做向量、再配一个传统数据库，与 PG+pgvector 同构且更弱，不构成竞争力。依据 [通用 OLTP 路线决策评估](design/oltp-track-decision-20261002.md) §一 结论 1（复议修正）与 §四 组合路线。

PKS-DB 要**坐进 PostgreSQL 的位置**，不是做它的边缘补充——通过 `pks-pgwire` 直连 PostgreSQL 线协议，现有 psql / JDBC / ORM / BI 工具**免换驱动**即可接入（同样支持 MySQL 线协议 `pks-mywire`、Redis 线协议 `pks-resp`，见 README 的「三种生态直连」章节）。

真正要卖的不是"向量更强"，而是**组合**：

```
PostgreSQL:  传统 OLTP 完整 + pgvector 插件（向量在 planner 之外）
PG+外挂库:   传统 OLTP 完整 + 另一套向量系统（跨库，优化器只见半边）
PKS-DB:      传统 OLTP（补齐目标）+ 向量/全文/记忆原生融合（同一执行器、同一份数据）
```

**关键差异在"向量怎么来"**：PG 的向量是**外挂**——pgvector + tsvector + 应用层 RRF 融合，三件套拼装；PKS-DB 的 HNSW + BM25 + RRF 是**内核原生一体化**，并由 MicroNN 混合搜索优化器（Apple, SIGMOD 2025）在执行器层做过滤选择性感知的联合优化——这是 pgvector 插件架构物理上做不到的，也是"一个传统库 + 一个向量库"双栈结构同样做不到的（跨库后 ANN 候选与结构化谓词分处两侧，全局代价谁都看不见）。

**诚实边界（现状，不是目标边界）**：常规 SQL（CRUD / 多数 JOIN / 全文 / 向量混合）PKS 通过线协议**可用、可迁移**；事务性 DDL / 真 ALTER / 隔离级与死锁检测 / 权威持久化索引 / AS OF 快照 / 窗口函数与递归 CTE / CHECK·FK 强制 / PL-pgSQL 等传统面，已在 2026-09~11 的提交批次落地（逐条 commit 见 [兼容性矩阵](compatibility-matrix.md) §5.1），**不再是缺口**。当前真残余集中在隐式事务生命周期与 SAVEPOINT 面、时间/时区渲染深水区、语料级边缘语义，以及数千并发 / TB 级分析 / 成熟 HA 生态的实测水位差（同页 §5.2；代码实证基准见 [传统功能完备性矩阵](feature-inventory/traditional-feature-matrix.md)）。这些是 `通用 OLTP × 强多模态` 组合路线里**必须补齐的缺口**，不是"不与之死磕"的自我豁免：不补，产品就退化成"比向量库多一点东西的库"，纯向量打不过 Milvus，OLTP 场景又拿不到，两头落空。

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

## 什么时候不用 PKS-DB？（现状差距，不是长期分工）

以下是 2026-11 的现状清单，**每一项都是 `通用 OLTP × 强多模态` 组合路线的排产输入**，不是"这些场景归别的库"的定位声明；逐项见 [兼容性矩阵](compatibility-matrix.md) §五。

- **超复杂分析 SQL**：CBO 优化器 / 存储过程 / 超复杂多表 JOIN / 递归 CTE 仍弱于 PG，等不起补齐的存量系统建议暂用 PostgreSQL
- **高并发多用户**：数百用户同时读写，行级并发尚未收口 → 暂用 PostgreSQL
- **PB 级数据**：大数据分析、数据仓库 → 用 ClickHouse/Snowflake
- **纯缓存**：不需要持久化，只做缓存 → 用 Redis
- **纯向量**：只需要向量检索、不需要其他数据库能力 → 用 Qdrant/Milvus

PKS-DB 的目标场景不是"AI Agent 的本地小库"，而是**业务主数据 + 向量/全文混合查询由同一个库承接**：一个库里传统数据库能力和原生多模态都要能打。今天的最佳切入点是 AI Agent 需要一个能存数据 + 搜向量 + 查全文 + 记对话、零部署零运维的数据库；随着组合路线补齐，同一套实例要能直接承接订单/商品类业务主数据，而不是让用户再配一个传统库。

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

- 想立即体验？→ [MCP 快速接入](mcp/quickstart.md)（5 分钟接入编辑器）
- 想理解设计哲学？→ [快速开始](getting-started.md)
- 想动手写代码？→ [渐进式教程](tutorial/index.md)
- 想查 API？→ [完整 API 参考](reference/api.md)
