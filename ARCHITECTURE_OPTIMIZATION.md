# PKS-DB 架构优化方案

> 基于 2025-2026 年顶级 Rust 开源项目 + VLDB/SIGMOD 顶会论文
> 生成时间：2026-06-19 | 状态标记：⬜ 未开始 | 🔄 进行中 | ✅ 已完成

---

## 零、PKS-DB 定位与核心约束（架构红线）

### 0.1 PKS-DB 是什么

PKS-DB 是**第一个将 DSQP 协议 + 全栈自学习引擎 + PAX 混合存储 + 二进制优先 四大特性整合在一起的 AI 原生嵌入式数据库**。

与学术界和产业界的对比：

| 特性 | CMU Self-Driving | NeurDB | SageDB | SurrealDB | EdgeStore | **PKS-DB** |
|------|-----------------|--------|--------|-----------|-----------|------------|
| 自学习调优 | 论文 | 部分 | 论文 | ❌ | ❌ | **6模块全栈** |
| 声明式协议 | ❌ | ❌ | ❌ | SurrealQL | KV API | **DSQP** |
| 写行读列 | ❌ | ❌ | ❌ | ❌ | ❌ | **PAX 混合** |
| 二进制优先 | ❌ | ❌ | ❌ | ❌ | ❌ | **全链路** |
| 嵌入式 | ❌ | ❌ | ❌ | ✅ | ✅ | **✅** |

### 0.2 四大架构红线（优化过程中不得违反）

这些是 PKS-DB 的灵魂，所有架构优化必须在此约束下进行：

#### 红线一：DSQP 原生支持

```
DSQP 指令（JSON 声明式）→ 协议层解析 → 执行器直接执行
                    ↑
         不经过 SQL 解析器
         不经过查询计划器
         JSON 指令 = 执行计划
```

- DSQP 是 PKS-DB 的核心竞争力，替代传统 SQL 解析→优化→执行的链路
- AI Agent 直接构造 JSON 指令，零解析开销
- **优化约束**：执行器层可以重构，但 DSQP → 直接执行 的链路不能变

#### 红线二：写时行，读时列（PAX 混合存储）

```
写入路径：Row（行格式） → Buffer → 满了旋转 → ColumnBlock（列格式）
读取路径：ColumnBlock → 列式处理 → 旋转成 Row → 返回给调用方
```

- 写入时用行格式（OLTP 点查快，27ns）
- 读取时用列格式（OLAP 扫描快，SIMD 友好）
- **优化约束**：存储层可以优化，但 写行读列 的模式不能改

#### 红线三：二进制优先（内部全链路二进制）

```
接口层（JSON/字符串） ←→ 序列化/反序列化 ←→ 内部全链路二进制
                                                      ↑
                                              只有这一个地方有序列化
                                              内部传输、存储、比较全是 [u8]
```

- 内部所有数据以 `Vec<u8>` / `&[u8]` 传输，不做 JSON 序列化
- 只在最外层（C ABI / HTTP 接口）做一次序列化/反序列化
- **优化约束**：不能在内部引入 JSON 解析或字符串处理

#### 红线四：全栈自学习（6 个子模块覆盖全链路）

```
ES-Tune    → 执行策略调优（早停/自适应）
SEFRQO     → 查询特征反馈优化
NeurDB     → 神经网络辅助决策
λ-Tune     → 工作负载感知调优
Gen-DBA    → 统一学习器（跨模块参数优化）
MAML       → 元学习快速适应新场景
```

- 6 个子模块各有分工，覆盖从索引选择到查询优化到缓存策略的全链路
- **优化约束**：学习状态必须可序列化、可迁移、可回滚（CMU 论文的核心要求）

### 0.3 优化哲学

```
优化 PKS-DB = 改善工程质量（配置/错误/状态管理）
             ≠ 改变核心架构（DSQP/PAX/二进制/自学习）

类比：
  - Java 项目重构 = 改包名、改分层、加接口 → 业务逻辑不变
  - PKS-DB 重构   = 改配置、改错误处理、改状态管理 → DSQP/PAX/二进制不变
```

**参考但不照搬**：
- 学 SurrealDB 的错误处理（thiserror + 零 unwrap）
- 学 DataFusion 的状态管理（SessionContext 替代全局变量）
- 学 LLKV 的分层架构（每个模块只管一件事）
- **但不学** SurrealDB 的 SQL、DataFusion 的查询计划器、EdgeStore 的简单 KV — 因为我们有 DSQP

---

## 一、调研参考：顶级 Rust 数据库项目怎么做的

### 1.1 DataFusion（Apache，2025 年 Rust 查询引擎事实标准）

**SIGMOD 2024 论文**确立的三大设计原则：
1. **开箱即用** — 零配置高性能
2. **一切可定制** — 所有行为通过 trait 可替换
3. **架构无聊** — 用成熟工业方案，不用前沿但未验证的技术

**关键架构模式**（直接适用 PKS-DB）：
- `SessionContext` 作为统一入口（替代我们的 27 个全局 HashMap）
- `TableProvider` trait 抽象数据源（替代我们直接访问 VECTOR_STORES）
- 插件化优化器管道（我们的自学习引擎应该走这个模式）

### 1.2 SurrealDB（2025-2026 最活跃 Rust 数据库）

**关键架构**：
- 计算层与存储层分离（我们缺这个）
- 多模型统一：关系型+文档+图+向量+时序+地理空间（我们做了类似的事，但耦合更严重）
- 错误处理：**全部用 `thiserror` + `?` 运算符**，生产代码零 `unwrap()`
- 嵌入式使用示例：`Error` 类型用 `thiserror` 派生，跨模块用 `From` trait 转换

### 1.3 LLKV（2025 Rust 嵌入式 SQL 数据库）

**15 个 crate 的分层架构**（最值得我们学习）：
```
Foundation:     llkv-types + llkv-result + llkv-storage
Planning:       llkv-expr + llkv-plan
Execution:      llkv-executor + llkv-compute + llkv-aggregate + llkv-join
Data:           llkv-table + llkv-scan + llkv-transaction
Storage:        llkv-column-map + llkv-storage + simd-r-drive
```

**关键设计**：每个 crate 只管一件事，crate 之间通过 trait 通信，不直接访问内部。

### 1.4 EdgeStore（2026 VLDB 论文，最新 Rust 嵌入式数据库）

**架构**：Library-first，无强制异步运行时，无强制服务器
- Engine 作为统一入口，Config 外部化
- WAL → MemTable → SSTable 的经典路径
- `EdgestoreConfig::new("/tmp/mydb")` — 配置即入口

### 1.5 RisingWave（2026，Rust 流处理数据库）

**关键决策**：2026 年将自己的批处理引擎替换为 DataFusion
- 不重复造轮子：用 DataFusion 做 OLAP 执行
- 自己只保留 SQL 语义和计划生成
- 渐进式迁移：先替换执行层，再逐步下推表达式

**对 PKS-DB 的启示**：我们的 BM25/向量检索/图 RAG 是否都需要自己实现？哪些可以复用已有 crate？

---

## 二、调研参考：顶会论文怎么说的

### 2.1 自学习数据库（Self-Driving Database）

**CMU Andy Pavlo 团队 SIGMOD 2018-2025** 核心发现：
- 自治数据库分三层：**监控 → 预测 → 执行**
- 学习到的参数必须可序列化、可迁移、可回滚
- 强化学习调优参数必须持久化到配置文件，不能只在内存里

**对 PKS-DB 的直接启示**：
> 我们的 6 个自学习子模块（ESTune/SEFRQO/NeurDB/λ-Tune/Gen-DBA/MAML）
> 学习到的参数全部在内存里，重启就丢失，换机器就归零。
> **必须把学习状态持久化到配置文件。**

### 2.2 HIRE（arXiv 2025，混合学习索引）

**核心思想**：传统索引结构 + ML 模型预测 = 混合最优
- 非阻塞重校准机制（不影响查询的情况下更新模型）
- 费用驱动的自适应调整

**对 PKS-DB 的启示**：我们的 HNSW 索引参数（ef_search/m）应该支持运行时调整，不是固定值。

### 2.3 WALDEN（2026，工作负载感知学习索引）

**核心思想**：根据访问频率动态调整索引树结构
- 高频访问的 key 放在浅层
- 权重驱动的树优化

**对 PKS-DB 的启示**：我们的自学习引擎已经有了类似思路（ES-Tune/SEFRQO），但缺少权重持久化。

### 2.4 BOSS（SIGMOD，可组合数据库内核架构）

**核心思想**：部分查询评估 + 统一交换格式
- 查询不再由单一内核处理，而是经过多个阶段
- 每个阶段可以独立替换（CPU/GPU/FPGA）

**对 PKS-DB 的启示**：我们的 DSQP 协议已经是声明式的，可以考虑支持执行器插件化。

---

## 三、PKS-DB 目标架构设计

### 3.1 核心原则（从调研中提炼的 6 条铁律）

| 序号 | 原则 | 来源 | 对应 PKS-DB 问题 |
|------|------|------|-------------------|
| 1 | **实例优先，禁止全局状态** | DataFusion/SurrealDB/LLKV | 27 个全局 Lazy 静态变量 |
| 2 | **配置外部化，可序列化可迁移** | EdgeStore/CMU Self-Driving | 学习率等参数硬编码 |
| 3 | **Result 统一错误处理，零 unwrap** | SurrealDB/Cloudflare事故 | 961 处 unwrap/panic |
| 4 | **trait 抽象层，依赖倒置** | DataFusion TableProvider | 模块间直接耦合 |
| 5 | **核心逻辑 ≤400 行，数据结构 ≤600 行；函数 ≤50 行** | 项目铁律 + LLKV 实践 | 多个文件超标 |
| 6 | **不重复造轮子** | RisingWave 用 DataFusion | Zone Map/常量时间比较重复实现 |

### 3.2 目标模块分层（对标 LLKV 的 15-crate 架构）

```
pks-db/
├── Cargo.toml              # workspace 根
├── src/
│   ├── lib.rs              # 公共 API 入口（Facade 模式）
│   ├── config.rs           # 统一配置系统（新增）
│   ├── error.rs            # 统一错误类型（改造）
│   │
│   ├── protocol/           # DSQP 协议层
│   │   ├── mod.rs
│   │   ├── validate.rs
│   │   └── types.rs
│   │
│   ├── executor/           # 执行器层（改造重点）
│   │   ├── mod.rs          # DsqpExecutor 结构体
│   │   ├── dispatch.rs     # 请求分发（从 mod.rs 拆出）
│   │   ├── state.rs        # 全局状态管理（新增）
│   │   └── ops/            # 各操作实现
│   │
│   ├── storage/            # 存储层
│   │   ├── bitcask/        # Bitcask 引擎
│   │   ├── pax_backend/    # PAX 列存引擎
│   │   ├── vector/         # 向量检索
│   │   │   ├── hnsw/       # HNSW 索引
│   │   │   ├── store/      # VectorStore（改造：移除学习状态）
│   │   │   └── learning/   # 自学习引擎（从 store 提出）
│   │   ├── bm25/           # 全文检索
│   │   ├── graph/          # 图 RAG
│   │   └── zone_map.rs     # 公共 ZoneMap（新增，消除重复）
│   │
│   ├── crypto/             # 国密加密
│   │   ├── sm2/
│   │   ├── sm3/
│   │   ├── sm4/
│   │   ├── sm9/
│   │   ├── constant_time.rs  # 公共常量时间比较（新增）
│   │   └── retry.rs          # 公共重试逻辑（新增）
│   │
│   └── common/             # 公共工具
│       ├── types.rs
│       └── utils.rs
│
├── tests/                  # 集成测试
└── pks.toml                # 默认配置文件（新增）
```

### 3.3 统一配置系统设计

**参考**：EdgeStore 的 `EdgestoreConfig::new()` + config-rs 的分层配置 + arc-swap 的无锁热更新

```rust
// src/config.rs — 统一配置入口

use serde::{Deserialize, Serialize};
use std::path::Path;

/// PKS-DB 全局配置
/// 
/// 设计原则：
/// 1. 所有参数都有默认值（零配置启动）
/// 2. 可序列化为 TOML（人类可读、可编辑）
/// 3. 支持导出/导入（A机调好 → 拷贝到B机）
/// 4. 支持运行时热更新（arc-swap 模式）
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PksConfig {
    #[serde(default)]
    pub storage: StorageConfig,
    #[serde(default)]
    pub vector: VectorConfig,
    #[serde(default)]
    pub bm25: Bm25Config,
    #[serde(default)]
    pub learning: LearningConfig,
    #[serde(default)]
    pub cache: CacheConfig,
    #[serde(default)]
    pub crypto: CryptoConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StorageConfig {
    pub region_size_mb: u64,
    pub gc_sealed_threshold: usize,
    pub flush_interval_ms: u64,
    pub batch_buffer_kb: usize,
    pub max_data_size_bytes: usize,
}

impl Default for StorageConfig {
    fn default() -> Self {
        Self {
            region_size_mb: 64,
            gc_sealed_threshold: 4,
            flush_interval_ms: 10,
            batch_buffer_kb: 256,
            max_data_size_bytes: 16 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VectorConfig {
    pub hnsw_m: usize,
    pub hnsw_ef_construction: usize,
    pub hnsw_ef_search: usize,
    pub hnsw_search_patience: usize,
    pub feedback_threshold: f64,
}

impl Default for VectorConfig {
    fn default() -> Self {
        Self {
            hnsw_m: 16,
            hnsw_ef_construction: 200,
            hnsw_ef_search: 100,
            hnsw_search_patience: 5,
            feedback_threshold: 0.85,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Bm25Config {
    pub k1: f32,
    pub b: f32,
    pub delta: f32,
    pub variant: String,
}

impl Default for Bm25Config {
    fn default() -> Self {
        Self {
            k1: 1.5,
            b: 0.75,
            delta: 1.0,
            variant: "classic".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LearningConfig {
    /// Gen-DBA 统一学习器学习率
    pub unified_lr: f32,
    /// LiTune 强化学习学习率
    pub litune_lr: f32,
    /// TransQL 推理学习率
    pub transql_lr: f32,
    /// GNN-RAG 图学习率
    pub gnn_lr: f32,
    /// 语义缓存 RL 学习率
    pub cache_lr: f32,
    /// ESTune 早停阈值
    pub early_stop_threshold: f32,
    /// λ-Tune 最大历史记录
    pub max_tuning_history: usize,
    /// GPTuner RL 预热步数
    pub rl_warmup_steps: usize,
    /// GPTuner 先验权重
    pub prior_weight: f64,
    /// 是否启用自学习
    pub enabled: bool,
}

impl Default for LearningConfig {
    fn default() -> Self {
        Self {
            unified_lr: 0.01,
            litune_lr: 0.1,
            transql_lr: 0.01,
            gnn_lr: 0.01,
            cache_lr: 0.1,
            early_stop_threshold: 0.7,
            max_tuning_history: 1000,
            rl_warmup_steps: 5,
            prior_weight: 0.7,
            enabled: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CacheConfig {
    pub similarity_threshold: f64,
    pub max_entries: usize,
    pub ttl_secs: u64,
    pub initial_epsilon: f64,
    pub epsilon_decay: f64,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            similarity_threshold: 0.02,
            max_entries: 1000,
            ttl_secs: 300,
            initial_epsilon: 0.3,
            epsilon_decay: 0.995,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CryptoConfig {
    /// SM2 签名最大重试次数
    pub sm2_max_retries: u32,
    /// SM9 签名最大重试次数
    pub sm9_max_retries: u32,
    /// 重试退避基数（毫秒）
    pub retry_backoff_base_ms: u64,
}

impl Default for CryptoConfig {
    fn default() -> Self {
        Self {
            sm2_max_retries: 100,
            sm9_max_retries: 100,
            retry_backoff_base_ms: 1,
        }
    }
}

impl PksConfig {
    /// 从 TOML 文件加载配置
    pub fn load(path: &Path) -> Result<Self, Box<dyn std::error::Error>> {
        let content = std::fs::read_to_string(path)?;
        let config: PksConfig = toml::from_str(&content)?;
        Ok(config)
    }

    /// 导出为 TOML 字符串（用于迁移到其他机器）
    pub fn to_toml(&self) -> Result<String, Box<dyn std::error::Error>> {
        Ok(toml::to_string_pretty(self)?)
    }

    /// 保存到 TOML 文件
    pub fn save(&self, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
        let content = self.to_toml()?;
        std::fs::write(path, content)?;
        Ok(())
    }
}
```

**对应的 pks.toml 示例**：
```toml
[storage]
region_size_mb = 64
gc_sealed_threshold = 4
flush_interval_ms = 10

[vector]
hnsw_m = 16
hnsw_ef_construction = 200
hnsw_ef_search = 100
feedback_threshold = 0.85

[bm25]
k1 = 1.5
b = 0.75
delta = 1.0
variant = "classic"

[learning]
unified_lr = 0.01
litune_lr = 0.1
transql_lr = 0.01
gnn_lr = 0.01
cache_lr = 0.1
early_stop_threshold = 0.7
enabled = true

[cache]
similarity_threshold = 0.02
max_entries = 1000
ttl_secs = 300

[crypto]
sm2_max_retries = 100
sm9_max_retries = 100
retry_backoff_base_ms = 1
```

**迁移场景**：
```bash
# A 机器：学习好的参数导出
pks-cli config export > pks.toml

# 拷贝到 B 机器
scp pks.toml user@B:/path/to/pks-db/

# B 机器：直接加载，无需重新学习
pks-cli config import pks.toml
```

### 3.4 统一错误处理设计

**参考**：SurrealDB 的 thiserror + From 模式，Cloudflare 2025 unwrap 导致生产事故的教训

```rust
// src/error.rs — 统一错误类型
//
// 规则：
// 1. 所有公共函数返回 PksResult<T>
// 2. 禁止 unwrap() / expect() / panic!()
// 3. 用 ? 运算符传播错误
// 4. 内部错误用 From trait 自动转换

use thiserror::Error;

pub type PksResult<T> = Result<T, PksError>;

#[derive(Error, Debug)]
pub enum PksError {
    // === 存储层错误 ===
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    
    #[error("Namespace '{name}' not found")]
    NamespaceNotFound { name: String },
    
    #[error("Key not found: {key:?}")]
    KeyNotFound { key: Vec<u8> },
    
    #[error("Storage corrupted: {reason}")]
    StorageCorrupted { reason: String },

    // === 协议层错误 ===
    #[error("Invalid DSQP instruction: {reason}")]
    InvalidInstruction { reason: String },
    
    #[error("Validation failed: {field} - {message}")]
    ValidationFailed { field: String, message: String },

    // === 向量引擎错误 ===
    #[error("Vector dimension mismatch: expected {expected}, got {actual}")]
    VectorDimensionMismatch { expected: usize, actual: usize },
    
    #[error("Index not built for namespace '{namespace}'")]
    IndexNotBuilt { namespace: String },

    // === 加密错误 ===
    #[error("Crypto error: {0}")]
    Crypto(String),
    
    #[error("Signature verification failed")]
    SignatureVerificationFailed,

    // === 事务错误 ===
    #[error("Transaction '{txn_id}' not found")]
    TransactionNotFound { txn_id: u64 },
    
    #[error("Write conflict in transaction '{txn_id}'")]
    WriteConflict { txn_id: u64 },

    // === 配置错误 ===
    #[error("Config error: {0}")]
    Config(String),

    // === 通用错误 ===
    #[error("Internal error: {0}")]
    Internal(String),
}

// 允许从 bincode 错误自动转换
impl From<bincode::Error> for PksError {
    fn from(e: bincode::Error) -> Self {
        PksError::StorageCorrupted { reason: e.to_string() }
    }
}

// 允许从 serde_json 错误自动转换
impl From<serde_json::Error> for PksError {
    fn from(e: serde_json::Error) -> Self {
        PksError::InvalidInstruction { reason: e.to_string() }
    }
}
```

**使用示例（改造前 vs 改造后）**：
```rust
// ❌ 改造前（当前代码风格）
let store = VECTOR_STORES.read().unwrap();
let vs = store.get(namespace).unwrap();
let result = vs.search(vector, top_k).unwrap();

// ✅ 改造后（目标风格）
let store = self.vector_stores.read()
    .map_err(|e| PksError::Internal(e.to_string()))?;
let vs = store.get(namespace)
    .ok_or_else(|| PksError::IndexNotBuilt { 
        namespace: namespace.to_string() 
    })?;
let result = vs.search(vector, top_k)?;
```

### 3.5 全局状态治理设计

**参考**：DataFusion 的 `SessionContext` 模式 + SurrealDB 的计算/存储分离

**当前问题**：27 个全局 `once_cell::Lazy<RwLock<HashMap>>`，导致：
- 无法多实例（一个进程只能有一个数据库）
- 测试互相污染（全局状态在测试间残留）
- 无法嵌入多租户

**目标架构**：三层状态分离

```
┌─────────────────────────────────────────────┐
│              PksDb (顶层入口)                │
│  - config: ArcSwap<PksConfig>               │
│  - engine: PksEngine                        │
│  - executor: DsqpExecutor                   │
└─────────────┬───────────────────────────────┘
              │
┌─────────────▼───────────────────────────────┐
│          DsqpExecutor (执行器)               │
│  - vector_stores: HashMap<String, VectorStore>│
│  - text_indexes: HashMap<String, TextIndex>  │
│  - dedup_indexes: HashMap<String, DedupIndex>│
│  - graph_indexes: HashMap<String, GraphIndex>│
│  - txn_manager: TransactionManager           │
│  - embed_manager: EmbedManager               │
└─────────────┬───────────────────────────────┘
              │
┌─────────────▼───────────────────────────────┐
│      TableState (per-table 状态)             │
│  - vector_store: VectorStore                 │
│  - text_index: Option<TextIndex>             │
│  - learning_state: TableLearningState        │
└─────────────┬───────────────────────────────┘
              │
┌─────────────▼───────────────────────────────┐
│    TableLearningState (per-table 学习状态)   │
│  - self_learning: SelfLearningEngine         │
│  - gptuner: Option<GPTuner>                 │
│  - smart_cache: SmartCacheManager            │
│  - semantic_optimizer: SemanticCacheOptimizer│
│                                              │
│  可序列化、可导出、可迁移到其他机器          │
└─────────────────────────────────────────────┘
```

**关键设计点**：
```rust
// TableLearningState 必须可序列化（支持迁移）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TableLearningState {
    /// 学习率（从配置注入，学习过程中可调整）
    pub learning_rate: f32,
    /// 累计训练步数
    pub training_steps: u64,
    /// 各子模块的学习参数
    pub unified_params: UnifiedLearnerParams,
    pub workload_params: WorkloadTunerParams,
    pub estune_params: ESTuneParams,
    // ...
}

impl TableLearningState {
    /// 导出学习状态（用于迁移到其他机器）
    pub fn export(&self) -> PksResult<Vec<u8>> {
        bincode::serialize(self).map_err(Into::into)
    }
    
    /// 从导出的数据恢复学习状态
    pub fn import(data: &[u8]) -> PksResult<Self> {
        bincode::deserialize(data).map_err(Into::into)
    }
}
```

### 3.6 配置注入模式

**参考**：DataFusion 的 `SessionConfig` 传递模式

**规则**：所有模块的 Config 从 PksConfig 注入，禁止内部硬编码

```rust
// engine.rs — 创建时注入配置
impl PksDb {
    pub fn open(path: &Path, config: PksConfig) -> PksResult<Self> {
        let storage = BitcaskBackend::open(path, &config.storage)?;
        let executor = DsqpExecutor::new(
            storage,
            config.vector.clone(),
            config.bm25.clone(),
            config.learning.clone(),
        )?;
        Ok(Self { config, executor })
    }
}

// vector/store/core.rs — 从配置读取参数
impl VectorStore {
    pub fn new(config: &VectorConfig, learning_config: &LearningConfig) -> Self {
        Self {
            hnsw_ef_search: config.hnsw_ef_search,
            feedback_threshold: config.feedback_threshold,
            learning_state: TableLearningState::new(learning_config),
            // ...
        }
    }
}
```

---

## 四、迁移执行计划（从当前到目标的每一步）

### Phase 0: 准备（1天）

| 步骤 | 任务 | 状态 | 完成日期 |
|------|------|------|----------|
| P0.1 | Cargo.toml 添加 thiserror + toml + arc-swap 依赖 | ⬜ | |
| P0.2 | 新建 src/error.rs，定义 PksError 枚举 | ⬜ | |
| P0.3 | 新建 src/config.rs，定义 PksConfig 结构体 | ⬜ | |
| P0.4 | 新建 pks.toml 示例配置文件 | ⬜ | |
| P0.5 | cargo check --lib 验证编译通过 | ⬜ | |

### Phase 1: 配置系统接入（3天）

| 步骤 | 任务 | 状态 | 完成日期 |
|------|------|------|----------|
| P1.1 | PksConfig::load() / save() / to_toml() 实现 | ⬜ | |
| P1.2 | engine.rs: PksDb::open() 签名改为接受 PksConfig | ⬜ | |
| P1.3 | engine.rs: PksDb::export_config() 实现 | ⬜ | |
| P1.4 | BitcaskBackend 从 StorageConfig 读取参数 | ⬜ | |
| P1.5 | BM25 从 Bm25Config 读取 k1/b/delta | ⬜ | |
| P1.6 | HNSW 从 VectorConfig 读取 m/ef_search/ef_construction | ⬜ | |
| P1.7 | 自学习引擎从 LearningConfig 读取学习率 | ⬜ | |
| P1.8 | 语义缓存从 CacheConfig 读取阈值 | ⬜ | |
| P1.9 | 加密模块从 CryptoConfig 读取重试参数 | ⬜ | |
| P1.10 | 配置系统单元测试（加载/保存/默认值/迁移） | ⬜ | |
| P1.11 | cargo test --lib 全通过 | ⬜ | |

### Phase 2: 错误处理治理（5天）

| 步骤 | 任务 | 状态 | 完成日期 |
|------|------|------|----------|
| P2.1 | lib.rs: 公共 API 全部返回 PksResult | ⬜ | |
| P2.2 | executor/mod.rs: 消除所有 unwrap（约 200 处） | ⬜ | |
| P2.3 | storage/bitcask/: 消除所有 unwrap | ⬜ | |
| P2.4 | storage/vector/: 消除所有 unwrap | ⬜ | |
| P2.5 | storage/bm25/: 消除所有 unwrap | ⬜ | |
| P2.6 | crypto/: 消除所有 unwrap | ⬜ | |
| P2.7 | storage/pax_backend/: 消除所有 unwrap | ⬜ | |
| P2.8 | storage/graph/: 消除所有 unwrap | ⬜ | |
| P2.9 | 其他模块：逐一清理 | ⬜ | |
| P2.10 | CI 添加 clippy deny(unwrap) 规则 | ⬜ | |
| P2.11 | cargo test --lib 全通过 | ⬜ | |

### Phase 3: 全局状态治理（5天）

| 步骤 | 任务 | 状态 | 完成日期 |
|------|------|------|----------|
| P3.1 | DsqpExecutor 新增 vector_stores/text_indexes 等字段 | ⬜ | |
| P3.2 | 迁移 VECTOR_STORES 到 DsqpExecutor | ⬜ | |
| P3.3 | 迁移 TEXT_INDEXES 到 DsqpExecutor | ⬜ | |
| P3.4 | 迁移 DEDUP_INDEXES 到 DsqpExecutor | ⬜ | |
| P3.5 | 迁移 GRAPH_INDEXES 到 DsqpExecutor | ⬜ | |
| P3.6 | 迁移剩余 11 个全局变量 | ⬜ | |
| P3.7 | 定义 TableLearningState 结构体 | ⬜ | |
| P3.8 | 从 VectorStore 提取学习状态到 TableLearningState | ⬜ | |
| P3.9 | TableLearningState 实现 Serialize/Deserialize | ⬜ | |
| P3.10 | 学习状态导入/导出功能 | ⬜ | |
| P3.11 | cargo test --lib 全通过 | ⬜ | |

### Phase 4: P0 安全 + 数据修复（3天）

| 步骤 | 任务 | 状态 | 完成日期 |
|------|------|------|----------|
| P4.1 | 新建 crypto/constant_time.rs | ⬜ | |
| P4.2 | SM2/SM9 签名验证用 constant_time_eq | ⬜ | |
| P4.3 | 私钥 Drop 清零 | ⬜ | |
| P4.4 | SM4-GCM 增加 AAD 支持 | ⬜ | |
| P4.5 | 重试逻辑添加指数退避 | ⬜ | |
| P4.6 | PAX get() 添加 buffer_compact | ⬜ | |
| P4.7 | update_binary WAL 空更新检查 | ⬜ | |
| P4.8 | 提取公共 ZoneMap | ⬜ | |
| P4.9 | cargo test --lib 全通过 | ⬜ | |

### Phase 5: 代码质量治理（3天）

| 步骤 | 任务 | 状态 | 完成日期 |
|------|------|------|----------|
| P5.1 | executor/mod.rs 拆分为 dispatch.rs + state.rs + ops/ | ⬜ | |
| P5.2 | vector/store/core.rs 拆分 lifecycle.rs | ⬜ | |
| P5.3 | 提取 crypto/retry.rs（统一重试逻辑） | ⬜ | |
| P5.4 | 删除 .back/.bak 备份文件 | ⬜ | |
| P5.5 | cargo clippy --all-targets 零 warning | ⬜ | |
| P5.6 | 核心逻辑 ≤400 行，数据结构 ≤600 行检查 | ⬜ | |
| P5.7 | 所有函数 ≤50 行检查 | ⬜ | |

---

## 五、进度汇总

| Phase | 总步骤 | 已完成 | 进度 |
|-------|--------|--------|------|
| Phase 0: 准备 | 5 | 0 | 0% |
| Phase 1: 配置系统 | 11 | 0 | 0% |
| Phase 2: 错误处理 | 11 | 0 | 0% |
| Phase 3: 全局状态 | 11 | 0 | 0% |
| Phase 4: 安全+数据 | 9 | 0 | 0% |
| Phase 5: 代码质量 | 7 | 0 | 0% |
| **合计** | **54** | **0** | **0%** |

---

## 六、验收标准

### 每个 Phase 完成后必须通过：

```bash
# 1. 编译检查
cargo check --lib

# 2. 全量测试
cargo test --lib

# 3. Clippy 检查
cargo clippy --all-targets

# 4. 文件长度检查（核心逻辑 ≤400 行，数据结构 ≤600 行）
find src -name "*.rs" -exec wc -l {} + | awk '$1 > 400 {print}'

# 5. unwrap 残留检查（Phase 2 后应为 0）
grep -rn "\.unwrap()" src/ --include="*.rs" | wc -l
```

### 最终验收标准：

| 指标 | 当前 | 目标 |
|------|------|------|
| unwrap/panic 数量 | 961 | **0** |
| 全局静态变量 | 88 | **2**（原子计数器） |
| 文件 >300 行 | 10+ | **0** |
| 配置可外部化参数 | 0 | **30+** |
| 学习状态可迁移 | ❌ | ✅ |
| P0 安全问题 | 8 | **0** |
| P0 数据问题 | 5 | **0** |

---

## 七、参考文献

### 开源项目
- [DataFusion](https://datafusion.apache.org/) — SIGMOD 2024 论文，Rust 查询引擎事实标准
- [SurrealDB](https://surrealdb.com/) — 2025-2026 最活跃 Rust 多模型数据库
- [RisingWave](https://risingwave.com/) — 2026 年用 DataFusion 替换自己的批处理引擎
- [LLKV](https://github.com/jzombie/rust-llkv) — 15-crate 分层架构的 Rust 嵌入式 SQL 数据库
- [EdgeStore](https://github.com/gleicon/edgestore) — 2026 VLDB 论文，Rust 嵌入式 KV+向量数据库

### 学术论文
- Pavlo et al. "Self-Driving Database Management Systems" CIDR 2017 / SIGMOD 2018
- Marcus et al. "Benchmarking Learned Indexes" VLDB 2021
- Wu et al. "LIPP: Updatable Learned Index with Precise Positions" VLDB 2021
- Zhang et al. "HIRE: Hybrid Learned Index" arXiv 2025
- Sun et al. "WALDEN: Workload-Aware Learned Tree Index" 2026
- Wang et al. "BALANCE: Dynamic Workload Index Advisor" VLDB 2024
- Mohr-Daurat et al. "BOSS: Composable Database Kernel Architecture" SIGMOD

### Rust 最佳实践
- thiserror — SurrealDB/DataFusion 等项目标准错误处理
- arc-swap — 2025-2026 无锁配置热更新标准方案
- config-rs — Rust 分层配置管理系统
