# 顶会论文实现详解

> 面向研究者和高级开发者。本文档系统梳理 PKS-DB 中实现的 13 篇顶会论文，每篇按"论文出处 → 核心思想 → 源码位置 → 实现细节 → 效果"展开，并附可点击源码链接与关键代码片段。

---

## 目录

- [论文总览](#论文总览)
- [1. HNSW — 层次可导航小世界图](#1-hnsw--层次可导航小世界图)
- [2. RRF — 倒数排名融合](#2-rrf--倒数排名融合)
- [3. TurboQuant — 数据无关量化](#3-turboquant--数据无关量化)
- [4. GNN-RAG — 图神经检索](#4-gnn-rag--图神经检索)
- [5. HIRE — 混合学习索引](#5-hire--混合学习索引)
- [6. Self-Designing Index — 自设计数据结构](#6-self-designing-index--自设计数据结构)
- [7. Ensemble Learned Bloom Filter — 乐观布隆过滤器](#7-ensemble-learned-bloom-filter--乐观布隆过滤器)
- [8. Lethe — 可塑性持续学习](#8-lethe--可塑性持续学习)
- [9. DiskANN — 磁盘向量索引](#9-diskann--磁盘向量索引)
- [10. Generative Agents — 生成式智能体记忆](#10-generative-agents--生成式智能体记忆)
- [11. MemGPT — LLM 即操作系统](#11-memgpt--llm-即操作系统)
- [12. CRDT Framework — 无冲突复制](#12-crdt-framework--无冲突复制)
- [13. GustANN — GPU+SSD 协同搜索](#13-gustann--gpussd-协同搜索)

---

## 论文总览

| # | 论文 | 会议/年份 | 源码位置 | 核心贡献 |
|---|------|-----------|----------|----------|
| 1 | HNSW | TPAMI 2018 | [`vector/hnsw/`](../../crates/pks-vector/src/storage/vector/hnsw/) | 近似最近邻搜索 |
| 2 | RRF | SIGIR 2009 | [`bm25/rrf.rs`](../../crates/pks-fulltext/src/bm25/rrf.rs) | 混合检索融合 |
| 3 | TurboQuant | ICLR 2026 | [`vector/turbo_quant/`](../../crates/pks-vector/src/storage/vector/turbo_quant/) | 3-bit 数据无关量化 |
| 4 | GNN-RAG | ACL Findings 2025 | [`vector/graph_gnn_rag/`](../../crates/pks-vector/src/storage/vector/graph_gnn_rag/) | 图神经多跳推理 |
| 5 | HIRE | SIGMOD 2026 | [`learned_index_pla/hire.rs`](../../crates/pks-learned-index/src/storage/learned_index_pla/hire.rs) | 混合学习索引 |
| 6 | Self-Designing | SIGMOD 2026 | [`learned_index_pla/self_designing.rs`](../../crates/pks-learned-index/src/storage/learned_index_pla/self_designing.rs) | 自动索引选择 |
| 7 | Ensemble LBF | ICML 2025 | [`vector/ensemble_bloom/bloom.rs`](../../crates/pks-vector/src/storage/vector/ensemble_bloom/bloom.rs) | 学习型布隆过滤器 |
| 8 | Lethe | KDD 2026 | [`vector/ensemble_bloom/learner.rs`](../../crates/pks-vector/src/storage/vector/ensemble_bloom/learner.rs) | 持续学习防遗忘 |
| 9 | DiskANN | — | [`diskann/`](../../crates/pks-vector/src/storage/diskann/) | 十亿级磁盘 ANN |
| 10 | Generative Agents | UIST 2023 | [`agent_memory.rs`](../../crates/pks-ai/src/agent_memory.rs) | 记忆衰减与检索 |
| 11 | MemGPT | ICLR 2024 | [`agent_memory.rs`](../../crates/pks-ai/src/agent_memory.rs) | 分级 LLM 记忆 |
| 12 | CRDT Framework | ICLP 2026 | [`crdt.rs`](../../crates/pks-bitcask/src/crdt.rs) | 无冲突多副本 |
| 13 | GustANN | SIGMOD 2025 | [`gpu/`](../../crates/pks-gpu/src/) | GPU+SSD 向量搜索 |

---

## 1. HNSW — 层次可导航小世界图

**论文**: Malkov & Yashunin, *"Efficient and robust approximate nearest neighbor search using Hierarchical Navigable Small World graphs"*, **TPAMI 2018**

**源码**: [`hnsw/`](../../crates/pks-vector/src/storage/vector/hnsw/)

### 核心思想

多层图结构：上层稀疏（用于快速导航）、下层密集（用于精确搜索）。插入时从顶层逐层向下找最近邻，每层贪心搜索；查询时同理从入口点逐层下降，底层做 beam search。

### 实现细节

模块拆分（见 [`mod.rs`](../../crates/pks-vector/src/storage/vector/hnsw/mod.rs)）：

| 模块 | 功能 |
|------|------|
| `types.rs` | `HnswConfig`（M、ef_construction、ef_search）、`HnswIndex` |
| `insert.rs` | 向量插入、删除、快照 |
| `search.rs` | 标准搜索 + FAVOR 过滤搜索 |
| `search_adaptive.rs` | DABS 距离自适应束搜索 |
| `optimize.rs` | FastHNSW 和 Revisiting PG 优化 |

采用 **Heuristic neighbor selection（Algorithm 4）** 提升邻居多样性，避免聚类坍缩。

### 配置参数

| 参数 | 含义 | 典型值 |
|------|------|--------|
| `M` | 每层最大邻居数 | 16 |
| `ef_construction` | 建图时搜索宽度 | 200 |
| `ef_search` | 查询时搜索宽度 | 50 |

!!! note "纯 Rust 自研"
    PKS-DB 的 HNSW 为纯 Rust 自研实现，无外部 C++ 依赖，嵌入式友好。

---

## 2. RRF — 倒数排名融合

**论文**: Cormack et al., *"Reciprocal Rank Fusion outperforms Condorcet and individual Rank Learning Methods"*, **SIGIR 2009**

**源码**: [`crates/pks-fulltext/src/bm25/rrf.rs`](../../crates/pks-fulltext/src/bm25/rrf.rs)

### 核心思想

无需分数归一化，直接用排名的倒数加权融合多路检索结果。公式：

```
score(d) = w_sparse × Σ 1/(k + rank_sparse(d))
         + w_dense  × Σ 1/(k + rank_dense(d))
```

其中 `k = 60`（经验值）。

### 实现细节

```rust
pub fn reciprocal_rank_fusion(
    sparse_results: &[(u64, f32)],   // BM25 结果
    dense_results: &[(u64, f32)],    // HNSW 结果
    params: &RrfParams,
) -> Vec<(u64, f64)> {
    for (rank, (id, _)) in sparse_results.iter().enumerate() {
        *scores.entry(*id).or_default() +=
            params.sparse_weight / (params.k as f64 + rank as f64 + 1.0);
    }
    // dense 同理
}
```

### 自适应混合路由

`auto_select_mode` 根据选择性（selectivity）和查询特征自动选择模式：

| 条件 | 模式 | 说明 |
|------|------|------|
| 关键词+向量，选择性高 | `Fusion` | RRF 融合最稳定 |
| 关键词+向量，选择性低 | `PostFilter` | 先向量搜索再过滤 |
| 纯关键词 | `PreFilter` | 先结构化过滤 |
| 纯向量 | `PostFilter` | 先向量搜索 |

---

## 3. TurboQuant — 数据无关量化

**论文**: *"TurboQuant: Data-Independent Quantization for Ultra-Fast Vector Search"*, **ICLR 2026 (Google)**

**源码**: [`turbo_quant/`](../../crates/pks-vector/src/storage/vector/turbo_quant/)

### 核心思想

通过随机旋转向量使其分布均匀化，再做 3-bit 量化。**数据无关**：无需训练，直接可用。

### 实现细节（[`quantizer.rs`](../../crates/pks-vector/src/storage/vector/turbo_quant/quantizer.rs)）

四步流程：

```rust
pub fn quantize(&self, vector: &[f32]) -> (Vec<u8>, f32) {
    // 1. 分离范数
    let norm = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
    // 2. 归一化
    let normalized: Vec<f32> = vector.iter().map(|x| x / norm).collect();
    // 3. 随机旋转（Johnson-Lindenstrauss 变换）
    let rotated = Self::apply_rotation(&self.rotation_matrix, &normalized);
    // 4. 3-bit 标量量化
    let codes: Vec<u8> = rotated.iter().map(|&v| self.quantize_scalar(v)).collect();
    (codes, norm)
}
```

| 步骤 | 技术 |
|------|------|
| 随机旋转 | Johnson-Lindenstrauss 变换，均匀化分布 |
| 范数分离 | 范数高精度单独存储 |
| 3-bit 量化 | 8 级码本 `[-1, ..., +1]` |

### 效果

压缩率计算：原始 `dim × 4 bytes` → 压缩后 `dim × 3/8 + 4 bytes`，典型 128 维向量约 **8.5x 压缩**。

---

## 4. GNN-RAG — 图神经检索

**论文**: *"GNN-RAG: Graph Neural Retrieval for Logical Reasoning"*, **ACL Findings 2025 (UMN)**

**源码**: [`graph_gnn_rag/`](../../crates/pks-vector/src/storage/vector/graph_gnn_rag/)

### 核心思想

用 GNN（图神经网络）消息传递学习节点重要性，查询时只检索高重要性节点，多跳推理 F1 提升 8.9–15.5%。

### 实现细节（[`retriever.rs`](../../crates/pks-vector/src/storage/vector/graph_gnn_rag/retriever.rs)）

GNN 消息传递层：

```rust
pub fn forward(&self, node_embeddings: &mut HashMap<u64, Vec<f32>>, edges: &[GraphEdge]) {
    for edge in edges {
        // 消息 = source_embedding × weight × edge_weight
        let msg: Vec<f32> = source_emb.iter()
            .map(|&v| v * self.weight * edge.weight).collect();
        // 聚合到 target
        *entry += msg;
    }
    // 更新 = self_weight × old + neighbor_weight × msg，再归一化
    *e = *e * self.self_weight + m;
}
```

重要性评分结合嵌入范数与节点度数：

```rust
let importance = norm * degree.ln_1p();
```

检索时 `similarity × importance` 联合排序。模块还包含 [`differentiable.rs`](../../crates/pks-vector/src/storage/vector/graph_gnn_rag/differentiable.rs)（可微检索器）和 `digra.rs`（动态图索引）。

---

## 5. HIRE — 混合学习索引

**论文**: *"HIRE: Hybrid Index for Range and Equality queries"*, **SIGMOD 2026**

**源码**: [`crates/pks-learned-index/src/storage/learned_index_pla/hire.rs`](../../crates/pks-learned-index/src/storage/learned_index_pla/hire.rs)

### 核心思想

学习索引（PLA）处理常见查询极快，但极端情况误差大。HIRE 用"PLA 预测 + 误差检测 + 二分保底"的混合路由，兼顾速度与尾延迟。

### 实现细节

```rust
pub fn lookup(&mut self, key: f64, keys: &[f64]) -> (usize, bool) {
    let (predicted_pos, error) = self.learned_layer.predict(key);
    if error.abs() <= self.error_threshold {
        return (predicted_pos, true);  // 学习索引路径
    }
    // 误差过大 → 降级到二分搜索
    self.fallback_count += 1;
    self.check_recalibration();
    (Self::binary_search(keys, key), false)
}
```

| 机制 | 说明 |
|------|------|
| 自适应路由 | 误差在阈值内走学习路径，否则二分保底 |
| 非阻塞再校准 | 降级率超过 10% 时标记 `needs_recalibration`，后台重训练 |
| 统计追踪 | `stats()` 返回（总查询、降级次数、降级率） |

!!! tip "效果"
    混合工作负载吞吐提升 **41.7x**，同时控制尾延迟（二分保底兜底）。

---

## 6. Self-Designing Index — 自设计数据结构

**论文**: *"Self-Designing Data Structures"*, **SIGMOD 2026 (NUS)**

**源码**: [`crates/pks-learned-index/src/storage/learned_index_pla/self_designing.rs`](../../crates/pks-learned-index/src/storage/learned_index_pla/self_designing.rs)

### 核心思想

自动搜索最优索引结构，无需人工指定。用少量样本评估每种候选的预测误差和内存开销，选择综合最优。

### 实现细节

四种候选索引：PLA、LIPP、Linear、BinarySearch。评分公式 `score = avg_error × 10 + memory × 0.001`：

```rust
pub fn auto_train(&mut self, keys: &[f64], positions: &[u64]) {
    // 评估每种候选的误差和内存
    results.push(IndexEvalResult { index_type: Pla, avg_error, memory_bytes, score });
    // ...
    // 选择得分最低的（误差+内存综合最优）
    results.sort_by(|a, b| a.score.partial_cmp(&b.score));
    self.selected = results[0].index_type;
}
```

| 数据分布 | 自动选择 |
|----------|----------|
| 近似线性 | Linear（仅 16 bytes） |
| 分段线性 | PLA |
| 复杂分布 | LIPP 或 BinarySearch |

---

## 7. Ensemble Learned Bloom Filter — 乐观布隆过滤器

**论文**: *"Optimistic Bloom Filters with Learned Components"*, **ICML 2025**

**源码**: [`crates/pks-vector/src/storage/vector/ensemble_bloom/bloom.rs`](../../crates/pks-vector/src/storage/vector/ensemble_bloom/bloom.rs)

### 核心思想

传统布隆过滤器 + 学习模型双层架构：学习模型过滤大部分负例，布隆过滤器处理边界情况，整体 FPR（假阳率）更低。

### 模块结构

| 模块 | 功能 |
|------|------|
| [`bloom.rs`](../../crates/pks-vector/src/storage/vector/ensemble_bloom/bloom.rs) | 传统布隆过滤器层 + EnsembleLearnedBloomFilter 编排 |
| [`learner.rs`](../../crates/pks-vector/src/storage/vector/ensemble_bloom/learner.rs) | Lethe 持续学习模型层 |
| [`mod.rs`](../../crates/pks-vector/src/storage/vector/ensemble_bloom/mod.rs) | 模块导出 |

---

## 8. Lethe — 可塑性持续学习

**论文**: *"Lethe: Plasticity-Aware Continual Learning"*, **KDD 2026**

**源码**: [`crates/pks-vector/src/storage/vector/ensemble_bloom/learner.rs`](../../crates/pks-vector/src/storage/vector/ensemble_bloom/learner.rs)

### 核心思想

在线持续学习时，旧知识不被新知识覆盖（防灾难性遗忘）。通过知识单元保护机制，高重要性的旧知识优先保留。

### 实现细节

```rust
pub fn learn_task(&mut self, task_id: &str, features: &[f32], target: f32) {
    // 已有任务：梯度更新 + 重要性提升
    unit.importance = (unit.access_count as f32).ln().max(0.1);
    // 新任务 + 知识库已满：
    if self.knowledge_units.len() < self.max_units {
        self.knowledge_units.push(new_unit);
    } else {
        // 1. 找低重要性单元（< plasticity_threshold）
        // 2. 知识蒸馏：new = new × (1-distill) + old × distill
        // 3. 若无低重要性单元，淘汰 LRU
    }
}
```

| 机制 | 说明 |
|------|------|
| 知识单元保护 | `importance ≥ plasticity_threshold` 的单元不可覆盖 |
| 知识蒸馏 | 替换时 `new_weight = new × (1-distill) + old × distill` |
| LRU 兜底 | 无低重要性单元时淘汰最久未访问的 |

---

## 9. DiskANN — 磁盘向量索引

**源码**: [`diskann/`](../../crates/pks-vector/src/storage/diskann/)

### 核心思想

支持十亿级 ANN 检索的磁盘驻定向量索引。Vamana 图适配磁盘访问模式，PQ 压缩使 PQ 编码驻留内存、原始向量留在磁盘。

### 实现细节

| 模块 | 功能 |
|------|------|
| [`vamana/`](../../crates/pks-vector/src/storage/diskann/vamana/) | Vamana 图构建（alpha 剪枝参数控制图质量） |
| [`pq/`](../../crates/pks-vector/src/storage/diskann/pq/) | PQ 压缩（32:1 压缩比，K-Means 训练码本） |
| [`index.rs`](../../crates/pks-vector/src/storage/diskann/index.rs) | 自适应索引选择 + DiskAnnIndex |

### 自适应索引选择

```rust
pub enum VectorIndexType {
    BruteForce,  // <10K：暴力搜索最快
    Hnsw,        // 10K-1M：HNSW 内存索引
    DiskAnn,     // >1M：DiskANN 磁盘索引
}
```

非对称距离估算：查询不压缩，通过 PQ 编码查表（ADC）计算近似距离。

---

## 10. Generative Agents — 生成式智能体记忆

**论文**: Park et al., *"Generative Agents: Interactive Simulacra of Human Behavior"*, **UIST 2023**

**源码**: [`agent_memory.rs`](../../crates/pks-ai/src/agent_memory.rs)

### 核心思想

记忆的 `importance = recency × frequency × relevance` 三因子检索，加上时间衰减机制。

### 实现细节

PKS-DB 简化为频率驱动的版本：

```rust
/// importance = base × (1 + access_count × 0.1)，上限 1.0
pub fn calculate_importance(access_count: u32, base: f32) -> f32 {
    (base * (1.0 + access_count as f32 * 0.1)).min(1.0)
}
```

每次召回时 `access_count` 递增，重要性随之提升——被频繁访问的记忆更容易被再次召回。

---

## 11. MemGPT — LLM 即操作系统

**论文**: Packer et al., *"MemGPT: Towards LLMs as Operating Systems"*, **ICLR 2024**

**源码**: [`agent_memory.rs`](../../crates/pks-ai/src/agent_memory.rs)

### 核心思想

将 LLM 上下文窗口视为"主存"，外部数据库视为"磁盘"的分级记忆管理。短期记忆 = 主存（快速但容量有限），长期记忆 = 磁盘（持久但需显式加载）。

### 实现细节

PKS-DB 的 `MemoryType` 枚举对应 MemGPT 的两级模型：

| MemGPT 层级 | PKS-DB 类型 | 特征 |
|-------------|-------------|------|
| Main Context | `ShortTerm` | 会话级、TTL 自动过期、内存驻留 |
| External Storage | `LongTerm` | 持久化、BM25+Vector 索引、磁盘存储 |

---

## 12. CRDT Framework — 无冲突复制

**论文**: *"A Datalog Framework for CRDTs"*, **ICLP 2026**（arXiv:2605.31569）

**源码**: [`crdt.rs`](../../crates/pks-bitcask/src/crdt.rs)

### 核心思想

用 Datalog 声明式框架统一定义和组合 CRDT，为多 AI Agent 共享状态提供无冲突复制。

### 实现细节

三种 CRDT 类型 + 向量时钟：

| 类型 | 合并语义 | 代码 |
|------|----------|------|
| **G-Counter** | 各副本取 max | `pub fn merge(&mut self, other) { *entry = (*entry).max(*count) }` |
| **LWW-Register** | 时间戳裁决 | `if other.timestamp > self.timestamp { ... }` |
| **OR-Set** | 墓碑优先 | 先合并 tombstones，再保留非墓碑 tag |

向量时钟的因果判断：

```rust
pub fn happens_before(&self, other: &VectorClock) -> bool {
    // self ≤ other（所有分量）且至少一个严格小于
}
```

---

## 13. GustANN — GPU+SSD 协同搜索

**论文**: *"GustANN"*, **SIGMOD 2025 (清华)**

**源码**: [`gpu/`](../../crates/pks-gpu/src/)

### 核心思想

GPU 加速向量搜索，SSD 驻留数据 + GPU 缓存的协同调度。使用 Vulkan Compute Shader，信创合规（无 CUDA 依赖，支持国产 GPU）。

### 实现细节

技术选型：**ash**（Khronos 官方 Rust Vulkan 绑定）+ Vulkan Compute Shader。

| 模块 | 功能 |
|------|------|
| [`gpu/context/`](../../crates/pks-gpu/src/gpu/context/) | Vulkan 设备初始化 + Compute Pipeline |
| [`distance_gpu.rs`](../../crates/pks-gpu/src/gpu/distance_gpu.rs) | GPU 并行距离计算 |
| [`reduce_gpu.rs`](../../crates/pks-gpu/src/gpu/reduce_gpu.rs) | GPU Top-K 选择 |
| [`executor.rs`](../../crates/pks-gpu/src/gpu/executor.rs) | GpuExecutorRouter（GPU/CPU 自适应切换） |
| [`gpu_threshold_rl.rs`](../../crates/pks-gpu/src/gpu/gpu_threshold_rl.rs) | GPU 启用阈值（向量数/批大小自动判断） |

自适应阈值切换：数据量超过阈值自动走 GPU，否则走 CPU，避免小查询的 GPU 启动开销。

!!! note "信创合规"
    纯 Rust 实现，无 CUDA 依赖，支持国产 GPU（摩尔线程、景嘉微）。Shader 文件位于 [`shaders/`](../../shaders/)。
