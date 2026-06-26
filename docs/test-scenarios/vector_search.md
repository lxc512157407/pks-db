# 向量检索模块 测试场景清单

> 基于 `docs/feature-inventory/vector_search.md` 功能点盘点，本清单列出当前测试覆盖的场景、分支、错误路径、边界条件。
> 关联铁律：铁律 23（功能保全）、铁律 17（测试编写规范）、铁律 16（测试代码分离）。
> 主测试位置：`tests/vector_tests.rs`、`tests/storage/vector/tests/`、`tests/diskann_tests.rs`、`tests/plan0_vector_equiv_tests.rs`。

## 当前覆盖率
- 总功能点数: 260（原始 144 + S0.8 增补 116）
- 已测（含间接）: 203（78.1%）
- 直接精确测试: 132（50.8%）
- 间接测试: 71（27.3%）
- 未测: 61（23.5%）
- 覆盖率门禁: ≥99%（Plan 0 / 功能保全 / 核心模块）—— **当前不达标**

## 六类场景覆盖矩阵

### 1. 正常路径

| 场景 | 关联功能点 | 当前覆盖 | 测试位置 |
|------|-----------|---------|---------|
| Cosine 距离计算 | #1, #4 | ✅ 已测 | tests/vector_tests.rs: cosine_metric |
| L2 欧几里得距离 | #2, #4 | ✅ 已测 | tests/vector_tests.rs: euclidean_metric |
| 向量归一化 | #5 | ✅ 已测 | tests/storage/vector/tests.rs: test_normalize |
| HNSW 单向量插入建图 | #11, #12, #14 | ✅ 已测 | test_hnsw_single_insert |
| HNSW 多向量多层图构建 | #15, #16, #17 | ✅ 已测 | test_hnsw_many_vectors |
| HNSW top-K 搜索 + 排序截断 | #18, #20, #21, #22 | ✅ 已测 | tests/vector_tests.rs |
| HNSW 双簇召回 | #17 | ✅ 已测 | test_hnsw_two_clusters |
| IVF-PQ 训练 + 插入 + 搜索全流程 | #43-48, #51 | ✅ 已测 | test_litune_and_ivf2 |
| VectorStore 插入 + 元数据 | #59, #62, #67 | ✅ 已测 | plan0: insert/metadata 系列 |
| VectorStore top-K 搜索 | #63 | ✅ 已测 | plan0: 多搜索测试 |
| DiskANN 内存/磁盘模式构建 | #115-118 | ✅ 已测 | tests/diskann_tests.rs |
| DiskANN PQ 近似搜索 + 重排 | #118, #119 | ✅ 已测 | test_diskann_search_and_rerank |
| GraphVector 暴力/LSH 切换 | #127-135 | ✅ 已测 | plan0: bruteforce/lsh 系列 |
| RRF 融合（向量检索模块内） | — | ⚠️ 间接测 | 见 bm25.md |
| LiTune Q-learning 调优 | #145-151 | ✅ 已测 | tuner_ivf2/tuner_integration |
| 自学习引擎全套 | #156-177 | ✅ 已测 | core_tests 系列 |
| TurboQuant 量化往返 | #194-199 | ✅ 已测 | test_turbo_quant 系列 |
| ID 压缩编解码 | #220-228 | ✅ 已测 | test_compress_* 系列 |

### 2. 边界值

| 场景 | 关联功能点 | 当前覆盖 | 测试位置 |
|------|-----------|---------|---------|
| HNSW 空索引搜索返回空 Vec | #19 | ✅ 已测 | test_hnsw_empty_index |
| HNSW 单节点插入 | #14 | ✅ 已测 | test_hnsw_single_insert |
| HNSW 不同 ef_search 参数 | #21 | ✅ 已测 | test_hnsw_different_ef_search |
| insert 维度不匹配静默返回 | #13 | ✅ 已测 | plan0: insert_rejects_dim_mismatch |
| remove 不存在 ID 返回 false | #24 | ✅ 已测 | plan0: remove_nonexistent_returns_false |
| search 结果按距离严格升序 | #22 | ✅ 已测 | test_hnsw_results_sorted_by_distance |
| GraphVector 1000 阈值切换边界 | #135 | ✅ 已测 | plan0: bruteforce_under_1000 + lsh_over_1000 |
| 距离为 0 的相同向量 | — | ❌ 未测 | 无相同向量去重/排序测试 |
| k=0 / k 超过索引大小 | — | ❌ 未测 | 无 k 边界测试 |
| 维度=1 的极小向量 | — | ❌ 未测 | 无 1D 边界测试 |
| 全零向量距离 | — | ❌ 未测 | 无零向量测试 |
| VamanaGraph 空/单节点 | #112 | ✅ 已测 | 间接覆盖 |

### 3. 异常路径

| 场景 | 关联功能点 | 当前覆盖 | 测试位置 |
|------|-----------|---------|---------|
| IVF-PQ 训练维度不能被 m 整除断言 | #46 | ❌ 未测 | 无非法 dim 测试 |
| IVF-PQ 训练数据量 < nlist 断言 | #47 | ❌ 未测 | 无数据不足测试 |
| IVF-PQ 未训练插入返回 false | #49 | ❌ 未测 | 无未训练插入测试 |
| IVF-PQ 维度不匹配插入返回 false | #50 | ❌ 未测 | 无维度错误测试 |
| IVF-PQ 未训练/空索引搜索返回空 | #52 | ❌ 未测 | 无空索引搜索测试 |
| search_filtered 元数据过滤搜索 | #31 | ✅ 已测 | plan0: search_filtered_returns_only_matching |
| VectorStore remove 后排除搜索 | #65 | ✅ 已测 | plan0: remove_excludes_from_search |
| DiskAnnIndex save/load 往返 | #123, #124 | ❌ 未测 | 无持久化往返测试（P0 风险） |
| VectorStore::compact 效果 | #73 | ❌ 未测 | 无 compact 测试 |
| set_engine 引擎切换 | #89 | ❌ 未测 | 无切换测试 |
| select_index_type 自适应选择 | #126 | ❌ 未测 | 无选择策略测试 |

### 4. 状态迁移/持久化

| 场景 | 关联功能点 | 当前覆盖 | 测试位置 |
|------|-----------|---------|---------|
| HNSW remove 清理邻居反向引用 | #25 | ✅ 已测 | test_hnsw_remove |
| HNSW remove entry_point 后找替代 | #26 | ⚠️ 间接测 | 删除测试间接 |
| HNSW remove 节点进 free_list 复用 | #27 | ❌ 未测 | 无 free_list 复用测试 |
| save_store / load_store 持久化 | #136, #137 | ⚠️ 间接测 | hnsw_persist 间接 |
| PKSV 二进制格式兼容性 | #138 | ❌ 未测 | 无格式兼容性测试 |
| PQ codebooks 持久化（version>=2） | #139 | ❌ 未测 | 无 PQ 往返测试 |
| HNSW PQ 内存节省量 | #35 | ❌ 未测 | 无 pq_memory_savings 断言 |
| VectorStore snapshot 导出 | #70 | ✅ 已测 | persist 测试 |
| enable_pq + search_with_rerank | #33, #34 | ⚠️ 间接测 | advantage_report 间接 |
| 崩溃后 .pksv 文件损坏加载 | — | ❌ 未测 | 无损坏文件恢复测试 |

### 5. 并发/隔离

| 场景 | 关联功能点 | 当前覆盖 | 测试位置 |
|------|-----------|---------|---------|
| 并发插入 HNSW 图一致性 | #12 | ❌ 未测 | 无多线程插入测试 |
| 并发搜索 + 插入混合 | #12, #18 | ❌ 未测 | 无读写并发测试 |
| 并发 remove + search 可见性 | #23, #18 | ❌ 未测 | 无删读并发测试 |
| EngineRouter 多引擎并发访问 | #78-92 | ❌ 未测 | 无并发路由测试 |
| VectorEngineRouter 引擎切换原子性 | #89 | ❌ 未测 | 无切换中查询一致性测试 |
| search_bruteforce GPU/CPU 路径 | #64 | ❌ 未测 | GPU 路径未验证（P0 风险） |

### 6. 回归/golden

| 场景 | 关联功能点 | 当前覆盖 | 测试位置 |
|------|-----------|---------|---------|
| 召回率精确性（recall_accuracy） | #16 | ✅ 已测 | test_vector_store/recall_accuracy |
| 10K/50K/100K 规模基准 | #253 | ✅ 已测 | tests/bench_scale.rs |
| 混合查询基准 | #254 | ✅ 已测 | tests/bench_hybrid.rs |
| search_dabs vs 标准 recall 对比 | #256 | ✅ 已测 | tests/recall_eval.rs |
| advantage_report 系列回归 | #257, #258 | ✅ 已测 | tests/advantage_report.rs |
| HNSW 高级搜索变体行为保持 | #33-40 | ⚠️ 间接测 | advantage_report 间接 |
| 多维度搜索结果稳定性 | #18 | ✅ 已测 | tests/vector_tests.rs 多维度 |

## 审核者补充场景（待补测）

> 以下场景由审核者基于数据库/存储/向量检索/并发行业经验补充，执行者必须返补测试。重点针对 P0/P1 未测功能点与典型向量库故障模式。

1. **NaN/Inf 向量距离计算**: 插入含 `f32::NAN`、`f32::INFINITY` 分量的向量后计算 Cosine/L2 距离，验证是否 panic、是否返回 NaN 污染排序。关联功能点: #4-#6、#8。
2. **全零向量 + Cosine 距离除零**: 零向量归一化导致除零，Cosine 距离应返回 0 还是 NaN/panic？必须显式断言。关联功能点: #5、#1。
3. **相同向量（距离=0）插入与 top-K**: 多个完全相同向量插入后搜索，验证排序稳定性（同距离时排序是否确定）。关联功能点: #22。
4. **k=0 与 k 超过索引大小**: `search(vec, 0)` 应返回空；`search(vec, len+100)` 应返回全部而非越界。关联功能点: #18、#22。
5. **维度极值（dim=1 与 dim=4096+）**: 1D 向量建图搜索；超大维度（如 8192）是否触发 PQ 子空间断言失败或内存溢出。关联功能点: #46、#9。
6. **DiskANN save/load 字节级往返（P0）**: `DiskAnnIndex::build()` → `save()` → `load()` 后 search 结果必须与 save 前逐项一致；并验证 magic/version 头校验、load 损坏文件返回错误。关联功能点: #123、#124、#125。
7. **PqCodec encode→ADC distance→decode 精度断言**: 单独断言 `encode()` 与 `asymmetric_distance()` 的量化误差上界，而非仅通过 build 间接覆盖。关联功能点: #99、#101、#96。
8. **IVF-PQ 全部错误路径（P0）**: 未训练插入返回 false、维度不匹配返回 false、空索引搜索返回空、train 数据不足断言、dim 不能被 m 整除断言——5 个错误分支逐个精确断言。关联功能点: #46-#52。
9. **IVF-PQ batch_search / remove**: `batch_search()` 多查询批处理结果与逐个 search 一致；`remove()` 后搜索排除已删向量。关联功能点: #53、#54。
10. **set_engine 运行时切换状态一致性（P1）**: 插入若干向量后 `set_engine(IvfPq)` 切换引擎，验证已插入向量在新引擎下可见且无数据丢失；切换瞬间并发 search 不 panic。关联功能点: #89、#84。
11. **free_list 节点 ID 复用（P1）**: 连续 insert→remove→insert，验证被回收的 ID 被正确复用且不与现有节点冲突，无内存泄漏。关联功能点: #27。
12. **并发 HNSW 插入图一致性**: 多线程并发 insert 1000 向量后，`len()` 等于预期总数且 search 不 panic（检测图的并发修改竞态）。关联功能点: #12、#15。
13. **并发 search + remove 可见性隔离**: 一个线程持续 search，另一线程 remove 节点，验证 search 不会读到半删除状态或悬挂指针。关联功能点: #18、#23、#25。
14. **VectorStore::compact 与 find_near_duplicate 功能验证（P1）**: 插入含近似重复向量后调用 `find_near_duplicate()` 断言去重结果；`compact()` 后 `len()` 不变且 search 结果不变。关联功能点: #73、#74。
15. **search_bruteforce CPU 路径（P0）**: 无 GPU 环境下 `search_bruteforce()` 标量回退路径结果与 HNSW 暴力结果一致。关联功能点: #64、#8。
16. **VectorStore 持久化崩溃恢复**: save 写入一半被截断（模拟崩溃），`load_store()` 应返回错误而非加载半损坏数据；完整 save 后 reopen 数据完整。关联功能点: #136-#139。
17. **SIMD 标量路径结果等价性**: AVX2/FMA 路径与标量回退路径对同一对向量计算的 Cosine/L2 距离误差 < f32::EPSILON（确保 SIMD 优化不改变数值语义）。关联功能点: #6、#8。
18. **select_index_type 自适应选择策略**: 不同数据规模/维度下 `select_index_type()` 返回的索引类型符合预期阈值策略。关联功能点: #126。
