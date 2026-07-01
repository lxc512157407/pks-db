# 代码审查报告：CAMAL调优器、列存引擎、国密加密、DiskANN向量索引与字段索引

## 总体评价
本次补充审查覆盖了 PKS-DB 的 **高级存储与计算模块**：CAMAL 自适应调优器、列存引擎、国密加密守卫（SM2/SM3/SM9）、DiskANN 向量索引（Vamana 图 + PQ）以及字段索引的位图实现。这些模块学术色彩浓厚，技术挑战大，代码质量参差不齐。**CAMAL 调优器和 DiskANN 实现存在简化过度和关键缺陷**，国密加密模块依赖的 crypto 子模块可能尚未完成集成，存在编译/运行时风险。同时，**全局状态问题再次出现**（CAMAL_PARAMS），必须纠正。

---

## 模块逐项审查

### 1. CAMAL 自适应调优器 (`storage/camal/`)

#### ✅ 优点
- 将 SIGMOD'24 CAMAL 框架适配到 Bitcask，理论方向正确。
- 成本模型覆盖写/读/空间三个维度，参数空间合理（region_size, gc_threshold, batch_buffer, flush_interval）。
- 调优器使用主动学习生成候选配置，`tune_round` 逐步改进。
- 测试覆盖基本调优路径（`test_camal_auto_tune` 等）。

#### ❌ 关键缺陷
1. **全局状态破环多实例隔离**：
   - `CAMAL_PARAMS` 和 `LATEST_CAMAL_TABLE` 为全局 `static`，多个 `PksDb` 实例共享，参数相互覆盖。
   - 必须迁移到实例级（如 `PksDb` 或 `BitcaskBackend` 持有）。

2. **`get_latest_camal_params` 可能返回错误参数**：
   - 它依赖 `LATEST_CAMAL_TABLE` 记录的最后写入表名，但多表并发调优时，`LATEST_CAMAL_TABLE` 可能被覆盖，导致 `get_latest_camal_params` 返回与当前表无关的参数。这在 `RegionManager::rotate_if_needed` 中被调用，可能将错误参数应用到所有 region。
   - **修复**：`get_latest_camal_params` 应改为接收 `table` 参数，或由上层传入当前表名。

3. **成本模型过于简化**：
   - `estimate_read_amp` 中使用 `records_per_region` 乘以 `zonemap_selectivity` 估算封存 region 扫描代价，但实际 ZoneMap 裁剪率取决于数据分布和查询范围，无法用固定公式准确估算。这会导致调优器推荐错误参数。
   - **建议**：在实际执行时采样真实读放大，反馈给调优器（`record_observation` 已有，但未在真实查询中调用）。

4. **调优器未接入真实性能反馈**：
   - `record_observation` 存在，但 `auto_tune` 仅基于成本模型估算，未利用真实运行时数据。应让存储层在查询/写入后调用 `record_observation`，实现闭环学习。

#### 🟡 建议
- 将 `CAMAL_PARAMS` 和 `LATEST_CAMAL_TABLE` 移入 `BitcaskBackend`。
- `get_latest_camal_params` 改为 `get_camal_params(table: &str)`，由调用方传入表名。
- 在 `PksEngine::insert` / `scan` 等路径中测量实际性能并反馈给调优器。

---

### 2. 列存引擎 (`storage/columnar/`)

#### ✅ 优点
- 实现了列块（`ColumnBlock`）、表（`ColumnarTable`）、管理器（`ColumnarManager`）的完整结构。
- 支持 Zone Map 剪枝、轻量压缩（RLE/Dictionary/BitPacked）、向量化过滤和聚合。
- 零拷贝列访问接口（`ZeroCopyColumn`）设计合理，为后续 PAX 优化留出空间。
- 测试覆盖较全，涵盖各种压缩编码和聚合。

#### ⚠️ 问题与建议
1. **`BLOCK_SIZE` 固定 1024 行**，对于不同数据分布可能不优。可考虑自适应（如根据列值分布动态调整）。
2. **`ZeroCopyColumn::extract_i64_slice` 等会拷贝数据**，并非真正零拷贝。注释中已说明需 PAX 集成后实现真正零拷贝，当前阶段可接受。
3. **`ColumnBlock::scan_range` 边界检查**已修复（BUG-10），但 `filter_scan` 中的 `predicate` 闭包可能被频繁调用，若列值类型多样，性能可能下降。
4. **Zone Map 的 `overlaps_range` 对 NaN 保守返回 true**，安全但可能降低剪枝效率，可考虑增加 NaN 处理选项。

---

### 3. 国密加密守卫 (`storage/crypto_guard/`)

#### ✅ 优点
- 实现了 SM3 哈希、SM2 签名/验签、SM9 密钥封装的完整 API。
- 支持批量操作的 GPU 加速（`batch_sign`, `batch_wrap_key`），`guard_helpers.rs` 中实现了具体逻辑。
- 密钥版本管理（`key_ring` + `key_version`）支持轮转。
- `IntegrityRecord` 可附加到每行数据，提供完整性校验。

#### 🔴 严重问题
1. **依赖的 `crate::crypto` 子模块可能不存在或未完成**：
   - `CryptoGuard` 引用了 `crate::crypto::sm2`, `sm3`, `sm9`, `ec`, `field`, `big_int` 等大量模块。
   - 从代码结构看，这些模块可能 **尚未实现** 或 **未包含在本次提交中**。若缺失，整个 `crypto_guard` 无法编译。
   - **必须**确认 `crate::crypto` 模块是否存在且 API 与 `guard.rs` 匹配。

2. **`guard_helpers.rs` 中的 GPU 批量操作假设过高**：
   - `batch_sign_impl` 中调用 `gpu::batch_sm2_scalar_mul`，但 `gpu` 模块可能仅支持 BM25，未实现 SM2 标量乘法。
   - 若 GPU 不可用或未实现，批量签名会回退到 CPU 单条，功能上正确但性能下降。

3. **密钥管理安全性**：
   - `key_ring` 存储明文 SM9 主私钥，虽然通过 `ZeroizeOnDrop` 清零，但在内存中仍有暴露风险。对于高安全场景，应使用硬件安全模块或加密存储。

#### 🟡 建议
- 确保 `crate::crypto` 模块完整可用，或在本仓库中实现所需原语。
- 在 `batch_sign` 和 `batch_wrap_key` 中，若 GPU 模块不可用，应提供纯 CPU 实现（目前已有回退）。
- 考虑将 `key_ring` 持久化到文件（加密存储），避免重启后丢失密钥版本。

---

### 4. DiskANN 向量索引 (`storage/diskann/`)

#### ✅ 优点
- 实现了 Vamana 图（单层有向图）、PQ 量化、索引序列化的完整管道。
- 自适应索引选择（BF/HNSW/DiskANN）合理。
- 支持 SSD 布局优化（AlayaLaser）接口，预留了未来优化空间。
- 测试覆盖基本功能（构建、搜索、保存/加载）。

#### ❌ 关键缺陷
1. **Vamana 图构建是简化版，远未达到论文效果**：
   - `random_init_neighbors` 随机初始化邻接，`optimize_neighbors` 仅做 2 轮（默认）简单的 alpha-select，未实现论文中的 **多轮迭代搜索** 和 **鲁棒性优化**。
   - 对于 >1M 向量，此简化构建的图搜索召回率可能极低。生产环境需实现完整 Vamana 算法（含分阶段构建、图剪枝、反向链接调整等）。

2. **PQ 训练数据量不足**：
   - `build` 中仅用当前批次的向量训练 PQ 码本。若分批构建，后续向量可能不匹配码本，导致量化误差增大。应使用代表性样本或增量更新码本。

3. **`search` 中 BFS 候选队列未限制大小**：
   - `candidates` 是 `BinaryHeap`，理论上可无限增长（虽然 visited 限制节点数，但每次扩展仍可能 push 大量候选）。应增加 `candidates` 容量限制（如 `beam_width * 2`）。

4. **`search_and_rerank` 的 `over_sample` 参数可能导致过多 I/O**：
   - 在磁盘模式下，`over_sample` 为 3 时，会从 PQ 候选取 `k*over_sample` 个，然后从磁盘读取原始向量精排。若磁盘 IO 慢，这反而增加延迟。应根据实际存储介质自适应。

5. **AlayaLaser 布局优化目前是空壳**：
   - `optimize_layout_alaya` 仅计算了 BFS 深度，未实际应用到 SSD 写入顺序（`layout_order` 存在但未在 `save` 中使用）。`estimated_latency_improvement` 硬编码为 0.0。

#### 🟡 建议
- 完整实现 Vamana 构建算法（参考 DiskANN 论文或 `diskann` crate）。
- PQ 码本应使用全局训练集（可采样 1/10 向量）而非分批训练。
- 在 `search` 中增加候选队列大小限制（如 `beam_width * 2`）。
- AlayaLaser 优化应在 `save` 时按 `layout_order` 写入向量，并验证 SSD 读延迟改善。

---

### 5. 字段索引 (`storage/field_index/`)

#### ✅ 优点
- 使用紧凑位图（`Bitmap`）表示倒排索引，内存占用小（每个位图 8KB 支持 65536 条记录）。
- 支持 AND/OR/NOT 位图操作，查询效率高。
- 测试覆盖位图操作和索引查询。

#### ⚠️ 问题与建议
1. **`Bitmap::not` 中 `max_bits` 未强制为 64 的倍数**，当 `leftover_bits > 0` 时掩码正确，但当 `max_bits` 不是 64 的倍数时，`max_words` 计算正确，无越界。
2. **位图容量上限 65536**，与 Region 容量匹配。但若 Region 扩容，需要同步修改 `MAX_BITMAP_BITS`。
3. **`FieldIndex` 仅支持等值和不等值查询**，不支持范围查询（`>` `<`）。范围查询可由 Zone Map 处理，分工合理。

---

## 跨模块问题

### 全局状态（再次出现）
- CAMAL 的 `CAMAL_PARAMS` 和 `LATEST_CAMAL_TABLE` 为全局静态，与之前审查的 `APPROX_CACHE`, `EXPIRY_MAP` 等一样，**破坏多实例隔离**。
- **必须**迁移到实例级（如 `PksDb` 或 `BitcaskBackend` 持有）。

### 编译依赖风险
- `crypto_guard` 依赖 `crate::crypto`，但该模块可能未包含在本次提交中，存在编译失败风险。应确保所有依赖模块已就绪，或提供 feature gate。

### 性能反馈闭环缺失
- CAMAL 调优器未接入真实性能数据，仅依赖理论模型，调优效果可能不佳。应让存储层在 `insert`/`scan` 等操作后调用 `record_observation`，实现在线学习。

---

## 代码质量细节

### 优点
- 大量注释引用论文和修复记录（如 B13, B100, H54-H57 等），体现严谨工程。
- 测试覆盖较高（DiskANN 和 CAMAL 均有测试）。
- 模块划分清晰，职责分离（如 `guard_helpers` 拆分大函数）。

### 可优化点
- DiskANN 的 `VamanaGraph::build` 中，`random_init_neighbors` 可能导致不同 run 的图结构不一致，影响可重现性。可增加随机种子参数。
- `PqCodec::train` 中 `kmeans` 对空向量集未处理（已返回空码本，但调用方需确保非空）。

---

## 结论与优先级

### 🔴 高优先级（阻塞或重大风险）
1. **CAMAL 全局状态**：必须实例化，否则多租户参数混乱。
2. **CAMAL `get_latest_camal_params` 错配问题**：应改为带 `table` 参数的查询。
3. **`crypto_guard` 依赖的 `crate::crypto` 模块**：确认存在并可编译，否则需实现或引入。
4. **DiskANN Vamana 构建简化**：生产级场景需完整实现，当前版本仅适合演示。

### 🟡 中优先级
5. **CAMAL 接入真实性能反馈**：实现闭环学习，提升调优效果。
6. **DiskANN PQ 训练样本**：使用全局采样而非分批训练。
7. **DiskANN 搜索候选队列限制**：防止内存膨胀。

### 🟢 低优先级
8. **AlayaLaser 布局优化实际落地**：在 `save` 中按 `layout_order` 写入。
9. **列存引擎 Block 大小自适应**。
10. **国密加密的 GPU 路径 fallback**：确保 CPU 路径始终可用。

---

## 最终评价
本次审查的模块学术价值高，但 **实现成熟度参差不齐**。CAMAL 和 DiskANN 的简化版本可能在实际生产场景中效果不佳或崩溃，需投入更多工程完善。国密加密模块若依赖的 `crypto` 子模块未就绪，则编译阻塞。全局状态问题 **再次出现**，需系统性整改。建议在合并前确保高优先级问题已解决，并对 DiskANN 和 CAMAL 进行更充分的功能和性能测试。
# 代码审查报告：Filter Optimizer、GC Worker、GPU 加速与 GraphRAG 模块

## 总体评价
本次审查覆盖了 PKS-DB 的四个核心高级模块：**四级过滤管线**（Filter Optimizer）、**后台 GC Worker**、**Vulkan GPU 加速** 以及 **GraphRAG 知识图谱增强检索**。这些模块代表了 PKS-DB 在查询优化、资源管理、异构计算和 AI 增强方面的技术前沿。整体而言，代码质量参差不齐：**GraphRAG 模块实现成熟、文档完善**；**Filter Optimizer 和 GC Worker 设计合理但存在小问题**；**GPU 模块野心最大但缺陷最多**，尤其是 Vulkan 集成的完整性和健壮性令人担忧。

---

## 模块逐项审查

### 1. Filter Optimizer（`storage/filter_optimizer/`）

#### ✅ 优点
- 实现了四级瀑布式过滤（Aeris → ZoneMap → Bloom → Scalar），策略清晰。
- 自适应策略选择（`select_strategy`）根据条件类型和索引可用性动态调整。
- 选择性估计（`estimate_selectivity`）基于 ZoneMap distinct_count 和范围，较为合理。
- 统计反馈（`FilterStats`）记录每级剪枝率和耗时，便于调优。
- H62/H63 修复：修复了 ZoneMap/Bloom 检测只检查第一个块的问题，以及浮点数值范围提取。

#### ⚠️ 问题与建议
1. **`estimate_selectivity` 中 `zone_map` 仅取 `block_metas.first()`**：
   - 用第一个块的 ZoneMap 代表整张表，在数据分布不均匀时估计偏差较大。应取所有块的平均值或汇总统计。
2. **`order_by_selectivity` 同样仅用第一个块**：
   - 同问题 1，低选择性条件的排序可能不准。
3. **`pass_aeris` 中 `predicted.contains(&block_idx)` 是 O(n)**：
   - Aeris 返回 Vec，每次 O(块数) 查找，可改用 HashSet 或 Bitmap。
4. **`pass_bloom` 对 `bloom.has_field` 的检查**：
   - 正确，Bloom 不存在时放行（保守）。
5. **`FilterOptimizer::filter` 中 `retain` 闭包多次调用**：
   - 每级过滤都遍历候选列表，多次 retain 可能有性能开销，但可接受。

---

### 2. GC Worker（`storage/gc_worker/`）

#### ✅ 优点
- 支持 Server/Standard/Embedded 三种配置，嵌入式不启动后台线程。
- 使用 `parking_lot::RwLock` + 条件变量实现可中断休眠，shutdown 可快速退出。
- 提供两种启动模式：`start`（遍历表管理器）和 `start_with_callbacks`（回调模式）。
- 测试覆盖生命周期、阈值触发、多表并发、panic 恢复等场景。

#### ⚠️ 问题与建议
1. **`GC_COUNTER` 全局静态**：
   - `worker.rs` 中 `static GC_COUNTER: Lazy<Mutex<GCounter>>` 是全局状态，**破坏多实例隔离**。虽然 GC 计数器本身不直接影响数据，但多实例共享会混淆统计。
2. **`start` 方法中 `compact_fn` 是单次调用**：
   - 若一个表有多个 region 需要 GC，`compact_fn` 只调用一次，但内部可能只 compact 一个 region。应遍历所有需要 GC 的 region。
3. **`Drop` 实现中 `join` 可能阻塞**：
   - 若 GC 线程在 I/O 中卡住，drop 会阻塞进程退出。可设置超时（如 B45 中 GPU 的做法）。
4. **`tests_basic.rs` 中 `make_sealed_mgr` 的 `complete_seal` 不完整**：
   - 测试用的 `StripeStats` 为空，但不影响测试逻辑。

---

### 3. GPU 加速模块（`storage/gpu/`）

这是本次审查中 **最复杂、问题最多** 的模块。涉及 Vulkan 设备初始化、Compute Shader 编译、SM2/SM3/SM9 硬件加速、BM25/向量距离计算等。

#### ✅ 优点
- 完整的 Vulkan 基础设施（`ash` binding）：实例、设备、队列、管线、描述符、内存管理等。
- 支持多种 Compute Shader：L2 距离、余弦距离、TOP-K、SM3 哈希、SM2/SM9 标量乘法。
- 池化优化：`EcBufferPool` 复用 EC 标量乘法 buffer，减少创建开销。
- 分块流水线：`DualBufferPipeline` 实现分块加载，降低显存峰值。
- RL 调优：`GpuThresholdRLManager` 用 UCB1 在线学习最优 GPU 阈值。
- CPU 回退：所有 GPU 操作都有对应的 CPU 实现，保证功能正确性。

#### 🔴 严重问题

**1. Vulkan 着色器 SPIR-V 文件缺失（编译阻塞）**
   - `init.rs` 中多处使用 `include_bytes!(concat!(env!("OUT_DIR"), "/distance_l2.spv"))` 等。
   - **这些 `.spv` 文件需要在构建时生成**（需要 `glslc` 或 `shaderc` 编译着色器），但项目未提供着色器源码和构建脚本。
   - 若 `OUT_DIR` 下不存在这些文件，编译会失败。当前 CI/开发环境可能未启用 `gpu` feature，但生产构建若启用则阻塞。

**2. GPU 标量乘法性能问题已被确认无效**
   - `public_api.rs` 中明确注释：**SM2/SM9 GPU 标量乘法实测无效**（逐位 mod_mul 串行依赖，GPU 比 CPU 慢 2-50 倍）。
   - 但 `sm_gpu.rs` 中的 GPU 实现仍然保留，且 `batch_sm2_scalar_mul` / `batch_sm9_scalar_mul` 仍会调用 GPU 路径（若 feature 启用）。
   - **风险**：若 `gpu` feature 启用，密码学操作会走 GPU，性能反而下降。建议在 `batch_sm2_scalar_mul` 中硬编码走 CPU 或增加性能检测开关。

**3. GPU 上下文初始化在 `gpu feature` 启用且无 Vulkan 设备时会 panic？**
   - `GpuContext::new` 在无 Vulkan 设备时返回 `Err`，`get_gpu_ctx` 会捕获错误，`with_gpu_lock` 返回 `None`，走 CPU 回退。
   - 逻辑正确，但 `GpuContext::new` 内部若 `.expect()` 或 `unwrap()` 会 panic。需要检查所有 `?` 和 `map_err` 是否正确传播。

**4. `pipelined_distance.rs` 中自包含资源清理不完整**
   - 在 `batch_distance_l2_pipelined` 中，创建了临时 `desc_pool`、`fences`、`cmd_bufs`，但在错误返回路径（`?` 提前退出）可能未清理。
   - 建议使用 RAII guard 或 `defer` 风格确保清理。

**5. `buffer_ops.rs` 中 `download_buffer` 对不存在的 memory 会重新分配**
   - 若 buffer 未绑定 memory，会新分配并绑定，但 `buffer_mem` 中存储 raw handle 到 memory 的映射。若调用 `destroy_buffer` 后再调用 `download_buffer`，可能访问已释放内存。

**6. GPU 阈值 RL 管理器的全局单例**
   - `gpu_threshold_rl.rs` 中 `static RL_MANAGER: OnceLock<Mutex<...>>` 是全局状态，**破坏多实例隔离**。虽然阈值本身是原子变量（全局），但 RL 学习状态应每个实例独立。

**7. 着色器编译依赖**
   - 项目未提供 `.glsl` 着色器源码，仅通过 `include_bytes` 嵌入 `.spv`。若开发者修改着色器，需手动用 `glslc` 编译并放入 `OUT_DIR`，易出错。

#### 🟡 中优先级问题

**8. `init.rs` 中硬编码的着色器路径**
   - `env!("OUT_DIR")` 在 `build.rs` 中设置，但若 `build.rs` 未正确生成，编译失败。建议提供 fallback 或运行时加载。

**9. `thresholds.rs` 中 `is_gpu_available` 创建临时 Vulkan 实例**
   - 每次调用都会创建和销毁实例，开销较大。建议缓存检测结果。

**10. `buffer_pool.rs` 中 `BufferPoolCore` 未限制总缓存大小**
   - 每级 `max_per_class` 控制单个类大小，但总缓存可能膨胀（若所有类都达到上限）。可增加总上限。

**11. `public_api.rs` 中 `batch_distance` 的 GPU 回退逻辑**
   - 若 GPU 返回错误，走 CPU，但错误被静默忽略，不利于调试。可增加日志。

---

### 4. GraphRAG 模块（`storage/graph_rag/`）

#### ✅ 优点
- 完整实现了 GraphRAG 核心流程：实体抽取 → 语义涟漪 → 向量搜索 → RRF 融合 → 图感知重排序。
- 模块拆分清晰：`extractor`（实体抽取）、`ripple`（涟漪扩散）、`community`（社区发现）、`rerank`（图重排序）、`engine`（统一编排）。
- GNN 增强：支持 GNN-RAG、D-RAG 可微检索、DIGRA 动态图索引（引用 ACL/EMNLP/SIGMOD 论文）。
- 测试覆盖较全（基本功能、社区发现、重排序、引擎搜索）。
- B34/B89 修复：`communities_cache` 使用 Mutex 实现线程安全的惰性更新，设计合理。
- B91/B92 修复：GNN 空嵌入边界处理、D-RAG 采样初始化改进。

#### ⚠️ 问题与建议

1. **`engine.rs` 中 `search` 方法签名为 `&mut self`**：
   - 虽然内部用 Mutex 实现内部可变性，但外层仍需要写锁。若多线程并发搜索，可能阻塞。可考虑将 `search` 改为 `&self`，但需调整 `gnn_retriever` 等字段为 `RwLock`。
2. **`extractor.rs` 的实体抽取策略较简单**：
   - 仅基于共现窗口和模式匹配，缺少 NLP 模型（如 NER）支持。对于复杂文本，抽取质量有限。可标注为 [Partial] 并计划集成外部 NER。
3. **`gnn_search.rs` 中 `build_gnn_from_kg` 使用零向量占位**：
   - 若实体无 embedding，用零向量，这会导致 GNN 无法区分不同实体。建议使用随机向量或增加 `embed` fallback。
4. **`rerank.rs` 中 `has_path` BFS 每次重排序都重新计算**：
   - 对于大量文档（>1000），路径查询开销可能较大。可缓存路径结果或预计算传递闭包。
5. **`community.rs` 的 Louvain 实现是简化版**：
   - 仅做了一轮局部移动，未实现完整的模块度优化。对于大规模 KG，社区质量可能不佳。但作为 [Partial] 可接受。
6. **`engine_insert.rs` 中 `vectorize_entities` 每次实体都调用 embed**：
   - 若同一实体出现在多个文档中，会重复嵌入。可缓存实体 embedding。

---

## 跨模块问题

### 全局状态（再次出现）
- **GC Worker**：`GC_COUNTER` 全局。
- **GPU RL 管理器**：`RL_MANAGER` 全局。
- 这些全局状态与之前审查的 `APPROX_CACHE`、`CAMAL_PARAMS` 等一样，**破坏多实例隔离**。必须系统性迁移到实例级。

### GPU 模块编译风险
- `gpu` feature 依赖 Vulkan SDK + 着色器编译工具。若未安装，编译失败。
- 建议：
  1. 将 `gpu` 设为非默认 feature。
  2. 在 `build.rs` 中检测着色器文件是否存在，若不存在则跳过并警告。
  3. 或提供预编译的 `.spv` 文件（作为二进制资源）。

---

## 代码质量细节

### 优点
- 大量论文引用和修复记录（B34、B89、B91、B92 等），体现严谨工程。
- 测试覆盖较好（GPU 模块除外，因硬件依赖难以自动测试）。
- 错误处理使用 `Result` 传播，`unwrap` 使用较少。

### 可优化点
- GPU 模块的 `init.rs` 中多处 `map_err(|e| format!(...))`，错误信息可更详细（如包含 Vulkan 错误码）。
- `pipelined_distance.rs` 中自包含资源管理可封装为 RAII 结构。

---

## 结论与优先级

### 🔴 高优先级
1. **GPU 着色器 SPIR-V 缺失**：必须解决，否则 `gpu` feature 无法编译。建议在 `build.rs` 中生成或提供预编译文件。
2. **GPU SM2/SM9 性能问题**：当前 GPU 路径比 CPU 慢，应默认禁用或增加性能检测开关。
3. **全局状态实例化**：`GC_COUNTER` 和 `RL_MANAGER` 必须迁移到实例级。

### 🟡 中优先级
4. **GPU 错误路径资源清理**：`pipelined_distance` 中资源清理不完整。
5. **GraphRAG `search` 方法改为 `&self`**：提升并发性能。
6. **Filter Optimizer 选择性估计**：使用全表 ZoneMap 汇总而非仅第一个块。

### 🟢 低优先级
7. **实体嵌入缓存**（GraphRAG）。
8. **路径查询缓存**（GraphRAG rerank）。
9. **GPU 阈值检测缓存**（`is_gpu_available`）。

---

## 最终评价

本次审查的四个模块中，**GraphRAG 质量最高**，设计成熟、测试完善；**Filter Optimizer 和 GC Worker 设计合理**，小问题不影响核心功能；**GPU 模块野心最大但风险最高**，Vulkan 集成和着色器编译存在显著障碍，且部分 GPU 路径已被证明比 CPU 慢。建议将 GPU 模块标记为 **实验性（Experimental）**，默认禁用 `gpu` feature，并在文档中明确说明硬件要求和性能特征。全局状态问题需在下一迭代系统整改。