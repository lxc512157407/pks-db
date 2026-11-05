# 与 PostgreSQL 对比

> **定位口径（2026-11-06 统一，覆盖本文所有历史"互补/不替代"表述）**
>
> PKS-DB 与 PostgreSQL 是**同场竞争**关系。竞争力成立的前提是：**在同一个库内，传统数据库能力（通用 OLTP）与原生多模态/向量能力都必须能打**，出售的是 `通用 OLTP × 强多模态` 这一张组合牌。
>
> 只做向量、再外挂一个传统数据库，与 PG+pgvector（已是"主 + 向量一库"）同构且更弱 —— 用户没有理由迁移。**双栈 / 外挂 / 数据同步只是迁移期的过渡形态，不是终态**；"订单/商品等业务主数据放在别的库"是**待补齐的能力缺口**，不是设计边界。
>
> 依据：[通用 OLTP 路线决策评估](../design/oltp-track-decision-20261002.md) §一 结论 1（同日复议修正："不补 OLTP"原表述已推翻）与 §四 组合路线（约 32 人月）。该文档 §二「6~7 成 / 不能独当一面」与 §五 条 4「不对外声称可替代存量 MySQL 主库」是 **2026-10-02 的现状描述**，不是目标边界；本文表格中的差距一律读作**待补齐项**。

**PKS-DB** 与 **PostgreSQL** 面向同一类业务系统：两者都要能承载业务主数据、ACID 事务、SQL 查询与向量检索。差别在**组合方式**：PostgreSQL 的向量来自 pgvector 插件（内核外挂、与 planner 分治），PKS-DB 的 HNSW / BM25 / RRF 与 SQL 执行器、PAX 存储同处一条链路，因此能做过滤选择性感知的混合查询联合优化。PKS-DB 同时保留嵌入式 / C/S / 分布式多种部署形态。

本文从架构、规模、查询语言、向量检索、全文检索、AI 功能、部署复杂度等维度做客观对比；**当前能力差距如实列出，但不作为选边站队的依据**。

---

## 一、定位差异

| 维度 | PKS-DB | PostgreSQL |
|:---|:---|:---|
| **一句话定位** | 通用 OLTP × 强多模态：一个库同时承载业务主数据与向量/全文混合查询 | 世界最强大的开源关系数据库（向量靠 pgvector 插件） |
| **架构模式** | 嵌入式 / C/S / 分布式 / 云原生，一套内核 | 客户端-服务器（独立服务） |
| **设计目标** | 传统数据库能力 + AI Agent 原生数据管理 + 内核原生向量检索 | 企业级数据存储 + 复杂分析 |
| **规模** | 单机中小规模（万级到百万级，**现状，待扩展**） | 企业级大规模（TB 级、高并发） |
| **查询接口** | DSQP（JSON）+ SQL（pg-wire / my-wire 线协议直连） | SQL（完整 SQL 标准） |
| **实现语言** | Rust | C |
| **部署方式** | 零部署（`open()` 即用）或独立服务 | 需 DBA 安装、配置、调优 |
| **运维需求** | 零运维（嵌入式形态） | 高（备份/复制/监控/VACUUM） |

!!! warning "重要说明：差距是待补齐项，不是分工依据"
    下表中 PostgreSQL 在事务一致性、复杂查询、并发控制、高可用方面的 30 年积累是**真实现状**，但一律读作 `通用 OLTP × 强多模态` 组合路线的**待补齐缺口**，不得据此把 PKS-DB 定位成"只管 AI 本地数据、业务主数据归 PG"。
    **一旦默认架构变成 PG 管主数据 + PKS 管向量（双栈），混合查询的联合优化就跨库失效**——ANN 候选与结构化谓词分处两侧，两边优化器都看不到全局代价，护城河归零，用户不如直接用 PG+pgvector。这正是 [通用 OLTP 路线决策评估](../design/oltp-track-decision-20261002.md) §二「配 MySQL 后与 PG+向量库何异」的收敛结论。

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
| **存储过程** | ✅ `CREATE PROCEDURE` + `CALL` 真实执行（router 链路逐条执行）/ `CREATE FUNCTION` 部分（原生优先，降级文本重写） | ✅ PL/pgSQL / PL/Python / PL/R | PG 过程语言生态成熟 |
| **触发器** | ✅ `CREATE TRIGGER` 登记并挂 DML 钩子真执行（INSERT/UPDATE/DELETE + BEGIN...END/EXECUTE PROCEDURE） | ✅ 完整触发器体系 | PG 触发器生态/约束更强 |
| **视图** | ✅ 普通视图（SQL `CREATE VIEW`，定义持久化 `views.json`）/ ⚠️ 增量物化视图（DSQP `create_view`，`mat-view` feature；无持久化、无 JOIN/GROUP BY） | ✅ 普通视图 / 物化视图 + REFRESH | PG 视图能力更完整 |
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
> - 在**大数据量、高并发、复杂查询**场景，PostgreSQL 的查询优化器、MVCC 并发、索引生态当前明显领先（**现状差距，组合路线待补项**）。
> - PostgreSQL 的**并行查询、分区表、物化视图**等企业级能力当前更成熟（同上，读作排产输入而非分工依据）。

> **口径提醒**：本节所有「PG 更强」均为 2026-11 现状快照，用于排定 `通用 OLTP × 强多模态` 组合路线的优先级，不构成「业务系统归 PG、PKS 只做 AI 侧」的定位结论。

---

## 六、竞争关系与迁移期共存（双栈不是终态）

### 6.1 为什么不能停在「PG 主库 + PKS 向量层」

!!! warning "双栈会击穿护城河"
    常见过渡画法：PG 在中心层管订单/账户/财务，PKS-DB 在边缘层管向量与 Agent 记忆，中间靠数据同步。这在**迁移期**可以存在，但**不是终态、更不是对外定位**：

    - **与 PG+pgvector 同构且更弱**：人家一个库就够，我们两套系统 + 一条同步链路；
    - **混合查询跨库**：向量候选要回 PG 过滤（或反之），ANN 与谓词分处两侧，执行器层 pre/post-filter 智能选路失效；
    - **一致性成本**：「同一份数据 · 零同步 · 强一致」这个物理前提被打破。

    终态是**业务主数据与向量/全文同处 PKS-DB 一份 PAX 存储**，由同一执行器完成联合优化。依据 [通用 OLTP 路线决策评估](../design/oltp-track-decision-20261002.md) §二「配 MySQL 后与 PG+向量库何异」→ 真正对手是 PG+pgvector，「一个库」从来不是差异化，**「传统库能力 + 原生多模态在同一个库里都成立」才是**。

### 6.2 迁移期共存场景（仅过渡，不是产品分工）

| 场景 | 迁移期为什么暂时并存 | 收敛方向 |
|:---|:---|:---|
| **边缘计算 AI** | 存量 PG 中心库短期无法下线 | 业务表逐步迁入 PKS，最终单库 |
| **AI Agent 本地缓存** | 只用到向量/记忆，尚未承接主数据 | 主数据迁入后，缓存与检索同库 |
| **Agent 记忆管理** | 记忆与业务库尚未合流 | 记忆 + 业务数据同一事务 |
| **实时混合检索** | 检索侧先落地验证收益 | 谓词列迁入，联合优化生效 |
| **离线 / 断网场景** | 边缘副本形态 | 回连后按单库口径对账 |
| **快速原型开发** | `open()` 一行初始化 | 原型转生产不换库 |
| **国密合规场景** | 需 SM4-GCM 内置 | 合规主数据同库落地 |

> 上表**不是**「PG 做中心、PKS 做边缘」的能力分工表；每一行的目标都是**减少一套系统**。

### 6.3 迁移路径（从双栈收敛到单库）

1. **阶段一（过渡）**：PG 保留存量业务主数据，PKS 承接向量/全文/Agent 记忆，单向同步。
2. **阶段二（承接）**：把 JOIN 与谓词所需列复制进 PKS 同一份 PAX 存储，混合查询不再跨库。
3. **阶段三（终态）**：PKS 单库承接业务主数据 + 多模态查询，PG 下线或退为历史归档。

**判定标准**：用户能否**只部署 PKS-DB 一个库**完成业务主数据写入 + 向量/全文混合查询。达标之前双栈只是迁移脚手架，不得写进对外定位、不得当作能力分工长期保留。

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

### 7.2 当前仍需选 PostgreSQL 的差距项（待补齐，不是永久分工）

!!! warning "现状差距：组合路线的排产输入（2026-11-06 按 git 提交复核）"
    以下一律是 `通用 OLTP × 强多模态` 组合路线的**待补齐项**，逐项证据见 [兼容性矩阵](../compatibility-matrix.md) §5.1 / §5.2。

    **已从差距清单移除的已落地项**（避免按旧文档重复排产）：事务性 DDL / 真 ALTER 与类型物理重编码、
    隔离级声明与 wait-for 死锁检测、权威持久化索引等价物、WAL / manifest / AS OF、
    窗口函数与递归 CTE / FULL OUTER JOIN、CHECK·FK 全写路径强制、PL/pgSQL 与 CALL、
    pg_catalog 内省面与 COPY、ANALYZE 表级/列级统计。

    - **规模化实测水位**：数千至数万并发、TB 级并行 OLAP、成熟查询优化器计划质量（须按具体负载对拍）
    - **高可用与运维生态**：成熟主从复制、故障切换、备份 / PITR 生态
    - **事务生命周期完整性**：隐式 BEGIN 与 SAVEPOINT 面（`377c2a14a` 净负回退后挂事务子系统批）
    - **时间 / 时区语义深水**：DateStyle 会话变量渲染、特殊字面量（plan70 / plan71 清偿中）
    - **语料级边缘语义**：渲染 / cast 长尾（功能在、语义差），非功能缺席

### 7.3 迁移期共存（非终态）

!!! tip "允许并存，但只是脚手架"
    存量系统从 PG 迁往 PKS 的过程中，短期可以 PG 管主数据、PKS 管向量与 Agent 记忆、中间做同步；
    但 §六.1 已说明该形态**会击穿联合优化**，因此必须带明确的收敛计划（§六.3 三阶段），
    **不得**作为推荐架构对外输出，也不得写成「两者互补、各管一段」。

    典型迁移态（临时）：
    1. **RAG 知识库**：PG 存原始文档，PKS 存向量索引 → 收敛后原始文档与向量同库
    2. **多 Agent 协作**：PG 管共享状态 → 收敛后共享状态与私有记忆同一事务
    3. **边缘 AI**：中心 PG 同步到边缘 PKS → 收敛后边缘即完整单库

---

## 八、功能映射对照表

> 下表「推荐选择」是 **2026-11 现状口径**，用于定位差距，不是永久分工结论；目标状态是右列全部变为「两者皆可 / PKS-DB」。

| 功能需求 | PKS-DB | PostgreSQL | 现状推荐（差距待补） |
|:---|:---|:---|:---|
| 简单 CRUD | `insert`/`query`/`update`/`delete` | `INSERT`/`SELECT`/`UPDATE`/`DELETE` | 两者皆可 |
| 复杂 JOIN | Entity Graph 自动推断 | 完整 JOIN（多种类型） | **PostgreSQL** |
| 向量检索（小数据） | 内置 HNSW（<1ms） | pgvector HNSW | **PKS-DB**（更低延迟） |
| 向量检索（大数据） | DiskANN | pgvector HNSW / IVFFlat | **PostgreSQL**（更成熟） |
| 全文检索（中文） | 内置 BM25 + 中文分词 | tsvector + zhparser | **PKS-DB**（开箱即用） |
| 混合检索 | 内置 RRF | 需手动融合 | **PKS-DB** |
| AI Agent 记忆 | 内置 remember/recall | 需自建方案 | **PKS-DB** |
| ACID 事务 | OCC 快照隔离 + Saga 补偿 | 完整 ACID + MVCC | **PostgreSQL** |
| 复杂分析 | 窗口函数（含 EXCLUDE）/ 递归 CTE / FULL OUTER JOIN 已具备；并行聚合与计划质量仍弱 | 成熟 CBO / 并行聚合 / 物化视图 | **PostgreSQL**（规模与优化器水位） |
| 高并发 | 单写多读 | MVCC 高并发 | **PostgreSQL** |
| 高可用 | Raft 选举 + 故障切换 | 流复制 + 故障切换（更成熟） | **PostgreSQL** |
| 零部署 | 嵌入式 | 需安装配置 | **PKS-DB** |
| 国密加密 | SM4-GCM 内置 | 需第三方方案 | **PKS-DB** |

---

## 九、总结

> 本表为现状快照：右列「PostgreSQL 优势」一律读作组合路线待补齐项，不构成选型分工。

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

!!! tip "选型建议（2026-11-06 口径）"
    - **PKS-DB 与 PostgreSQL 是同场竞争关系**，不是互补/分工。选 PKS-DB 的理由是「一个库内传统 OLTP + 原生多模态都成立，且混合查询能联合优化」。
    - **今天就该选 PKS-DB**：AI Agent 本地数据 / 边缘计算 / 快速原型 / 混合检索 / 国密合规，以及新系统希望单库承接业务主数据 + 向量检索的场景。
    - **今天仍建议选 PostgreSQL**：需要 TB 级数仓、数千并发、成熟 HA/复制生态、存储过程与完整复杂分析，且等不起组合路线补齐的存量系统。这是**现状差距**，逐项见 [兼容性矩阵](../compatibility-matrix.md) §五。
    - **迁移期**允许 PG 与 PKS 并存 + 数据同步，但那是脚手架不是终态；目标形态是 PKS 单库，见 §六.3。
