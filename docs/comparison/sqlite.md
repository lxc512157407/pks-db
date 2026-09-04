# 与 SQLite 对比

**PKS-DB** 与 **SQLite** 都是嵌入式数据库，但定位截然不同：SQLite 是"用 SQL 的嵌入式关系数据库"，PKS-DB 是"为 AI Agent 设计的嵌入式原生数据库"。本文从架构、查询语言、AI 友好性、向量检索、全文检索、内存安全、加密、性能等维度做客观对比。

---

## 一、定位差异

| 维度 | PKS-DB | SQLite |
|:---|:---|:---|
| **一句话定位** | AI Agent 原生嵌入式数据库 | 全球部署最广的嵌入式 SQL 数据库 |
| **诞生背景** | 为 AI Agent 场景设计（DSQP + 向量 + 混合检索） | 为传统应用设计（SQL + 关系模型） |
| **目标用户** | AI Agent、RAG 应用、语义搜索、智能体记忆 | 移动应用、桌面软件、嵌入式设备、原型开发 |
| **查询接口** | DSQP（JSON 结构化协议） | SQL（字符串） |
| **实现语言** | Rust（内存安全、零 GC） | C（性能强但需手动内存管理） |
| **成熟度** | v0.9.2（较新，持续演进） | 30 年+（极度成熟） |
| **生态规模** | 成长中 | 庞大（几乎所有语言/平台支持） |

> **公平评价**：SQLite 是嵌入式数据库领域的"瑞士军刀"，生态、稳定性、跨平台支持远超 PKS-DB。PKS-DB 不追求取代 SQLite，而是在 **AI Agent、向量检索、混合搜索、国密合规** 这些 SQLite 不擅长的场景中提供更好的选择。

---

## 二、核心特性对比

### 2.1 总览对比表

| 能力维度 | PKS-DB | SQLite | 说明 |
|:---|:---|:---|:---|
| **架构** | 嵌入式（Rust） | 嵌入式（C） | 两者均为进程内嵌入，无独立服务 |
| **查询语言** | DSQP（JSON） | SQL | DSQP 无注入风险；SQL 表达力更强 |
| **存储引擎** | 自研 Bitcask（追加写 + 哈希索引） | B-Tree（原地更新） | Bitcask 写友好、点查 O(1)；B-Tree 范围查询更强 |
| **向量检索** | ✅ 内置 HNSW / DiskANN | ⚠️ 需 sqlite-vec 扩展 | PKS-DB 开箱即用；SQLite 需加载扩展 |
| **全文检索** | ✅ 内置 BM25 + 中文分词 | ⚠️ 需 FTS5 扩展 | PKS-DB 原生中文支持；SQLite FTS5 需配置分词器 |
| **混合检索** | ✅ 内置 BM25 + HNSW + RRF | ❌ 无 | SQLite 无法原生融合文本与向量 |
| **AI Agent 记忆** | ✅ 内置 remember/recall/forget | ❌ 无 | 需应用层自行实现 |
| **事务** | begin/commit/rollback + OCC 快照隔离工作区 + Saga 补偿 | ACID（WAL 模式） | SQLite 事务更成熟；PKS-DB 多了 Saga |
| **加密** | SM4-GCM（国密 GM/T 0009） | SQLCipher AES-256（第三方扩展） | PKS-DB 信创合规；SQLCipher 需额外购买/集成 |
| **缓存** | moka TinyLFU（内置） | 无内置缓存 | SQLite 依赖 OS 页缓存 |
| **FFI 绑定** | C ABI → Python/Go/Node.js | 原生 C ABI（全平台） | SQLite 绑定更丰富 |
| **内存占用** | <30MB | ~1-5MB（更小） | SQLite 内存占用更优 |
| **跨平台** | Linux x86_64/ARM64（信创交叉编译验证）/ Windows / macOS | 全平台（含 iOS/Android/嵌入式 RTOS） | SQLite 平台覆盖碾压 |
| **文件格式稳定性** | 演进中 | 跨版本兼容（极强） | SQLite 文件格式 2040 年前承诺兼容 |
| **SQL 兼容** | ⚠️ SQL 兼容层（`sql-full`：SQL→DSQP 转译 + DataFusion 执行兜底） | ✅ SQL-92 子集 | 完整 SQL 生态应选 SQLite |
| **协议层验证** | ✅ DSQP 协议层校验 | ⚠️ 运行时 SQL 解析 | DSQP 在协议层拦截非法操作 |

### 2.2 AI Agent 友好性对比

| AI 场景需求 | PKS-DB | SQLite | 差距说明 |
|:---|:---|:---|:---|
| AI 直接构造查询 | ✅ JSON 结构，9 个操作 | ⚠️ AI 拼 SQL 字符串 | DSQP 首次正确率 ~99.5%，SQL ~80% |
| 注入风险 | ✅ 无（JSON 无拼接） | ⚠️ 有（需参数化查询） | SQL 注入是经典攻击面 |
| 向量相似度搜索 | ✅ 内置 HNSW | ❌ 需 sqlite-vec | AI Agent 的核心能力 |
| 语义 + 关键词混合搜索 | ✅ 内置 RRF 融合 | ❌ 无 | RAG 场景刚需 |
| AI 记忆管理 | ✅ 内置 remember/recall | ❌ 需自建表 + 自建检索 | Agent 长期记忆开箱即用 |
| 中文全文检索 | ✅ 内置自适应分词 | ⚠️ FTS5 需配置 jieba 等 | 中文场景 PKS-DB 更省心 |
| Token 消耗 | 低（JSON 紧凑） | 高（SQL 语法冗长） | DSQP 比 SQL 节省 ~43% Token |

---

## 三、架构对比

### 3.1 架构图

```
PKS-DB 架构                          SQLite 架构
┌──────────────────────┐             ┌──────────────────────┐
│  应用进程              │             │  应用进程              │
│  ┌──────────────────┐ │             │  ┌──────────────────┐ │
│  │ DSQP JSON 请求    │ │             │  │ SQL 字符串        │ │
│  └────────┬─────────┘ │             │  └────────┬─────────┘ │
│           ▼           │             │           ▼           │
│  ┌──────────────────┐ │             │  ┌──────────────────┐ │
│  │ 协议层验证 + 路由  │ │             │  │ SQL 解析器        │ │
│  └────────┬─────────┘ │             │  └────────┬─────────┘ │
│           ▼           │             │           ▼           │
│  ┌──────────────────┐ │             │  ┌──────────────────┐ │
│  │ Bitcask + HNSW   │ │             │  │ B-Tree 引擎       │ │
│  │ + BM25 + Memory  │ │             │  │ + FTS5(扩展)      │ │
│  └──────────────────┘ │             │  │ + sqlite-vec(扩展)│ │
│         │             │             │  └──────────────────┘ │
│         ▼             │             │         │             │
│    [数据文件]          │             │         ▼             │
└──────────────────────┘             │    [数据文件]          │
                                     └──────────────────────┘
特点：                                特点：
• 一体化（检索/向量/记忆全内置）       • 模块化（核心 + 可选扩展）
• AI 原生（DSQP 协议）                • SQL 原生（关系模型）
• Rust 内存安全                       • C 性能强但需注意安全
```

### 3.2 存储引擎差异

| 维度 | PKS-DB Bitcask | SQLite B-Tree |
|:---|:---|:---|
| **模型** | Log-Structured（追加写） | Page-Based（原地更新） |
| **点查** | O(1) 哈希索引（<5µs） | O(log N) B-Tree 遍历 |
| **范围查询** | 需二级索引或内存扫描 | 原生支持（B-Tree 天然有序） |
| **写入** | 追加写（极高吞吐） | 原地更新（需锁页） |
| **崩溃恢复** | WAL + Hint File | WAL / Rollback Journal |
| **并发** | 单写多读 | WAL 模式多写多读 |
| **空间放大** | 需定期 Merge 压缩 | 页分裂/合并自动管理 |

> **客观评价**：SQLite 的 B-Tree 在**范围查询、复杂 JOIN、数据稳定性**方面优于 Bitcask。PKS-DB 的 Bitcask 在**高频写入、点查延迟**方面更优。如果业务以范围扫描和复杂关系查询为主，SQLite 更合适。

---

## 四、代码对比：同一操作的两种写法

### 4.1 基本查询

**PKS-DB（DSQP JSON）**：

```json
{
  "operation": "query",
  "table": "users",
  "select": ["name", "age"],
  "filters": {"age": {">": 20}, "city": "北京"},
  "limit": 10
}
```

**SQLite（SQL）**：

```sql
SELECT name, age FROM users WHERE age > 20 AND city = '北京' LIMIT 10;
```

> **差异**：DSQP 是结构化 JSON，AI 直接构造无需拼字符串；SQL 表达更简洁但需要拼接，存在注入风险。

### 4.2 向量检索

**PKS-DB（内置 HNSW）**：

```json
{
  "operation": "vector_search",
  "table": "docs",
  "query_vector": [0.1, 0.2, 0.3, 0.4],
  "top_k": 5
}
```

**SQLite（需 sqlite-vec 扩展）**：

```sql
-- 1. 先加载扩展
.load ./vec0

-- 2. 创建虚拟表
CREATE VIRTUAL TABLE docs_vec USING vec0(
  embedding float[4]
);

-- 3. 执行向量搜索
SELECT id, distance
FROM docs_vec
WHERE embedding MATCH '[0.1, 0.2, 0.3, 0.4]'
ORDER BY distance
LIMIT 5;
```

> **差异**：PKS-DB 一行 JSON 完成向量搜索；SQLite 需加载扩展、建虚拟表、写 MATCH 语法，步骤更多。

### 4.3 全文检索（中文）

**PKS-DB（内置 BM25 + 中文分词）**：

```json
{
  "operation": "text_search",
  "table": "articles",
  "query_text": "Rust 数据库",
  "top_k": 10
}
```

**SQLite（FTS5 + 外部中文分词器）**：

```sql
-- 1. 创建 FTS5 虚拟表（需配置中文分词器）
CREATE VIRTUAL TABLE articles_fts USING fts5(
  content,
  tokenize = 'unicode61'  -- 或自定义 jieba 分词器
);

-- 2. 插入数据
INSERT INTO articles_fts(content) VALUES ('Rust 是一门内存安全的语言');

-- 3. 全文搜索
SELECT rowid, rank
FROM articles_fts
WHERE articles_fts MATCH 'Rust 数据库'
ORDER BY rank
LIMIT 10;
```

> **差异**：PKS-DB 内置自适应中文分词，无需配置；SQLite FTS5 默认 `unicode61` 对中文支持有限，需集成 jieba 等第三方分词器。

### 4.4 混合检索（文本 + 向量）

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

**SQLite（无原生支持，需手动融合）**：

```sql
-- SQLite 无法原生做混合检索，需要：
-- 1. FTS5 查文本相关性
SELECT id, rank AS text_score FROM articles_fts
  WHERE articles_fts MATCH 'Rust 数据库' LIMIT 50;

-- 2. sqlite-vec 查向量相似度
SELECT id, distance AS vec_score FROM docs_vec
  WHERE embedding MATCH '[0.1,...]' LIMIT 50;

-- 3. 应用层手动 RRF 融合
-- （需要在 Python/Rust 代码中实现融合逻辑）
```

> **差异**：PKS-DB 一个请求完成混合检索；SQLite 需要两次查询 + 应用层手动融合，开发量大。

### 4.5 AI Agent 记忆

**PKS-DB（内置 remember/recall）**：

```json
// 记住
{"operation": "remember", "table": "agent_mem",
 "data": {"content": "用户喜欢 Python"}, "ttl": 3600}

// 回忆
{"operation": "recall", "table": "agent_mem",
 "query_text": "用户喜欢什么", "top_k": 5}
```

**SQLite（需自建表 + 自建检索逻辑）**：

```sql
-- 1. 建表
CREATE TABLE agent_mem (
  id INTEGER PRIMARY KEY,
  content TEXT,
  created_at TIMESTAMP DEFAULT CURRENT_TIMESTAMP,
  expires_at TIMESTAMP
);

-- 2. 插入记忆
INSERT INTO agent_mem(content, expires_at)
  VALUES ('用户喜欢 Python', datetime('now', '+1 hour'));

-- 3. 检索记忆（需应用层实现语义匹配）
SELECT content FROM agent_mem
  WHERE content LIKE '%喜欢%' OR content LIKE '%Python%'
  ORDER BY created_at DESC LIMIT 5;
-- 注意：这只是关键词匹配，不是语义检索
```

> **差异**：PKS-DB 的 recall 内置 BM25 + 向量语义检索；SQLite 只能做 LIKE 关键词匹配，语义检索需额外开发。

### 4.6 加密

**PKS-DB（SM4-GCM 内置）**：

```rust
// 设置环境变量即可启用透明加密
// export PKSDB_SM4_KEY="your-32-char-key"
// 所有数据自动 SM4-GCM 加密，28 bytes/record 开销
```

**SQLite（SQLCipher 第三方扩展）**：

```sql
-- 需使用 SQLCipher 替代原生 SQLite
PRAGMA key = 'your-password';
PRAGMA cipher_page_kdf_iter = 64000;
-- AES-256-CBC 加密，需商业授权或开源合规检查
```

> **差异**：PKS-DB 内置国密 SM4-GCM，信创场景开箱即用；SQLite 需集成 SQLCipher（AES-256），国密合规需额外改造。

---

## 五、性能对比

### 5.1 性能数据表

| 性能指标 | PKS-DB | SQLite（参考值） | 说明 |
|:---|:---|:---|:---|
| **点查延迟** | <5µs | ~5-15µs | Bitcask 哈希索引 O(1) |
| **批量写入吞吐** | 15.6M rows/s（batch=1000 端到端，dsqp_e2e_bench v0.9.1 实测） | ~50K-100K ops/s | Bitcask 追加写优势 |
| **HNSW 向量搜索（10K, dim=64）** | 243µs, recall@10=93.2% | N/A（需 sqlite-vec） | PKS-DB 内置 |
| **HNSW 向量搜索（100K, dim=64）** | 803µs, recall@10=77.7% | N/A | PKS-DB 内置 |
| **BM25 全文检索（10K docs）** | 303µs/query | ~200-500µs（FTS5） | 性能接近 |
| **混合检索（10K）** | 442µs | N/A | SQLite 无原生混合检索 |
| **内存占用** | <30MB | ~1-5MB | SQLite 更省内存 |
| **数据库文件大小** | 中等（需 Merge 压缩） | 紧凑（B-Tree 自动管理） | SQLite 空间利用率更高 |

> **客观评价**：
> - PKS-DB 在**点查、批量写入、向量检索**方面领先。
> - SQLite 在**内存占用、文件大小、范围查询**方面更优。
> - 两者在**全文检索**方面性能接近。
> - SQLite 的性能数据基于公开 benchmark，实际表现取决于 workload 和配置。

### 5.2 性能场景推荐

| 场景 | 推荐 | 原因 |
|:---|:---|:---|
| 高频点查（>100K QPS） | PKS-DB | Bitcask O(1) 哈希查找 |
| 高频批量写入 | PKS-DB | 追加写吞吐 >1M ops/s |
| 向量相似度搜索 | PKS-DB | 内置 HNSW，开箱即用 |
| 复杂范围查询 | SQLite | B-Tree 原生范围扫描 |
| 多表 JOIN | SQLite | 关系模型 + SQL 优化器 |
| 超低内存（<5MB） | SQLite | 内存占用极小 |
| 移动端 / IoT 设备 | SQLite | 平台覆盖最广 |

---

## 六、使用场景推荐

### 6.1 选择 PKS-DB 的场景

!!! tip "推荐选择 PKS-DB"
    - **AI Agent 应用**：需要向量检索、语义搜索、Agent 记忆
    - **RAG 知识库**：需要 BM25 + HNSW 混合检索
    - **国密合规场景**：要求 SM4-GCM 加密（信创）
    - **中文全文检索**：需要原生中文分词
    - **高频写入 + 点查**：Bitcask 追加写 + 哈希索引
    - **AI 驱动的数据交互**：通过 DSQP JSON 避免 SQL 注入

### 6.2 选择 SQLite 的场景

!!! tip "推荐选择 SQLite"
    - **传统应用开发**：需要 SQL 关系模型和 JOIN
    - **移动端 / 嵌入式设备**：iOS/Android/RTOS 全平台支持
    - **超低资源场景**：内存 <5MB 的受限环境
    - **已有 SQL 系统**：需要 SQL 兼容和迁移
    - **复杂事务**：需要成熟 ACID 和 WAL 并发
    - **文件格式长期稳定**：需要跨版本数据兼容
    - **生态依赖**：需要丰富的语言绑定和工具链

### 6.3 两者协作的场景

!!! tip "PKS-DB 与 SQLite 可以共存"
    在实际项目中，两者可以分工协作：
    
    - **SQLite** 负责结构化业务数据（用户、订单、配置）
    - **PKS-DB** 负责 AI 相关数据（向量、记忆、语义索引）
    
    例如：一个 AI Agent 应用可以用 SQLite 存储用户账户和业务流水，
    同时用 PKS-DB 存储对话向量、Agent 记忆和知识库索引。

---

## 七、迁移指南（从 SQLite 到 PKS-DB）

### 7.1 概念映射

| SQLite 概念 | PKS-DB 对应 | 说明 |
|:---|:---|:---|
| `CREATE TABLE` | `admin/create_table` 或自动推断 | PKS-DB 支持动态 Schema |
| `SELECT ... FROM` | `query` + `select` | DSQP JSON 格式 |
| `WHERE` | `filters` | 数学运算符 > >= < <= = != |
| `INSERT INTO` | `insert` | 支持 upsert 模式 |
| `UPDATE ... SET` | `update` | 条件更新 |
| `DELETE FROM` | `delete` | 条件删除 |
| `BEGIN/COMMIT` | `transact` | 支持 Saga 补偿 |
| `FTS5` | 内置 `text_search` | 无需建虚拟表 |
| `sqlite-vec` | 内置 `vector_search` | 无需加载扩展 |

### 7.2 SQL 到 DSQP 速查

```sql
-- SQL
SELECT name, age FROM users WHERE age > 20 AND city = '北京' LIMIT 10;
```
```json
// DSQP
{"operation": "query", "table": "users", "select": ["name", "age"],
 "filters": {"age": {">": 20}, "city": "北京"}, "limit": 10}
```

```sql
-- SQL
INSERT INTO users (name, age) VALUES ('张三', 25);
```
```json
// DSQP
{"operation": "insert", "table": "users", "data": {"name": "张三", "age": 25}}
```

---

## 八、总结

| 总结维度 | PKS-DB 优势 | SQLite 优势 |
|:---|:---|:---|
| **AI 原生** | DSQP + 向量 + 记忆 + 混合检索，开箱即用 | — |
| **内存安全** | Rust 编译期保证 | — |
| **国密合规** | SM4-GCM 内置 | — |
| **中文检索** | 自适应分词内置 | — |
| **生态成熟度** | — | 30 年积累，全平台覆盖 |
| **SQL 兼容** | — | SQL-92 子集，生态丰富 |
| **资源占用** | — | 内存 <5MB，极轻量 |
| **范围查询** | — | B-Tree 原生支持 |
| **文件稳定性** | — | 格式承诺长期兼容 |

!!! tip "选型建议"
    - 如果你的项目是 **AI Agent / RAG / 语义搜索**，选 **PKS-DB**。
    - 如果你的项目是 **传统应用 / 移动端 / 需要 SQL**，选 **SQLite**。
    - 如果两者需求都有，可以 **共存**：SQLite 管业务数据，PKS-DB 管 AI 数据。
