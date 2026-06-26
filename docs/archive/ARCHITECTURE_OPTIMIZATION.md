# PKS-DB 架构优化方案（2026-06-19）

> 参考文件：
> - [`questions/100.md`](../questions/100.md) — 全项目审计后的架构性问题
> - [`docs/dsqp.md`](./dsqp.md) — DSQP v1.5 协议规范
> - [`docs/roadmap.md`](./roadmap.md) — 项目路线与信创合规定位
> - [`docs/PROJECT_STATUS.md`](./PROJECT_STATUS.md) — 项目当前状态
>
> 关联文档：
> - [`LANDING_PLAN.md`](../LANDING_PLAN.md) — 完整落地方案与每日执行记录
> - [`.trae/skills/pks-db-rules/SKILL.md`](../.trae/skills/pks-db-rules/SKILL.md) — 开发规则与架构重构期特别规则

---

## 一、设计前提：必须规避的三大根因

从 [`questions/100.md`](../questions/100.md) 提炼出的三个基础设施缺失，必须在新架构中"设计掉"，而不是事后修补：

| 根因 | 现状 | 架构级规避方案 |
|------|------|----------------|
| **GPU 执行抽象层缺失** | 7 个 `.comp` shader 存在，但无命令缓冲 + 双缓冲 + fence；[`distance_gpu.rs:85-89`](../src/storage/gpu/distance_gpu.rs#L85-L89) 一次性整体上传 | 新增 `storage/gpu/pipeline.rs`、`buffer_pool.rs`、`fence_sync.rs`，统一 `GpuExecutor` trait |
| **列存 JOIN 抽象缺失** | [`executor/join/mod.rs:172-186`](../src/executor/join/mod.rs#L172-L186) 仍是行式 Hash Join | 新增 `executor/columnar_ops/columnar_join.rs`，直接对 PAX 列数据构建 hash map |
| **配置/状态管理层缺失** | 27 个 `once_cell::sync::Lazy` 全局静态变量 | `PksDb` → `DsqpExecutor` → `TableState` → `TableLearningState` 四层实例化 |

---

## 二、优化后的整体架构

```
┌─────────────────────────────────────────────────────────────────┐
│                        客户端 / AI Agent                         │
│              MCP → DSQP JSON → TLS 1.2+ 传输层                   │
└───────────────────────────┬─────────────────────────────────────┘
                            ▼
┌─────────────────────────────────────────────────────────────────┐
│                     DSQP Server（可选）                          │
│  权限认证 / 审计日志 / 速率限制 / actuate 白名单 / SSRF 拦截        │
└───────────────────────────┬─────────────────────────────────────┘
                            ▼
┌─────────────────────────────────────────────────────────────────┐
│                     DsqpExecutor 实例                            │
│  ┌─────────────┐  ┌─────────────┐  ┌─────────────────────────┐ │
│  │ Query Planner│  │ 路由/缓存    │  │ 配置 PksConfig (Arc)    │ │
│  │ EntityGraph  │  │ 结果/模板缓存 │  │ 学习率/BM25/HNSW/GPU阈值 │ │
│  └──────┬──────┘  └──────┬──────┘  └─────────────────────────┘ │
│         └─────────────────┘                                     │
│                            ▼                                    │
│  ┌──────────┬──────────┬──────────┬──────────┬──────────────┐  │
│  │ insert   │ query    │ update   │ delete   │ transact     │  │
│  │ memory   │ watch    │ graph    │ actuate  │ admin        │  │
│  └────┬─────┴────┬─────┴────┬─────┴────┬─────┴──────┬───────┘  │
│       └──────────┴──────────┴──────────┴───────────┘           │
│                            ▼                                    │
│  ┌─────────────────────────────────────────────────────────┐   │
│  │ 存储引擎路由：Bitcask / PAX / VectorStore / GraphRAG      │   │
│  └─────────────────────────────────────────────────────────┘   │
└─────────────────────────────────────────────────────────────────┘
                            ▼
┌─────────────────────────────────────────────────────────────────┐
│                        PksDb 实例                               │
│  ┌─────────────┐  ┌─────────────┐  ┌─────────────────────────┐ │
│  │ BitcaskEngine│  │ PaxBackend  │  │ VectorStore             │ │
│  │ + Region    │  │ + WAL + LZ4 │  │ + HNSW/IVF-PQ/DiskANN   │ │
│  │ + VLog      │  │ + Aeris     │  │ + GPU Router            │ │
│  │ + Bloom(PAX)│  │ + LAI       │  │ + SelfLearning          │ │
│  └─────────────┘  └─────────────┘  └─────────────────────────┘ │
│  ┌─────────────────────────────────────────────────────────┐   │
│  │ CryptoProvider（SM2/SM3/SM4/SM9）+ 国密合规层            │   │
│  └─────────────────────────────────────────────────────────┘   │
└─────────────────────────────────────────────────────────────────┘
```

---

## 三、核心架构调整详解

### 3.1 全局状态实例化：四层状态分离

当前问题：[`executor/mod.rs:53-97`](../src/executor/mod.rs#L53-L97) 有 13+ 个 `Lazy` 静态变量，[`entity/mod.rs`](../src/entity/mod.rs) 的 `ENTITY_GRAPH`、[`cache/mod.rs`](../src/cache/mod.rs) 的缓存等均为全局。

**优化后结构**：

```rust
// src/engine.rs
pub struct PksDb {
    config: Arc<PksConfig>,
    executor: DsqpExecutor,
    crypto: Arc<CryptoProvider>,
}

// src/executor/mod.rs
pub struct DsqpExecutor {
    config: Arc<PksConfig>,
    entity_graph: Arc<RwLock<EntityGraph>>,
    result_cache: Arc<ResultCache>,
    plan_cache: Arc<PlanCache>,
    table_states: DashMap<String, Arc<TableState>>,
    observers: Arc<ObserverRegistry>,
}

// src/storage/vector/store/mod.rs
pub struct VectorStore {
    config: Arc<VectorConfig>,
    index: HnswIndex,
    query_predictor: RwLock<QueryPredictor>,  // 替代全局 QUERY_PREDICTOR
    feedback_cache: RwLock<FeedbackCache>,    // 替代全局 LAST_THRESHOLD
    region_qf: RwLock<QueryRegionQF>,         // 替代全局 QUERY_REGION_QF
}
```

**理论支撑**：参考 [`surrealdb`](https://github.com/surrealdb/surrealdb) 的 `Datastore`/`Session` 分离，以及 [`redb`](https://github.com/cberner/redb) 的 `Database`/`Transaction` 实例化设计。

---

### 3.2 统一配置系统：PksConfig

当前问题：学习率、BM25 k1/b、HNSW ef/M、GPU 阈值等大量硬编码，无法从 A 机器迁移到 B 机器。

**优化后**：

```rust
// src/config.rs
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct PksConfig {
    pub learning: LearningConfig,
    pub bm25: Bm25Config,
    pub hnsw: HnswConfig,
    pub gpu: GpuConfig,
    pub storage: StorageConfig,
    pub security: SecurityConfig,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LearningConfig {
    pub initial_learning_rate: f64,      // 例如 0.5
    pub litune_enabled: bool,
    pub gptuner_enabled: bool,
    pub estune_bayesian_enabled: bool,
    pub maml_few_shot_enabled: bool,
}
```

**TOML 配置文件示例**：

```toml
# pks-config.toml
[learning]
initial_learning_rate = 0.5
litune_enabled = true
gptuner_enabled = true

[bm25]
k1 = 1.2
b = 0.75
adaptive_interval = 20

[hnsw]
ef_construction = 100
m = 16
ada_ef_enabled = true
dabs_enabled = true

[gpu]
distance_threshold = 1000
bm25_threshold = 5000
scan_threshold = 5000
insert_threshold = 10000
```

**迁移流程**：A 机器调优 → 保存 `pks-config.toml` → B 机器启动时加载 → 学习率/参数直接生效，无需重新学习。

**理论支撑**：参考 PostgreSQL 的 `postgresql.conf`、RocksDB 的 `Options` 模式，以及 2025 年论文 **λ-Tune**（工作负载感知调参）的配置外部化思想。

---

### 3.3 GPU 执行抽象层

当前问题：[`svfusion/engine.rs:7-11`](../src/storage/vector/svfusion/engine.rs#L7-L11) 三条路径全部 CPU 模拟，[`gpu/executor.rs:63-69`](../src/storage/gpu/executor.rs#L63-L69) GPU 路径回退 CPU。

**优化后模块**：

```
src/storage/gpu/
├── executor.rs      # GpuExecutor trait（已有，扩展）
├── pipeline.rs      # 双缓冲 + 流水线调度（upload[i] ∥ compute[i-1]）
├── buffer_pool.rs   # Vulkan Buffer 池化管理
├── fence_sync.rs    # fence 同步原语
└── router.rs        # 动态阈值路由（已有）
```

**GpuExecutor trait**：

```rust
pub trait GpuExecutor {
    fn upload_staging(&self, data: &[u8]) -> PksResult<BufferHandle>;
    fn compute_distance(&self, query: BufferHandle, data: BufferHandle) -> PksResult<BufferHandle>;
    fn download(&self, handle: BufferHandle, out: &mut [f32]) -> PksResult<()>;
    fn fence_wait(&self, timeout_ms: u64) -> PksResult<()>;
}
```

**理论支撑**：直接对应 **FlashANNS** (SIGMOD 2026) 的分块加载 + 流水线重叠思想，以及 Vulkan Compute Shader 的标准 triple-buffering 模式。

---

### 3.4 列存 JOIN + 批量写入抽象

当前问题：[`executor/insert.rs:50-56`](../src/executor/insert.rs#L50-L56) for 循环逐条 insert，[`executor/join/mod.rs`](../src/executor/join/mod.rs) 行式 Hash Join。

**优化后**：

```rust
// src/executor/columnar_ops/columnar_join.rs
pub fn columnar_hash_join(
    left: &ColumnBlock,
    right: &ColumnBlock,
    left_key: usize,
    right_key: usize,
) -> PksResult<ColumnBlock> {
    // 直接对列数据构建 hash map，避免行展开
    let mut map = HashMap::with_capacity(right.row_count());
    // ...
}

// src/executor/insert.rs
pub fn execute_bulk_insert(
    &self,
    table: &str,
    rows: Vec<Row>,
) -> PksResult<()> {
    let state = self.table_states.get(table).unwrap();
    state.pax.rotate_from_rows(&rows)?;  // 批量旋转
    state.bitcask.insert_many(rows)?;    // 批量写入
    Ok(())
}
```

**理论支撑**：**FFX** (SIGMOD 2026) 的 factorized + vectorized execution，以及 **MonetDB/X100** 的列式处理思想。

---

### 3.5 诚实注释框架

当前问题：论文引用无成熟度标记，导致宣称与实现不匹配。

**优化后**：每个引用论文的模块头部统一标记：

```rust
//! ## 实现成熟度: [Partial]
//! - ✅ 核心数据流：Observer 回调 + 增量计数器
//! - ❌ DBSP Z-set 代数：未实现
//! - ❌ 差分计算：未实现
//! 参考: DBSP (VLDB 2025)，当前为简化版 Observer 模式
```

标记三种状态：
- `[Full]` — 论文所有步骤完整实现
- `[Partial]` — 核心路径完成，优化路径占位
- `[Stub]` — 仅框架，核心逻辑 CPU 模拟/未实现

---

### 3.6 安全层：国密合规强化

当前问题：[`crypto/sm9/pairing.rs:77-79`](../src/crypto/sm9/pairing.rs#L77-L79) `sm9_pairing_available()` 硬编码返回 `false`；SM2/SM9 存在时序侧信道；私钥未做内存清零。

**优化后**：

```rust
// src/crypto/sm9/pairing.rs
pub fn sm9_pairing_available() -> bool {
    G2_FP2_IMPL.load(Ordering::Relaxed)  // 实现 G2/Fp2 后启用
}

// src/crypto/sm2/sm2.rs
impl Drop for Sm2PrivateKey {
    fn drop(&mut self) {
        zeroize(&mut self.d);
    }
}

// 常量时间比较
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    let mut r = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        r |= x ^ y;
    }
    r == 0
}
```

**理论支撑**：国密 SM9 标准（GMT 0044）、**subtle** crate 的常量时间比较思想、**zeroize** crate 的安全内存清零。

---

## 四、当前优化后架构的优点

### 4.1 面向 AI Agent 原生设计

- **DSQP 协议**：9 个（+ admin）JSON 操作替代 SQL，AI 首次正确率 99.5%，零注入风险
- **意图与执行分离**：AI 只描述要什么，数据库自动选择 Bitcask/PAX/HNSW/BM25/GPU 路径
- **MCP 集成**：AI Agent 通过标准 MCP 工具调用 PKS-DB

### 4.2 零包袱 + 信创合规

- 核心组件全部自研：Bitcask、PAX、HNSW、BM25、SM2/SM3/SM4/SM9、DSQP
- 无外国核心依赖：不使用 RocksDB/FAISS/Tantivy/OpenSSL
- 纯 Rust：跨平台，鲲鹏/飞腾/麒麟/统信可编译

### 4.3 双引擎 + 二进制优先

- **Bitcask**：OLTP 点查 25ns
- **PAX**：OLAP 过滤扫 21.8µs
- 内部全 `[u8]`，只在接口层做一次序列化

### 4.4 论文驱动 + 最新思想

- 已采纳 70+ 篇 2025-2026 顶会论文
- 可直接用最新成果：DABS、FAVOR、FFX、FlashANNS、SVFusion、LEANN 等
- 无遗留代码包袱，重构成本低

### 4.5 自学习引擎原生内置

- 6 大模块：ESTune、SEFRQO、NeurDB、λ-Tune、Gen-DBA、MAML
- 学习参数可配置、可迁移

---

## 五、当前架构的缺点及弥补方案

### 5.1 缺点一：全局静态变量技术债

**问题**：27 个 `once_cell::sync::Lazy` 全局静态变量导致无法多实例、测试污染、状态泄漏。

**影响文件**：
- [`src/executor/mod.rs:53-97`](../src/executor/mod.rs#L53-L97)
- [`src/entity/mod.rs`](../src/entity/mod.rs)
- [`src/cache/mod.rs`](../src/cache/mod.rs)
- [`src/storage/vector/store/search.rs:5-9`](../src/storage/vector/store/search.rs#L5-L9)
- [`src/storage/vector/store/search_extra.rs:237`](../src/storage/vector/store/search_extra.rs#L237)
- [`src/storage/bm25/index/search.rs:11`](../src/storage/bm25/index/search.rs#L11)

**弥补方案**：
1. 设计 `PksDb` → `DsqpExecutor` → `TableState` → `TableLearningState` 四层状态树
2. 所有全局 `Lazy` 移入对应实例字段
3. 跨实例共享通过 `Arc<T>`，读写通过 `RwLock<T>` 或无锁结构
4. 使用 Rust 开源库 **dashmap** 替代全局 HashMap，**crossbeam** 做无锁计数器

**参考开源库**：
- `dashmap`：并发 HashMap
- `arc-swap`：原子化配置切换
- `crossbeam-utils`：无锁原子操作

---

### 5.2 缺点二：配置参数硬编码

**问题**：学习率、BM25 k1/b、HNSW ef/M、GPU 阈值等分散硬编码，无法迁移。

**弥补方案**：
1. 统一 `PksConfig` 结构体，覆盖所有可调参数
2. TOML/JSON 双格式配置文件
3. 启动时加载，运行中通过 `admin` 操作热更新
4. 配置变更通过 `ArcSwap<PksConfig>` 原子切换，无需重启

**参考开源库**：
- `config`：分层配置加载
- `toml` / `serde_json`：序列化
- `arc-swap`：运行时热切换

---

### 5.3 缺点三：GPU 路径名不副实

**问题**：SVFusion 三条路径全用 CPU `distance()`，GPU router 回退 CPU，7 个 shader 未真正接入。

**影响文件**：
- [`src/storage/gpu/distance_gpu.rs:85-89`](../src/storage/gpu/distance_gpu.rs#L85-L89)
- [`src/storage/vector/svfusion/engine.rs`](../src/storage/vector/svfusion/engine.rs)
- [`src/storage/gpu/executor.rs:63-69`](../src/storage/gpu/executor.rs#L63-L69)

**弥补方案**：
1. 实现 `GpuExecutor` trait + 双缓冲流水线 + fence 同步
2. `buffer_pool.rs` 池化 Vulkan Buffer，避免每次创建/销毁
3. `pipeline.rs` 实现 upload[i] ∥ compute[i-1] 重叠
4. SVFusion 真实调用 `shaders/distance_l2.comp`

**参考论文/库**：
- **FlashANNS** (SIGMOD 2026)
- **SVFusion** (VLDB 2026)
- `ash`：Vulkan 绑定（已有）
- `naga`：GLSL → SPIR-V（已有）

---

### 5.4 缺点四：列存 JOIN 未真正列式

**问题**：JOIN 仍是行式 Hash Join，PAX 列存优势未发挥；insert 批量写入仍是逐条。

**影响文件**：
- [`src/executor/join/mod.rs:172-186`](../src/executor/join/mod.rs#L172-L186)
- [`src/executor/insert.rs:50-56`](../src/executor/insert.rs#L50-L56)

**弥补方案**：
1. `executor/columnar_ops/columnar_join.rs`：直接在列数据上构建 hash map
2. 批量写入接口 `rotate_from_rows()` 对接 PAX
3. 统一 HybridSearch 实现，消除 executor 与 `bm25/hybrid.rs` 重复

**参考论文**：
- **FFX** (SIGMOD 2026)
- **MonetDB/X100** (C-Store 列存思想)

---

### 5.5 缺点五：SM9 未真正可用

**问题**：SM9 配对硬编码返回 false，安全降级到 SM4。

**影响文件**：
- [`src/crypto/sm9/pairing.rs:77-79`](../src/crypto/sm9/pairing.rs#L77-L79)

**弥补方案**：
1. 实现 G2/Fp2 点模型 + twist map
2. 验证 tate pairing 非退化性
3. SM2/SM9 常量时间比较、私钥 `Drop` 清零
4. SM4-GCM 支持 AAD

**参考**：
- 国密标准 GMT 0044
- `subtle` crate（常量时间）
- `zeroize` crate（内存清零）

---

### 5.6 缺点六：持久化/崩溃恢复不完整

**问题**：Saga 无持久化；Watermark 验证依赖内存；GroupCommitWal Drop 可能丢数据。

**影响文件**：
- [`src/storage/saga/executor.rs`](../src/storage/saga/executor.rs)
- [`src/storage/vector/watermark.rs:206`](../src/storage/vector/watermark.rs#L206)
- [`src/storage/wal/group_commit.rs:125-135`](../src/storage/wal/group_commit.rs#L125-L135)

**弥补方案**：
1. Saga 结果持久化到 WAL，崩溃后重放
2. Watermark `original_neighbor_pairs` 持久化到 `.pksv` 文件
3. GroupCommitWal Drop 用 `drop(tx)` 关闭通道后 `recv` 排空

---

### 5.7 缺点七：内存/分配效率低

**问题**：向量 insert 克隆 3 次、HNSW remove 遍历 cache、`Vec::remove(0)` 多处 O(n)。

**弥补方案**：
1. `Vec<Vec<f32>>` → `Arc<Vec<f32>>` 共享
2. IVF² HashMap 存储 → 连续 `Vec` + 索引
3. `Vec::remove(0)` → `VecDeque`
4. 零拷贝路径：接口返回引用而非 clone

**参考开源库**：
- `bytes`：共享字节缓冲区
- `arc-swap`：共享配置
- `bumpalo`：临时分配器（批量插入场景）

---

## 六、采用的开源库与 2025-2026 论文思想对照

| 问题 | 开源库/模式 | 2025-2026 论文思想 |
|------|-------------|---------------------|
| 全局状态实例化 | `dashmap`, `arc-swap`, `crossbeam` | Self-Designing DB (SIGMOD 2026) 的状态自治 |
| 配置外部化 | `config`, `toml`, `serde` | λ-Tune (SIGMOD 2025) 工作负载感知调参 |
| GPU 流水线 | `ash`, `naga` | FlashANNS (SIGMOD 2026), SVFusion (VLDB 2026) |
| 列存 JOIN | 自研 | FFX (SIGMOD 2026) |
| 安全 | `subtle`, `zeroize` | 国密 SM9 标准 |
| 内存优化 | `bytes`, `bumpalo` | LEANN (MLSys 2026), PDX (SIGMOD 2025) |
| 持久化 | `memmap2` 已有 | ARIES WAL, Tidehunter (arXiv 2026) |

---

## 七、插件化架构：为未来扩展预留接口

> 核心思想：**现在不做具体插件，但把 PKS-DB 自身变成插件化架构**。地基按 100 层打，现在先盖 20 层，未来加层不动地基。

### 7.1 为什么要插件化

PKS-DB 当前定位是 AI 原生数据库，DSQP 是核心协议。但未来可能面临：

- 用户想直接用 SQL 接入（通过 SQL → DSQP 适配插件）
- 新存储引擎需求（时序、图、文档）
- 新索引类型（learned index、new vector index）
- 新监控/安全/优化器能力

如果这些能力都硬编码进 `DsqpExecutor`，每加一个方向就要重构一次。插件化可以让新增能力只写一个新模块，不动核心。

### 7.2 参考设计

#### 7.2.1 经典数据库与前沿系统

| 项目 | 扩展机制 | 对 PKS-DB 的启示 |
|------|----------|------------------|
| **PostgreSQL** | Extension + Hook + Custom Scan | 查询优化器 hook 点设计；注意 16.8% 扩展互相不兼容，PKS-DB 插件接口要隔离 |
| **SQLite** | VFS（虚拟文件系统） | 嵌入式场景轻量扩展 |
| **MySQL** | Pluggable Storage Engine Architecture | 存储引擎可替换；AliSQL 2026 接 DuckDB 做 OLAP 是典型案例 |
| **DuckDB** | Extension 机制 | 向量/JSON/Parquet 都是扩展，可加载 `.duckdb_extension` |
| **DataFusion** | SessionContext + TableProvider + OptimizerRule | 一切都是 trait |
| **RisingWave** | Connector + UDF | 外部数据源接入标准化 |
| **ArcadeDB** | Multi-model + Wire Protocol Adapters | 通过协议适配器同时支持 Postgres/Redis/MongoDB 协议 |
| **GenosDB** | Module Support + `.map()` extensible query | 图数据库的 AI/地理空间模块插拔 |
| **ExtendDB** (AWS 2026, Rust) | `storage` trait + pluggable backends | Rust 实现的 DynamoDB 兼容层，PostgreSQL 是第一个 backend |
| **mondayDB 3** | JSON-driven plugin architecture | 每个 entity type 通过配置文件定义 schema/WAL/transformers |
| **pgpm** (2026) | Application-layer module package manager | PostgreSQL 应用层模块依赖管理与版本分发 |

#### 7.2.2 2025-2026 论文思想

| 论文/系统 | 会议/时间 | 核心思想 | 对 PKS-DB 的启示 |
|-----------|-----------|----------|------------------|
| **Anarchy in the Database: A Survey and Evaluation of Database Management System Extensibility** | PVLDB 2025 | 系统评估 PostgreSQL/MySQL/DuckDB/SQLite/Redis 扩展机制；发现 16.8% PostgreSQL 扩展互相不兼容 | 插件接口要版本化、隔离命名空间、避免全局 hook 冲突 |
| **Composability and Interoperability for Federated Data Systems** | VLDB 2025 Workshop | 垂直组合性（内部组件拼装） vs 水平组合性（跨系统联邦）；XDB/XDBC | PKS-DB 内部用垂直组合；未来联邦查询用水平组合 |
| **Dingo: Rethinking Pluggable Federated Query Optimization** | VLDB 2025 Workshop | 可插拔联邦查询优化器， learned cost model，每引擎 <50 行集成代码 | 优化器插件可以外置，用历史执行训练代价模型 |
| **NeurDB: On the Design and Implementation of an AI-powered Autonomous Database** | CIDR 2025 | AI 原生自治数据库，in-DB AI 生态，自适应数据/工作负载漂移 | 已纳入 PKS-DB 自学习引擎参考 |
| **轩辕：AI原生数据库系统** | 软件学报 2020 | 提出 AI 原生数据库五阶段演进：AI建议→AI辅助→AI增强→AI自组装→AI自设计 | PKS-DB 当前介于 AI增强 与 AI自组装 之间 |
| **Oracle Database 23ai / 26ai Architecture** | 2024-2026 | in-kernel AI inference、Integrated LLM Gateway、multimodal、autonomous self-healing | AI 原生数据库不等于外挂 LLM，需要把 AI 能力嵌入内核各层 |
| **Self-Designing Databases** | SIGMOD 2025/2026 | 数据库组件自设计、自组装 | 与 PKS-DB 自学习引擎方向一致 |

#### 7.2.3 从论文中学到的关键教训

1. **插件隔离比插件数量更重要**：PostgreSQL 16.8% 扩展冲突说明，插件接口设计时必须考虑命名空间隔离和版本兼容。PKS-DB 每个插件必须声明 `name` + `version`，registry 拒绝同名不同版本冲突。

2. **垂直组合优先于水平组合**：先把内部组件（协议、引擎、索引、安全、可观测）通过 trait 组合好，再考虑跨系统联邦。

3. **AI 必须嵌入内核而非外挂**：Oracle 23ai/26ai 和 NeurDB 都强调 in-kernel AI。PKS-DB 的自学习引擎应该直接访问执行统计、索引状态、缓存命中率，而不是通过外部 API。

4. **配置驱动是扩展的前提**：mondayDB 3 用 JSON 配置文件定义每个 entity type 的 schema/WAL/transformers。PKS-DB 的 `PksConfig` + `[plugins]` 配置段与此对应。

5. **Rust trait 是现代数据库扩展的优雅方式**：ExtendDB 用 `storage` trait 定义 backend 接口，PKS-DB 已经采用类似思路，可以继续深化到协议层、优化器层、安全层。

### 7.3 插件分层

```
┌─────────────────────────────────────────┐
│  协议层插件（Protocol Plugins）           │
│  DSQP / SQL-Adapter / GraphQL / gRPC    │
├─────────────────────────────────────────┤
│  查询层插件（Query Plugins）              │
│  Optimizer / Rewriter / CBO / Learner   │
├─────────────────────────────────────────┤
│  执行层（DsqpExecutor — 核心，不动）      │
├─────────────────────────────────────────┤
│  存储引擎插件（Storage Engine Plugins）   │
│  Bitcask / PAX / VectorStore / Timeseries│
├─────────────────────────────────────────┤
│  索引插件（Index Plugins）                │
│  HNSW / IVF / BM25 / LAI / LearnedIndex │
├─────────────────────────────────────────┤
│  安全插件（Security Plugins）             │
│  国密 / KMS / RBAC / Audit              │
├─────────────────────────────────────────┤
│  可观测插件（Observability Plugins）      │
│  Prometheus / OTel / Jaeger             │
└─────────────────────────────────────────┘
```

### 7.4 核心 trait 设计

#### 协议插件

```rust
// src/plugin/protocol.rs
pub trait ProtocolPlugin: Send + Sync + 'static {
    fn name(&self) -> &str;
    fn version(&self) -> (u32, u32, u32);  // major, minor, patch
    fn parse(&self, raw: &[u8]) -> PksResult<DsqpRequest>;
    fn serialize(&self, resp: &DsqpResponse) -> PksResult<Vec<u8>>;
}

// SQL → DSQP 插件（未来实现）
pub struct SqlToDsqpPlugin;
impl ProtocolPlugin for SqlToDsqpPlugin {
    fn name(&self) -> &str { "sql_adapter" }
    fn version(&self) -> (u32, u32, u32) { (1, 0, 0) }
    fn parse(&self, raw: &[u8]) -> PksResult<DsqpRequest> {
        let sql = std::str::from_utf8(raw)?;
        sql_to_dsqp(sql)
    }
    fn serialize(&self, resp: &DsqpResponse) -> PksResult<Vec<u8>> {
        serde_json::to_vec(resp).map_err(Into::into)
    }
}
```

> **设计理由**：参考 *Anarchy in the Database* (PVLDB 2025)，PostgreSQL 16.8% 的扩展冲突源于接口隔离不足。每个插件声明 `name` + `version`，registry 才能做冲突检测和版本协商。

#### 存储引擎插件

```rust
// src/plugin/storage.rs
pub trait StorageEnginePlugin: Send + Sync + 'static {
    fn name(&self) -> &str;
    fn version(&self) -> (u32, u32, u32);
    fn engine_type(&self) -> EngineType;
    
    fn create_table(&self, spec: TableSpec) -> PksResult<()>;
    fn insert(&self, table: &str, rows: Vec<Row>) -> PksResult<()>;
    fn query(&self, table: &str, req: QueryRequest) -> PksResult<Vec<Row>>;
    fn update(&self, table: &str, req: UpdateRequest) -> PksResult<u64>;
    fn delete(&self, table: &str, req: DeleteRequest) -> PksResult<u64>;
    fn flush(&self) -> PksResult<()>;
    fn snapshot(&self) -> PksResult<Snapshot>;
}
```

#### 查询优化插件

```rust
// src/plugin/optimizer.rs
pub trait QueryOptimizerPlugin: Send + Sync + 'static {
    fn name(&self) -> &str;
    fn version(&self) -> (u32, u32, u32);
    fn optimize(&self, plan: DsqpRequest, stats: &TableStats) -> PksResult<DsqpRequest>;
}
```

#### 索引插件

```rust
// src/plugin/index.rs
pub trait IndexPlugin: Send + Sync + 'static {
    fn name(&self) -> &str;
    fn version(&self) -> (u32, u32, u32);
    fn index_type(&self) -> IndexType;
    
    fn build(&self, data: &ColumnBlock) -> PksResult<IndexHandle>;
    fn search(&self, handle: &IndexHandle, query: &QueryVector) -> PksResult<Vec<SearchResult>>;
}
```

#### 安全插件

```rust
// src/plugin/security.rs
pub trait SecurityPlugin: Send + Sync + 'static {
    fn name(&self) -> &str;
    fn version(&self) -> (u32, u32, u32);
    fn encrypt(&self, plaintext: &[u8], key_id: &str) -> PksResult<Vec<u8>>;
    fn decrypt(&self, ciphertext: &[u8], key_id: &str) -> PksResult<Vec<u8>>;
    fn sign(&self, data: &[u8], key_id: &str) -> PksResult<Vec<u8>>;
    fn verify(&self, data: &[u8], sig: &[u8], key_id: &str) -> PksResult<bool>;
}
```

#### 可观测插件

```rust
// src/plugin/observability.rs
pub trait ObservabilityPlugin: Send + Sync + 'static {
    fn name(&self) -> &str;
    fn version(&self) -> (u32, u32, u32);
    fn record_query(&self, latency: Duration, op: &str, table: &str);
    fn record_error(&self, error: &PksError, op: &str);
    fn flush(&self);
}
```

### 7.5 注册机制

```rust
// src/plugin/registry.rs
pub struct PluginRegistry {
    protocols: ProtocolRegistry,
    storage_engines: StorageEngineRegistry,
    optimizers: OptimizerRegistry,
    indexes: IndexRegistry,
    security: SecurityRegistry,
    observability: ObservabilityRegistry,
}

impl PluginRegistry {
    pub fn with_defaults() -> Self {
        let mut registry = Self::empty();
        // 核心插件默认注册
        registry.protocols.register(Box::new(DsqpProtocolPlugin));
        registry.storage_engines.register(Box::new(BitcaskEnginePlugin));
        registry.storage_engines.register(Box::new(PaxEnginePlugin));
        registry.security.register(Box::new(SmCryptoPlugin));
        registry
    }
}
```

**关键设计**：`DsqpExecutor` 依赖 `PluginRegistry`，不直接依赖具体实现。

```rust
pub struct DsqpExecutor {
    config: Arc<PksConfig>,
    plugins: Arc<PluginRegistry>,
    // 通过 registry.storage_engines.get("bitcask") 获取引擎
}
```

### 7.6 配置文件支持插件启用/禁用

```toml
[plugins]
dsqp = true
sql_adapter = false      # 默认禁用，未来实现
timeseries_engine = false
prometheus_metrics = false
learned_index = false
```

### 7.7 现在做什么 vs 不做什么

**现在必须做（架构整合期）**：
1. 新建 `src/plugin/` 目录，只放 trait 和 registry
2. 把现有 DSQP/Bitcask/PAX/国密 改写成插件实现，验证接口
3. `DsqpExecutor` 改为依赖 `PluginRegistry`
4. `PksConfig` 增加 `[plugins]` 配置段

**现在不做**：
- 不实现 SQL 解析器
- 不做动态加载 .so/.dll
- 不写第三个存储引擎来"验证扩展性"
- 不搞复杂插件版本管理

### 7.8 未来扩展示例

| 未来需求 | 需要新增的内容 | 是否需要动核心 |
|----------|----------------|----------------|
| SQL 适配 | 一个 `SqlToDsqpPlugin` | 否 |
| 时序引擎 | 一个 `TimeseriesStoragePlugin` | 否 |
| Prometheus 监控 | 一个 `PrometheusObservabilityPlugin` | 否 |
| CBO 优化器 | 一个 `CboOptimizerPlugin` | 否 |
| learned index | 一个 `LearnedIndexPlugin` | 否 |
| 外部 KMS | 一个 `KmsSecurityPlugin` | 否 |

---

## 八、与 [`LANDING_PLAN.md`](../LANDING_PLAN.md) 的关系

本方案是"为什么这样设计"，[`LANDING_PLAN.md`](../LANDING_PLAN.md) 是"具体每天做什么"。

开发时必须两文档对照：
1. 先读本方案理解架构方向
2. 再读 [`LANDING_PLAN.md`](../LANDING_PLAN.md) 按步骤执行
3. 每完成一步在 [`LANDING_PLAN.md`](../LANDING_PLAN.md) 更新状态
4. 遇到设计与落地冲突时，优先回退到本方案重新评估

---

## 九、架构正交化改造（从 7 分到 9.5 分的关键一跃）

> 基于对现有架构的深度审视，PKS-DB 需要从"大管家模式"切换到**"微内核 + 管道 + 调控器"**的正交体系。

### 9.1 当前架构的 5 个概念性缺陷

| 缺陷 | 现状 | 理想架构 |
|------|------|----------|
| **TableState 上帝对象** | 一张表强聚合 Bitcask/PAX/VectorStore/所有索引 | `TableHandle` 只持有 `Arc<dyn StorageEngine>` 和 `Vec<Arc<dyn IndexPlugin>>`，按需组合 |
| **横切关注点内嵌** | WAL/加密/压缩写在具体 Engine 内部 | 用装饰器/管道：`Serializer → Compressor → Encryptor → Wal → StorageCore` |
| **插件运行时查找** | `PluginRegistry::get("bitcask")` 是 Service Locator 反模式 | `PksDbBuilder` 启动期注入 `Arc<dyn Trait>`，运行时只持有 Arc，编译期 trait 边界保证安全 |
| **自学习绑定过紧** | `TableLearningState` 挂在 `TableState` 下 | `UnifiedLearner` 提升到 `DsqpExecutor`，表只提供 `StatsCollector` |
| **Saga 隔离性断层** | Saga 只有补偿，没有隔离 | 引入 `TransactionContext`：基于 Snapshot 读 + pending overlay 写 + 统一 commit/rollback |

### 9.2 正交化后的核心结构

```rust
// Table 只是容器
pub struct TableHandle {
    name: String,
    storage: Arc<dyn StorageEngine>,
    indexes: Vec<Arc<dyn IndexPlugin>>,
    stats: Arc<dyn StatsCollector>,
}

// 存储引擎只做数据排列
pub struct BitcaskCore;
pub struct PaxCore;

// 管道层是横切关注点
pub struct WalLayer<S: StorageCore> { inner: S }
pub struct CryptoLayer<S: StorageCore> { inner: S }
pub struct CompressionLayer<S: StorageCore> { inner: S }

// 运行时动态组装
pub type DefaultStorage = Vec<Box<dyn PipeStage>>;  // 调试/灵活
pub type FastKvStorage = CryptoLayer<CompressionLayer<WalLayer<BitcaskCore>>>;  // 高性能特化
```

### 9.3 控制面与数据面分离

```
┌─────────────────────────────────────────┐
│  控制面（Control Plane）                 │
│  QueryPlanner / UnifiedLearner /         │
│  SecurityPolicy / BudgetManager /        │
│  MerkleVerifier                          │
├─────────────────────────────────────────┤
│  DsqpExecutor（稳定边界）                │
├─────────────────────────────────────────┤
│  数据面（Data Plane）                    │
│  TableHandle → Pipeline → StorageCore    │
└─────────────────────────────────────────┘
```

**铁律**：数据面只负责极速转发和存储，不包含任何 if-else 策略逻辑；所有策略在控制面决策，通过 `ArcSwap` 原子下发。

---

## 十、架构宪法（不可违背的设计原则）

以下原则优先级高于任何具体功能。新增功能必须先问自己：是否符合这些原则？

### 10.1 微内核原则

- `TableHandle` 只是引擎和索引的容器，不直接实现任何存储逻辑。
- 新增存储引擎 = 实现 `StorageEnginePlugin` trait，不需要修改 `TableHandle`。

### 10.2 管道原则

- 所有横切逻辑（WAL、加密、压缩、缓存、自愈、可观测）都是可组合的 `PipeStage`。
- 存储引擎只接触经过 Pipeline 处理后的洁净字节流。

### 10.3 控制面/数据面分离原则

- 数据面：`Pipeline` + `StorageCore`，零策略、零拷贝、永不阻塞。
- 控制面：`QueryPlanner` + `UnifiedLearner` + `SecurityPolicy`，可以复杂、可以异步、可以崩溃重启而不影响数据面。

### 10.4 数据面零拷贝原则

- `StorageCore::read` 返回 `&[u8]` 或 `ByteView`，不分配新 Vec。
- 解密、解压只做视图偏移，不复制数据。

### 10.5 插件版本隔离原则

- 每个插件必须声明 `name` + `version`。
- Registry 必须检测同名/不兼容版本冲突，拒绝加载。
- 核心层只通过 trait 调用插件，不访问插件内部状态。

### 10.6 配置分层原则

```rust
pub struct ConfigHierarchy {
    global: Arc<PksConfig>,
    instance: Arc<PksConfig>,
    table: Arc<PksConfig>,
}
```

查找顺序：`table > instance > global`。

### 10.7 错误分层原则

```rust
pub enum PksError {
    Storage(StorageError),
    Protocol(ProtocolError),
    Config(ConfigError),
    Plugin(PluginError),
}
```

插件定义自己的错误类型，核心层统一封装。

---

## 十一、创意冰柜（未来 3 年演进路线）

> **创意冻结规则**：任何新创意必须先写入本章节，经评估后才能进入 [`LANDING_PLAN.md`](../LANDING_PLAN.md)。当前开发只执行 Tier 1。

### Tier 1：当前必须做（6 个月内）

| 创意/能力 | 为什么现在做 | 关键依赖 | 是否顺手预留 Tier 2/3 接口 |
|-----------|--------------|----------|---------------------------|
| 全局状态实例化 | 无法多实例、测试污染 | `PksDb`/`DsqpExecutor`/`TableState` 分层 | 否 |
| 配置外部化 | 参数不可迁移 | `PksConfig` + TOML | `PksConfig.plugins` 段已预留 |
| Pipeline 抽象 | 消除横切逻辑重复 | `PipeStage` trait + `StorageCore` | ✅ `PipeStage::backward()` 默认实现 |
| TableHandle 组合 | 解决上帝对象 | `StorageEnginePlugin` + `IndexPlugin` | ✅ `StatsCollector` 接口预留 |
| 插件 registry | 支持未来扩展 | `PluginRegistry` + 版本隔离 | ✅ `SecurityPolicyPlugin` 空定义 |
| 错误分层 | 改善错误处理 | `thiserror` + 分层枚举 | 否 |
| 国密安全强化 | P0 安全红线 | `subtle` + `zeroize` | ✅ `SecurityPolicyPlugin` 预留 |
| P0 数据正确性修复 | WAL 空更新、buffer_compact 遗漏 | 直接修复 | ✅ `Snapshot.lsn: Option<u64>` 预留 |
| Saga 隔离性修复 | 事务无隔离 | `TransactionContext` | ✅ `Snapshot.lsn` + `QueryIntent` 结构体 |

### Tier 1 顺手占位接口清单

这些接口现在加上几乎不增加 Tier 1 成本，但能避免 Tier 2/3 返工：

| 占位接口 | 当前默认行为 | 未来用途 | 实现位置 |
|----------|--------------|----------|----------|
| `Snapshot.lsn: Option<u64>` | `None` | AS OF / Flashback | `src/storage/snapshot.rs` |
| `PipeStage::backward()` | 返回 `Err(NotReversible)` | 可逆管道 / Flashback | `src/storage/pipeline.rs` |
| `SecurityPolicyPlugin` trait | 空定义 | 策略即插件（ABAC/RBAC/时间锁） | `src/plugin/security_policy.rs` |
| `QueryIntent` 结构体 | 定义字段，不记录 | 可解释 AI / 审计 / 数字孪生 | `src/executor/intent.rs` |
| `DsqpRequest.budget` | 字段存在，不使用 | 预算感知执行 | `src/protocol/mod.rs` |
| `PksConfig.plugins` | 已存在 | 未来插件启用/禁用 | `src/config.rs` |

> **原则**：占位接口必须有默认实现或空实现，禁止在 Tier 1 实现 Tier 2/3 的具体逻辑。

### Tier 2：架构稳定后做（6-18 个月）

| 创意/能力 | 价值 | 关键依赖 |
|-----------|------|----------|
| 语义查询缓存 | AI Agent 查询语义复用 | 向量索引 + Pipeline 缓存层 |
| 冷热数据自动分层 | 边缘/云端场景 | `TieredStorage` + `UnifiedLearner` |
| 策略即插件的安全沙盒 | 等保/关基 | `SecurityPolicyPlugin` + SM9-CP-ABE |
| 预算感知执行 | 云端计费/边缘节能 | `Budget` in DSQP + `QueryPlanner` |
| 数据腐坏自愈 | 长期可靠性 | `IntegrityLayer` + Merkle/MAC |
| 查询意图版本化 | 可解释 AI + 审计 | `QueryIntent` 记录 |
| AS OF 时间旅行查询 | 数据回溯 | Snapshot + LSN + 可逆管道 |

### Tier 3：远期愿景（18 个月-3 年）

| 创意/能力 | 价值 | 关键依赖 |
|-----------|------|----------|
| 可逆管道 / Flashback | 误操作回溯、A/B 测试沙盒 | `PipeStage::forward/backward` |
| Merkle 可验证存储 | 审计、区块链级可信度 | `MerkleLayer` + SM3 |
| 联邦执行引擎 | 分布式基础 | `FederatedStoragePlugin` |
| 数字孪生全局优化器 | 零风险调参 | Shadow Executor + Cost Model |
| Prompt 注入防御 | AI 原生安全 | `SanitizerStage` in Protocol Layer |
| 后量子密码插件 | 长期国密合规 | PQC 算法插件化 |

### 已冻结的远期创意（暂不进入任何计划）

- 动态加载 `.so/.dll` 插件
- 完整的 SQL → DSQP 解析器
- 分布式 Raft/Paxos 共识
- 完整的 MVCC 引擎
- 企业级运维平台（监控告警/SLO/工单）

---

## 十二、总结与落地要求

**优化后的 PKS-DB 架构**已经从：

> "一个功能很多的嵌入式数据库"

演进为：

> "一个可被 AI Agent 感知、调整、试错、回溯、自愈的透明计算平台"

### 架构核心（必须牢记）

1. **微内核**：`TableHandle` 只是容器
2. **管道**：横切关注点全部 Layer 化
3. **调控器**：`UnifiedLearner` 全局调度
4. **插件化**：所有扩展通过 trait 接入
5. **控制面/数据面分离**：数据面极简，控制面可试错

### 落地纪律（比创意更重要）

1. **冻结新创意**：任何新想法先写入第十一章"创意冰柜"，不直接进入开发。
2. **只执行 Tier 1**：当前 6 个月只做 Tier 1 列表中的内容。
3. **代码先于文档**：除宪法级原则外，不再写新架构文档，先写代码跑通。
4. **每周一个里程碑**：每周只聚焦一个具体目标，不并行推进多个大方向。
5. **失败早暴露**：用 `PksDbBuilder` 在启动期校验所有必需插件和配置。

### 最大优点

- 零包袱、信创合规、AI 原生、论文驱动、双引擎性能、架构正交、未来可扩展。

### 最大风险

- **架构完美主义导致无法落地**。必须按 Tier 1 收敛执行，否则设计图再漂亮也无人使用。

### 最终目标

6 个月后，PKS-DB 成为：

> **一个可信的、可集成的、AI Agent 原生的嵌入式数据库内核。**
