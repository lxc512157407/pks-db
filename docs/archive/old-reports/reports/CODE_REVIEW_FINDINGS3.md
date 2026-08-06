# 代码审查发现 Part 3 — 论文声称 vs 源码实际（深度交叉验证）

> **审查日期**: 2026-06-17
> **审查范围**: pks-db/src 全量源码 + docs 目录论文引用
> **方法**: 逐论文追踪调用链，验证声称功能是否真正集成到生产路径
> **前置文档**: [CODE_REVIEW_FINDINGS.md](./CODE_REVIEW_FINDINGS.md) | [CODE_REVIEW_FINDINGS_PART2.md](./CODE_REVIEW_FINDINGS_PART2.md)

---

## 一、论文声称 vs 代码实际（10 项核心验证）

### 1.1 夸大/误导的声称（4 项）

| # | 模块 | 声称 | 判定 | 证据 |
|---|------|------|------|------|
| SVF1 | **FlashANNS** | "分块加载+流水线" | **夸大** | `gpu/distance_gpu.rs` 第85-86行：一次性整体上传 `upload_buffer(query_buf, query)` + `upload_buffer(data_buf, data)`，无分块循环、无流水线重叠（upload/compute/download 串行执行） |
| SVF2 | **FFX** | "向量化 JOIN" | **误导** | `executor/join/mod.rs` 第172-186行：`execute_vectorized_join` 实现是标准 Hash Join（`build_target_hash_map` -> `match_and_merge_rows`），操作 `HashMap<String, Value>` 行式映射。`execution/ffx_engine.rs` 的 bitmap 引擎从未被 JOIN 路径调用 |
| SVF3 | **DBSP** | "增量物化视图" | **误导** | `storage/materialized_view.rs`：使用 Observer 回调 + 计数器（count/sum），无 Z-set 代数、无差分计算、无 DBSP 核心数据结构。增量更新语义正确但与论文理论框架无关 |
| SVF4 | **SVFusion** | "CPU-GPU-Disk 协同" | **夸大** | `vector/svfusion/engine.rs`：GPU/CPU/Disk 三条路径全部使用 CPU `distance()` 函数（`query.iter().zip(v.iter()).map(\|(a,b)\| a*b).sum()`），默认 `gpu_available: false, ssd_available: false`。速度差异仅来自 chunk_size 和线程数不同 |

### 1.2 部分准确的声称（2 项）

| # | 模块 | 声称 | 判定 | 证据 |
|---|------|------|------|------|
| SVF5 | **DABS** | "距离自适应束搜索" | **部分准确** | `vector/hnsw/search_adaptive.rs`：束宽确实自适应调整，但依据是搜索停滞（连续 `max_stale`=3 次无改善则缩减 3/4），非距离分布统计分析。终止条件 `ratio > 1.5` 是固定阈值 |
| SVF6 | **GustANN** | "降级标注" | **标注不准确** | `vector/turbo_quant/scheduler.rs`：GustAnnScheduler 无 `#[allow(dead_code)]`，在 `features.rs` 第27-28行被实例化，`gpu_batch_params()` 通过 `gustann_config()` 被外部调用 |

### 1.3 准确的声称（4 项）

| # | 模块 | 声称 | 判定 | 证据 |
|---|------|------|------|------|
| SVF7 | **LITune** | "RL 自动调参" | **准确** | Q-learning 通过 GPTuner 间接集成到搜索路径，RL 调参结果直接影响 ef_search |
| SVF8 | **HIRE** | "混合学习索引" | **准确** | 运行时根据 PLA 预测误差动态切换学习索引/二分搜索，降级率超 10% 触发再校准 |
| SVF9 | **Self-Designing** | "自动搜索最优索引" | **准确** | 评估 PLA/LIPP/Linear/BinarySearch 4 种候选，`score = error*10 + memory*0.001` 综合评分 |
| SVF10 | **LEANN** | "索引体积减少 50x" | **准确** | 向量驱逐 + 按需加载，dim=768 时 3072/8=384x（仅向量），含图结构约 50x |

---

## 二、Benchmark 数字真实性（10 项验证）

> **关键发现**: 所有 10 项声明的精确数字均来自单次运行 `eprintln!()` 输出，无 `assert!` 断言验证精确值。

| # | 声明 | 测试文件 | 数字可复现 | 严重问题 |
|---|------|---------|-----------|---------|
| BM1 | DABS 1.98x | `tests/advantage_report.rs:sec1_dabs` | 否（仅 eprintln） | 断言仅 `sr>0.80, dr>0.70` |
| BM2 | NaviX 10 条 vs 1 条 | `tests/advantage_report.rs:sec2_navix` | 否 | 断言仅验证结果数 |
| BM3 | ID 压缩 2.9x | `tests/advantage_report.rs:sec3_id_compression` | 部分（断言 >1.5x） | 断言宽松 |
| BM4 | CrackIVF 853ms | `tests/advantage_report.rs:sec4_crackivf` | 否 | 训练时间取决于硬件 |
| BM5 | 语义缓存 18%, 59% | `tests/v5_advantage_report.rs:sec1` | 否 | **59% 是论文数字，未本地验证** |
| BM6 | RL RAG ef/nprobe | `tests/v5_advantage_report.rs:sec2` | 否 | 受 epsilon=0.3 随机性影响 |
| BM7 | **LEANN 50x** | `tests/v5_advantage_report.rs:sec4` | **否** | **测试仅测延迟，未测索引体积，50x 是理论推导** |
| BM8 | FastHNSW 48000 边 | `tests/v5_advantage_report.rs:sec6` | 否 | 取决于数据量 |
| BM9 | **SVFusion 2.2x** | `tests/tuner_integration.rs:sec3` | **否** | **GPU 路径与 CPU 代码相同，虚假加速** |
| BM10 | IVF² 3.5x | `tests/tuner_ivf2.rs:sec2` | 否 | 功能测试存在但延迟测试无断言 |

---

## 三、论文集成深度矩阵（向量引擎 20 个子模块）

### 3.1 自学习引擎 `vector/self_learning/`（6 篇论文）

| 子模块 | 论文 | 集成状态 | 详细说明 |
|--------|------|---------|---------|
| **workload.rs** | lambda-Tune (SIGMOD 2025) | **深度集成** | `recommend()` 直接决定 ef_search、nprobe、batch_size、cache_size、搜索算法选择 |
| **drift.rs** | NeurDB (CIDR 2025) | **部分集成** | `check_drift()` 每 100 次推理触发，DriftAction::RetrainClassifier 重置权重，AdjustParams 调整 RL 探索率，但 **RetrainIndex 仅设标志不触发真正重建** |
| **query_plan.rs** | SEFRQO (SIGMOD 2026) | **弱集成** | 推荐策略仅在分类器置信度 <0.5 时影响意图分类 |
| **few_shot.rs** | MAML (arXiv 2026) | **弱集成** | `cached_few_shot_pred` 微调 ef_search 幅度极小（`ef * (1.0 + pred*0.2)`） |
| **es_tune.rs** | ESTune (SIGMOD 2026) | **伪集成** | EarlyStopDecision::Stop 结果仅 `tracing::debug!` 记录日志，**不终止任何流程** |
| **unified.rs** | Gen-DBA (VLDB 2026) | **伪集成** | `predict()` 和 `transfer_knowledge()` 输出仅写日志，不被任何流程消费 |

### 3.2 图神经 RAG `vector/graph_gnn_rag/`（3 篇论文）

| 子模块 | 论文 | 集成状态 | 详细说明 |
|--------|------|---------|---------|
| **retriever.rs** | GNN-RAG (ACL 2025) | **真正集成** | GraphRagEngine.search() 中作为第三路 RRF 融合（需 enable_gnn_rag()） |
| **differentiable.rs** | D-RAG (EMNLP 2025) | **真正集成** | feedback_search() 调用 gumbel_softmax_sample() + update() |
| **digra.rs** | DIGRA (SIGMOD 2025) | **真正集成** | search() 调用 digra_filter_docs() 做范围过滤 |

### 3.3 其他向量子模块

| 子模块 | 论文 | 集成状态 | 详细说明 |
|--------|------|---------|---------|
| **transql/** | TranSQL+ (SIGMOD 2025) | **深度集成** | 每次搜索必经：意图分类 → RL 参数选择 → 重排序 |
| **quake_adaptive/selector.rs** | UTune (arXiv 2026) | **深度集成** | 每次 search() 调用 `utune.select()` 选择引擎 |
| **quake_adaptive/partition.rs** | Quake (SIGMOD 2026) | **深度集成** | 每次 search() 记录查询到分区 |
| **quake_adaptive/predictor.rs** | LAI v2 (arXiv 2025) | **死代码** | QueryWorkloadPredictor 从未在生产代码中被调用 |
| **ensemble_bloom/bloom.rs** | Ensemble LBF (ICML 2025) | **真正集成** | 搜索路径预筛（需 enable_bloom_filter()） |
| **ensemble_bloom/learner.rs** | Lethe (KDD 2026) | **真正集成** | 通过 SelfLearningEngine 自动生效 |
| **turbo_quant/quantizer.rs** | TurboQuant (ICLR 2026) | **真正集成** | 量化+非对称距离在搜索路径中 |
| **turbo_quant/compressor.rs** | HPC-ColPali (KDD 2025) | **伪集成** | 训练和压缩结果仅写日志 |
| **turbo_quant/scheduler.rs** | GustANN (SIGMOD 2025) | **伪集成** | `let _ = scheduled_partition;` 调度结果被丢弃 |
| **watermark.rs** | Vector Watermark (NeurIPS 2025) | **真正集成** | 插入嵌入+搜索验证（需启用） |
| **graph_vector.rs** | TigerVector (SIGMOD 2025) | **部分集成** | 默认启用但 `graph_vector_search()` 不在主搜索路径中 |
| **hybrid_optimizer/** | MicroNN (SIGMOD 2025) | **伪集成** | `choose_strategy()` 从未在搜索路径中被调用 |
| **rbac.rs** | HONEYBEE (SIGMOD 2025) | **真正集成** | 权限过滤推入搜索（需启用） |

---

## 四、存储引擎集成审计（10 个非向量模块）

| 模块 | 论文声称 | 连接状态 | 功能使用率 | 关键问题 |
|------|---------|---------|-----------|---------|
| **materialized_view** | DBSP 增量视图 | 间接连接 | 60% | Observer 链路完整但需显式 create_view；无 Z-set |
| **camal_tuner** | CAMAL 自动调优 | 间接连接 | 70% | 需显式 camal_tune；参数应用链路完整 |
| **alt_index** | ALT-Index 混合索引 | 部分连接 | 40% | **未集成到 Select 查询路径**，仅独立操作 |
| **columnar_store** | L3 GPU 列存 | 双重连接 | 85% | PAX 后端类型基础被深度使用；**L3 GPU 聚合完全未实现** |
| **graph_rag** | GraphRAG + GNN | 完全连接 | 95% | 连接最完整的模块 |
| **learned_index_pla** | HIRE/Self-Designing | 间接连接 | 75% | pla/hire/lipp/walden 全被 sorted_index.rs 使用；**tiny_model.rs 是死代码** |
| **bm25** | BM25 全文检索 | 完全连接 | 80% | TextPostingIndex/RRF/GPU BM25 全被使用；**HybridSearcher 是死代码** |
| **tiered_store** | 分层缓存 | 部分连接 | 50% | **仅写路径使用**，读路径不触发分层管理；graph_cache 不存在 |
| **observer** | Observer 模式 | 完全连接 | 85% | dispatch/register/unregister 全连接；prune_events 是死代码 |
| **saga** | Saga 事务 | 完全连接 | 90% | 事务编排+快照+补偿全连接 |

---

## 五、Dead Code 与未接入模块清单

### 5.1 高风险（整模块/整结构体未使用）

| # | 文件 | 标记 | 说明 |
|---|------|------|------|
| DC1 | `cache/row_cache.rs` | "此缓存目前未接入执行路径" | 整个 Row Cache 模块未接入 |
| DC2 | `storage/pax_wal/manager.rs` | `#[allow(dead_code)]` | PaxWalManager 整个结构体 |
| DC3 | `storage/pax_incremental/incremental_checkpoint.rs` | `#[allow(dead_code)]` | IncrementalCheckpoint 整个结构体 |
| DC4 | `storage/pax_incremental/block_dirty_map.rs` | `#[allow(dead_code)]` | BlockDirtyMap 整个结构体 |
| DC5 | `storage/vector/vector_stream.rs` | 仅测试使用 | VectorStreamEngine 未接入执行路径 |
| DC6 | `executor/mod.rs:73` | `#[allow(dead_code)]` | DEDUP_INDEXES 全局静态变量，从未读写 |
| DC7 | `executor/mod.rs:80` | `#[allow(dead_code)]` | ALT_INDEXES 全局静态变量，从未读写 |
| DC8 | `executor/mod.rs:84` | `#[allow(dead_code)]` | CAMAL_TUNERS 全局静态变量，从未读写 |

### 5.2 中风险（子模块/函数级死代码）

| # | 文件 | 说明 |
|---|------|------|
| DC9 | `vector/self_learning/es_tune.rs` | ESTune 早停决策仅写日志 |
| DC10 | `vector/self_learning/unified.rs` | Gen-DBA 预测结果仅写日志 |
| DC11 | `vector/turbo_quant/compressor.rs` | HPC-ColPali 压缩结果仅写日志 |
| DC12 | `vector/turbo_quant/scheduler.rs` | GustANN 调度结果被丢弃 |
| DC13 | `vector/hybrid_optimizer/` | MicroNN choose_strategy 从未被调用 |
| DC14 | `vector/quake_adaptive/predictor.rs` | LAI v2 QueryWorkloadPredictor 从未被调用 |
| DC15 | `storage/learned_index_pla/tiny_model.rs` | TinyInferenceModel 从未被外部使用 |
| DC16 | `storage/bm25/hybrid.rs` | HybridSearcher 仅测试使用，executor 自行实现混合搜索 |
| DC17 | `executor/select_postprocess.rs:43` | apply_pagination 分页方法未被调用 |
| DC18 | `storage/observer.rs:241` | prune_events 仅测试使用 |

### 5.3 不存在的声称

| # | 声称 | 证据 |
|---|------|------|
| NE1 | **lipp_tree.rs** | 文件系统中不存在此文件 |
| NE2 | **magic_scorer** (BM25) | 代码中无任何 "magic_scoror" 或 "MagicScorer" |
| NE3 | **graph_cache** (tiered_store) | 代码中无任何 "graph_cache" 或 "GraphCache" |
| NE4 | **L3 GPU 聚合** (columnar_store) | columnar_store 目录中无任何 GPU 相关实现 |

---

## 六、TODO/FIXME 遗留

| # | 文件 | 行号 | 内容 |
|---|------|------|------|
| TD1 | `storage/bitcask/region/manager/core.rs` | 108 | `TODO: 恢复时若能获取表名映射，可补充 V2 zone map 构建` |

---

## 七、汇总统计

### 论文集成状态统计

| 状态 | 数量 | 占比 |
|------|------|------|
| **深度集成**（每次查询必经） | 5 | 16% |
| **真正集成**（需启用或特定路径） | 10 | 32% |
| **部分集成**（功能不完整） | 4 | 13% |
| **弱集成**（影响微小） | 2 | 6% |
| **伪集成**（输出仅写日志） | 6 | 19% |
| **死代码** | 2 | 6% |
| **不存在** | 2 | 6% |
| **合计** | **31** | 100% |

### 声称准确性统计

| 判定 | 数量 |
|------|------|
| 准确 | 4 |
| 部分准确 | 2 |
| 夸大 | 3 |
| 误导 | 2 |
| 标注不准确 | 1 |

### Benchmark 数字统计

| 类型 | 数量 |
|------|------|
| 测试存在 + 断言验证 | 1（ID 压缩 >1.5x） |
| 测试存在 + 仅 eprintln | 8 |
| 测试不存在或不测声称指标 | 1（LEANN 50x） |
| GPU 加速虚假 | 1（SVFusion） |

---

## 八、Executor 层审计（第三轮补充）

### 8.1 操作路由完整性

`dispatch.rs` 的 `route_operation()` 共 **61 条路由**，与 `protocol/operation.rs` 的 61 个 `DsqpOperation` 变体**完全一一对应，无遗漏**。

### 8.2 全局静态变量

共 **23 个全局静态变量**，全部被实际读写，无闲置资源。

**3 个 `#[allow(dead_code)]` 是误标**（应移除）：
- `executor/mod.rs:73` `DEDUP_INDEXES` — 实际在 `dedup_ops.rs:33,71` 读写
- `executor/mod.rs:80` `ALT_INDEXES` — 实际在 `graph_altindex_camal_ops.rs:109,168,213` 读写
- `executor/mod.rs:84` `CAMAL_TUNERS` — 实际在 `camal_ops.rs:75,157` 读写

### 8.3 Paper Ops 实现真实性

`paper_ops/mod.rs` 中 5 个操作全部是**真实实现**：
- `execute_batch_vector_search` — 调用 `store.batch_search()` (FlashANNS)
- `execute_vector_merge` — 行级合并 + `merge_vector_indices()` (HNSW-Merger)
- `execute_create_view` / `drop_view` / `query_view` — 调用 `materialized_view` (DBSP)

### 8.4 Executor 层 Dead Code

| 文件 | 函数 | 说明 |
|------|------|------|
| `auto_embed.rs:110` | `execute_auto_embed` | 无对应操作枚举变体，孤立死代码 |
| `select_postprocess.rs:43` | `apply_pagination` | 分页方法未被调用 |
| `paper_ops_legacy_backup.rs` | 整个文件 | 未被编译，重构前遗留备份，建议删除 |

### 8.5 TODO/FIXME 状态

**executor/ 目录中无任何 TODO/FIXME/HACK/XXX 标记**。代码库非常干净。

---

## 九、密码学层审计（第三轮补充）

### 9.1 SM9 功能完全不可用（严重）

`sm9_pairing_available()` 硬编码返回 `false`（`pairing.rs` L77-79），注释说明"缺少 G2/Fp2 点模型（twist map）"。

**影响**：
- `Sm9Signature::sign()` 返回 `Err("SM9 签名需要标准 G1xG2 非退化配对...")`
- `Sm9Signature::verify()` 返回 `false`
- `sm9_wrap()` / `sm9_unwrap()` 返回错误
- executor dispatch.rs 中 A57 的 SM9 sign/verify 路径**实际不执行**（`if let Ok(sig)` 分支不进入，直接放行）

### 9.2 SM2 加密/解密/ECDH 未使用

| 函数 | 状态 |
|------|------|
| `sm2_encrypt()` | 仅测试使用 |
| `sm2_decrypt()` | 仅测试使用 |
| `sm2_ecdh()` | 仅测试使用 |
| SM2 签名/验签 | **已接入**（通过 CryptoGuard → SecureRecord） |

### 9.3 SM3 GPU 未连接

`Sm3Hash::gpu_batch_hash()` 调用了 `storage::gpu::batch_sm3_hash`（Vulkan Compute Shader），但自身从未被外部调用。GPU 管道已就绪但缺少调用入口。

### 9.4 自研 SM4 与外部库并存

- `crypto/sm4.rs` 有完整自研 SM4 实现（ECB/CBC/GCM）
- `secure_record/provider_utils.rs` 使用外部 `gmcrypto_core::sm4::mode_gcm`
- 两套实现共存但不互通，自研 SM4 仅在测试中验证

### 9.5 GPU 加速大量 Stub

SM2/SM4/SM9 的 GPU 批量函数多为 CPU 回退 stub，仅 SM3 GPU 哈希和向量距离计算有真正的 GPU 实现。

---

## 十、Protocol/MCP 层审计（第三轮补充）

### 10.1 Protocol 层

**61 个操作变体全部有对应 handler**，无缺失。`tools_translate.rs` 的 `parse_legacy_operation()` 也完整覆盖（仅缺少 `VectorStats` 的 legacy 映射，但通过 v2 路由可正常访问）。

### 10.2 MCP 层

**5 个 MCP 工具全部连接到 executor**：

| MCP Tool | 连接状态 |
|----------|---------|
| `dsqp_execute` | 是 |
| `create_table` | 是 |
| `list_tables` | 是（直接读取元数据） |
| `get_stats` | 是（直接读取统计） |
| `admin` | 是（Backup/Restore） |

3 个 MCP 资源（`pks://info`, `pks://schema`, `pks://audit`）和 2 个提示模板全部连接并实现。

---

## 十一、pks-sandbox 模块实现质量（第三轮补充）

> **结论：所有 10 个论文参考模块均为真实的功能性实现，不是空壳 stub。**

| 模块 | 论文 | 代码量 | 实现评级 | 核心算法 |
|------|------|--------|---------|---------|
| **bdi_agent** | BDI Mental State (ACM 2025) | 325 行 | **A** | BDI 三层 + 25 维信念提取 + 14 种性格欲望 + 24 条意图规则 |
| **intent_planner** | Intent-Driven (AAAI 2024) | 606 行 | **A** | 双维度评估 + 5 幕阶段 + 进度调度 + 强制触发 |
| **dramatic_arc** | Emotional Trajectory (EMNLP 2024) | 654 行 | **A** | PAD 三维情感 + Vonnegut 6 种形状 + 停滞检测 |
| **narrative_kg** | Knowledge Graph Narrative (ACL 2024) | 491 行 | **A-** | 图存储/BFS/推理/一致性检查 |
| **collective_memory** | Generative Agents II (2024) | 394 行 | **A-** | 谣言传播 + 4 种扭曲 + 遗忘机制 |
| **story_sifter** | Story Sifting (ACM 2025) | 493 行 | **A-** | 事件链生命周期 + Storyteller 集成 |
| **snap_narrative** | SNAP (arXiv 2026) | 122 行 | **B+** | Cell/Plan 双层 + 进度追赶 |
| **theory_of_mind** | ToM-agent (arXiv 2025) | 120 行 | **B+** | 规则推断 + 行动修正 |
| **narrative_graph** | PLOTTER (arXiv 2026) | 97 行 | **B** | DAG 构建 + 重要度排序（最轻量） |
| **adaptive_params** | Self-Evolving Agents (arXiv 2025) | 72 行 | **B-** | 频率平衡调整（缺少真正自进化算法） |

---

## 十二、不存在的声称（汇总）

| # | 声称 | 证据 |
|---|------|------|
| NE1 | `lipp_tree.rs` | 文件系统中不存在此文件 |
| NE2 | `magic_scorer` (BM25) | 代码中无任何匹配 |
| NE3 | `graph_cache` (tiered_store) | 代码中无任何匹配 |
| NE4 | L3 GPU 聚合 (columnar_store) | 目录中无 GPU 代码 |
| NE5 | AES-256-GCM | 项目使用 SM4-GCM，无 AES-256-GCM |

---

## 十三、修正后的全局统计

### 论文集成状态（修正后）

| 状态 | 数量 | 占比 |
|------|------|------|
| **深度集成**（每次查询必经） | 5 | 16% |
| **真正集成**（需启用或特定路径） | 10 | 32% |
| **部分集成**（功能不完整） | 4 | 13% |
| **弱集成**（影响微小） | 2 | 6% |
| **伪集成**（输出仅写日志） | 6 | 19% |
| **死代码** | 2 | 6% |
| **不存在/功能不可用** | 2 | 6% |
| **合计** | **31** | 100% |

### 新增 Dead Code 清单（第三轮）

| # | 文件 | 说明 |
|---|------|------|
| DC19 | `crypto/sm2/encrypt.rs` | sm2_encrypt/decrypt/ecdh 仅测试使用 |
| DC20 | `crypto/sm3/hash.rs` | hmac_sm3 仅测试使用 |
| DC21 | `crypto/sm3/hash.rs` | gpu_batch_hash GPU 管道就绪但无调用入口 |
| DC22 | `crypto/sm9/pairing.rs` | sm9_pairing_available()=false，SM9 全功能不可用 |
| DC23 | `crypto/sm4.rs` | 自研 SM4 未被使用（secure_record 用外部库） |
| DC24 | `executor/auto_embed.rs:110` | execute_auto_embed 孤立死代码 |
| DC25 | `executor/paper_ops_legacy_backup.rs` | 整个文件未编译，建议删除 |
