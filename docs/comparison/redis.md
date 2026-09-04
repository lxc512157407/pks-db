# 与 Redis 对比

**PKS-DB** 与 **Redis** 的核心差异在于架构模式：PKS-DB 是**嵌入式数据库**（进程内调用），Redis 是**客户端-服务器数据库**（独立进程 + 网络通信）。本文从架构、持久化、查询能力、向量检索、AI 功能、部署、性能等维度做客观对比。

---

## 一、定位差异

| 维度 | PKS-DB | Redis |
|:---|:---|:---|
| **一句话定位** | AI Agent 原生嵌入式数据库 | 高性能内存键值存储 / 缓存 |
| **架构模式** | 嵌入式（进程内库） | 客户端-服务器（独立进程） |
| **调用方式** | 进程内函数调用（零网络开销）；可选 gRPC/pg-wire 网络接入 | TCP 网络通信（Redis 协议 RESP） |
| **主要用途** | AI Agent 数据管理 + 向量检索 + 混合搜索 | 缓存 / 消息队列 / 会话存储 / 实时排行榜 |
| **查询接口** | DSQP（JSON 结构化协议，9 个操作） | Redis 命令（GET/SET/HGET/ZADD 等 200+ 命令） |
| **实现语言** | Rust | C |
| **数据位置** | 本地文件（嵌入式） | 内存为主，可选持久化 |

> **公平评价**：Redis 是缓存和实时数据领域的行业标杆，在**高并发缓存、发布订阅、分布式协调**方面远超 PKS-DB。PKS-DB 不与 Redis 在缓存领域竞争，而是在 **AI Agent 本地数据管理、向量检索、嵌入式零部署** 场景中提供 Redis 无法覆盖的能力。

---

## 二、核心特性对比

### 2.1 总览对比表

| 能力维度 | PKS-DB | Redis | 说明 |
|:---|:---|:---|:---|
| **架构** | 嵌入式（进程内库） | 客户端-服务器（独立进程） | PKS-DB 零部署；Redis 需运维 |
| **调用方式** | 进程内函数调用 | TCP/Unix Socket 网络调用 | PKS-DB 无网络延迟 |
| **网络延迟** | 0（进程内） | ~0.1-1ms（本地）/ ~1-10ms（远程） | PKS-DB 每次查询省去网络往返 |
| **查询能力** | DSQP 全功能查询（过滤/排序/聚合/搜索） | 简单 KV 命令 + 有限数据结构操作 | PKS-DB 查询表达力更强 |
| **向量检索** | ✅ 内置 HNSW / DiskANN | ⚠️ 需 RediSearch 模块 | PKS-DB 开箱即用 |
| **全文检索** | ✅ 内置 BM25 + 中文分词 | ⚠️ 需 RediSearch 模块 | PKS-DB 原生中文 |
| **混合检索** | ✅ 内置 BM25 + HNSW + RRF | ❌ 无 | Redis 无原生混合检索 |
| **AI 记忆** | ✅ 内置 remember/recall/forget | ❌ 无 | 需应用层实现 |
| **AI 图/知识图谱** | ✅ 内置 graph/kg 操作 | ❌ 无 | 需应用层实现 |
| **数据持久化** | Bitcask 追加日志（默认持久） | RDB / AOF（需配置，默认内存） | PKS-DB 天生持久化 |
| **数据结构** | 表 + JSON 文档 + 向量 | String/List/Hash/Set/ZSet/Stream | Redis 数据结构更丰富 |
| **过期机制** | TTL（内置） | TTL（EXPIRE / PERSIST） | 两者都支持 |
| **发布订阅** | ✅ watch 实时订阅 | ✅ PUB/SUB（成熟） | Redis 发布订阅更完善 |
| **分布式** | Raft 主从复制 + Multi-Raft 自动分片（`distributed` feature，v0.9.0+） | Redis Cluster / Sentinel（成熟） | Redis 分布式生态更成熟 |
| **高可用** | Raft 选举 + 故障切换（线性一致性测试验证） | 主从复制 + 哨兵 + 集群 | Redis 高可用方案更久经考验 |
| **加密** | SM4-GCM（国密内置） | TLS（传输加密）/ 无静态加密 | PKS-DB 静态加密开箱即用 |
| **部署复杂度** | 零部署（`open()` 即用） | 需安装 + 配置 + 运维 | PKS-DB 零运维成本 |
| **资源开销** | <30MB 内存 | 内存占用 = 数据量（全内存） | PKS-DB 磁盘存储更省内存 |
| **FFI 绑定** | C ABI → Python/Go/Node.js | 全语言客户端库 | Redis 客户端生态更丰富 |

### 2.2 架构模式对比

| 维度 | PKS-DB（嵌入式） | Redis（C/S 架构） |
|:---|:---|:---|
| **部署方式** | 作为库链接到应用进程 | 独立进程，需单独部署 |
| **调用路径** | 应用 → 库函数 → 存储引擎 | 应用 → TCP → Redis Server → 存储引擎 |
| **网络开销** | 无（进程内调用） | 每次请求有网络往返（RTT） |
| **故障隔离** | 应用崩溃 = 数据库崩溃 | 应用与数据库进程隔离 |
| **扩展性** | 单进程内为主；可选 `distributed` feature（Multi-Raft 自动分片） | 可独立扩缩容、可集群 |
| **运维成本** | 零（无独立进程需管理） | 高（监控/备份/主从/集群） |
| **适用规模** | 单机中小规模 | 分布式大规模 |

---

## 三、架构对比图

```
PKS-DB 嵌入式架构                     Redis 客户端-服务器架构

┌─────────────────────────┐          ┌──────────────┐         ┌─────────────────┐
│  应用进程                  │          │  应用进程      │         │  Redis Server    │
│                           │          │              │         │ （独立进程）       │
│  ┌─────────────────────┐ │          │  ┌────────┐  │  TCP    │  ┌────────────┐ │
│  │  业务逻辑             │ │          │  │ Redis  │──|---------|->│ Redis     │ │
│  │  ┌───────────────┐   │ │          │  │ Client │  │  RESP   │  │ Engine    │ │
│  │  │ DSQP 请求      │   │ │          │  └────────┘  │ Protocol│  │ (内存存储) │ │
│  │  └──────┬────────┘   │ │          └──────────────┘         └─────┬──────┘ │
│  │         │ 进程内调用   │ │                                           │        │
│  │         ▼             │ │                                    RDB/AOF │        │
│  │  ┌───────────────┐   │ │                                           ▼        │
│  │  │ PKS-DB 引擎    │   │ │                                   [持久化文件]    │
│  │  │ Bitcask+HNSW  │   │ │                                                 │
│  │  │ +BM25+Memory  │   │ │                                                 │
│  │  └───────┬───────┘   │ │                                                 │
│  └──────────┼───────────┘ │                                                 │
│             ▼             │                                                 │
│      [本地数据文件]        │                                                 │
└─────────────────────────┘                                                   │

特点：                                特点：
• 零网络延迟（进程内调用）              • 网络往返（~0.1-1ms 本地）
• 零部署（无独立进程）                  • 需独立部署和运维
• 数据天然持久化（磁盘存储）            • 默认全内存（需配置持久化）
• 单机为主（可选 Raft 分布式）                             • 可集群、可分布式
```

---

## 四、代码对比：同一操作的两种写法

### 4.1 基本读写

**PKS-DB（DSQP JSON，进程内调用）**：

```json
// 写入
{"operation": "insert", "table": "users", "data": {"name": "张三", "age": 25}}

// 查询（支持条件过滤）
{"operation": "query", "table": "users", "filters": {"age": {">": 20}}}
```

**Redis（命令式 KV 操作，网络调用）**：

```bash
# 写入（String 类型）
SET user:1 '{"name": "张三", "age": 25}'

# 查询（只能按 key 取，不支持条件过滤）
GET user:1

# 条件查询需要：
# 1. 用 Hash 存储字段
HSET user:1 name "张三" age 25

# 2. 用 Sorted Set 做索引
ZADD user:age 25 1

# 3. 范围查询
ZRANGEBYSCORE user:age 20 +inf
# 返回的是 user id，还需 HGETALL 获取详情
```

> **差异**：PKS-DB 的 DSQP 支持类似 SQL 的条件过滤；Redis 的条件查询需要手动维护索引（Sorted Set），开发复杂度高。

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

**Redis（需 RediSearch 模块）**：

```bash
# 1. 创建向量索引（需 RediSearch 模块）
FT.CREATE docs_idx ON HASH PREFIX 1 doc: SCHEMA
  content TEXT
  embedding VECTOR FLAT 6 TYPE FLOAT32 DIM 4 DISTANCE_METRIC COSINE

# 2. 写入向量
HSET doc:1 content "Rust数据库" embedding "\x00\x80\x3f..."

# 3. 向量搜索
FT.SEARCH docs_idx "*=>[KNN 5 @embedding $vec]" PARAMS 2 vec "\x00\x80\x3f..."
```

> **差异**：PKS-DB 一行 JSON 完成向量搜索；Redis 需加载 RediSearch 模块、创建索引、二进制编码向量，步骤繁琐。

### 4.3 全文检索（中文）

**PKS-DB（内置 BM25 + 中文分词）**：

```json
{"operation": "text_search", "table": "articles", "query_text": "Rust 数据库", "top_k": 10}
```

**Redis（需 RediSearch + 中文分词配置）**：

```bash
# 1. 创建全文索引（需配置中文分词）
FT.CREATE articles_idx ON HASH PREFIX 1 article: SCHEMA
  content TEXT PHONETIC dm:en LANGUAGE chinese

# 2. 写入文档
HSET article:1 content "Rust 是一门内存安全的语言"

# 3. 全文搜索
FT.SEARCH articles_idx "Rust 数据库" LIMIT 0 10
```

> **差异**：PKS-DB 内置自适应中文分词；Redis RediSearch 对中文支持需要额外配置，分词质量取决于配置。

### 4.4 AI Agent 记忆

**PKS-DB（内置 remember/recall）**：

```json
// 记住
{"operation": "remember", "table": "agent_mem",
 "data": {"content": "用户喜欢 Python"}, "ttl": 3600}

// 语义回忆
{"operation": "recall", "table": "agent_mem",
 "query_text": "用户喜欢什么编程语言", "top_k": 5}
```

**Redis（需自建记忆逻辑）**：

```bash
# 存储记忆（只能做简单 KV 存储）
SET agent_mem:1 '{"content": "用户喜欢Python"}' EX 3600

# 检索记忆（只能做前缀匹配，无语义理解）
KEYS agent_mem:*
# 然后逐个 GET 并在应用层做匹配
# 注意：这不是语义检索，只是关键词匹配
```

> **差异**：PKS-DB 的 recall 内置 BM25 + 向量语义检索，能理解"编程语言"和"Python"的语义关联；Redis 只能做精确匹配或前缀扫描。

### 4.5 会话管理（TTL）

**PKS-DB**：

```json
// 存储会话，30 分钟过期
{"operation": "insert", "table": "sessions",
 "data": {"user": "agent-1", "token": "abc123"}, "ttl": 1800}
```

**Redis**：

```bash
# 存储会话，30 分钟过期
SET session:agent-1 "abc123" EX 1800
```

> **差异**：对于纯 KV + TTL 场景，Redis 的语法更简洁。两者都能胜任会话管理。

---

## 五、性能对比

### 5.1 性能数据表

| 性能指标 | PKS-DB | Redis（参考值） | 说明 |
|:---|:---|:---|:---|
| **调用延迟（无网络）** | <5µs（进程内） | N/A | PKS-DB 无网络开销 |
| **调用延迟（本地网络）** | <5µs（进程内） | ~100µs-1ms | Redis 有 TCP 往返 |
| **点查吞吐** | >1M ops/s（进程内） | ~100K-1M ops/s（网络） | PKS-DB 无网络瓶颈 |
| **批量写入** | 15.6M rows/s（batch=1000，端到端含 DSQP 解析+校验+存储，dsqp_e2e_bench v0.9.1 实测） | ~100K-500K ops/s | 取决于网络和持久化配置 |
| **HNSW 向量搜索（10K, dim=64）** | 243µs, recall@10=93.2% | N/A（需 RediSearch） | PKS-DB 内置 |
| **HNSW 向量搜索（100K, dim=64）** | 803µs, recall@10=77.7% | N/A | PKS-DB 内置 |
| **BM25 全文检索（10K docs）** | 303µs/query | ~100-500µs（RediSearch） | 性能接近 |
| **混合检索（10K）** | 442µs | N/A | Redis 无原生混合检索 |
| **内存占用** | <30MB（磁盘存储为主） | = 数据总量（全内存） | PKS-DB 更省内存 |
| **数据容量** | 磁盘容量（不受内存限制） | 受内存限制 | PKS-DB 可存更大数据集 |
| **分布式扩展** | 可选 Raft Multi-Raft 分片（`distributed` feature，v0.9.0+） | Redis Cluster（水平扩展） | Redis 集群生态更成熟 |

> **客观评价**：
> - 在**单机进程内**场景，PKS-DB 因零网络开销而延迟更低。
> - 在**高并发分布式**场景，Redis Cluster 的水平扩展能力远超 PKS-DB。
> - Redis 全内存存储在**纯缓存**场景延迟更低（数据已在内存中）。
> - PKS-DB 磁盘存储在**大数据量**场景更经济（不受内存限制）。

### 5.2 延迟模型对比

```
PKS-DB 单次查询延迟分解：
  函数调用:     ~0.001µs
  DSQP 解析:    ~1µs
  Bitcask 查找: ~3µs
  总计:         <5µs

Redis 单次查询延迟分解（本地）：
  函数调用:     ~0.001µs
  协议序列化:   ~5-10µs
  TCP 往返:     ~50-100µs（本地 loopback）
  Redis 处理:   ~1-10µs
  总计:         ~100µs-1ms（本地）

  远程网络（同机房）: ~1-5ms
  跨机房:            ~5-50ms
```

> **关键差异**：PKS-DB 每次查询省去 ~100µs 的网络往返。在 AI Agent 高频查询场景（每秒数百次查询），累计节省的延迟非常可观。

---

## 六、使用场景推荐

### 6.1 选择 PKS-DB 的场景

!!! tip "推荐选择 PKS-DB"
    - **AI Agent 本地数据**：Agent 需要本地向量检索 + 记忆管理，无需独立数据库服务
    - **嵌入式 / 边缘计算**：资源受限环境，无法部署独立 Redis 服务
    - **零部署需求**：应用需要"开箱即用"，不想运维额外的数据库进程
    - **混合检索 RAG**：需要 BM25 + HNSW + RRF 一体化检索
    - **大数据量 + 低内存**：数据量超过内存容量，需要磁盘存储
    - **离线 / 断网场景**：无网络环境下的 AI 应用
    - **国密合规**：需要 SM4-GCM 静态加密

### 6.2 选择 Redis 的场景

!!! tip "推荐选择 Redis"
    - **分布式缓存**：多应用共享缓存，需要中心化缓存服务
    - **高并发会话存储**：Web 应用的 Session 管理
    - **消息队列 / 发布订阅**：实时消息推送、任务队列
    - **实时排行榜 / 计数器**：利用 Sorted Set 的高性能有序集合
    - **分布式锁**：利用 Redis 的原子操作实现分布式锁
    - **多进程 / 多服务共享数据**：需要跨进程访问的共享状态
    - **水平扩展**：数据量或并发量需要集群扩展

### 6.3 两者协作的场景

!!! tip "PKS-DB 与 Redis 可以共存"
    在实际项目中，两者可以分工协作：
    
    - **Redis** 负责：分布式缓存、会话共享、消息队列、实时排行榜
    - **PKS-DB** 负责：AI Agent 本地向量数据、语义索引、Agent 记忆、持久化存储
    
    例如：一个 AI Agent 平台可以用 Redis 做多 Agent 间的消息总线和
    会话共享，同时每个 Agent 内部用 PKS-DB 管理自己的知识库
    向量索引和长期记忆。

---

## 七、功能映射对照表

| 功能需求 | PKS-DB 操作 | Redis 命令 | 说明 |
|:---|:---|:---|:---|
| 简单 KV 存储 | `insert` / `query` | `SET` / `GET` | Redis 更简洁 |
| 带过期存储 | `insert` + `ttl` | `SET ... EX` | 两者都支持 |
| 哈希字段存储 | JSON 文档字段 | `HSET` / `HGET` | Redis Hash 更原生 |
| 有序集合 | `query` + `order_by` | `ZADD` / `ZRANGE` | Redis Sorted Set 更高效 |
| 列表 / 队列 | `query` + 排序 | `LPUSH` / `RPOP` | Redis List 更原生 |
| 条件过滤查询 | `query` + `filters` | 需手动索引 + `ZSET` | PKS-DB 表达力更强 |
| 向量检索 | `vector_search` | `FT.SEARCH`（RediSearch） | PKS-DB 内置 |
| 全文检索 | `text_search` | `FT.SEARCH`（RediSearch） | PKS-DB 中文更好 |
| 混合检索 | `hybrid_search` | ❌ 无 | PKS-DB 独有 |
| AI 记忆 | `remember` / `recall` | ❌ 无 | PKS-DB 独有 |
| 发布订阅 | `watch` | `PUB/SUB` | Redis 更成熟 |
| 分布式锁 | ❌ 无 | `SET NX` / Redlock | Redis 独有 |
| 过期清理 | 内置 TTL | 内置 TTL + 主动淘汰 | Redis 淘汰策略更丰富 |

---

## 八、总结

| 总结维度 | PKS-DB 优势 | Redis 优势 |
|:---|:---|:---|
| **零部署** | 嵌入式，无独立进程 | — |
| **零网络延迟** | 进程内调用 | — |
| **查询表达力** | DSQP 全功能查询 | — |
| **AI 原生** | 向量 + 记忆 + 混合检索 | — |
| **数据持久化** | 磁盘存储，天生持久 | — |
| **内存效率** | <30MB（磁盘为主） | — |
| **国密加密** | SM4-GCM 内置 | — |
| **缓存性能** | — | 全内存，延迟极低 |
| **分布式** | Raft Multi-Raft 自动分片（v0.9.0+，可选 feature） | Cluster 水平扩展（更成熟） |
| **数据结构** | — | List/Set/ZSet/Stream 丰富 |
| **发布订阅** | — | PUB/SUB 成熟 |
| **生态成熟度** | — | 行业标准，全语言支持 |
| **高可用** | Raft 选举 + 故障切换 | 主从 + 哨兵 + 集群（更成熟） |

!!! tip "选型建议"
    - 如果你需要 **AI Agent 本地数据管理 + 向量检索 + 零部署**，选 **PKS-DB**。
    - 如果你需要 **分布式缓存 + 消息队列 + 高并发共享数据**，选 **Redis**。
    - 如果两者需求都有，可以 **共存**：Redis 做分布式缓存和消息总线，PKS-DB 做 Agent 本地 AI 数据。
