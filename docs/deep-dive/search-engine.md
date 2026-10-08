# 检索引擎深度解析

> 面向核心开发者，深入 PKS-DB 检索引擎的源码级实现细节。
> 涵盖 HNSW 向量检索、BM25 全文检索、RRF 混合融合、自适应分词和 DiskANN 大规模检索。

---

## 目录

- [HNSW 向量索引](#hnsw-向量索引)
  - [核心数据结构](#核心数据结构)
  - [向量插入与图构建](#向量插入与图构建)
  - [搜索与 Ada-ef](#搜索与-ada-ef)
  - [高级搜索变体](#高级搜索变体)
  - [PQ 压缩](#pq-压缩)
  - [图优化](#图优化)
- [BM25 全文检索](#bm25-全文检索)
  - [倒排索引](#倒排索引)
  - [评分公式](#评分公式)
  - [自适应中文分词](#自适应中文分词)
- [RRF 混合融合](#rrf-混合融合)
  - [融合算法](#融合算法)
  - [自适应模式选择](#自适应模式选择)
- [DiskANN 大规模检索](#diskann-大规模检索)

---

## HNSW 向量索引

HNSW（Hierarchical Navigable Small World）是 PKS-DB 的核心向量检索算法，基于 Malkov & Yashunin (TPAMI 2018) 的论文实现。

> 源码目录：[`crates/pks-vector/src/storage/vector/hnsw`](../../crates/pks-vector/src/storage/vector/hnsw/)

### 核心数据结构

定义在 [`types.rs`](../../crates/pks-vector/src/storage/vector/hnsw/types.rs)：

```rust
/// HNSW 图中的一个节点
pub(crate) struct HnswNode {
    pub(crate) id: VectorId,         // 外部向量 ID (u64)
    pub(crate) vector: Vec<f32>,     // 原始向量
    pub(crate) pq_code: Option<Vec<u8>>,  // PQ 压缩编码
    pub(crate) neighbors: Vec<Vec<NodeId>>, // 每层邻居列表
    pub(crate) level: usize,         // 节点所在最高层
}

/// HNSW 配置
pub struct HnswConfig {
    pub m: usize,              // 上层最大邻居数
    pub m0: usize,             // 底层最大邻居数
    pub ef_construction: usize,// 构建时 beam 宽度
    pub ef_search: usize,      // 搜索时 beam 宽度
    pub level_mult: f64,       // 层级分配乘数
    pub metric: DistanceMetric,// 距离度量
    pub dim: usize,            // 向量维度
    pub pq_m: usize,           // PQ 子空间数（0=不压缩）
}

/// HNSW 索引主结构
pub struct HnswIndex {
    pub(crate) nodes: Vec<Option<HnswNode>>,       // 节点数组（free_list 复用槽位）
    pub(crate) id_map: HashMap<VectorId, NodeId>,  // 外部 ID → 内部 ID
    pub(crate) entry_point: Option<NodeId>,         // 入口点
    pub(crate) max_level: usize,                    // 当前最高层
    pub(crate) config: HnswConfig,
    pub(crate) pq_codebooks: Option<Vec<Vec<Vec<f32>>>>, // PQ 码本
}
```

**默认配置**（`Default` 实现）：

| 参数 | 默认值 | 说明 |
|---|---|---|
| `m` | 16 | 上层每节点最大邻居数 |
| `m0` | 32 | 底层每节点最大邻居数 |
| `ef_construction` | 200 | 构建时搜索束宽 |
| `ef_search` | 100 | 搜索时搜索束宽 |
| `level_mult` | 1/ln(16) ≈ 0.36 | 指数层级分布 |
| `dim` | 128 | 向量维度 |

### 向量插入与图构建

插入算法实现在 [`insert.rs`](../../crates/pks-vector/src/storage/vector/hnsw/insert.rs)：

```rust
pub fn insert(&mut self, id: VectorId, vector: Vec<f32>) {
    let level = self.random_level();     // 随机层级分配
    let nid = self.alloc_node_id();      // 分配内部 ID（free_list 优先）
    let pq_code = self.encode_pq(&vector);
    let node = HnswNode {
        id, vector: vector.clone(), pq_code,
        neighbors: (0..=level).map(|_| Vec::new()).collect(),
        level,
    };
    self.nodes[nid as usize] = Some(node);
    self.id_map.insert(id, nid);

    let ep = match self.entry_point {
        Some(ep) => ep,
        None => { self.entry_point = Some(nid); self.max_level = level; return; }
    };

    // 从顶层向下贪心搜索最近邻入口
    let mut curr_ep = ep;
    for l in ((level + 1)..=self.max_level).rev() {
        if let Some(nearest) = self.greedy_closest(&vector, curr_ep, l) {
            curr_ep = nearest;
        }
    }

    // 从 min(level, max_level) 到第 0 层逐层建立邻居连接
    for l in (0..=level.min(self.max_level)).rev() {
        let candidates = self.search_layer(&vector, curr_ep, self.config.ef_construction, l);
        let max_conn = if l == 0 { self.config.m0 } else { self.config.m };
        let neighbors = self.select_neighbors_heuristic(&candidates, max_conn);
        // 双向链接
        self.link_neighbors(nid, &neighbors, l, max_conn);
        curr_ep = self.closest_from_heap(&candidates);
    }

    if level > self.max_level {
        self.entry_point = Some(nid);
        self.max_level = level;
    }
}
```

**随机层级分配**遵循指数分布：`level = floor(-ln(uniform(0,1)) × level_mult)`

```
Layer 3:     [N3]                        ← 稀疏，快速定位区域
              │
Layer 2:   [N3]──[N8]                    
              │      │
Layer 1: [N3]──[N8]──[N15]──[N22]       ← 中间层
           │     │      │       │
Layer 0: [N3]─[N5]─[N8]─[N11]─[N15]─[N22]─[N30]...  ← 全量节点，密连接
```

!!! info "Heuristic 邻居选择"
    `select_neighbors_heuristic` 实现了论文中的 Algorithm 4，不是简单选最近的 M 个邻居，而是选择**多样性好**的邻居：已选邻居与新候选之间的距离如果比新候选到查询点的距离更近，则被"遮挡"（pruned）。这保证了图的导航性，避免局部聚集。

### 搜索与 Ada-ef

标准搜索实现在 [`search.rs`](../../crates/pks-vector/src/storage/vector/hnsw/search.rs)，集成了 **Ada-ef 动态束宽**算法（SIGMOD 2026）：

```rust
pub fn compute_ada_ef(&self, query: &[f32], k: usize) -> usize {
    let base_ef = self.config.ef_search;
    // 采样 50 个节点计算距离分布
    let mut distances: Vec<f32> = /* sample & compute distances */;
    distances.sort_by(|a, b| a.partial_cmp(b).unwrap_or(Equal));

    // query_score = 最近邻距离 / 中位距离
    let nearest_dist = distances[0];
    let median_dist = distances[n / 2];
    let query_score = nearest_dist / median_dist;

    // 评分低 → 简单查询 → 小 ef；评分高 → 困难查询 → 大 ef
    let ada_ef = if query_score < 0.3 {
        (k * 2).max(base_ef / 4)      // 密集区域，小 ef 即可
    } else if query_score < 0.7 {
        base_ef                        // 正常查询
    } else {
        base_ef * 2                    // 稀疏区域，需大 ef
    };
    ada_ef.max(k)
}
```

搜索主流程：

```rust
pub fn search(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
    let ep = self.entry_point?;
    let ef = self.compute_ada_ef(query, k);     // 动态计算最优 ef
    let mut curr_ep = ep;
    // 上层贪心下降
    for l in (1..=self.max_level).rev() {
        if let Some(nearest) = self.greedy_closest(query, curr_ep, l) {
            curr_ep = nearest;
        }
    }
    // 底层 beam search
    let candidates = self.search_layer(query, curr_ep, ef.max(k), 0);
    candidates.iter()
        .filter_map(|dn| self.nodes[dn.node_id].as_ref().map(|n| (n.id, dn.dist)))
        .take(k)
        .collect()
}
```

!!! tip "Ada-ef 收益"
    分布感知的动态 ef 计算可将延迟降低 **4x**，召回率保持不变。密集区域自动缩减搜索范围，稀疏区域自动扩展。

### 高级搜索变体

PKS-DB 实现了 5 种高级搜索策略，适配不同场景：

| 变体 | 源文件 | 论文来源 | 适用场景 |
|---|---|---|---|
| **DABS** | [`search_adaptive.rs`](../../crates/pks-vector/src/storage/vector/hnsw/search_adaptive.rs) | NeurIPS 2025 | 距离自适应束搜索 |
| **NaviX** | [`search_navi.rs`](../../crates/pks-vector/src/storage/vector/hnsw/search_navi.rs) | VLDB 2025 | 极低选择率过滤搜索 |
| **MIPS** | [`search_mips.rs`](../../crates/pks-vector/src/storage/vector/hnsw/search_mips.rs) | SIGMOD 2026 | 内积搜索（非余弦） |
| **LEANN** | [`search_leann.rs`](../../crates/pks-vector/src/storage/vector/hnsw/search_leann.rs) | MLSys 2026 | 低存储模式 |
| **SHG** | [`search_shg.rs`](../../crates/pks-vector/src/storage/vector/hnsw/search_shg.rs) | VLDB 2025 | 快捷通道导航 |

**DABS**（距离自适应束搜索）根据候选距离分布动态调整束宽，无需手动调参，比固定 ef HNSW 召回率提升约 **5.4%**。

**NaviX** 分三档自适应选择策略：
- 选择率 < 0.1% → 暴力搜索（图遍历开销过大）
- 选择率 0.1%–5% → 过滤优先搜索
- 选择率 > 5% → 标准 FAVOR over-fetch

```rust
pub fn search_navi_x<F>(&self, query: &[f32], k: usize, filter: F) -> Vec<(VectorId, f32)>
where F: Fn(VectorId) -> bool {
    // 采样 256 个节点估算选择率
    let selectivity = passed as f32 / sample_size as f32;
    // 根据选择率选择策略
}
```

**MIPS** 解决内积不满足三角不等式的问题：利用 $|a \cdot b| \le \|a\| \times \|b\|$ 的上界进行剪枝，搜索时优先访问高范数向量的邻居。

**SHG** 在层间添加直连快捷通道（shortcuts），搜索时跳过中间层，减少 30-50% 的层间搜索开销。

**LEANN** 不存储原始向量，只存 PQ 压缩码。索引大小减少 **50x**，只在最终 rerank 阶段按需加载原始向量。

### PQ 压缩

PQ（Product Quantization）实现在 [`pq.rs`](../../crates/pks-vector/src/storage/vector/hnsw/pq.rs)，将向量压缩到极小内存：

```rust
pub fn enable_pq(&mut self, pq_m: usize) {
    // 128维 f32 = 512B → m 字节（m=8 时 8B，压缩 64x）
    let dim = self.config.dim;
    let sub_dim = dim / pq_m;
    // 每个子空间独立 k-means（256 中心）
    for sub in 0..pq_m {
        let codebook = kmeans(&sub_vectors, 256, 10);
        codebooks.push(codebook);
    }
    self.pq_codebooks = Some(codebooks);
    self.reencode_all_pq();
}
```

**压缩原理**：将 D 维向量切分为 m 个子向量，每个子向量量化到 256 个质心之一，最终用 m 字节表示整个向量。

| 配置 | 向量内存 | 压缩比 |
|---|---|---|
| 无 PQ（dim=128） | 512 B/vec | 1x |
| PQ m=8 | 8 B/vec | **64x** |
| PQ m=16 | 16 B/vec | **32x** |

**ADC（非对称距离计算）**：查询向量保持全精度，只对数据库侧的 PQ 码做查表距离计算。

### 图优化

实现在 [`optimize.rs`](../../crates/pks-vector/src/storage/vector/hnsw/optimize.rs)，包含两种后置优化策略：

**FastHNSW**（VLDB 2025）：RNG+NSWG 混合图构建策略 + 新剪枝策略。当邻居数超过 M 时，优先保留"双向连接"的邻居，移除单向悬空边。

**Revisiting PG Construction**（VLDB 2025, CUHK）：RNG 遮挡检测 + 双向连接优先，构建速度提升 **5.6x**。

---

## BM25 全文检索

BM25 是经典的概率检索模型。PKS-DB 实现了完整的倒排索引和 BM25 评分引擎。

> 源码目录：[`crates/pks-fulltext/src/bm25/`](../../crates/pks-fulltext/src/bm25/)（倒排索引/评分/RRF；混合检索 `HybridSearcher` 在 [`crates/pks-vector/src/storage/bm25/`](../../crates/pks-vector/src/storage/bm25/)）

### 倒排索引

核心数据结构定义在 [`bm25/index/types.rs`](../../crates/pks-fulltext/src/bm25/index/types.rs)：

```rust
pub(crate) struct Posting {
    pub(crate) doc_id: u64,
    pub(crate) tf: u32,          // 词频
}

pub(crate) struct IndexData {
    pub(crate) postings: HashMap<String, Vec<Posting>>,  // term → 倒排列表
    pub(crate) docs: HashMap<u64, DocStats>,              // 文档统计
    pub(crate) total_docs: u64,
    pub(crate) total_doc_len: u64,
    pub(crate) avg_doc_len: f64,                          // 平均文档长度
    pub(crate) params: Bm25Params,
    pub(crate) field_weights: HashMap<String, f32>,       // BM25F 字段权重
}

pub struct Bm25Params {
    pub k1: f32,       // 词频饱和度（默认 1.5）
    pub b: f32,        // 文档长度归一化（默认 0.75）
    pub delta: f32,    // BM25+ 的 delta（默认 1.0）
    pub variant: Bm25Variant, // Classic | BM25L | BM25Plus
}
```

支持三种 BM25 变体：

| 变体 | 特点 | 适用场景 |
|---|---|---|
| **Classic** (Okapi) | 标准 BM25 公式 | 通用 |
| **BM25L** | 先长度归一化 tf，再饱和 | 长文档差分 |
| **BM25+** | 低频匹配 boost | 短查询、低频词 |

### 评分公式

搜索实现在 [`bm25/index/search.rs`](../../crates/pks-fulltext/src/bm25/index/search.rs)。核心逻辑：对每个查询 token，查找倒排列表，计算 IDF 和文档级 BM25 分数后累加：

```rust
let idf = (((n - df + 0.5) / (df + 0.5) + 1.0).ln()) as f32;
let score = idf * (f * (k1 + 1.0)) as f32
    / (f + k1 * (1.0 - b + b * doc_len / avgdl)) as f32;
```

**BM25 公式**：

$$\text{score}(q, d) = \sum_{i} \text{IDF}(q_i) \times \frac{f(q_i, d) \times (k_1 + 1)}{f(q_i, d) + k_1 \times \left(1 - b + b \times \frac{|d|}{\text{avgdl}}\right)}$$

其中 IDF 使用 Robertson-Sparck Jones 形式：$\text{IDF}(q_i) = \ln\left(\frac{N - n(q_i) + 0.5}{n(q_i) + 0.5} + 1\right)$

### 自适应中文分词

分词器实现在 [`crates/pks-fulltext/src/tokenizer/adaptive.rs`](../../crates/pks-fulltext/src/tokenizer/adaptive.rs)，融合 AC 自动机 + 共现统计：

```rust
pub struct AdaptiveTokenizer {
    ac: AhoCorasick,       // AC 自动机（字典匹配）
    cooc: CooccurrenceEngine, // 共现统计引擎
    dirty: bool,           // fail 链是否需要重建
}
```

**自动词发现**：`feed_text()` 积累 bigram 共现统计 → `promote_to_dictionary()` 计算 PMI，超过阈值 `1e-4` 的高频 bigram 自动提升到 AC 自动机词典。分词时 CJK 段用 AC 最长匹配 + bigram 回退，未知 CJK 使用单字符 fallback。

---

## RRF 混合融合

RRF（Reciprocal Rank Fusion）是混合检索的 SOTA 融合方法。

> 源码：[`crates/pks-fulltext/src/bm25/rrf.rs`](../../crates/pks-fulltext/src/bm25/rrf.rs) 和 [`crates/pks-vector/src/storage/bm25/hybrid.rs`](../../crates/pks-vector/src/storage/bm25/hybrid.rs)

### 融合算法

```rust
pub struct RrfParams {
    pub k: u32,                // 平滑常数（默认 60）
    pub sparse_weight: f64,    // 稀疏（BM25）权重
    pub dense_weight: f64,     // 稠密（HNSW）权重
}

pub fn reciprocal_rank_fusion(
    sparse_results: &[(u64, f32)],
    dense_results: &[(u64, f32)],
    params: &RrfParams,
) -> Vec<(u64, f64)> {
    let mut scores: HashMap<u64, f64> = HashMap::new();
    for (rank, (id, _)) in sparse_results.iter().enumerate() {
        *scores.entry(*id).or_default() +=
            params.sparse_weight / (params.k as f64 + rank as f64 + 1.0);
    }
    for (rank, (id, _)) in dense_results.iter().enumerate() {
        *scores.entry(*id).or_default() +=
            params.dense_weight / (params.k as f64 + rank as f64 + 1.0);
    }
    // 按融合分数排序
}
```

**RRF 公式**：$\text{score}(d) = w_{\text{sparse}} \times \frac{1}{k + r_{\text{sparse}}(d)} + w_{\text{dense}} \times \frac{1}{k + r_{\text{dense}}(d)}$

!!! info "为什么用 RRF 而非加权分数融合"
    RRF 只依赖排名（rank），不依赖原始分数。BM25 分数和余弦相似度的量纲完全不同，直接加权融合需要复杂的分数归一化。RRF 通过倒数排名巧妙规避了这个问题，且 k=60 是经验最优值（Cormack et al., SIGIR 2009）。

`HybridSearcher`（[`hybrid.rs`](../../crates/pks-vector/src/storage/bm25/hybrid.rs)）统一了三个检索路径：

```rust
pub fn search_hybrid(&mut self, query_text: &str, query_vector: &[f32], k: usize)
    -> Vec<HybridResult>
{
    let sparse = self.bm25.search(query_text, k * 3);       // 过采样 3x
    let dense = self.search_vector(query_vector, k * 3);     // 过采样 3x
    let fused = reciprocal_rank_fusion(&sparse, &dense, &self.rrf_params);
    // 构建结果
}
```

!!! tip "3x 过采样"
    分别对 BM25 和 HNSW 检索 3×k 条结果再融合，以补偿融合过程中的信息损失。实验表明 3x 是精度和性能的最佳平衡点。

### 自适应模式选择

根据查询特征自动选择最优混合模式：

```rust
pub fn auto_select_mode(
    selectivity: f32,           // 估计的选择率
    query_has_keywords: bool,   // 是否包含关键词
    query_has_vector: bool,     // 是否包含向量
) -> HybridMode {
    match (query_has_keywords, query_has_vector) {
        (true, true) => {
            if selectivity < 0.3 { HybridMode::PostFilter }  // 先向量再过滤
            else { HybridMode::Fusion }                       // 独立检索+融合
        }
        (true, false) => HybridMode::PreFilter,   // 纯关键词
        (false, true) => HybridMode::PostFilter,  // 纯向量
        (false, false) => HybridMode::Fusion,     // 默认
    }
}
```

| 模式 | 流程 | 适用场景 |
|---|---|---|
| **PreFilter** | 先结构化过滤 → 再检索 | 纯关键词、高选择率 |
| **PostFilter** | 先检索 top-K → 再过滤 | 低选择率、纯向量 |
| **Fusion** | 独立检索 → RRF 融合 | 通用，最稳定 |

---

## DiskANN 大规模检索

DiskANN 面向数据量超出内存容量的场景，使用 Vamana 图 + PQ 压缩实现磁盘友好的 ANN 检索。

> 源码目录：[`src/storage/diskann/`](../../crates/pks-vector/src/storage/diskann/)

### Vamana 图

Vamana 图是 DiskANN 的核心数据结构，定义在 [`vamana/graph.rs`](../../crates/pks-vector/src/storage/diskann/vamana/graph.rs) 和 [`vamana/config.rs`](../../crates/pks-vector/src/storage/diskann/vamana/config.rs)：

```rust
pub struct VamanaConfig {
    pub max_degree: usize,   // 最大度数（默认 64）
    pub beam_width: usize,   // 搜索束宽（默认 4）
    pub alpha: f32,          // 边剪枝参数（默认 1.2）
    pub dim: usize,
}

pub struct VamanaGraph {
    pub(crate) nodes: Vec<VamanaNode>,       // 单层有向图
    pub(crate) entry_point: u32,             // 入口点（medoid）
    pub(crate) pq_codec: PqCodec,            // PQ 编解码器
}

pub struct VamanaNode {
    pub id: u64,
    pub pq_code: Vec<u8>,        // PQ 压缩向量（磁盘存储）
    pub neighbors: Vec<u32>,
}
```

**图构建流程**：训练 PQ 码本 → 编码所有向量 → 随机初始化邻居 → alpha 参数优化边 → 选择 medoid 作为入口点。

!!! info "alpha 参数的作用"
    `alpha > 1` 时，Vamana 图允许添加比纯最近邻更远的边，从而提高图的连通性（recall）。`alpha = 1` 退化为标准 RNG 图，`alpha = 1.2` 是推荐值。

**内存 vs 磁盘模式**（[`index.rs`](../../crates/pks-vector/src/storage/diskann/index.rs)）：

```rust
pub struct DiskAnnIndex {
    graph: VamanaGraph,
    vectors: HashMap<u64, Vec<f32>>,     // 原始向量（磁盘模式下为空）
    keep_vectors_in_memory: bool,
}
```

- **内存模式**（`new_in_memory`）：原始向量保留在内存，PQ 用于加速粗筛，精排用原始向量
- **磁盘模式**（`new_disk`）：只保留 PQ 压缩码和图结构，精排时从磁盘按需加载

`search_and_rerank` 两阶段流程：

1. **粗筛**：用 PQ 近似距离在 Vamana 图上搜索，获取 top-L 候选
2. **精排**：用原始向量重计算精确距离，返回 top-K

---

## 检索引擎架构总览

PKS-DB 检索引擎的设计哲学：

- **稀疏检索（BM25）**：保证精确关键词匹配，自适应分词处理中文
- **稠密检索（HNSW）**：保证语义理解，Ada-ef 动态调参 + 多种高级变体
- **RRF 融合**：倒数排名融合实现两者互补，3x 过采样补偿损失
- **自适应路由**：根据选择率自动选择 PreFilter / PostFilter / Fusion
- **大规模降级**：数据超出内存时切换到 DiskANN 的 Vamana 图 + PQ 压缩
