# 与 PostgreSQL 对比

**PKS-DB** 与 **PostgreSQL** 的定位完全不同：PKS-DB 是**AI Agent 原生嵌入式数据库**（进程内为主，可选 Raft 分布式模式），PostgreSQL 是**企业级客户端-服务器数据库**（分布式、多用户、高并发）。**PKS-DB 不是 PostgreSQL 的替代品，而是互补关系**——PKS-DB 适用于 PostgreSQL 无法覆盖的 AI Agent 本地场景。

本文从架构、规模、查询语言、向量检索、全文检索、AI 功能、部署复杂度等维度做客观对比。

---

## 一、定位差异

| 维度 | PKS-DB | PostgreSQL |
|:---|:---|:---|
| **一句话定位** | AI Agent 原生嵌入式数据库 | 世界最强大的开源关系数据库 |
| **架构模式** | 嵌入式（进程内库） | 客户端-服务器（独立服务） |
| **设计目标** | AI Agent 本地数据管理 + 向量检索 | 企业级数据存储 + 复杂分析 |
| **规模** | 单机中小规模（万级到百万级） | 企业级大规模（TB 级、高并发） |
| **查询接口** | DSQP（JSON，9 个操作）；可选 SQL 兼容层 + pg-wire 线协议 | SQL（完整 SQL 标准） |
| **实现语言** | Rust | C |
| **部署方式** | 零部署（`open()` 即用） | 需 DBA 安装、配置、调优 |
| **运维需求** | 零运维 | 高（备份/复制/监控/VACUUM） |

!!! warning "重要说明"
    **PKS-DB 不替代 PostgreSQL。** PostgreSQL 是企业级数据基础设施，在事务一致性、复杂查询、并发控制、高可用方面拥有 30 年积累。PKS-DB 的定位是 AI Agent 的**本地数据层**，在边缘计算、Agent 本地缓存、嵌入式 AI 场景中补充 PostgreSQL 的不足。

---

## 二、核心特性对比

### 2.1 总览对比表

| 能力维度 | PKS-DB | PostgreSQL | 说明 |
|:---|:---|:---|:---|
| **架构** | 嵌入式（进程内库） | 客户端-服务器（独立进程） | 架构模式根本不同 |
| **部署复杂度** | 零部署（一行代码初始化） | 高（安装+配置+初始化+调优） | PKS-DB 开箱即用 |
| **运维成本** | 零运维 | 高（DBA、备份、复制、VACUUM） | PG 需专业运维 |
| **查询语言** | DSQP（JSON，9 个操作）+ 可选 SQL 兼容层 | SQL（完整 SQL 标准 + 扩展） | SQL 表达力仍远超 DSQP |
| **SQL 标准** | ⚠️ SQL 兼容层（`sql-full`：SQL→DSQP 转译 + DataFusion 执行兜底；SQLancer 对打语句成功率 95%） | ✅ SQL-92/99/2003+ | PG 仍是 SQL 标杆 |
| **复杂 JOIN** | 有限（Entity Graph 自动推断） | ✅ 强大（嵌套循环/Hash/Merge） | PG 关系查询碾压 |
| **存储引擎** | Bitcask（追加写 + 哈希索引） | Heap + 多种索引类型 | PG 存储更丰富 |
| **索引类型** | Hash / BTree / Bloom / Zone Map | B-Tree / Hash / GIN / GiST / BRIN / SP-GiST | PG 索引生态碾压 |
| **向量检索** | ✅ 内置 HNSW / DiskANN | ⚠️ 需 pgvector 扩展 | PKS-DB 开箱即用 |
| **全文检索** | ✅ 内置 BM25 + 中文分词 | ✅ tsvector/tsquery（内置） | PG 全文检索更成熟 |
| **混合检索** | ✅ 内置 BM25 + HNSW + RRF | ❌ 无原生支持 | PKS-DB 独有 |
| **AI Agent 记忆** | ✅ 内置 remember/recall/forget | ❌ 无 | 需应用层实现 |
| **事务** | begin/commit/rollback + OCC 快照隔离工作区 + Saga | ACID（完整 MVCC） | PG 事务更强 |
| **并发控制** | 单写多读 | MVCC（多版本并发，读写不阻塞） | PG 并发能力碾压 |
| **加密** | SM4-GCM（国密内置） | pgcrypto 扩展 / TDE（第三方） | PKS-DB 信创合规 |
| **分布式** | Raft 主从复制 + Multi-Raft 自动分片（`distributed` feature，v0.9.0+） | 流复制 / 逻辑复制 / Citus / Patroni | PG 分布式生态成熟 |
| **高可用** | Raft 选举 + 故障切换（线性一致性测试验证） | 流复制 + 故障切换 + Patroni | PG 高可用方案丰富 |
| **扩展性** | 内置功能为主 | 扩展生态（pgvector/timescaledb/postgis） | PG 扩展生态强大 |
| **数据类型** | JSON / 向量 / 基本类型 | 极丰富（JSONB/数组/范围/地理/自定义类型） | PG 类型系统碾压 |
| **存储过程** | ❌ 无 | ✅ PL/pgSQL / PL/Python / PL/R | PG 存储过程成熟 |
| **触发器** | ❌ 无 | ✅ 完整触发器体系 | PG 数据完整性更强 |
| **视图** | ❌ 无 | ✅ 普通视图 / 物化视图 | PG 数据抽象更强 |
| **FFI 绑定** | C ABI → Python/Go/Node.js | 全语言驱动（libpq） | PG 驱动生态丰富 |
| **资源开销** | <30MB | ~100MB-数 GB（取决于配置和数据） | PKS-DB 极轻量 |

### 2.2 规模与场景对比

| 维度 | PKS-DB | PostgreSQL |
|:---|:---|:---|
| **数据规模** | 万级 ~ 百万级行 | GB ~ TB 级 |
| **并发用户** | 单进程内 | 数千 ~ 数万并发连接 |
| **集群规模** | 单节点 | 主从复制 / Citus 分布式集群 |
| **典型场景** | AI Agent 本地数据 / 边缘 AI / 嵌入式 | 企业 ERP / CRM / 数据仓库 / SaaS |
| **适用团队** | 个人开发者 / AI 应用团队 | 企业 DBA / 数据团队 |

---

## 三、架构对比图

```
PKS-DB 嵌入式架构                     PostgreSQL 客户端-服务器架构

┌─────────────────────────┐          ┌──────────────┐         ┌─────────────────────┐
│  应用进程                  │          │  应用进程      │         │  PostgreSQL Server   │
│  （AI Agent / 边缘应用）   │          │              │         │  （独立服务进程）      │
│                           │          │  ┌────────┐  │  TCP    │                      │
│  ┌─────────────────────┐ │          │  │ Pg     │  │ libpq   │  ┌────────────────┐  │
│  │  AI 业务逻辑          │ │          │  │ Driver │──|---------|->│  Query Planner  │  │
│  │  ┌───────────────┐   │ │          │  └────────┘  │ Protocol│  │  (SQL 优化器)   │  │
│  │  │ DSQP 请求      │   │ │          └──────────────┘         │  └───────┬────────┘  │
│  │  └──────┬────────┘   │ │                                    │          │           │
│  │         │ 进程内       │ │                                    │          ▼           │
│  │         ▼             │ │                                    │  ┌────────────────┐  │
│  │  ┌───────────────┐   │ │                                    │  │ MVCC 引擎      │  │
│  │  │ PKS-DB 引擎    │   │ │                                    │  │ (多版本并发)   │  │
│  │  │ Bitcask+HNSW  │   │ │                                    │  └───────┬────────┘  │
│  │  │ +BM25+Saga    │   │ │                                    │          │           │
│  │  └───────┬───────┘   │ │                                    │          ▼           │
│  └──────────┼───────────┘ │                                    │  ┌────────────────┐  │
│             ▼             │                                    │  │ Heap + 索引    │  │
│      [本地数据文件]        │                                    │  │ BTree/GIN/...  │  │
└─────────────────────────┘                                    │  └───────┬────────┘  │
                                                               │          │           │
                                                               │          ▼           │
                                                               │  [WAL + 数据文件]     │
                                                               │                      │
                                                               │  ← 流复制 → 备库      │
                                                               └─────────────────────┘

特点：                                特点：
• 零部署、零运维                      • 企业级功能（ACID/MVCC/复制）
• 单机嵌入式                          • 可集群、可分布式
• AI 原生（向量/记忆/混合检索）        • SQL 完整标准
• 适合 AI Agent 本地场景               • 需要 DBA 运维
```

---

## 四、代码对比：同一操作的两种写法

### 4.1 基本查询

**PKS-DB（DSQP JSON，进程内调用）**：

```json
{
  "operation": "query",
  "table": "users",
  "select": ["name", "age"],
  "filters": {"age": {">": 20}, "city": "北京"},
  "order_by": [{"field": "age", "dir": "desc"}],
  "limit": 10
}
```

**PostgreSQL（SQL）**：

```sql
SELECT name, age
FROM users
WHERE age > 20 AND city = '北京'
ORDER BY age DESC
LIMIT 10;
```

> **差异**：SQL 表达力更强，支持复杂子查询、窗口函数、CTE 等；DSQP 更简洁但覆盖范围有限。

### 4.2 复杂 JOIN（PostgreSQL 的优势领域）

**PKS-DB（Entity Graph 自动推断）**：

```json
{
  "operation": "query",
  "table": "users",
  "select": ["name", "orders.amount", "addresses.city"],
  "filters": {"orders.status": "completed", "addresses.city": "北京"}
}
```

**PostgreSQL（完整 SQL JOIN）**：

```sql
SELECT u.name, o.amount, a.city
FROM users u
INNER JOIN orders o ON u.id = o.user_id
INNER JOIN addresses a ON u.id = a.user_id
WHERE o.status = 'completed' AND a.city = '北京';
```

> **差异**：PKS-DB 通过 Entity Graph 自动推断 JOIN 路径，AI 无需手写 JOIN；PostgreSQL 的 JOIN 表达力更强，支持 LEFT/RIGHT/FULL/CROSS/LATERAL 等多种 JOIN 类型。**在复杂关系查询方面，PostgreSQL 碾压 PKS-DB。**

### 4.3 向量检索

**PKS-DB（内置 HNSW）**：

```json
{
  "operation": "vector_search",
  "table": "docs",
  "query_vector": [0.1, 0.2, 0.3, 0.4],
  "top_k": 5
}
```

**PostgreSQL（需 pgvector 扩展）**：

```sql
-- 1. 安装扩展
CREATE EXTENSION vector;

-- 2. 建表（向量类型）
CREATE TABLE docs (
  id SERIAL PRIMARY KEY,
  content TEXT,
  embedding vector(4)
);

-- 3. 创建 HNSW 索引
CREATE INDEX ON docs USING hnsw (embedding vector_cosine_ops);

-- 4. 向量搜索
SELECT id, content, embedding <=> '[0.1, 0.2, 0.3, 0.4]' AS distance
FROM docs
ORDER BY embedding <=> '[0.1, 0.2, 0.3, 0.4]'
LIMIT 5;
```

> **差异**：PKS-DB 内置向量检索，一行 JSON 完成；PostgreSQL 需安装 pgvector 扩展、建表、建索引。但 pgvector 在大数据量（百万级以上）和并发场景下性能更优。

### 4.4 全文检索（中文）

**PKS-DB（内置 BM25 + 中文分词）**：

```json
{"operation": "text_search", "table": "articles", "query_text": "Rust 数据库", "top_k": 10}
```

**PostgreSQL（tsvector + 中文配置）**：

```sql
-- 1. 建表（含全文索引列）
CREATE TABLE articles (
  id SERIAL PRIMARY KEY,
  content TEXT,
  search_vector tsvector
);

-- 2. 创建 GIN 索引
CREATE INDEX idx_articles_search ON articles USING gin(search_vector);

-- 3. 更新全文索引（需配置中文分词或使用 zhparser 扩展）
UPDATE articles SET search_vector = to_tsvector('chinese', content);

-- 4. 全文搜索
SELECT id, content, ts_rank(search_vector, query) AS rank
FROM articles, to_tsquery('chinese', 'Rust & 数据库') query
WHERE search_vector @@ query
ORDER BY rank DESC
LIMIT 10;
```

> **差异**：PostgreSQL 内置全文检索功能（tsvector/tsquery），比 SQLite 更完善，支持多种语言配置。但中文需要安装 zhparser 等扩展。PKS-DB 内置自适应中文分词，无需配置。

### 4.5 混合检索（PKS-DB 的优势领域）

**PKS-DB（内置 BM25 + HNSW + RRF）**：

```json
{
  "operation": "hybrid_search",
  "table": "docs",
  "query_text": "Rust 数据库",
  "query_vector": [0.1, 0.2, 0.3, 0.4],
  "top_k": 10
}
```

**PostgreSQL（需手动实现融合）**：

```sql
-- PostgreSQL 无原生混合检索，需要：
-- 1. 全文检索查文本相关性
SELECT id, ts_rank(search_vector, query) AS text_score
FROM articles, to_tsquery('Rust & 数据库') query
WHERE search_vector @@ query
LIMIT 50;

-- 2. pgvector 查向量相似度
SELECT id, embedding <=> '[0.1,...]' AS vec_distance
FROM docs
ORDER BY embedding <=> '[0.1,...]'
LIMIT 50;

-- 3. 应用层或 SQL CTE 手动 RRF 融合
WITH text_results AS (...),
     vec_results AS (...)
SELECT ... -- 复杂的融合 SQL
```

> **差异**：PKS-DB 一个请求完成混合检索；PostgreSQL 需要两次查询 + 手动融合，复杂度高。**混合检索是 PKS-DB 相对于所有传统数据库的核心优势。**

### 4.6 AI Agent 记忆

**PKS-DB（内置 remember/recall）**：

```json
// 记住
{"operation": "remember", "table": "agent_mem",
 "data": {"content": "用户喜欢 Python"}, "ttl": 3600}

// 语义回忆
{"operation": "recall", "table": "agent_mem",
 "query_text": "用户喜欢什么", "top_k": 5}
```

**PostgreSQL（需自建完整方案）**：

```sql
-- 1. 建表
CREATE TABLE agent_mem (
  id SERIAL PRIMARY KEY,
  content TEXT,
  embedding vector(768),
  importance FLOAT DEFAULT 0.5,
  created_at TIMESTAMP DEFAULT NOW(),
  expires_at TIMESTAMP
);

-- 2. 创建向量索引
CREATE INDEX ON agent_mem USING hnsw (embedding vector_cosine_ops);

-- 3. 存储记忆（需应用层生成 embedding）
INSERT INTO agent_mem (content, embedding, expires_at)
VALUES ('用户喜欢Python', '[0.1, 0.2, ...]', NOW() + INTERVAL '1 hour');

-- 4. 检索记忆（向量 + 时间衰减排序）
SELECT content,
       (embedding <=> '[query_embedding]') AS vec_distance,
       importance * EXP(-EXTRACT(EPOCH FROM (NOW() - created_at)) / 86400) AS decayed_score
FROM agent_mem
WHERE expires_at IS NULL OR expires_at > NOW()
ORDER BY (embedding <=> '[query_embedding]') + (1 - importance) ASC
LIMIT 5;
```

> **差异**：PKS-DB 内置 Agent 记忆管理（含语义检索、重要性衰减、TTL）；PostgreSQL 需要从零搭建完整的记忆管理方案。

### 4.7 复杂事务（PostgreSQL 的优势领域）

**PKS-DB（Saga 补偿事务）**：

```json
{
  "operation": "transact",
  "mode": "saga",
  "steps": [
    {"name": "扣款", "operation": "update", "table": "accounts",
     "filters": {"id": 1}, "data": {"balance": {"$sub": 100}}},
    {"name": "下单", "operation": "insert", "table": "orders",
     "data": {"item": "书", "amount": 100}}
  ],
  "compensations": {
    "扣款": {"name": "退款", "operation": "update", "table": "accounts",
             "filters": {"id": 1}, "data": {"balance": {"$add": 100}}}
  }
}
```

**PostgreSQL（完整 ACID 事务）**：

```sql
BEGIN;

-- 扣款
UPDATE accounts SET balance = balance - 100 WHERE id = 1;

-- 下单
INSERT INTO orders (item, amount) VALUES ('书', 100);

-- 如果出错
-- ROLLBACK;  -- 自动回滚所有操作

-- 成功则提交
COMMIT;
```

> **差异**：PostgreSQL 的 ACID 事务保证原子性（要么全成功要么全回滚），比 PKS-DB 的 Saga 补偿模式更可靠。**在事务一致性方面，PostgreSQL 碾压 PKS-DB。** Saga 适用于跨服务分布式事务，单机场景 PostgreSQL 的原生事务更优。

---

## 五、性能对比

### 5.1 性能数据表

| 性能指标 | PKS-DB | PostgreSQL（参考值） | 说明 |
|:---|:---|:---|:---|
| **点查延迟（进程内）** | <5µs | N/A | PKS-DB 无网络开销 |
| **点查延迟（含网络）** | <5µs（进程内） | ~0.5-5ms（本地连接） | PG 有 TCP 往返 |
| **批量写入** | 15.6M rows/s（batch=1000，端到端含 DSQP 解析+校验+存储，dsqp_e2e_bench v0.9.1 实测） | ~10K-100K ops/s | PKS-DB 追加写优势 |
| **HNSW 向量搜索（10K, dim=64）** | 243µs, recall@10=93.2% | ~500µs-2ms（pgvector） | 小数据量 PKS-DB 更快 |
| **HNSW 向量搜索（100K, dim=64）** | 803µs, recall@10=77.7% | ~1-5ms（pgvector） | 小数据量 PKS-DB 更快 |
| **HNSW 向量搜索（1M+）** | DiskANN 模式 | pgvector HNSW | 大数据量 PG 更成熟 |
| **BM25 全文检索（10K docs）** | 303µs/query | ~1-10ms | PKS-DB 小数据更快 |
| **混合检索（10K）** | 442µs | N/A（需手动融合） | PG 无原生混合检索 |
| **复杂 JOIN** | DataFusion 路径多表 JOIN + semi/anti 优化（Q18 反超 DuckDB 基线） | 强（Hash/Merge/Nested Loop） | PG JOIN 生态更全面 |
| **聚合分析** | TPC-H 22 查询全绿（DataFusion 引擎，SF=0.01~1000 实测物化 6 亿行） | 强（并行聚合/窗口函数） | PG 并行/分区/物化视图生态更全 |
| **并发写入** | 单写多读 + OCC 事务工作区（快照隔离） | MVCC（高并发读写） | PG 并发能力更强 |
| **内存占用** | <30MB | ~100MB-数 GB | PKS-DB 极轻量 |

> **客观评价**：
> - 在**小数据量（<100万）的向量检索和混合搜索**场景，PKS-DB 因零网络开销而延迟更低。
> - 在**大数据量、高并发、复杂查询**场景，PostgreSQL 的查询优化器、MVCC 并发、索引生态碾压。
> - PostgreSQL 的**并行查询、分区表、物化视图**等企业级能力是 PKS-DB 无法比拟的。

---

## 六、PKS-DB 如何补充 PostgreSQL

### 6.1 互补关系

!!! tip "PKS-DB 是 PostgreSQL 的补充，不是替代"
    
    ```
    ┌──────────────────────────────────────────────────┐
    │              企业级数据架构                         │
    │                                                    │
    │  ┌──────────────────────────────────────────┐     │
    │  │  中心数据层（PostgreSQL）                   │     │
    │  │  • 用户账户 / 订单 / 财务                   │     │
    │  │  • 复杂分析报表                             │     │
    │  │  • 多用户并发协作                           │     │
    │  │  • 高可用集群                               │     │
    │  └──────────────────────────────────────────┘     │
    │                      ▲                             │
    │                      │ 数据同步                     │
    │                      ▼                             │
    │  ┌──────────────────────────────────────────┐     │
    │  │  边缘 / Agent 本地层（PKS-DB）             │     │
    │  │  • AI Agent 本地向量索引                   │     │
    │  │  • Agent 记忆管理                          │     │
    │  │  • 实时混合检索（RAG）                      │     │
    │  │  • 离线缓存                                │     │
    │  └──────────────────────────────────────────┘     │
    └──────────────────────────────────────────────────┘
    ```

### 6.2 PKS-DB 补充 PostgreSQL 的场景

| 场景 | 为什么不用 PostgreSQL | 为什么用 PKS-DB |
|:---|:---|:---|
| **边缘计算 AI** | 无法在 IoT / 边缘设备部署 PG 服务 | 嵌入式零部署，<30MB 内存 |
| **AI Agent 本地缓存** | 每次查询走网络延迟太高 | 进程内调用，<5µs 延迟 |
| **Agent 记忆管理** | 需自建完整记忆方案 | 内置 remember/recall |
| **实时混合检索** | 需手动融合 BM25 + pgvector | 内置 RRF 一键融合 |
| **离线 / 断网场景** | PG 需要持续网络连接 | 嵌入式，完全离线运行 |
| **快速原型开发** | 安装配置 PG 耗时 | `open()` 一行初始化 |
| **国密合规场景** | 需第三方 TDE 改造 | SM4-GCM 内置 |

### 6.3 典型协作架构

!!! example "AI Agent 平台协作架构"
    
    ```
    用户请求 → AI Agent
                   │
                   ├── 本地操作（PKS-DB 嵌入式）
                   │   ├── 向量检索（HNSW，<1ms）
                   │   ├── Agent 记忆（recall，<1ms）
                   │   ├── 混合检索（BM25+HNSW+RRF）
                   │   └── 本地缓存（TTL 自动过期）
                   │
                   ├── 中心数据（PostgreSQL 服务端）
                   │   ├── 用户账户验证
                   │   ├── 订单 / 支付事务
                   │   ├── 复杂业务报表
                   │   └── 多 Agent 共享状态
                   │
                   └── 数据同步
                       ├── PG → PKS-DB：预热向量索引
                       └── PKS-DB → PG：同步业务变更
    ```
    
    **协作原则**：
    - **低延迟 AI 操作**走 PKS-DB（向量检索、记忆、混合搜索）
    - **高一致性业务操作**走 PostgreSQL（事务、账户、报表）
    - **数据分层**：热数据在 PKS-DB 本地，冷数据和共享数据在 PostgreSQL

---

## 七、使用场景推荐

### 7.1 选择 PKS-DB 的场景

!!! tip "推荐选择 PKS-DB"
    - **AI Agent 本地数据**：Agent 需要本地向量检索和记忆，无需连接远程数据库
    - **边缘计算 / IoT**：资源受限设备上的 AI 应用
    - **快速原型开发**：想立即开始 AI 项目，不想花时间部署数据库
    - **实时 RAG 检索**：需要低延迟的 BM25 + HNSW + RRF 混合检索
    - **离线 AI 应用**：无网络环境下的语义搜索和知识管理
    - **国密合规**：需要 SM4-GCM 加密的信创场景

### 7.2 选择 PostgreSQL 的场景

!!! tip "推荐选择 PostgreSQL"
    - **企业级业务系统**：ERP / CRM / SaaS 等需要 ACID 事务的系统
    - **复杂关系查询**：多表 JOIN、子查询、窗口函数、CTE
    - **高并发场景**：数千到数万并发用户
    - **大数据量分析**：TB 级数据仓库、OLAP 分析
    - **多用户协作**：多应用共享同一数据库
    - **高可用要求**：需要主从复制、故障切换
    - **数据完整性**：需要外键、触发器、约束、检查
    - **复杂类型**：需要 JSONB、数组、地理空间（PostGIS）、自定义类型

### 7.3 两者协作的场景

!!! tip "PKS-DB 与 PostgreSQL 协作"
    在企业级 AI 平台中，两者可以分层协作：
    
    - **PostgreSQL（中心层）**：管理用户、订单、财务、共享知识库
    - **PKS-DB（边缘层）**：每个 AI Agent 实例的本地向量索引、记忆、缓存
    
    典型场景：
    1. **RAG 知识库**：PG 存储原始文档，PKS-DB 存储向量索引和检索缓存
    2. **多 Agent 协作**：PG 管理共享状态，每个 Agent 的 PKS-DB 管理私有记忆
    3. **边缘 AI**：中心 PG 同步数据到边缘 PKS-DB，边缘设备离线运行 AI 检索

---

## 八、功能映射对照表

| 功能需求 | PKS-DB | PostgreSQL | 推荐选择 |
|:---|:---|:---|:---|
| 简单 CRUD | `insert`/`query`/`update`/`delete` | `INSERT`/`SELECT`/`UPDATE`/`DELETE` | 两者皆可 |
| 复杂 JOIN | Entity Graph 自动推断 | 完整 JOIN（多种类型） | **PostgreSQL** |
| 向量检索（小数据） | 内置 HNSW（<1ms） | pgvector HNSW | **PKS-DB**（更低延迟） |
| 向量检索（大数据） | DiskANN | pgvector HNSW / IVFFlat | **PostgreSQL**（更成熟） |
| 全文检索（中文） | 内置 BM25 + 中文分词 | tsvector + zhparser | **PKS-DB**（开箱即用） |
| 混合检索 | 内置 RRF | 需手动融合 | **PKS-DB** |
| AI Agent 记忆 | 内置 remember/recall | 需自建方案 | **PKS-DB** |
| ACID 事务 | OCC 快照隔离 + Saga 补偿 | 完整 ACID + MVCC | **PostgreSQL** |
| 复杂分析 | 基础聚合 | 窗口函数/并行聚合/物化视图 | **PostgreSQL** |
| 高并发 | 单写多读 | MVCC 高并发 | **PostgreSQL** |
| 高可用 | Raft 选举 + 故障切换 | 流复制 + 故障切换（更成熟） | **PostgreSQL** |
| 零部署 | 嵌入式 | 需安装配置 | **PKS-DB** |
| 国密加密 | SM4-GCM 内置 | 需第三方方案 | **PKS-DB** |

---

## 九、总结

| 总结维度 | PKS-DB 优势 | PostgreSQL 优势 |
|:---|:---|:---|
| **零部署** | 嵌入式，一行代码初始化 | — |
| **零网络延迟** | 进程内调用，<5µs | — |
| **AI 原生** | 向量 + 记忆 + 混合检索，开箱即用 | — |
| **国密合规** | SM4-GCM 内置 | — |
| **轻量级** | <30MB 内存 | — |
| **快速原型** | 无需安装配置 | — |
| **SQL 完整性** | — | SQL 标杆，完整标准 |
| **复杂查询** | — | JOIN / 子查询 / 窗口函数 |
| **并发能力** | — | MVCC 多版本并发 |
| **事务一致性** | — | 完整 ACID |
| **高可用** | Raft 选举 + 故障切换（可选 feature） | 流复制 + 故障切换 + Patroni |
| **分布式** | Raft Multi-Raft 自动分片（v0.9.0+，可选） | Citus / 逻辑复制 |
| **扩展生态** | — | pgvector/timescaledb/postgis |
| **数据类型** | — | JSONB/数组/地理/自定义 |
| **企业级运维** | — | 30 年积累，工具链完善 |

!!! tip "选型建议"
    - **PKS-DB 和 PostgreSQL 是互补关系，不是竞争关系。**
    - 如果你的场景是 **AI Agent 本地数据 / 边缘计算 / 快速原型 / 混合检索**，选 **PKS-DB**。
    - 如果你的场景是 **企业级业务系统 / 复杂查询 / 高并发 / 高可用**，选 **PostgreSQL**。
    - 在企业级 AI 平台中，**两者协作**：PostgreSQL 做中心数据层，PKS-DB 做 Agent 本地 AI 数据层。
