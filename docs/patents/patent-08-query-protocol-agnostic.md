# 专利技术交底书：一种查询与入口协议及存储后端无关的数据库统一抽象层及透明路由方法

> **⚠️ 先有技术调查声明**：本文件的先有技术分析基于公开文献和领域知识，**未经过 Google Patents / CNIPA / USPTO 的独立数据库检索验证**。提交专利申请前，必须委托专利代理机构进行专业的专利数据库检索（FTO 检索），以确认本发明的真实新颖性。

---

## 发明名称

**一种查询与入口协议及存储后端无关的数据库统一抽象层及透明路由方法**

---

## 项目背景介绍

### 2.1 现有技术的缺陷

数据库查询通常与**入口协议**和**存储后端**强耦合：

- **入口协议耦合**：SQL 数据库只接受 SQL 文本，NoSQL 数据库只接受 REST API/专有协议。AI Agent 需要同时掌握多种协议格式，学习成本高。
- **存储后端耦合**：执行器直接访问本地存储引擎（如 InnoDB 页、RocksDB SSTable）。切换存储介质（本地盘 → 对象存储 → 远程 RPC）需要修改执行器代码。
- **数据分布耦合**：分布式数据库的分片路由逻辑散落在执行器各处，上层查询逻辑必须感知"这个表在哪个分片"。

结果：
- 同一份查询逻辑，要为 MCP、HTTP JSON-RPC、SQL 分别实现入口适配。
- 同一份执行逻辑，要为本地盘、S3、RPC 分别实现存储适配。
- 从单机迁移到分布式，需要重写大量路由代码。

### 2.2 先有技术对比（待独立验证）

| 先有技术 | 年份/来源 | 关键特征 | 与本发明差异 |
|---------|----------|---------|-------------|
| JDBC / ODBC | 1990s | 数据库访问标准接口，但仅连接层 | 无统一查询抽象，仍依赖 SQL |
| PostgreSQL FDW | PostgreSQL, 2000s+ | 外部数据包装器，统一外部表访问 | 仅外部表，不覆盖内部存储后端切换 |
| MongoDB Query API | MongoDB, 2000s+ | JSON 查询格式 | 绑定 MongoDB 存储引擎，不透明 |
| GraphQL | Facebook, 2015 | 强类型查询语言，需定义 Schema | 需 Resolver，不覆盖存储后端透明切换 |
| gRPC + protobuf | Google, 2015 | 强类型 RPC，需 .proto 定义 | 静态schema，不支持 AI 动态发现 |
| Snowflake | SIGMOD 2016-2018 | 云原生存算分离，计算节点无状态 | 仅云原生形态，不覆盖嵌入式/C/S/分布式 |
| Spanner TrueTime | Google, OSDI 2012 | 外部一致性时间戳，全球分布式 | 仅分布式场景，不覆盖入口协议归一 |

**本发明关键差异**：
1. **入口协议无关**：MCP stdio、HTTP JSON-RPC、HTTP SQL 三种入口在 `DsqpRequest` 处归一，后续路径完全一致。
2. **存储后端无关**：上层（`DsqpExecutor`、`PksSqlRouter`）只持有 `Arc<dyn StorageBackend>`，不感知后端是本地 Bitcask/PaxBackend、RemoteShardBackend、还是其他实现。
3. **数据分布无关**：分片路由（`ShardRouter`）封装在 `RemoteShardBackend` 内部，上层查询逻辑不感知分片存在。

---

## 项目实施过程

### 3.1 技术方案总览

本发明提供一种**三层无关**的查询抽象架构：

- **入口协议无关**：查询请求无论来自 MCP、JSON-RPC 还是 SQL，都归一为同一内部表示。
- **存储后端无关**：查询执行通过 `StorageBackend` trait 进行，不感知数据在本地盘、S3 还是远程节点。
- **数据分布无关**：分片路由对上层透明，查询不需要指定"去哪个分片读"。

### 3.2 入口协议归一

#### 3.2.1 DsqpRequest 统一内部表示

```rust
pub struct DsqpRequest {
    pub operation: DsqpOperation,  // query / insert / update / delete / transact / memory / watch / graph / actuate
    pub table: String,
    pub data: Option<JsonValue>,
    pub filters: Option<HashMap<String, FilterValue>>,
    pub select: Option<Vec<String>>,
    pub limit: Option<usize>,
    pub cursor: Option<String>,
    pub aggregate: Option<AggregateSpec>,
    pub vector: Option<Vec<f32>>,
    pub query_text: Option<String>,
    pub top_k: Option<usize>,
    pub ttl: Option<u64>,
    pub mode: Option<String>,
}
```

#### 3.2.2 三条入口归一路径

| 入口 | 协议 | 归一路径 | 代码锚点 |
|------|------|---------|---------|
| `/mcp` | MCP stdio（AI Agent 原生） | JSON-RPC 2.0 message → `serde_json::from_str` → `DsqpRequest` | `src/mcp/http.rs` |
| `/dsqp` | HTTP JSON-RPC（DSQP 原生） | HTTP body → `serde_json::from_str` → `DsqpRequest` | `src/mcp/http.rs` |
| `/sql` | HTTP SQL（传统兼容） | SQL text → `translate_statement_to_dsqp` → `DsqpOperation` → `DsqpRequest` | `src/sql_compat/translator.rs` |

**归一后**：三条路径共享完全相同的 `DsqpExecutor::execute` 方法。

### 3.3 存储后端透明路由

#### 3.3.1 StorageBackend trait

```rust
#[async_trait]
pub trait StorageBackend: Send + Sync {
    fn insert(&self, table: &str, key: i64, values: &[CompactValue]) -> PksResult<()>;
    fn update(&self, table: &str, key: i64, updates: &[(String, CompactValue)]) -> PksResult<()>;
    fn delete(&self, table: &str, key: i64) -> PksResult<()>;
    fn get(&self, table: &str, key: i64) -> PksResult<Option<Vec<CompactValue>>>;
    fn scan(&self, table: &str, range: Range<i64>) -> PksResult<Vec<(i64, Vec<CompactValue>)>>;
    fn create_table(&self, entity: &EntityDef) -> PksResult<()>;
    fn drop_table(&self, table: &str) -> PksResult<()>;
    // ...
}
```

实现类：
- `BitcaskBackend`：本地行存（嵌入式/C/S 本地节点）。
- `PaxBackend`：PAX 列存引擎（所有形态共用）。
- `RemoteShardBackend`：分布式透明路由（Multi-Raft 场景）。

#### 3.3.2 RemoteShardBackend 透明路由

`RemoteShardBackend` 实现 `StorageBackend` trait，内部持有 `local: Arc<dyn StorageBackend>` 和 `rpc: Arc<dyn NodeRpcClient>`。

路由策略：

| 操作 | 路由策略 | 代码锚点 |
|------|---------|---------|
| DML（get/insert/scan/delete/update） | 按 `shard_key` 路由到目标分片 Leader | `ShardRouter::route()` |
| DDL（create_table/drop_table） | 走 Raft 日志（复制到所有节点） | `RemoteShardBackend::leader_dml` |
| 配置（set_region_size/set_gc_threshold） | 走 Raft 日志 | 同 DDL |

**单节点透明性**：`shard_router=None` 时，DML 直接透传到 `local` backend，零 RPC 开销。这就是"单节点 = 分布式特例"的存储层体现。

### 3.4 执行器智能路由

`DsqpExecutor::execute`（`src/executor/dispatch.rs:66`）根据 `DsqpOperation` 的 `op` 字段智能路由到 65+ 内部实现。`query` 操作内部再根据参数自动选择最优路径：

```
query 请求到达（已归一为 DsqpRequest）
  │
  ├── 有 query_text + 向量字段？ → 混合搜索（BM25 + HNSW + RRF）
  ├── 有 query_text？            → 全文搜索（BM25 + 中文分词）
  ├── 有 vector？               → 向量搜索（HNSW，O(logN)）
  ├── 有 aggregate？            → 聚合统计引擎
  ├── 数据量 > 100万行？        → PAX 列存扫描（OLAP）
  ├── 有主键精确匹配？          → Bitcask 点查（<5µs）
  └── 默认                      → Bitcask 全表扫描
```

**关键**：路由决策基于 `DsqpRequest` 的字段（filters / select / vector / query_text），不感知请求来自 MCP、JSON-RPC 还是 SQL。

### 3.5 三层无关的协同效应

```
┌─────────────────────────────────────────────────────────────┐
│                    客户端 / AI Agent                          │
└──────────────────────┬──────────────────────────────────────┘
                       │
         ┌─────────────┼─────────────┐
         │             │             │
         ▼             ▼             ▼
   ┌─────────┐   ┌─────────┐   ┌─────────┐
   │ MCP      │   │ JSON-   │   │ SQL     │
   │ stdio    │   │ RPC     │   │ HTTP    │
   └────┬────┘   └────┬────┘   └────┬────┘
        │             │             │
        └─────────────┼─────────────┘
                      ▼
           ┌─────────────────────┐
           │  DsqpRequest        │
           │  (入口协议无关)      │
           └─────────┬───────────┘
                     │
                     ▼
           ┌─────────────────────┐
           │  DsqpExecutor       │
           │  (智能路由 65+ 实现) │
           └─────────┬───────────┘
                     │
           ┌─────────┴─────────┐
           │                   │
           ▼                   ▼
   ┌─────────────┐     ┌─────────────┐
   │ 本地存储     │     │ 远程存储     │
   │ PaxBackend  │     │ RemoteShard │
   │ (Bitcask+PAX)│     │ Backend     │
   └─────────────┘     └──────┬──────┘
                               │
                               ▼
                       ┌─────────────┐
                       │ 目标分片     │
                       │ Leader 节点  │
                       └─────────────┘

上层查询逻辑不感知：入口协议是什么、数据在本地还是远程、分片怎么路由。
```

---

## 项目进展展示

### 4.1 已落地代码锚点

| 组件 | 文件 | 行号 | 状态 |
|------|------|------|------|
| `DsqpRequest` / `DsqpOperation` 定义 | `src/protocol/request.rs` | — | ✅ 已落地 |
| `/mcp` MCP stdio 入口 | `src/mcp/http.rs` | — | ✅ 已落地 |
| `/dsqp` HTTP JSON-RPC 入口 | `src/mcp/http.rs` | — | ✅ 已落地 |
| `/sql` HTTP SQL 入口 | `src/mcp/http.rs` | — | ✅ 已落地 |
| SQL → DSQP 翻译器 | `src/sql_compat/translator.rs` | — | ✅ 已落地 |
| `DsqpExecutor::execute` 智能路由 | `src/executor/dispatch.rs` | 66 | ✅ 已落地 |
| `StorageBackend` trait | `src/storage/pks_backend/mod.rs` | — | ✅ 已落地 |
| `BitcaskBackend` 本地实现 | `src/storage/bitcask_backend/` | — | ✅ 已落地 |
| `PaxBackend` 列存实现 | `src/storage/pax_backend/mod.rs` | — | ✅ 已落地 |
| `RemoteShardBackend` 分布式实现 | `src/distributed/remote_backend.rs` | 58+ / 838+ | ✅ 已落地 |
| `ShardRouter` 分片路由 | `src/distributed/shard_router.rs` | 277 | ✅ 已落地 |
| 单节点透明性（shard_router=None） | `src/distributed/remote_backend.rs` | — | ✅ 已设计 |
| 9 个操作完整文档 | `docs/dsqp.md` | 283-339 | ✅ 已落地 |
| 查询智能路由规则 | `docs/dsqp.md` | 454-469 | ✅ 已设计 |

### 4.2 可运行演示

```sh
# 五形态全通过（同一份 DsqpRequest 在所有形态下零修改运行）
cargo run --bin demo_multi_form --features "distributed,crypto-gm"
```

应用代码示例（嵌入式 → 分布式零修改）：
```rust
// 嵌入式
let db = PksDbBuilder::memory().build()?;
db.execute(&DsqpRequest { operation: DsqpOperation::Query, table: "users".into(), ..Default::default() })?;

// 分布式（同一份业务代码）
let db = PksDbBuilder::memory()
    .with_cluster_config(cluster)
    .with_transport(transport)
    .build()?;
db.execute(&DsqpRequest { operation: DsqpOperation::Query, table: "users".into(), ..Default::default() })?;
```

### 4.3 架构图

```
┌─────────────────────────────────────────────────────────────┐
│                    三层无关查询抽象                           │
├─────────────────────────────────────────────────────────────┤
│                                                             │
│  入口协议无关       存储后端无关       数据分布无关           │
│  ┌─────────┐      ┌─────────────┐   ┌─────────────┐       │
│  │ MCP     │      │ LocalFile   │   │ ShardRouter │       │
│  │ JSON-RPC│      │ ObjectStore │   │ Raft Group  │       │
│  │ SQL     │      │ Remote RPC  │   │ Leader      │       │
│  └────┬────┘      │ SharedWal   │   └──────┬──────┘       │
│       │           └──────┬──────┘          │              │
│       ▼                  ▼                 ▼              │
│  ┌─────────────────────────────────────────────────────┐   │
│  │              DsqpRequest (统一内部表示)                │   │
│  └──────────────────────────┬──────────────────────────┘   │
│                             │                              │
│                             ▼                              │
│  ┌─────────────────────────────────────────────────────┐   │
│  │              DsqpExecutor (智能路由)                   │   │
│  │  根据 filters/vector/query_text/limit 自动选路径     │   │
│  └──────────────────────────┬──────────────────────────┘   │
│                             │                              │
│                             ▼                              │
│  ┌─────────────────────────────────────────────────────┐   │
│  │           Arc<dyn StorageBackend> (透明接口)          │   │
│  └──────────────────────────┬──────────────────────────┘   │
│                             │                              │
│           ┌─────────────────┼─────────────────┐           │
│           │                 │                 │           │
│           ▼                 ▼                 ▼           │
│  ┌─────────────┐   ┌─────────────┐   ┌─────────────┐     │
│  │ Bitcask     │   │ PaxBackend  │   │ RemoteShard │     │
│  │ Backend     │   │ (PAX列存)   │   │ Backend     │     │
│  │ (本地行存)  │   │             │   │ (分布式路由) │     │
│  └─────────────┘   └─────────────┘   └─────────────┘     │
│                                                             │
└─────────────────────────────────────────────────────────────┘

核心：上层查询逻辑只感知 DsqpRequest + Arc<dyn StorageBackend>，
不感知入口协议是什么、数据在本地还是远程、分片怎么路由。
```

**图 1**：查询与入口协议及存储后端无关的三层抽象架构图

---

## 权利要求（草案，供专利代理人深挖）

### 独立权利要求 1

一种数据库查询抽象架构，其特征在于，包括：

- **统一内部请求结构**：定义包含操作类型、目标表及操作参数的内部请求结构，作为所有查询的唯一内部表示；
- **多入口归一模块**：将来自 MCP stdio 协议、HTTP JSON-RPC 协议和 HTTP SQL 协议的多种外部请求，分别转换为所述统一内部请求结构；
- **执行器智能路由模块**：根据所述统一内部请求结构的操作类型和参数，自动选择至少六种执行路径，所述执行路径包括主键点查、全文搜索、向量搜索、聚合统计、列存扫描和全表扫描；
- **存储后端抽象接口**：定义统一的存储操作接口，上层执行器仅持有该接口的引用；
- **分布式透明路由实现**：所述存储后端抽象接口具有本地实现和远程实现，远程实现根据分片键将请求路由到目标 Raft 组 Leader，DDL 操作通过 Raft 日志复制到所有节点，DML 操作通过远程过程调用转发；
- **单节点透明模式**：远程实现在无分片路由器配置时，将请求直接透传到本地存储实现，零远程开销。

### 从属权利要求 2-5（草案）

2. 根据权利要求 1，其特征在于，所述 HTTP SQL 协议入口通过翻译层将 SQL 文本转换为所述统一内部请求结构，翻译层仅做语法转换，不改变执行语义。
3. 根据权利要求 1，其特征在于，所述执行器智能路由模块对同一查询操作根据是否存在过滤条件、投影列、向量字段或聚合函数，自动在行存热区和列存冷区之间选择扫描路径。
4. 根据权利要求 1，其特征在于，所述存储后端抽象接口的远程实现返回不透明块句柄，上层不感知冷层持久化在本地文件系统、对象存储还是共享日志。
5. 根据权利要求 1，其特征在于，所述操作类型包括查询、插入、更新、删除、事务、AI 记忆、实时订阅、图操作和设备控制共 9 种预定义操作。

---

*本交底书基于 PKS-DB 项目源码和架构文档整理，代码锚点已标注。提交前需补 Google Patents / CNIPA 独立验证。*
