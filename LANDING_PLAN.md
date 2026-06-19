# PKS-DB 完整落地方案

> 生成时间：2026-06-19
> 状态标记：⬜ 未开始 | 🔄 进行中 | ✅ 已完成 | ❌ 阻塞
>
> **本计划已拆分为 10 个可并行执行的子计划，详见 [`plans/README.md`](plans/README.md)。**

---

## 前言：Tier 1 专注声明（最高优先级）

本计划包含 154 个步骤，覆盖从当前状态到"可信 AI Agent 原生嵌入式数据库"的全部落地路径。

**纪律**：
1. **只执行 Tier 1**：当前阶段只做直接支撑"可信、可集成、可测试"目标的任务。
2. **Tier 2/3 冻结**：语义缓存、冷热分层、联邦执行、Merkle、Flashback、数字孪生等创意已写入 [`docs/ARCHITECTURE_OPTIMIZATION.md`](../docs/ARCHITECTURE_OPTIMIZATION.md) 第十一章"创意冰柜"，禁止进入当前 Sprint。
3. **每周一个里程碑**：不并行推进多个大方向。
4. **代码先于文档**：除宪法级原则外，不再写新架构文档，先写代码跑通。

**Tier 1 范围**（本计划直接包含）：
- 配置外部化
- P0 安全 + P0 数据修复
- 全局静态变量实例化
- 架构正交化改造（Pipeline + TableHandle + 控制面/数据面分离）
- 插件化架构框架
- 代码质量治理

**不在 Tier 1 范围**（已冻结）：
- SQL → DSQP 解析器
- 动态 .so/.dll 插件加载
- 分布式 Raft/Paxos
- 完整 MVCC
- 企业级运维平台

---

## 一、配置参数外部化（解决"换机器从零学习"问题）

### 1.1 当前硬编码参数清单

| 序号 | 参数 | 硬编码值 | 文件位置 | 行号 |
|------|------|----------|----------|------|
| C01 | unified_lr (Gen-DBA学习率) | 0.01 | src/storage/vector/self_learning/unified.rs | 85 |
| C02 | litune_lr (LiTune学习率) | 0.1 | src/storage/vector/litune/core.rs | 96 |
| C03 | transql_lr (TransQL学习率) | 0.01 | src/storage/vector/transql/intent.rs | 87 |
| C04 | gnn_lr (GNN-RAG学习率) | 0.01 | src/storage/vector/graph_gnn_rag/differentiable.rs | 20 |
| C05 | cache_lr (语义缓存RL学习率) | 0.1 | src/storage/vector/semantic_cache/cache_core.rs | 88 |
| C06 | hnsw.m (HNSW连接数) | 16 | src/storage/vector/hnsw/types.rs | 55 |
| C07 | hnsw.ef_construction | 200 | src/storage/vector/hnsw/types.rs | 57 |
| C08 | hnsw.ef_search | 100 | src/storage/vector/hnsw/types.rs | 58 |
| C09 | hnsw.search_patience | 5 | src/storage/vector/hnsw/types.rs | 63 |
| C10 | bm25.k1 | 1.5 | src/storage/bm25/index/types.rs | 47 |
| C11 | bm25.b | 0.75 | src/storage/bm25/index/types.rs | 48 |
| C12 | bm25.delta | 1.0 | src/storage/bm25/index/types.rs | 49 |
| C13 | cache.similarity_threshold | 0.02 | src/storage/vector/semantic_cache/cache_core.rs | 85 |
| C14 | cache.max_entries | 1000 | src/storage/vector/semantic_cache/cache_core.rs | 86 |
| C15 | cache.ttl_secs | 300 | src/storage/vector/semantic_cache/cache_core.rs | 87 |
| C16 | cache.initial_epsilon | 0.3 | src/storage/vector/semantic_cache/cache_core.rs | 89 |
| C17 | cache.epsilon_decay | 0.995 | src/storage/vector/semantic_cache/cache_core.rs | 90 |
| C18 | gptuner.prior_weight | 0.7 | src/storage/vector/gptuner.rs | 79 |
| C19 | gptuner.rl_warmup_steps | 5 | src/storage/vector/gptuner.rs | 78 |
| C20 | lambda_tune.max_history | 1000 | src/storage/vector/self_learning/workload.rs | 83 |
| C21 | estune.early_stop_threshold | 0.7 | src/storage/vector/self_learning/es_tune.rs | 50 |
| C22 | bitcask.flush_interval_ms | 10 | src/storage/bitcask/journal/types.rs | 72 |
| C23 | bitcask.gc_sealed_threshold | 4 | src/storage/bitcask_backend/open.rs | 50 |
| C24 | watermark.capacity | 128 | src/storage/vector/watermark.rs | 26 |
| C25 | watermark.transparency_threshold | 10 | src/storage/vector/watermark.rs | 27 |
| C26 | vector_stream.default_threshold | 0.1 | src/storage/vector/vector_stream.rs | 107 |
| C27 | feedback_threshold (VectorStore) | 0.85 | src/storage/vector/store/core.rs | 118 |
| C28 | ABSOLUTE_MAX_LIMIT | 1_000_000 | src/protocol/validate.rs | 11 |
| C29 | MAX_DATA_SIZE | 16MB | src/protocol/validate.rs | 49 |
| C30 | MAX_VALUE_NODES | 100_000 | src/protocol/validate.rs | 67 |

### 1.2 配置系统实施步骤

| 步骤 | 任务 | 状态 | 完成日期 | 备注 |
|------|------|------|----------|------|
| S1.1 | 新建 src/config.rs，定义 PksConfig 结构体（含所有子配置） | ⬜ | | |
| S1.2 | Cargo.toml 添加 toml = "0.8" 依赖 | ⬜ | | |
| S1.3 | 实现 PksConfig::load(path) 从 TOML 文件加载 | ⬜ | | |
| S1.4 | 实现 PksConfig::save(path) 导出为 TOML 文件 | ⬜ | | |
| S1.5 | 实现 PksConfig::default() 保持当前硬编码值为默认值 | ⬜ | | |
| S1.6 | engine.rs: PksDb::open_with_config(path, config) 接入 | ⬜ | | |
| S1.7 | engine.rs: PksDb::export_config() 导出当前配置 | ⬜ | | |
| S1.8 | 注入自学习模块：unified/litune/transql/gnn/cache 学习率 | ⬜ | | |
| S1.9 | 注入 BM25 模块：k1/b/delta/variant | ⬜ | | |
| S1.10 | 注入 HNSW 模块：m/ef_construction/ef_search | ⬜ | | |
| S1.11 | 注入 Bitcask 模块：region_size/gc_threshold/flush_interval | ⬜ | | |
| S1.12 | 注入语义缓存模块：similarity_threshold/max_entries/ttl | ⬜ | | |
| S1.13 | 编写 pks.toml 示例配置文件 | ⬜ | | |
| S1.14 | 编写配置系统单元测试 | ⬜ | | |
| S1.15 | 端到端测试：A机导出 → B机导入 → 参数生效 | ⬜ | | |

---

## 二、P0 安全问题修复

| 步骤 | 任务 | 问题文件 | 状态 | 完成日期 | 备注 |
|------|------|----------|------|----------|------|
| S2.1 | 新建 crypto/constant_time.rs：常量时间字节比较函数 | 新文件 | ⬜ | | |
| S2.2 | SM2 签名验证：替换非常量时间比较为 constant_time_eq | crypto/sm2/sign.rs | ⬜ | | |
| S2.3 | SM9 签名验证：替换非常量时间比较为 constant_time_eq | crypto/sm9/sign.rs | ⬜ | | |
| S2.4 | SM2 私钥 Drop 清零：实现 Drop trait + write_volatile | crypto/sm2/key.rs | ⬜ | | |
| S2.5 | SM9 主密钥 Drop 清零：实现 Drop trait + write_volatile | crypto/sm9/master.rs | ⬜ | | |
| S2.6 | SM4-GCM 增加 AAD 支持：encrypt/decrypt 接口加 aad 参数 | crypto/sm4/gcm.rs | ⬜ | | |
| S2.7 | SM2 加密重试添加指数退避 | crypto/sm2/encrypt.rs | ⬜ | | |
| S2.8 | SM9 wrap 重试添加指数退避 | crypto/sm9/wrap.rs | ⬜ | | |
| S2.9 | SM2 sign 重试添加指数退避 | crypto/sm2/sign.rs | ⬜ | | |
| S2.10 | SM9 sign 重试添加指数退避 | crypto/sm9/sign.rs | ⬜ | | |
| S2.11 | 编写安全修复测试（时序一致性验证） | tests/crypto_tests.rs | ⬜ | | |
| S2.12 | cargo clippy 验证无新 warning | — | ⬜ | | |

---

## 三、P0 数据正确性修复

| 步骤 | 任务 | 问题文件 | 状态 | 完成日期 | 备注 |
|------|------|----------|------|----------|------|
| S3.1 | PAX get() 入口添加 buffer_compact 调用 | storage/pax_backend/mod.rs | ⬜ | | |
| S3.2 | update_binary 写 WAL 前比较新旧值，相同则跳过 | storage/bitcask/engine/mod.rs | ⬜ | | |
| S3.3 | 提取公共 ZoneMap 到 storage/zone_map.rs | 新文件 + pax + vector | ⬜ | | |
| S3.4 | PAX 引用统一 ZoneMap | storage/pax_backend/ | ⬜ | | |
| S3.5 | 向量引擎引用统一 ZoneMap | storage/vector/ | ⬜ | | |
| S3.6 | 编写数据正确性回归测试 | tests/ | ⬜ | | |
| S3.7 | 写后验证持久化：flush → 重启 → 读取验证 | tests/ | ⬜ | | |

---

## 四、P1 架构重构：全局静态变量治理

### 4.1 变量分类清单

**A类 - 保持 static（原子计数器，无需迁移）**：
- AUTO_ID: AtomicU64 (executor/mod.rs)
- TXN_ID_COUNTER: AtomicU64 (executor/mod.rs)

**B类 - 移入 DsqpExecutor（15个）**：

| 序号 | 变量名 | 当前类型 | 状态 |
|------|--------|----------|------|
| B01 | VECTOR_STORES | Lazy<RwLock<HashMap>> | ⬜ |
| B02 | TEXT_INDEXES | Lazy<RwLock<HashMap>> | ⬜ |
| B03 | DEDUP_INDEXES | Lazy<RwLock<HashMap>> | ⬜ |
| B04 | GRAPH_INDEXES | Lazy<RwLock<HashMap>> | ⬜ |
| B05 | ALT_INDEXES | Lazy<RwLock<HashMap>> | ⬜ |
| B06 | CAMAL_TUNERS | Lazy<RwLock<HashMap>> | ⬜ |
| B07 | IDEMPOTENCY_CACHE | Lazy<RwLock<HashMap>> | ⬜ |
| B08 | INDEX_REBUILD_LOCK | Lazy<RwLock<HashMap>> | ⬜ |
| B09 | KG_GRAPHS | Lazy<RwLock<HashMap>> | ⬜ |
| B10 | GRAPH_RAG_ENGINES | Lazy<RwLock<HashMap>> | ⬜ |
| B11 | COLUMNAR_TABLES | Lazy<RwLock<HashMap>> | ⬜ |
| B12 | EMBED_MANAGER | Lazy<Mutex<Option>> | ⬜ |
| B13 | EMBED_CONFIG | Lazy<RwLock<HashMap>> | ⬜ |
| B14 | TXN_START_TIMES | Lazy<RwLock<HashMap>> | ⬜ |
| B15 | QUERY_PREDICTOR (BM25) | Lazy<RwLock<QueryPredictor>> | ⬜ |

**C类 - 提出到 TableLearningState（学习状态）**：

| 序号 | 组件 | 当前位置 | 状态 |
|------|------|----------|------|
| C01 | SelfLearningEngine | VectorStore 内部 | ⬜ |
| C02 | GPTuner | VectorStore 内部 | ⬜ |
| C03 | SmartCacheManager | VectorStore 内部 | ⬜ |
| C04 | SemanticCacheOptimizer | VectorStore 内部 | ⬜ |
| C05 | UnifiedLearner | SelfLearningEngine 内部 | ⬜ |
| C06 | WorkloadTuner (λ-Tune) | SelfLearningEngine 内部 | ⬜ |
| C07 | ESTuneManager | SelfLearningEngine 内部 | ⬜ |

**D类 - 移除 GLOBAL_DB 单例**：

| 序号 | 任务 | 状态 |
|------|------|------|
| D01 | C ABI 改为传递 db handle 指针 | ⬜ |
| D02 | 移除 GLOBAL_DB 静态变量 | ⬜ |
| D03 | 更新所有 dsqp_* C ABI 函数签名 | ⬜ |

### 4.2 重构执行步骤

| 步骤 | 任务 | 状态 | 完成日期 | 备注 |
|------|------|------|----------|------|
| S4.1 | Phase 2 准备：DsqpExecutor 新增 storage_map 字段 | ⬜ | | |
| S4.2 | 迁移 VECTOR_STORES 到 DsqpExecutor | ⬜ | | |
| S4.3 | 迁移 TEXT_INDEXES 到 DsqpExecutor | ⬜ | | |
| S4.4 | 迁移 DEDUP_INDEXES 到 DsqpExecutor | ⬜ | | |
| S4.5 | 迁移 GRAPH_INDEXES 到 DsqpExecutor | ⬜ | | |
| S4.6 | 迁移 ALT_INDEXES 到 DsqpExecutor | ⬜ | | |
| S4.7 | 迁移 CAMAL_TUNERS 到 DsqpExecutor | ⬜ | | |
| S4.8 | 迁移 IDEMPOTENCY_CACHE 到 DsqpExecutor | ⬜ | | |
| S4.9 | 迁移 INDEX_REBUILD_LOCK 到 DsqpExecutor | ⬜ | | |
| S4.10 | 迁移 KG_GRAPHS 到 DsqpExecutor | ⬜ | | |
| S4.11 | 迁移 GRAPH_RAG_ENGINES 到 DsqpExecutor | ⬜ | | |
| S4.12 | 迁移 COLUMNAR_TABLES 到 DsqpExecutor | ⬜ | | |
| S4.13 | 迁移 EMBED_MANAGER 到 DsqpExecutor | ⬜ | | |
| S4.14 | 迁移 EMBED_CONFIG 到 DsqpExecutor | ⬜ | | |
| S4.15 | 迁移 TXN_START_TIMES 到 DsqpExecutor | ⬜ | | |
| S4.16 | 迁移 QUERY_PREDICTOR 到 DsqpExecutor | ⬜ | | |
| S4.17 | Phase 2 完整性测试：cargo test --lib 全通过 | ⬜ | | |
| S4.18 | Phase 3: 定义 TableLearningState 结构体 | ⬜ | | |
| S4.19 | 从 VectorStore 提取 SelfLearningEngine | ⬜ | | |
| S4.20 | 从 VectorStore 提取 GPTuner | ⬜ | | |
| S4.21 | 从 VectorStore 提取 SmartCacheManager | ⬜ | | |
| S4.22 | 从 VectorStore 提取 SemanticCacheOptimizer | ⬜ | | |
| S4.23 | Phase 3 测试：学习状态独立管理 | ⬜ | | |
| S4.24 | Phase 4: C ABI 改为 db handle 模式 | ⬜ | | |
| S4.25 | Phase 4: 移除 GLOBAL_DB | ⬜ | | |
| S4.26 | Phase 4: 全量测试 | ⬜ | | |

---

## 七、代码质量治理

| 步骤 | 任务 | 状态 | 完成日期 | 备注 |
|------|------|------|----------|------|
| S7.1 | executor/mod.rs 拆分（当前 600+ 行 → ≤300 行） | ⬜ | | |
| S7.2 | 拆出 executor/dispatch.rs（请求分发） | ⬜ | | |
| S7.3 | 拆出 executor/state.rs（状态管理） | ⬜ | | |
| S7.4 | vector/store/core.rs 拆分（当前 400+ 行 → ≤300 行） | ⬜ | | |
| S7.5 | 拆出 store/lifecycle.rs（生命周期管理） | ⬜ | | |
| S7.6 | 提取 crypto/retry.rs（统一重试逻辑） | ⬜ | | |
| S7.7 | 所有拆分后 cargo test --lib 验证 | ⬜ | | |
| S7.8 | cargo clippy --all-targets 零 warning | ⬜ | | |

---

## 五、P1 架构重构：架构正交化改造（从 7 分到 9.5 分）

> 来源：[`docs/ARCHITECTURE_OPTIMIZATION.md`](../docs/ARCHITECTURE_OPTIMIZATION.md) 第九章。
> 目标：把 PKS-DB 从"大管家模式"切换到"微内核 + 管道 + 调控器"正交体系。

### 5.1 Pipeline 抽象：横切关注点 Layer 化

| 步骤 | 任务 | 文件 | 状态 | 完成日期 | 备注 |
|------|------|------|------|----------|------|
| S5.1 | 定义 `StorageCore` trait（裸读写接口） | `src/storage/core.rs` | ⬜ | | 只做数据排列 |
| S5.2 | 定义 `PipeStage` trait | `src/storage/pipeline.rs` | ⬜ | | forward 单阶段处理 |
| S5.3 | 实现 `WalLayer<S: StorageCore>` | `src/storage/pipeline/wal.rs` | ⬜ | | 预写日志层 |
| S5.4 | 实现 `CryptoLayer<S: StorageCore>` | `src/storage/pipeline/crypto.rs` | ⬜ | | 加密层，调用 SecurityPlugin |
| S5.5 | 实现 `CompressionLayer<S: StorageCore>` | `src/storage/pipeline/compress.rs` | ⬜ | | LZ4 压缩层 |
| S5.6 | 实现 `PipelineBuilder`（动态组装） | `src/storage/pipeline/builder.rs` | ⬜ | | `Vec<Box<dyn PipeStage>>` |
| S5.7 | 将 Bitcask 改造为 `BitcaskCore: StorageCore` | `src/storage/bitcask/core.rs` | ⬜ | | 移除内部 WAL/加密 |
| S5.8 | 将 PAX 改造为 `PaxCore: StorageCore` | `src/storage/pax_backend/core.rs` | ⬜ | | 移除内部 WAL/加密 |
| S5.9 | 验证 Pipeline 组装后行为等价 | tests/ | ⬜ | | 回归测试 |

### 5.2 TableHandle 组合式改造

| 步骤 | 任务 | 文件 | 状态 | 完成日期 | 备注 |
|------|------|------|------|----------|------|
| S5.10 | 定义 `TableHandle` 结构体 | `src/storage/table/handle.rs` | ⬜ | | 只存 Arc<dyn trait> |
| S5.11 | `TableHandle` 持有 `Arc<dyn StorageEngine>` | `src/storage/table/handle.rs` | ⬜ | | 替代 TableState 上帝对象 |
| S5.12 | `TableHandle` 持有 `Vec<Arc<dyn IndexPlugin>>` | `src/storage/table/handle.rs` | ⬜ | | 按需挂载索引 |
| S5.13 | `TableHandle` 持有 `Arc<dyn StatsCollector>` | `src/storage/table/handle.rs` | ⬜ | | 只收集，不做决策 |
| S5.14 | `create_table` 根据 DSQP 选项动态选择引擎 | `src/executor/admin.rs` | ⬜ | | `storage_kind: kv/columnar/vector/hybrid` |
| S5.15 | 移除旧 `TableState` 上帝对象 | `src/executor/mod.rs` | ⬜ | | 逐步替换引用 |
| S5.16 | 编写 TableHandle 组合测试 | tests/ | ⬜ | | 验证按需初始化 |

### 5.3 控制面与数据面分离

| 步骤 | 任务 | 文件 | 状态 | 完成日期 | 备注 |
|------|------|------|------|----------|------|
| S5.17 | 在 `DsqpExecutor` 层定义 `UnifiedLearner` | `src/executor/learner.rs` | ⬜ | | 全局调度器 |
| S5.18 | 各 `TableHandle` 通过 MPSC 上报 stats | `src/storage/table/stats.rs` | ⬜ | | 无锁环形缓冲区 |
| S5.19 | `UnifiedLearner` 消费 stats 并生成新配置 | `src/executor/learner.rs` | ⬜ | | λ-Tune / Gen-DBA |
| S5.20 | 新配置通过 `ArcSwap<PksConfig>` 原子切换 | `src/config.rs` | ⬜ | | 不阻塞数据面 |
| S5.21 | 引入 `TransactionContext` 解决 Saga 隔离性 | `src/storage/saga/context.rs` | ⬜ | | Snapshot + pending overlay |
| S5.22 | Saga 执行基于 `TransactionContext` 读写 | `src/storage/saga/executor.rs` | ⬜ | | commit/rollback 统一 |

### 5.4 错误分层与配置分层

| 步骤 | 任务 | 文件 | 状态 | 完成日期 | 备注 |
|------|------|------|------|----------|------|
| S5.23 | 定义分层错误枚举 | `src/error.rs` | ⬜ | | Storage/Protocol/Config/Plugin |
| S5.24 | 所有插件模块使用自己的错误类型 | 各模块 | ⬜ | | 核心层统一封装 |
| S5.25 | 实现 `ConfigHierarchy` | `src/config.rs` | ⬜ | | global/instance/table |
| S5.26 | 配置查找顺序：table > instance > global | `src/config.rs` | ⬜ | | 单表可覆盖 |
| S5.27 | `PksDbBuilder` 启动期校验所有必需组件 | `src/engine.rs` | ⬜ | | 失败早暴露 |
| S5.28 | 架构正交化回归测试 | tests/ | ⬜ | | cargo test --lib 全通过 |

### 5.5 顺手预留 Tier 2/3 占位接口

| 步骤 | 任务 | 文件 | 状态 | 完成日期 | 备注 |
|------|------|------|------|----------|------|
| S5.29 | `Snapshot` 增加 `lsn: Option<u64>` | `src/storage/snapshot.rs` | ⬜ | | 默认 `None` |
| S5.30 | `PipeStage` 增加 `backward()` 默认实现 | `src/storage/pipeline.rs` | ⬜ | | 默认返回 `Err(NotReversible)` |
| S5.31 | 定义 `SecurityPolicyPlugin` trait（空实现） | `src/plugin/security_policy.rs` | ⬜ | | Tier 2 策略权限预留 |
| S5.32 | 定义 `QueryIntent` 结构体 | `src/executor/intent.rs` | ⬜ | | 字段定义，不记录 |
| S5.33 | `DsqpRequest` 增加 `budget` 字段 | `src/protocol/mod.rs` | ⬜ | | 不使用，只预留 |

---

## 六、P1 架构重构：插件化架构落地（地基按 100 层打）

> 来源：[`docs/ARCHITECTURE_OPTIMIZATION.md`](../docs/ARCHITECTURE_OPTIMIZATION.md) 第七章。
> 现在不做具体插件，只把 PKS-DB 自身改造成插件化架构。

### 6.1 目录与 trait 定义

| 步骤 | 任务 | 文件 | 状态 | 完成日期 | 备注 |
|------|------|------|------|----------|------|
| P7.1 | 新建 `src/plugin/` 目录 | 新目录 | ⬜ | | 只放 trait 和 registry |
| P7.2 | 定义 `ProtocolPlugin` trait | `src/plugin/protocol.rs` | ⬜ | | parse + serialize |
| P7.3 | 定义 `StorageEnginePlugin` trait | `src/plugin/storage.rs` | ⬜ | | CRUD + flush + snapshot |
| P7.4 | 定义 `QueryOptimizerPlugin` trait | `src/plugin/optimizer.rs` | ⬜ | | optimize(plan, stats) |
| P7.5 | 定义 `IndexPlugin` trait | `src/plugin/index.rs` | ⬜ | | build + search |
| P7.6 | 定义 `SecurityPlugin` trait | `src/plugin/security.rs` | ⬜ | | encrypt/decrypt/sign/verify |
| P7.7 | 定义 `ObservabilityPlugin` trait | `src/plugin/observability.rs` | ⬜ | | record_query/error/flush |

### 6.2 注册机制

| 步骤 | 任务 | 文件 | 状态 | 完成日期 | 备注 |
|------|------|------|------|----------|------|
| P7.8 | 实现 `PluginRegistry` | `src/plugin/registry.rs` | ⬜ | | 聚合各层 registry |
| P7.9 | 各层 registry 实现（Protocol/Storage/Optimizer/Index/Security/Observability） | `src/plugin/registry.rs` | ⬜ | | 用 DashMap；检测同名/不兼容版本冲突 |
| P7.10 | `PluginRegistry::with_defaults()` 注册核心插件 | `src/plugin/registry.rs` | ⬜ | | DSQP/Bitcask/PAX/国密 |
| P7.22 | 插件版本冲突检测单元测试 | `src/plugin/registry.rs` | ⬜ | | 参考 Anarchy in the Database PVLDB 2025 |

### 6.3 核心模块插件化改造

| 步骤 | 任务 | 文件 | 状态 | 完成日期 | 备注 |
|------|------|------|------|----------|------|
| P7.11 | DSQP 协议实现 `DsqpProtocolPlugin` | `src/protocol/plugin.rs` | ⬜ | | 不改动解析逻辑，只包一层 trait |
| P7.12 | Bitcask 实现 `BitcaskEnginePlugin` | `src/storage/bitcask/plugin.rs` | ⬜ | | |
| P7.13 | PAX 实现 `PaxEnginePlugin` | `src/storage/pax_backend/plugin.rs` | ⬜ | | |
| P7.14 | 国密实现 `SmCryptoPlugin` | `src/crypto/plugin.rs` | ⬜ | | SM2/SM3/SM4/SM9 |
| P7.15 | `DsqpExecutor` 改为依赖 `PluginRegistry` | `src/executor/mod.rs` | ⬜ | | 不直接持有具体引擎 |
| P7.16 | `PksConfig` 增加 `[plugins]` 配置段 | `src/config.rs` | ⬜ | | 启用/禁用开关 |
| P7.17 | `PksDb::open_with_config` 初始化 registry | `src/engine.rs` | ⬜ | | 根据配置注册插件 |

### 6.4 验证

| 步骤 | 任务 | 状态 | 完成日期 | 备注 |
|------|------|------|----------|------|
| P7.18 | `cargo check --lib` 零错误 | ⬜ | | |
| P7.19 | `cargo test --lib` 全通过 | ⬜ | | |
| P7.20 | 编写插件注册/查询单元测试 | ⬜ | | |
| P7.21 | 验证默认插件注册后行为不变 | ⬜ | | 回归测试 |

## 八、基于 100.md 的专项修复计划

> 来源：[`questions/100.md`](../questions/100.md) 全项目审计后的 55 项架构/性能/安全问题。
> 按 Phase 分批执行，与上方配置/安全/数据/架构/质量治理并行或串行。

### Phase 0：文档修正 + 成熟度标记（零代码风险，立即执行）

| 步骤 | 任务 | 问题编号 | 状态 | 完成日期 | 备注 |
|------|------|----------|------|----------|------|
| P0.1 | Benchmark 数字宽松标记 | B1-B10 | ⬜ | | "单次运行快照" / "论文数字未本地验证" |
| P0.2 | 论文引用加 `[Full]/[Partial]/[Stub]` 标记 | A2/A3/A5 | ⬜ | | 所有引用论文模块顶部 |
| P0.3 | RowCache 标注备用模块 | D1 | ⬜ | | `#[allow(dead_code)] // 备用模块` |
| P0.4 | HybridSearcher 统一或移除 | D3 | ⬜ | | executor 与 `bm25/hybrid.rs` 二选一 |
| P0.5 | DABS 自适应束搜索说明 | A5 | ⬜ | | 修正注释，说明基于停滞而非距离分布 |

### Phase 1：GPU 执行抽象层（解锁 A1/A4/B9/F1-F4/K5）

| 步骤 | 任务 | 文件 | 状态 | 完成日期 | 备注 |
|------|------|------|------|----------|------|
| P1.1 | 扩展 `GpuExecutor` trait | `src/storage/gpu/executor.rs` | ⬜ | | upload/compute/download/fence |
| P1.2 | 双缓冲流水线 | `src/storage/gpu/pipeline.rs` | ⬜ | | upload[i] ∥ compute[i-1] |
| P1.3 | Buffer 池化 | `src/storage/gpu/buffer_pool.rs` | ⬜ | | 复用 Vulkan Buffer |
| P1.4 | fence 同步 | `src/storage/gpu/fence_sync.rs` | ⬜ | | GPU-CPU 同步 |
| P1.5 | FlashANNS 真实分块加载 | `src/storage/gpu/distance_gpu.rs` | ⬜ | | 替代一次性整体上传 |
| P1.6 | SVFusion 真实 GPU 路径 | `src/storage/vector/svfusion/engine.rs` | ⬜ | | 不再 CPU 模拟 |
| P1.7 | GPU scan_filter/batch_insert 路由修复 | `src/storage/gpu/executor.rs` | ⬜ | | 不再回退 CPU |

### Phase 2：列存 JOIN + 批量写入（解锁 A2/D3/K9）

| 步骤 | 任务 | 文件 | 状态 | 完成日期 | 备注 |
|------|------|------|------|----------|------|
| P2.1 | 列式 Hash Join | `src/executor/columnar_ops/columnar_join.rs` | ⬜ | | 新建 |
| P2.2 | Insert 批量写入 | `src/executor/insert.rs` | ⬜ | | 调用 `rotate_from_rows()` |
| P2.3 | HybridSearch 统一实现 | `src/executor/hybrid_search.rs` | ⬜ | | 消除重复 |
| P2.4 | FFX 向量化执行注释修正 | `src/executor/join/mod.rs` | ⬜ | | 标记 `[Partial]` |

### Phase 3：持久化/崩溃恢复（解锁 G1-G3）

| 步骤 | 任务 | 文件 | 状态 | 完成日期 | 备注 |
|------|------|------|------|----------|------|
| P3.1 | Saga 结果持久化到 WAL | `src/storage/saga/executor.rs` | ⬜ | | 崩溃后重放 |
| P3.2 | Watermark 原始数据持久化 | `src/storage/vector/watermark.rs` | ⬜ | | `original_neighbor_pairs` → 磁盘 |
| P3.3 | GroupCommitWal Drop 修复 | `src/storage/wal/group_commit.rs` | ⬜ | | `drop(tx)` + recv 排空 |

### Phase 4：内存/分配优化（解锁 K1-K19）

| 步骤 | 任务 | 文件 | 状态 | 完成日期 | 备注 |
|------|------|------|------|----------|------|
| P4.1 | 向量 insert 减少 clone | `src/storage/vector/store/core.rs` | ⬜ | | `Arc<Vec<f32>>` |
| P4.2 | IVF² 连续存储 | `src/storage/vector/ivf2.rs` | ⬜ | | `Vec` 替代 HashMap |
| P4.3 | `Vec::remove(0)` → `VecDeque` | 多处 | ⬜ | | 全局搜索替换 |
| P4.4 | 零拷贝接口路径 | 接口层 | ⬜ | | 返回引用而非 clone |
| P4.5 | HNSW remove 优化 | `src/storage/vector/hnsw/insert.rs` | ⬜ | | 避免遍历整个 cache |
| P4.6 | ZoneMap 逐列编码优化 | `src/storage/bitcask_backend/insert.rs` | ⬜ | | 减少临时 Vec 分配 |

### Phase 5：国密 SM9 配对（解锁 C1）

| 步骤 | 任务 | 文件 | 状态 | 完成日期 | 备注 |
|------|------|------|------|----------|------|
| P5.1 | G2/Fp2 点模型 | `src/crypto/sm9/pairing.rs` | ⬜ | | 新建 |
| P5.2 | twist map 实现 | `src/crypto/sm9/pairing.rs` | ⬜ | | |
| P5.3 | tate pairing 实现 | `src/crypto/sm9/pairing.rs` | ⬜ | | 验证非退化性 |
| P5.4 | `sm9_pairing_available()` 启用 | `src/crypto/sm9/pairing.rs` | ⬜ | | 实现后改为 true |

### Phase 6：DBSP 增量物化视图（理论不符时启动，解锁 A3）

| 步骤 | 任务 | 文件 | 状态 | 完成日期 | 备注 |
|------|------|------|------|----------|------|
| P6.1 | DBSP Z-set 代数调研 | docs/ | ⬜ | | 仅在理论对齐时启动 |
| P6.2 | Observer 模式升级 | `src/storage/observe/` | ⬜ | | 当前为简化版 |

## 九、进度汇总

| 模块 | 总步骤 | 已完成 | 进度 |
|------|--------|--------|------|
| 配置系统 | 15 | 0 | 0% |
| P0 安全 | 12 | 0 | 0% |
| P0 数据 | 7 | 0 | 0% |
| 架构重构（全局静态变量） | 26 | 0 | 0% |
| 架构正交化改造 | 33 | 0 | 0% |
| 代码质量 | 8 | 0 | 0% |
| Phase 0 文档修正 | 5 | 0 | 0% |
| Phase 1 GPU 抽象层 | 7 | 0 | 0% |
| Phase 2 列存 JOIN | 4 | 0 | 0% |
| Phase 3 持久化 | 3 | 0 | 0% |
| Phase 4 内存优化 | 6 | 0 | 0% |
| Phase 5 国密 SM9 | 4 | 0 | 0% |
| Phase 6 DBSP | 2 | 0 | 0% |
| 插件化架构 | 22 | 0 | 0% |
| **合计** | **154** | **0** | **0%** |

---

## 十、每日工作记录

### 2026-06-19
- 完成全局源码审计（6大模块）
- 完成硬编码参数扫描（30+ 参数）
- 生成落地方案文档
- 生成 12 个测试文件（500+ 测试函数）

---

## 十一、阻塞问题记录

| 日期 | 问题 | 影响步骤 | 解决方案 | 状态 |
|------|------|----------|----------|------|
| （暂无） | | | | |

---

## 十二、验证命令速查

```bash
# 编译检查
cargo check --lib

# 运行模块测试
cargo test --lib <module_name>

# Clippy 检查
cargo clippy --all-targets

# 运行 benchmark
cargo bench --bench pax_benchmark

# 运行集成测试
cargo test --test bitcask_tests
cargo test --test executor_tests
cargo test --test gpu_tests
```
