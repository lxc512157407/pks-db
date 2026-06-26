# PKS-DB 架构决策深度解析

> 面向开发者与架构师：理解 PKS-DB **为什么**这样设计。
>
> 本文档采用 **ADR（Architecture Decision Record）** 风格，每条决策包含：背景 → 决策 → 理由 → 被拒绝的替代方案 → 权衡。
>
> 所有源码引用均来自 `pks-db/src`，可点击跳转。

---

## ADR-001：为何选择 DSQP（JSON）而非 SQL？

### 背景

AI Agent 需要与数据库交互。传统方案是 SQL——但 SQL 是为人写的自然语言式查询，而 LLM 的原生输出是结构化 JSON（tool-use 训练数据几乎全是 JSON）。

### 决策

采用 **DSQP**（Data Structured Query Protocol）——结构化 JSON 协议，而非 SQL 字符串。

### 理由

1. **SQL 注入在 AI 生成场景下从根本上无解**：AI 通过字符串拼接生成 SQL，无论怎么转义/参数化，模型仍可能输出恶意或错误语句。DSQP 在协议层做类型检查与字段校验，从源头杜绝。
2. **JSON 是 AI 模型的母语**：模型在 tool-use 训练中大量接触 JSON，生成准确率远高于 SQL。
3. **结构化校验优于 ad-hoc 解析**：协议层即可校验字段类型、必填项、枚举值，无需脆弱的 SQL 文法解析。
4. **9 个高层操作（v1.5）比 100+ SQL 关键字更简单**：见 [tools.rs](file:///f:/datachain/pks-db/src/mcp/server/tools.rs) 中的 9 个操作枚举。

```rust
// src/mcp/server/tools.rs — DSQP v1.5 的 9 个高层操作
let is_v2 = matches!(
    op_str,
    "insert" | "query" | "update" | "delete"
        | "transact" | "memory" | "watch" | "graph" | "actuate"
);
```

5. **数学运算符用 `>` `>=` 而非 `$gt` `$gte`**：全局通用性更高，在训练数据中混淆率 <0.1%，路由层自动翻译为内部 `$` 运算符。

### 被拒绝的替代方案

| 方案 | 拒绝原因 |
|------|----------|
| Text-to-SQL | 错误率高、注入风险、易产生幻觉表名/列名 |
| GraphQL | 对简单 KV 操作过于复杂，schema-first 过于僵化 |
| 原始键值 API | 抽象层级太低，AI 需要语义化操作（聚合、向量、图谱） |

### 权衡

- **失去**：SQL 生态（ORM、BI 工具、SQL 客户端）
- **获得**：安全性 + AI 原生设计，以及面向 Agent 的语义操作集合

!!! tip "设计哲学"
    DSQP 的核心理念是：**数据库应该适配 AI 的工作方式，而非让 AI 去适应数据库**。

---

## ADR-002：为何选择嵌入式（而非客户端-服务器）？

### 背景

绝大多数数据库（PostgreSQL、Redis、MongoDB）以独立服务进程运行，客户端通过网络访问。

### 决策

采用**嵌入式引擎**，无需独立服务进程。一行代码即可启动：

```rust
// src/engine.rs
pub fn open_memory() -> PksResult<Self> {
    let storage: Arc<dyn StorageBackend> = Arc::new(BitcaskBackend::open_memory()?);
    Ok(Self { storage, persist_dir: None })
}
```

### 理由

1. **零部署成本**：`PksDb::open_memory()` 一行启动，无需安装、配置、运维。
2. **零网络延迟**：进程内调用（<5µs），对比网络往返（~1ms），快 200 倍。
3. **AI Agent 可内嵌数据库**：Agent 打包即可运行，无基础设施依赖。
4. **边缘 / IoT 场景友好**：资源受限环境无需跑额外的服务进程。

### 被拒绝的替代方案

| 方案 | 拒绝原因 |
|------|----------|
| 客户端-服务器（Redis/PG 风格） | 增加部署复杂度和网络延迟 |
| 纯嵌入式无远程访问 | 无法服务 Web/远程 Agent |

### 权衡

- **失去**：多进程并发访问能力（仅单进程）
- **获得**：极简部署 + 极低延迟
- **补偿**：通过 MCP HTTP 模式（见 [http.rs](file:///f:/datachain/pks-db/src/mcp/http.rs)）提供远程访问能力，兼顾两者

!!! info "混合策略"
    PKS-DB 实际采用 **嵌入式 + 可选 HTTP 服务** 的混合模式：本地 Agent 直接内嵌，远程/Web Agent 通过 MCP HTTP 访问同一个引擎。

---

## ADR-003：为何选择 Bitcask 作为主存储引擎？

### 背景

需要一款存储引擎承载键值读写。市面有 LSM-Tree（RocksDB）、B-Tree（SQLite）等成熟方案。

### 决策

**基于 emdb 设计思想自行实现 Bitcask**（追加写日志 + 内存哈希索引）。来源：[bitcask/mod.rs](file:///f:/datachain/pks-db/src/storage/bitcask/mod.rs)。

```rust
/// PKS-DB 自研 Bitcask 存储引擎
/// 基于 emdb 设计思想自行实现，关键改进：
/// - 真正的 group commit
/// - Region-ready 分区架构
/// - overflow 退化机制
/// - ArcSwap 无锁 mmap 读取
/// - KV 分离（WiscKey 风格，大 value 写入 vLog segment）
```

### 相较 emdb 的关键改进

| # | 改进点 | 说明 |
|---|--------|------|
| 1 | **真正的 group commit** | emdb 的 Group 退化为 OnEachFlush；PKS-DB 真正批量提交 |
| 2 | **Region-ready 分区** | 数据划分为 Region，配 Zone Map 实现剪枝 |
| 3 | **Overflow 退化机制** | 压力下优雅降级（emdb 从不退化，易 OOM） |
| 4 | **ArcSwap 无锁 mmap 读** | 零拷贝读取，无锁竞争 |
| 5 | **KV 分离（WiscKey）** | 大 value 写入 vLog segment，主日志保持紧凑 |

### 帧格式

来源：[format/constants.rs](file:///f:/datachain/pks-db/src/storage/bitcask/format/constants.rs)。

```
帧布局：
  [magic:4][payload_len:4][payload:N][crc32:4]   ← 每帧 12 字节开销

Payload 布局（Insert）：
  [tag:1][ns_id:2][key_len:2][key][value_len:4][value][expires_at:8]
```

```rust
// 魔数 "PKS\x01"，区分 emdb 的 0x46535901
pub const MAGIC: u32 = 0x504B5301;
pub const FRAME_OVERHEAD: usize = FRAME_HEADER_SIZE + FRAME_CRC_SIZE; // 12
pub const TAG_ENCRYPTED_BIT: u8 = 0x80;  // bit 7 = 加密标志
```

### 被拒绝的替代方案

| 方案 | 拒绝原因 |
|------|----------|
| LSM-Tree（LevelDB/RocksDB） | compaction 带来读放大，对嵌入式过重 |
| B-Tree（SQLite） | 随机写、页级锁，写吞吐受限 |
| 纯内存 HashMap | 无持久化 |

### 权衡

- **代价**：内存占用 = O(键数量) 用于哈希索引
- **实际**：典型工作负载下 <30MB，可接受

---

## ADR-004：为何选择 PAX 作为辅助引擎？

### 背景

分析型查询（聚合、列扫描）在行式存储 Bitcask 上很慢——扫描会读取不必要的列。

### 决策

采用 **PAX（Partition Attributes Across）混合存储**作为分析引擎。来源：[pax_backend/mod.rs](file:///f:/datachain/pks-db/src/storage/pax_backend/mod.rs)。

```rust
/// PAX 存储引擎
/// 写时按行追加（快），攒满 1024 行后旋转成列存（~20µs），
/// 读时按列扫描（快），支持列裁剪 + 行裁剪 + 延迟物化。
```

### 设计

```
写入:   Row → PaxBuffer (行缓冲，Vec::push)          ← 快速追加
旋转:   PaxBuffer → ColumnBlock × N 列 (一次性转换)   ← 攒满 1024 行触发，~20µs
点查:   key → (block_id, offset) → 每列读一个值 → 组装 Row
全扫:   只读目标列 + zone_map 跳过不匹配块 → 延迟物化
```

### 被拒绝的替代方案

| 方案 | 拒绝原因 |
|------|----------|
| 纯列存（Parquet） | 点查慢，不适合 OLTP |
| 纯行存（Bitcask） | 列扫描慢，读取不必要的列 |

### 权衡

- **代价**：旋转开销（每 1024 行 ~20µs）
- **获得**：写入享受行存速度，读取享受列存效率，开销在多次查询中摊薄

!!! tip "为何选 PAX 而非纯列存"
    PAX 的精髓在于 **写快读也快**——行缓冲保证写入吞吐，旋转后的列存保证扫描效率。这正好匹配 AI Agent「频繁写入 + 偶尔分析」的工作模式。

---

## ADR-005：为何选择 HNSW 做向量检索？

### 背景

语义检索需要近似最近邻（ANN）搜索。可选方案有 IVF、Annoy、HNSW 等。

### 决策

**纯 Rust 自研 HNSW**（Hierarchical Navigable Small World）。来源：[hnsw/mod.rs](file:///f:/datachain/pks-db/src/storage/vector/hnsw/mod.rs)。

```rust
//! 核心算法（参考 Malkov & Yashunin, TPAMI 2018）：
//! - 多层图结构，上层稀疏下层密集
//! - 插入时从顶层逐层向下找最近邻，每层贪心搜索
//! - 查询时同理，从入口点逐层下降，底层做 beam search
//! - Heuristic neighbor selection（Algorithm 4）提升多样性
```

### 默认配置

来源：[hnsw/types.rs](file:///f:/datachain/pks-db/src/storage/vector/hnsw/types.rs)。

```rust
impl Default for HnswConfig {
    fn default() -> Self {
        Self {
            m: 16, m0: 32,
            ef_construction: 200, ef_search: 100,
            level_mult: 1.0 / (16.0f64).ln(),  // 1/ln(M)
            metric: DistanceMetric::Cosine,
            dim: 128,
            pq_m: 0,  // PQ 压缩关闭
        }
    }
}
```

### 被拒绝的替代方案

| 方案 | 拒绝原因 |
|------|----------|
| IVF（倒排文件） | 小规模召回率低，需要重新训练 |
| Annoy（树结构） | 静态索引，无法增量添加点 |
| 暴力搜索 | O(N×D) 每次查询，1K 向量以上过慢 |

### 权衡

- **代价**：内存 = O(N×D) 存全量向量 + 图边
- **补偿**：PQ 压缩可用（`pq_m > 0` 时启用），大幅降低内存
- **性能**：10K 向量、dim=64 下，243µs/查询，recall@10 = 93.2%

---

## ADR-006：为何选择 RRF 做混合检索？

### 背景

需要将 BM25 文本结果与 HNSW 向量结果合并。两者的分数尺度完全不同，直接加权求和不可行。

### 决策

采用 **RRF（Reciprocal Rank Fusion）**。来源：[bm25/rrf.rs](file:///f:/datachain/pks-db/src/storage/bm25/rrf.rs)。

```rust
/// RRF 融合：合并稀疏(BM25)和稠密(HNSW)检索结果
/// 参考：Cormack et al., SIGIR 2009
///
/// score(d) = w_sparse × Σ 1/(k + rank_sparse(d))
///          + w_dense  × Σ 1/(k + rank_dense(d))
```

### 公式与默认值

```
score(d) = w_sparse × Σ 1/(k + rank_sparse(d)) + w_dense × Σ 1/(k + rank_dense(d))

默认：k=60，w_sparse = w_dense = 1.0
```

### 自适应模式选择

```rust
// 根据估计的选择性自动选择混合模式
pub fn auto_select_mode(
    selectivity: f32,
    query_has_keywords: bool,
    query_has_vector: bool,
) -> HybridMode {
    match (query_has_keywords, query_has_vector) {
        (true, true) => {
            if selectivity < 0.3 { HybridMode::PostFilter }
            else { HybridMode::Fusion }  // RRF
        }
        (true, false) => HybridMode::PreFilter,   // 纯关键词
        (false, true) => HybridMode::PostFilter,  // 纯向量
        (false, false) => HybridMode::Fusion,      // 默认
    }
}
```

!!! warning "过采样补偿"
    RRF 融合会损失部分召回，因此查询时 **3 倍过采样**（取 top-3K 再融合取 top-K）以补偿。

### 被拒绝的替代方案

| 方案 | 拒绝原因 |
|------|----------|
| 加权求和 | 需要跨不同分数尺度归一化，归一化方法本身是难题 |
| 学习型融合（神经重排） | 实时场景太慢，引入 ML 依赖 |
| 简单并集（不排序） | 无排序质量 |

### 权衡

- **代价**：RRF 忽略实际相似度分数，仅用排名
- **获得**：跨领域鲁棒性——无需调参，开箱即用

---

## ADR-007：为何选择 SM4-GCM 而非 AES？

### 背景

敏感字段需要加密。国际通用 AES，但 PKS-DB 面向信创场景。

### 决策

采用 **SM4-GCM**（国密标准）。来源：[sm4_encrypt.rs](file:///f:/datachain/pks-db/src/storage/sm4_encrypt.rs)。

```rust
/// SM4-GCM 信创加密层
/// 符合国密标准 GM/T 0009，用于信创合规场景。
///
/// 密文格式：[nonce:12][ciphertext:N][tag:16]
/// 总开销：12 + 16 = 28 字节（对大 value 可忽略）
```

### 设计

```rust
pub const SM4_KEY_SIZE: usize = 16;   // 128-bit 密钥
pub const SM4_NONCE_SIZE: usize = 12; // 96-bit 随机 nonce
pub const SM4_TAG_SIZE: usize = 16;   // 128-bit GCM 认证标签
pub const SM4_OVERHEAD: usize = SM4_NONCE_SIZE + SM4_TAG_SIZE; // 28

// 密钥从环境变量加载（32 位十六进制字符）
pub fn from_env() -> Option<Self> {
    let key_hex = std::env::var("PKSDB_SM4_KEY").ok()?;
    // ...
}
```

- GCM 认证加密：16 字节 tag 防篡改
- 帧格式中 Tag bit 7（`0x80`）标记已加密记录

!!! info "完整国密套件"
    PKS-DB 实现了完整国密算法：**SM2**（非对称）、**SM3**（哈希）、**SM4**（对称）、**SM9**（基于标识）。见 [crypto/](file:///f:/datachain/pks-db/src/crypto/) 目录。

### 被拒绝的替代方案

| 方案 | 拒绝原因 |
|------|----------|
| AES-256-GCM | 不符合信创/政企采购合规要求 |
| 不加密 | AI Agent 数据安全风险 |
| 应用层加密 | 无法利用数据库索引，查询需全解密 |

### 权衡

- **代价**：SM4 在无硬件加速的 CPU 上略慢于 AES-NI
- **获得**：信创合规（政府/金融采购强制要求）

---

## ADR-008：为何自研 MCP Server？

### 背景

需要将数据库能力暴露给 AI Agent。MCP（Model Context Protocol）是主流协议，官方有 SDK。

### 决策

**自研 MCP Server**（JSON-RPC 2.0 over stdio/HTTP）。来源：[mcp/server/mod.rs](file:///f:/datachain/pks-db/src/mcp/server/mod.rs)。

```rust
/// MCP Server — JSON-RPC 2.0 over stdin/stdout
/// 零额外依赖，只用 serde_json + tokio。
```

### 为何不用官方 MCP SDK？

| 自研理由 | 说明 |
|----------|------|
| 零额外依赖 | 保持二进制小巧 |
| 完全控制路由 | 可做 DSQP v1.5 智能路由优化 |
| 本质简单 | MCP 核心就是 JSON-RPC + 工具列表 |

### DSQP v1.5 路由层

来源：[tools.rs](file:///f:/datachain/pks-db/src/mcp/server/tools.rs)。

```rust
/// 职责：
/// 1. 将 AI 传入的 9 个高层操作（operation）路由到 60 个内部 DsqpOperation
/// 2. 翻译 DSQP 数学运算符（> >= < <= = !=）为内部 $ 运算符
/// 3. 向后兼容旧的底层操作名称（select, vector_search 等 51 个）
```

提供 5 个工具：`dsqp_execute`、`create_table`、`list_tables`、`get_stats`、`admin`。

### 权衡

- **代价**：需手动跟进协议合规（但只用 MCP 子集）
- **获得**：极致轻量 + 路由自由度 + 向后兼容（`build_request_legacy`）

---

## ADR-009：为何选择 moka TinyLFU 做缓存？

### 背景

需要高性能并发缓存。常见淘汰策略有 LRU、LFU。

### 决策

采用 **moka 缓存 + TinyLFU 淘汰策略**。来源：[cache/mod.rs](file:///f:/datachain/pks-db/src/cache/mod.rs)。

```rust
/// 查询结果缓存 v2 - 基于 moka TinyLFU
/// v0.5 新增: 查询计划缓存（Plan Cache）— 模式指纹 + JOIN 路径缓存
```

### 设计：三类缓存 + 双层指纹

| 缓存类型 | 用途 |
|----------|------|
| Row Cache | 点查结果缓存 |
| Plan Cache | 查询计划缓存（JOIN 路径） |
| Result Cache | 完整查询结果缓存 |

双层指纹来自 [fingerprint.rs](file:///f:/datachain/pks-db/src/cache/fingerprint.rs)：

```rust
/// 精确指纹：SHA-256(操作 + 表 + 过滤器 + 字段) → 精确匹配
pub fn fingerprint(...) -> String { /* 含具体值 */ }

/// 模式指纹：去除具体值，仅保留结构
/// 相同查询模式、不同参数值 → 相同指纹 → 共享缓存的查询计划
pub fn pattern_fingerprint(...) -> String { /* 仅结构 */ }
```

### 被拒绝的替代方案

| 方案 | 拒绝原因 |
|------|----------|
| LRU | 仅看时间局部性，忽略频率，热点数据可能被淘汰 |
| LFU | 历史热点永不被淘汰，导致陈旧 |
| 不缓存 | 每次查询都命中存储 |

### 权衡

- **代价**：缓存条目占用内存（典型 < 数据量 10%）
- **获得**：TinyLFU 兼顾频率与新鲜度，保持热点、淘汰冷门

!!! tip "TinyLFU 的优势"
    TinyLFU 用 Count-Min Sketch 近似频率，结合 LRU 的新鲜度窗口——既保留高频热点，又能淘汰过时数据，是并发缓存的 SOTA 策略。

---

## ADR-010：为何采用三层过滤架构？

### 背景

范围查询和等值查询需要快。对每个字段建 B-Tree 索引内存开销大、写变慢。

### 决策

**三层渐进式过滤**：Bloom Filter → Zone Map → 全扫描。来源：[bloom.rs](file:///f:/datachain/pks-db/src/storage/bloom.rs)。

```rust
/// Bloom Filter 模块 — v0.4 三层过滤之第一层
/// 用于快速负向查找："该 Region 中肯定不包含此值" → 跳过整个 Region。
```

### 第一层：Bloom Filter

```rust
// 双哈希（Murmur3 + xxHash 变体），可配置误判率（默认 1%，9.6 bits/key）
// 1 万条记录 ≈ 12 KB
pub fn might_contain(&self, key: &[u8]) -> bool {
    // 返回 false → 一定不存在（零假阴性）
    // 返回 true  → 可能存在（有假阳性概率）
}
```

### 第二层：Zone Map

来源：[zone_map.rs](file:///f:/datachain/pks-db/src/storage/bitcask/region/types/zone_map.rs)。

```rust
/// O(1) 范围检查：若查询范围 [low, high] 不与 [min, max] 相交 → 跳过 Region
pub fn may_match(&self, low: f64, high: f64) -> bool {
    match (self.min, self.max) {
        (Some(rmin), Some(rmax)) => rmin <= high && rmax >= low,
        _ => true,  // 无统计信息，保守放过
    }
}
```

### 第三层：全扫描

仅当 Bloom + Zone Map 都无法排除时，才扫描 Region 内的实际记录。

### 被拒绝的替代方案

| 方案 | 拒绝原因 |
|------|----------|
| 每字段建 B-Tree | 内存开销大，写变慢 |
| 仅哈希索引 | 无法做范围查询 |
| 不过滤 | 每次全表扫描 |

### 权衡

- **代价**：Bloom 有假阳性（1%），Zone Map 对均匀分布数据无效
- **获得**：两者结合可消除 90%+ 的不必要扫描

!!! info "三层协同"
    Bloom 擅长**等值否定**（确定不存在），Zone Map 擅长**范围裁剪**（区间不重叠）。两者互补，最后由全扫描兜底——这是在「内存开销」与「查询效率」之间的最优平衡。

---

---

## ADR-011：插件化判定标准（哪些模块插件化，哪些保留内置）

### 背景

PKS-DB 自称"插件化架构"。但代码实测发现：有些模块适合插件化（如 HNSW、MCP），有些不适合（如 GraphRAG、GPU）。

**外部贡献者的核心疑问**：判定依据是什么？为什么 A 模块做了插件，B 模块没有？如果这个标准不公开，贡献者无法判断新增模块该用什么形式。

### 决策

制定**插件化判定矩阵**——5 维度打分模型，任何人拿到新模块都能按统一标准判定。

#### 5 个判定维度

| 维度 | 权重 | +2 分 | 0 分 | -2 分 |
|------|------|-------|------|-------|
| **D1 耦合方向** | 高 | 单向出口（只被调用，不反向依赖） | 双向但有抽象 | 双向硬耦合（互相直接调用） |
| **D2 状态独立性** | 高 | 独立内存状态 | 部分共享 | 与核心模块共享内存状态 |
| **D3 重依赖收益** | 中 | 引入重第三方依赖（hyper/ash/reqwest） | 无重依赖 | — |
| **D4 用户场景窄度** | 中 | 窄场景（仅特定用户用） | 通用 | — |
| **D5 trait 已抽象** | 中 | 已有 trait 可套 | 无 trait 但可抽象 | 无 trait 且难抽象 |

#### 判定阈值

| 总分 | 结论 | 处理方式 |
|------|------|----------|
| **≥ 6** | 🟢 **强烈推荐插件化** | 独立 crate + trait 注册 |
| **3 ~ 5** | 🟡 **可插件化（需权衡）** | 先解决耦合点，再插件化 |
| **≤ 2** | 🔴 **不推荐插件化** | 用 Cargo feature gate 编译时裁剪 |

### 理由

**为什么需要这个矩阵？** 开源项目必须让贡献者能用统一标准做决策，而不是靠"感觉"。没有这个矩阵会出现：
- 贡献者 A 把自己的新模块做成插件（其实不该拆）
- 贡献者 B 把自己的新模块塞进主 crate（其实应该拆）
- PR review 时各说各话，没有客观依据

### 各模块实测打分（2026-06-21）

| 模块 | D1 耦合 | D2 状态 | D3 重依赖 | D4 场景 | D5 trait | **总分** | **结论** |
|------|---------|---------|-----------|---------|----------|----------|----------|
| **MCP** | +2 纯出口 | +2 独立 HTTP | +2 hyper | +2 仅 MCP 用户 | +2 ProtocolPlugin | **10** | 🟢 插件化 |
| **HNSW** | +2 纯算法 | +2 独立索引 | 0 | +2 ANN 用户 | +2 IndexPlugin | **8** | 🟢 插件化 |
| **DiskANN** | +2 纯算法 | +2 独立索引 | 0 | +2 磁盘 ANN | +2 IndexPlugin | **8** | 🟢 插件化 |
| **研究变体**（IVF 变体等） | +2 独立 | +2 独立 | 0 | +2 论文场景 | +2 IndexPlugin | **8** | 🟢 插件化 |
| **BM25** | 0 备份反向依赖 | +2 独立索引 | 0 | +2 全文搜索 | 0 backup trait 未抽象 | **4** | 🟡 先抽象 backup trait |
| **GraphRAG** | -2 21 文件耦合 | -2 与 vector 共享 | 0 | +2 GraphRAG | 0 无 trait | **-2** | 🔴 feature gate |
| **GPU** | -2 横切 4 领域 | 0 无状态共享 | +2 ash+naga | 0 通用加速器 | +2 GpuExecutor | **2** | 🔴 实现隔离（非插件） |

### 为什么 GraphRAG 不插件化？

GraphRAG 与 vector store 共享内存状态（[storage/vector/store/core.rs](file:///f:/datachain/pks-db/src/storage/vector/store/core.rs)），executor state 持有 graph 字段（[executor/state.rs](file:///f:/datachain/pks-db/src/executor/state.rs)）。强行拆为插件会导致：① vector store 持有 `Option<GraphState>` 引用 ② executor state 条件性字段 ③ 备份链路感知 graph。**架构扭曲成本 > 插件化收益**。用 Cargo feature gate 同样能编译裁剪。

### 为什么 GPU 不是插件？

GPU 是横切 4 个领域的加速器（vector/SM2/SM3/SM9/BM25/PAX），不是独立功能。各领域模块运行时各自判断是否用 GPU（已有 `GpuExecutor` trait + `GpuExecutorRouter` 智能路由）。把 Vulkan 实现细节（ash/naga）隔离到 `pks-gpu-backend` crate 即可实现编译时裁剪，**不需要运行时插件注册**。

### 为什么 BM25 是"条件插件化"？

BM25 索引本身独立，但 [executor/backup_v3_sections.rs](file:///f:/datachain/pks-db/src/executor/backup_v3_sections.rs) 直接序列化 BM25 索引——备份链路硬耦合。必须先抽象 `IndexPlugin::serialize()` trait，让备份通过 trait 调用而非直接访问，才能插件化。

### 为什么 HNSW/DiskANN/研究变体是"最理想"的插件化对象？

它们是**纯算法实现**，持有独立索引数据结构，通过 `IndexPlugin` trait 可以彻底隔离。外部调用点少且集中，无状态共享。

### 被拒绝的替代方案

| 方案 | 拒绝原因 |
|------|----------|
| 全部模块都插件化 | GraphRAG/GPU 耦合太深，强行拆会导致架构扭曲 |
| 全部模块都不插件化（纯 feature gate） | MCP/HNSW 等场景独立的模块错失重依赖隔离（hyper/无）的收益 |
| 凭 reviewer 感觉判定 | 开源项目需要客观标准，否则贡献者无所适从 |

### 权衡

- **代价**：矩阵打分需要 reviewer 理解 5 个维度（学习成本约 10 分钟）
- **获得**：所有插件化决策可追溯、可复现、可解释。贡献者拿到新模块 10 分钟内能给出明确结论

!!! tip "贡献者使用方法"
    新增任何模块时，按 5 维度打分：
    1. 若 ≥6 分：按插件 crate 规范实现（见 [docs/plugin-naming.md](../plugin-naming.md)）
    2. 若 3-5 分：先在 PR/Plan 中标注"待解决的耦合点"，解决后再插件化
    3. 若 ≤2 分：加 Cargo feature gate，不做成独立 crate

---

## 决策总览

| ADR | 决策 | 核心权衡（代价 → 收益） |
|-----|------|------------------------|
| 001 | DSQP（JSON）而非 SQL | 失去 SQL 生态 → 安全 + AI 原生 |
| 002 | 嵌入式引擎 | 失去多进程并发 → 零部署 + 极低延迟 |
| 003 | 自研 Bitcask | 内存 O(键) → 改进 emdb 五大特性 |
| 004 | PAX 辅助引擎 | 旋转开销 ~20µs → 行写快 + 列读快 |
| 005 | 自研 HNSW | 内存 O(N×D) → 243µs/查询、93.2% recall |
| 006 | RRF 混合融合 | 忽略相似度分数 → 跨领域鲁棒 |
| 007 | SM4-GCM 加密 | 略慢于 AES-NI → 信创合规 |
| 008 | 自研 MCP Server | 手动协议合规 → 零依赖 + 路由自由 |
| 009 | moka TinyLFU | 缓存内存 <10% → 频率+新鲜度兼顾 |
| 010 | 三层过滤 | 1% 假阳性 → 消除 90%+ 无效扫描 |
| **011** | **插件化判定矩阵** | **学习成本 10 分钟 → 全部决策可追溯可解释** |

> **贯穿始终的设计哲学**：PKS-DB 的每一条决策，都在为「AI Agent 原生」这一目标服务——从协议（DSQP）、到部署（嵌入式）、到检索（HNSW + RRF）、到合规（SM4）。这不是一个通用数据库，而是一个**为 Agent 而生**的数据库。
