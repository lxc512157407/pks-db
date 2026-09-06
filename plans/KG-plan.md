# KG（知识图谱）统一重构计划：从"散装四模块"到"单存储多能力"

> **状态**：✅ **已落地（2026-09-06 全量验证回填：原"调研完成待落地"标记过期）**——以 `crates/pks-graph` crate 形态实现，且超出本文方案：graph_store（CSR + Cypher 解析器 5 文件 + pattern_engine + persist）/ kg_reasoner（manager/reasoning/query/batch/graph 5 文件）/ graph_rag / graph_stream 四模块整域；对照本文"散装四模块"目标已收敛并超额
> **优先级**：P2（偿还技术债，收敛"六边形战士"的图/KG 角）
> **依赖**：建议先完成 R-Tree（避免两条线同时改大模块）
> **目标**：把散落在 4 个模块、3 套数据结构、4 个执行器入口的 KG 能力，收敛为「一个统一图存储 + N 个上层能力」的架构

---

## 0. 摘要（TL;DR）

**现状**：PKS-DB 的 KG 相关能力散落在 4 个模块，代码量巨大，但它们之间几乎没有协作：
- `entity/graph.rs`（RelationGraph）：表级外键关系图（健康，不用动）
- `storage/kg_reasoner/`（KnowledgeGraph）：三元组 + 倒排 + 规则推理（图能力弱）
- `storage/graph_stream/`（GraphStreamIndex）：图流摘要（定位尴尬）
- `storage/graph_rag/`（GraphRagEngine）：7 个子模块，最丰满也最危险

**核心问题**：同一份"实体关系"数据存在 3 份拷贝（KnowledgeGraph 一份、GraphRagEngine 自己重建一份、GraphStreamIndex 一份），数据冗余、更新不同步、维护成本翻三倍。

**目标**：引入统一的 `GraphStore`（CSR 压缩邻接表），让所有上层能力（推理/RAG/流摘要）共享同一份图数据，并补齐真正的图遍历能力（K-hop、最短路径、Cypher 子集）。

**关键原则**：**渐进式重构，不推倒重来**。每个阶段都保持系统可运行，每个模块的迁移都独立可验证。

---

## 1. 现状诊断

### 1.1 四个模块的定位与问题

#### 模块 1：`RelationGraph`（表级关系）—— ✅ 健康

**位置**：[entity/graph.rs](file:///f:/datachain/pks-db/src/entity/graph.rs)

```
职责：表 A.field → 表 B.field 的外键关系（邻接表）
用途：SQL JOIN 规划（BFS 找连接路径，V=5-50 → <1μs）
状态：Full，职责清晰
```

**判断**：这不是知识图谱，是 schema 级的关系图。**保持现状，不动。** 它和 KG 重构无关。

#### 模块 2：`KnowledgeGraph`（三元组推理）—— 🟡 图能力弱

**位置**：[storage/kg_reasoner/](file:///f:/datachain/pks-db/src/storage/kg_reasoner)

```rust
pub struct KnowledgeGraph {
    triples: HashSet<Triple>,                    // 全量三元组
    subject_index: HashMap<String, HashSet<Triple>>,   // S 倒排
    predicate_index: HashMap<String, HashSet<Triple>>, // P 倒排
    object_index: HashMap<String, HashSet<Triple>>,    // O 倒排
    rules: Vec<InferenceRule>,                   // IF-THEN 规则
    derived: HashSet<Triple>,                    // 派生缓存
}
```

**本质**：三个 HashMap 倒排 + 规则引擎。**这是"会推理的 RDF 三元组库"，不是图数据库。**

**缺失的图能力**：
| 缺失项 | 影响 | 对标 |
|--------|------|------|
| 无图遍历原语 | PathQuery 靠遍历 HashSet 线性扫，百万节点多跳退化 O(N) | Neo4j CSR |
| 无图结构索引 | 邻居查找全靠 HashMap→HashSet | CSR / 邻接矩阵 |
| 多跳性能差 | TransitiveClosure 深度 >3 爆炸 | K-hop O(degree) |
| 无图查询语言 | 只能用 DSQP JSON 算子 | Cypher / GQL 子集 |

#### 模块 3：`GraphStreamIndex`（图流摘要）—— 🟡 定位尴尬

**位置**：[storage/graph_stream/](file:///f:/datachain/pks-db/src/storage/graph_stream)

```
职责：动态边流 (src, dst, weight) 的高频入边 + 度数查询（HourglassSketch）
基础：ICDE 2025 论文
本质：图流摘要（近似），类似 Count-Min Sketch 之于精确计数
```

**问题**：它是 KG 的"加速层"，但底层的 KG 本身还没有高效的图遍历。**"给没有发动机的车装了涡轮"。**

#### 模块 4：`GraphRagEngine`（GraphRAG 融合）—— 🟡 最丰满也最危险

**位置**：[storage/graph_rag/](file:///f:/datachain/pks-db/src/storage/graph_rag)

7 个子模块：
```
extractor  — 实体抽取（共现窗口 + 模式匹配）
ripple     — 语义涟漪搜索（BFS 扩散 + 热点加成）
community  — 社区发现（简化 Louvain）
rerank     — 图感知重排序（社区 + 连接度 + 路径验证）
gnn_search — GNN 增强搜索（GNN-RAG + D-RAG + DIGRA）
engine     — 统一编排
```

**核心问题**：`GraphRagEngine` **自己重建了一份图**（extractor 抽取 → 临时图 → 查询），没有复用 `KnowledgeGraph` 的三元组。这意味着同一份"实体关系"数据可能存在 **3 份拷贝**。

### 1.2 问题汇总

| # | 问题 | 严重度 | 证据 |
|---|------|--------|------|
| P1 | 数据冗余：同一份图存 3 份 | 高 | KnowledgeGraph + GraphRagEngine + GraphStreamIndex 各自维护图结构 |
| P2 | 更新不同步 | 高 | 一处加边，另两处不感知 |
| P3 | 缺图遍历能力 | 高 | 无 CSR，邻居查找靠 HashMap 线性扫 |
| P4 | 执行路径分裂 | 中 | 4 个执行器入口（graph_ops/kg_ops/graph_rag/graph_stream） |
| P5 | GraphStream 定位错位 | 中 | 加速层跑在弱底座上 |
| P6 | 无图查询语言 | 中 | 无 Cypher/GQL 子集 |

### 1.3 数据流现状（混乱）

```
用户查询 "找张三的所有合作者"
    │
    ├─ 走 KgManager.query()       → KnowledgeGraph 倒排 (线性扫)
    ├─ 走 GraphRagEngine.search()  → 自己的临时图 (BFS)
    └─ 走 GraphStreamIndex         → 近似度数 (摘要)

三套数据、三套索引、三套执行路径
但它们描述的是"同一张图"的三个视图
```

---

## 2. 目标架构

### 2.1 核心思想：「一个图存储 + N 个上层能力」

```
┌──────────────────────────────────────────────────────────┐
│                  统一图存储层（GraphStore）                │
│  ┌────────────────────────────────────────────────────┐  │
│  │  CSR 压缩邻接表（千万节点级图遍历 O(degree)）        │  │
│  │  节点/边属性列存（复用 TypedColumn）                 │  │
│  │  顶点 ID ↔ rowid 映射（和主存打通）                  │  │
│  └────────────────────────────────────────────────────┘  │
│                            ▲                              │
│            ┌───────────────┼───────────────┐              │
│            │               │               │              │
│  ┌─────────┴────┐  ┌───────┴───────┐  ┌────┴─────────┐    │
│  │  查询层       │  │  摘要层        │  │  智能层       │    │
│  │  GraphQuery   │  │  GraphStream   │  │  GraphRAG    │    │
│  │  - K-hop      │  │  (现有保留     │  │  (现有简化   │    │
│  │  - 最短路径   │  │   作为加速)    │  │   复用Store) │    │
│  │  - Cypher子集 │  │                │  │              │    │
│  │  - PageRank   │  │                │  │              │    │
│  └──────────────┘  └───────────────┘  └──────────────┘    │
│                            ▲                              │
│                   ┌────────┴────────┐                     │
│                   │  推理层          │                     │
│                   │  KgReasoner      │                     │
│                   │  (现有简化       │                     │
│                   │   复用 Store)    │                     │
│                   └─────────────────┘                     │
└──────────────────────────────────────────────────────────┘
```

### 2.2 和 R-Tree 的同构性

| R-Tree 计划 | KG 计划 |
|-------------|---------|
| 一个 `IndexPlugin` trait + N 个索引实现 | 一个 `GraphStore` + N 个上层能力 |
| 散装 HashMap → 统一插件入口 | 散装图结构 → 统一图存储 |
| 每加一种索引不改 executor | 每加一种图能力不改 GraphStore |

**这是同一种收敛思路**：把散装的东西收敛成"一个底座 + N 个上层"。

---

## 3. GraphStore 核心设计

### 3.1 为什么选 CSR（Compressed Sparse Row）

| 数据结构 | 邻居查找 | 内存 | 遍历友好度 | 适用 |
|----------|---------|------|-----------|------|
| HashMap 邻接表 | O(1) | 高（hash 开销） | 差（cache 不友好） | 动态图（当前） |
| **CSR** | **O(1)** | **极低** | **极佳**（连续内存） | **静态/半静态图** |
| 邻接矩阵 | O(V) | O(V²) | 中 | 稠密图 |
| PMA | O(log N) | 低 | 好 | 全动态图 |

**结论**：CSR 是图数据库标配（Neo4j/LightGraph/BlazeGraph 都用变体）。PKS-DB 的图是"批量导入 + 增量更新"为主，CSR + 增量 delta 区是最佳选择。

### 3.2 GraphStore 结构（`src/storage/graph_store/`）

```
src/storage/graph_store/
├── mod.rs              # 模块声明
├── csr.rs              # CSR 压缩邻接表核心
├── types.rs            # GraphStore / Vertex / Edge 类型
├── query.rs            # 图查询引擎（K-hop / 最短路径 / 模式匹配）
├── persist.rs          # 持久化 .pksg
└── tests.rs            # 单元测试
```

```rust
use crate::storage::columnar_store::TypedColumn;

/// 顶点 ID（内部连续编号，和 rowid 双向映射）
pub type VertexId = u64;
/// 边 ID
pub type EdgeId = u64;

/// CSR 邻接表
/// 内存布局：node_offsets[i]..node_offsets[i+1] 是节点 i 的邻居在 neighbors[] 里的区间
pub struct CsrAdjacency {
    /// 长度 V+1，node_offsets[i] = 节点 i 的邻居在 neighbors 里的起始下标
    pub(crate) node_offsets: Vec<u64>,
    /// 所有邻居边紧凑排列（连续内存，cache 友好）
    pub(crate) neighbors: Vec<EdgeTarget>,
    /// 当前是否只读（true=CSR 冻结，新增走 delta）
    pub(crate) frozen: bool,
    /// Delta 增量区（CSR 冻结后的新增边）
    pub(crate) delta_out: HashMap<VertexId, Vec<EdgeTarget>>,
    pub(crate) delta_in: HashMap<VertexId, Vec<EdgeTarget>>,
}

/// 边目标
#[derive(Clone, Copy, Debug)]
pub struct EdgeTarget {
    pub dst: VertexId,
    pub edge_id: EdgeId,    // 关联到边属性
}

/// 图存储主体
pub struct GraphStore {
    /// CSR 邻接表（出边）
    pub(crate) out_edges: CsrAdjacency,
    /// CSR 邻接表（入边，逆向遍历用）
    pub(crate) in_edges: CsrAdjacency,
    /// 顶点属性（列存，复用 TypedColumn）
    pub(crate) vertex_labels: TypedColumn,      // 标签/类型
    pub(crate) vertex_props: HashMap<String, TypedColumn>,  // 属性
    /// 边属性
    pub(crate) edge_labels: TypedColumn,        // 谓词/类型
    pub(crate) edge_props: HashMap<String, TypedColumn>,
    /// rowid ↔ VertexId 双向映射
    pub(crate) rowid_to_vid: HashMap<u64, VertexId>,
    pub(crate) vid_to_rowid: Vec<u64>,          // VertexId 连续 → 索引访问
    /// 顶点/边数量
    pub(crate) vertex_count: u64,
    pub(crate) edge_count: u64,
    /// 是否需要重建 CSR（脏标记）
    pub(crate) dirty: bool,
}
```

### 3.3 核心 API

```rust
impl GraphStore {
    // —— 构建 ——
    pub fn new() -> Self;

    /// 批量构建（从三元组列表，自动构建 CSR）
    /// 类似 R-Tree 的 STR：批量打包比逐条插入快 10×
    pub fn build_from_edges(edges: &[(VertexId, VertexId, &str)]) -> Self;

    /// 冻结 CSR（之后的插入走 delta 区）
    pub fn freeze(&mut self);

    /// 合并 delta 到 CSR（周期性 compact）
    pub fn compact(&mut self);

    // —— 增删 ——
    pub fn add_vertex(&mut self, rowid: u64, label: &str) -> VertexId;
    pub fn add_edge(&mut self, src: VertexId, dst: VertexId, label: &str) -> EdgeId;
    pub fn remove_edge(&mut self, edge_id: EdgeId);

    // —— 图遍历（CSR 原生 O(degree)）——
    /// 出边邻居 O(degree)
    pub fn out_neighbors(&self, v: VertexId) -> &[EdgeTarget];
    /// 入边邻居 O(degree)
    pub fn in_neighbors(&self, v: VertexId) -> &[EdgeTarget];

    /// K-hop 遍历（BFS，限制深度）
    pub fn k_hop(&self, src: VertexId, k: usize, edge_filter: Option<&str>) -> Vec<VertexId>;

    /// 最短路径（无权 BFS / 有权 Dijkstra）
    pub fn shortest_path(&self, src: VertexId, dst: VertexId) -> Option<Vec<VertexId>>;

    /// 全连通分量
    pub fn connected_components(&self) -> Vec<Vec<VertexId>>;

    /// PageRank（批处理，迭代算法）
    pub fn pagerank(&self, iterations: usize, damping: f64) -> Vec<(VertexId, f64)>;

    // —— 查询 ——
    /// 图模式匹配（Cypher 子集）
    /// MATCH (a:Person)-[:KNOWS]->(b:Person) WHERE a.name = '张三' RETURN b
    pub fn match_pattern(&self, pattern: &GraphPattern) -> Vec<MatchResult>;

    // —— 持久化 ——
    pub fn save(&self, path: &std::path::Path) -> PksResult<()>;
    pub fn load(path: &std::path::Path) -> PksResult<Self>;
}
```

### 3.4 CSR vs 现有 HashMap 的性能对比（预期）

| 操作 | 现有 HashMap | CSR（目标） |
|------|-------------|------------|
| 邻居查找 | HashMap 查 + HashSet 遍历 | 数组区间 `[offsets[i], offsets[i+1])` |
| 1-hop | ~200ns（hash + 遍历开销） | ~20ns（连续内存，cache 命中） |
| 3-hop | ~1μs | ~60ns |
| 百万节点全图 BFS | 分钟级 | 秒级 |

---

## 4. GraphPattern：图查询语言（Cypher 子集）

### 4.1 设计目标

支持 Cypher 风格的声明式图查询，但**只实现子集**（不做完整 Cypher 解析器）：

```rust
/// 图模式（Cypher 子集的 AST 表示）
#[derive(Clone, Debug)]
pub struct GraphPattern {
    /// 节点变量绑定
    pub nodes: Vec<NodePattern>,
    /// 边模式（连接关系）
    pub edges: Vec<EdgePattern>,
    /// WHERE 过滤条件
    pub filters: Vec<PatternFilter>,
    /// RETURN 字段
    pub returns: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct NodePattern {
    pub var: String,           // 变量名，如 "a"
    pub label: Option<String>, // 标签，如 "Person"
    pub props: HashMap<String, Value>,
}

#[derive(Clone, Debug)]
pub struct EdgePattern {
    pub var: Option<String>,
    pub from: String,          // 源节点变量
    pub to: String,            // 目标节点变量
    pub label: Option<String>, // 谓词，如 "KNOWS"
    pub direction: EdgeDir,    // OUT / IN / BOTH
    pub min_hops: usize,
    pub max_hops: usize,       // *1..3 变长边
}
```

### 4.2 支持的查询示例

```cypher
// 1. 1-hop 查询
MATCH (a:Person {name:'张三'})-[:KNOWS]->(b) RETURN b.name

// 2. 变长边（1-3 跳）
MATCH (a)-[:KNOWS*1..3]->(b) WHERE a.name='张三' RETURN b

// 3. 多跳路径
MATCH (a)-[:AUTHORED]->(p:Paper)-[:CITES]->(q) RETURN q.title

// 4. 最短路径
MATCH p = shortestPath((a)-[:KNOWS*..5]-(b))
WHERE a.name='张三' AND b.name='李四'
RETURN p
```

### 4.3 执行计划

`GraphPattern` → 编译成 `GraphQueryPlan`（基于 CSR 的遍历序列）：

```
MATCH (a:Person {name:'张三'})-[:KNOWS]->(b:Person)
  ↓ 编译
Plan:
  1. IndexSeek(label=Person, name='张三') → [a]     // 属性索引定位起点
  2. CsrExpand(a, -[:KNOWS]->, direction=OUT) → [b] // CSR 邻居展开
  3. Filter(b, label=Person)                        // 标签过滤
  4. Project(b.name)                                // 投影返回
```

---

## 5. 分阶段重构路线

### 总原则：**渐进式，每阶段保持系统可运行**

```
Phase 0: 新建 GraphStore（纯增量，不碰现有代码）
    ↓
Phase 1: KgReasoner 迁移到 GraphStore（旧 KnowledgeGraph 降级为适配器）
    ↓
Phase 2: GraphRAG 迁移到 GraphStore（删除自建图）
    ↓
Phase 3: GraphStream 转型为 GraphStore 的摘要加速层
    ↓
Phase 4: 补齐图查询语言（Cypher 子集）
    ↓
Phase 5: 清理废弃代码，统一执行器入口
```

### Phase 0：新建 GraphStore（纯增量）— 预计 3-4 天

**目标**：写出 GraphStore 本体，不碰任何现有模块。

| 任务 | 文件 | 验收 |
|------|------|------|
| CsrAdjacency + CSR 构建 | `graph_store/csr.rs` | 10 万节点的 CSR 构建正确 |
| GraphStore 主体结构 | `graph_store/types.rs` | 编译通过 |
| K-hop / 最短路径 / 连通分量 | `graph_store/query.rs` | 对比暴力 BFS 正确性 |
| PageRank | `graph_store/query.rs` | 迭代收敛 |
| `.pksg` 持久化 | `graph_store/persist.rs` | save → load 往返一致 |
| batch build（from edges） | `graph_store/csr.rs` | 100 万边构建 < 1s |
| delta 增量区 + compact | `graph_store/csr.rs` | freeze 后增删正确 |

**验收基准**：
```rust
// 构建 100 万边的图 → K-hop 查询
let store = GraphStore::build_from_edges(&edges);
store.freeze();
let neighbors = store.k_hop(src, 3, None);
// 性能：构建 < 1s，3-hop < 1ms
```

### Phase 1：KgReasoner 迁移 — 预计 2-3 天

**目标**：让 `KnowledgeGraph` 的三元组底层改用 `GraphStore`，但对外 API 不变。

**策略**：适配器模式。`KnowledgeGraph` 内部把 `triples` HashSet + 三个倒排 HashMap 替换为 `GraphStore`，对外保持 `query_path` / `query_transitive_closure` 接口不变。

| 任务 | 验收 |
|------|------|
| `KnowledgeGraph` 内部换底为 GraphStore | 现有 KG 测试全过 |
| 三个倒排索引改为 CSR 邻居查找 | PathQuery 性能提升 10× |
| 规则引擎（InferenceRule）复用 CSR | TransitiveClosure 深度 5 不爆炸 |
| 三元组 → CSR 的批量导入 | build_from_triples 正确 |

**迁移前后对比**：
```rust
// 迁移前
pub struct KnowledgeGraph {
    triples: HashSet<Triple>,
    subject_index: HashMap<String, HashSet<Triple>>,
    predicate_index: HashMap<String, HashSet<Triple>>,
    object_index: HashMap<String, HashSet<Triple>>,
    rules: Vec<InferenceRule>,
    derived: HashSet<Triple>,
}

// 迁移后
pub struct KnowledgeGraph {
    graph: GraphStore,           // ← 底层换成 CSR
    rules: Vec<InferenceRule>,   // 保留
    derived: HashSet<Triple>,    // 保留
}
// 对外 API（query_path / query_transitive_closure / add_triple）签名不变
```

### Phase 2：GraphRAG 迁移 — 预计 3-4 天

**目标**：`GraphRagEngine` 不再自建图，改用 GraphStore。

| 任务 | 验收 |
|------|------|
| extractor 输出的实体关系直接写入 GraphStore | 数据不再冗余 |
| ripple 搜索改用 CSR K-hop | 涟漪扩散性能提升 |
| community 改用 GraphStore 的图结构 | Louvain 在 CSR 上跑 |
| rerank 路径验证改用 CSR 最短路径 | 路径验证准确 |
| 删除 GraphRagEngine 内部的临时图结构 | 内存占用降 30%+ |

**关键收益**：消除 GraphRagEngine 和 KnowledgeGraph 的数据冗余（两份图 → 一份）。

### Phase 3：GraphStream 转型 — 预计 1-2 天

**目标**：`GraphStreamIndex` 从"独立图摘要"变为"GraphStore 的流式加速层"。

| 任务 | 验收 |
|------|------|
| GraphStreamIndex 挂到 GraphStore 上 | 作为 GraphStore 的附属摘要 |
| 边流摄入直接更新 GraphStore 的 delta 区 | 数据单一来源 |
| 度数查询走 CSR（精确）+ GraphStream（近似兜底） | 大图度数查询 O(1) |

### Phase 4：图查询语言（Cypher 子集）— 预计 4-5 天

**目标**：支持声明式图查询。

| 任务 | 文件 | 验收 |
|------|------|------|
| Cypher 子集解析器 | `sql_compat/cypher_parser.rs` | 解析 MATCH/WHERE/RETURN |
| GraphPattern AST → GraphQueryPlan | `graph_store/planner.rs` | 编译正确 |
| Plan 执行器（基于 CSR） | `graph_store/executor.rs` | 4 类示例查询跑通 |
| DSQP 图查询算子 | `protocol/operation.rs` | GraphMatch 算子 |
| SQL 兼容层接入 | `sql_compat/` | `MATCH (a)-[:KNOWS]->(b) ...` 跑通 |

### Phase 5：清理与统一 — 预计 2 天

| 任务 | 验收 |
|------|------|
| 合并 4 个执行器入口为统一 `GraphQuery` 算子 | dispatch.rs 简化 |
| 删除废弃的旧 KG 代码 | 无死代码 |
| 统一持久化（GraphStore 一个文件） | `.pksg` 唯一图存储文件 |
| 文档更新 | llm.txt 更新 |

---

## 6. 各模块迁移详细方案

### 6.1 KnowledgeGraph 迁移（Phase 1）

**改造前**（[storage/kg_reasoner/graph.rs](file:///f:/datachain/pks-db/src/storage/kg_reasoner/graph.rs)）：

```rust
// 旧的 PathQuery 实现：遍历 subject_index 的 HashSet
fn query_path(&self, query: &PathQuery) -> HashSet<Triple> {
    let mut results = HashSet::new();
    let mut current_subjects = vec![query.start_subject.clone()];
    for hop_pred in &query.predicates {
        let mut next_subjects = Vec::new();
        for subj in &current_subjects {
            if let Some(triples) = self.subject_index.get(subj) {
                for t in triples {
                    if t.predicate == *hop_pred {
                        results.insert(t.clone());
                        next_subjects.push(t.object.clone());
                    }
                }
            }
        }
        current_subjects = next_subjects;
    }
    results
}
```

**改造后**：

```rust
fn query_path(&self, query: &PathQuery) -> HashSet<Triple> {
    // 起点转 VertexId
    let start_vid = self.graph.find_vertex_by_label(&query.start_subject)
        .expect("起点不存在");
    // CSR K-hop（O(degree)，比 HashSet 遍历快 10×）
    let edge_filter = Some(&query.predicates[..]);
    let reached = self.graph.k_hop_filtered(start_vid, query.predicates.len(), edge_filter);
    // VertexId → Triple
    reached.into_iter().map(|vid| self.vid_to_triple(vid)).collect()
}
```

### 6.2 GraphRagEngine 迁移（Phase 2）

**改造前**：extractor 抽取实体 → 建临时邻接表 → ripple BFS。

**改造后**：extractor 抽取实体 → 直接写入 GraphStore → ripple 调用 `graph.k_hop()`。

```rust
// 改造前
impl GraphRagEngine {
    fn search(&self, query: &str) -> Vec<SearchResult> {
        let entities = self.extractor.extract(query);
        let temp_graph = self.build_temp_graph(&entities);  // ← 冗余建图
        self.ripple.search(&temp_graph, &entities)
    }
}

// 改造后
impl GraphRagEngine {
    fn search(&self, query: &str, graph_store: &GraphStore) -> Vec<SearchResult> {
        let entities = self.extractor.extract(query);
        // 不再建临时图，直接用 GraphStore 的 CSR
        self.ripple.search_on_csr(graph_store, &entities)
    }
}
```

### 6.3 GraphStream 转型（Phase 3）

```rust
// 改造前：独立运行
pub struct GraphStreamIndex {
    sketch: HourglassSketch,  // 自己维护一份图流
}

// 改造后：GraphStore 的加速层
pub struct GraphStreamIndex {
    sketch: HourglassSketch,       // 保留（近似度数兜底）
    store: Arc<RwLock<GraphStore>>, // 指向底座
}

impl GraphStreamIndex {
    fn ingest(&mut self, src: VertexId, dst: VertexId, weight: f64) {
        self.store.write().add_edge(src, dst, "stream");  // 先更新底座
        self.sketch.update(src, dst, weight);              // 再更新摘要
    }
}
```

---

## 7. 持久化格式（`.pksg`）

**文件**：`src/storage/graph_store/persist.rs`

```
[4] magic "PKSG" (0x50 0x4B 0x53 0x47)
[4] version u32 LE (= 1)

// CSR 段
[8] vertex_count u64 LE
[8] edge_count u64 LE
[8*(V+1)] out_offsets u64 LE
[8*E] out_edges (dst u64 + edge_id u64)
[8*(V+1)] in_offsets u64 LE
[8*E] in_edges (src u64 + edge_id u64)

// 属性段（复用列存序列化）
[4] num_vertex_prop_cols u32 LE
  每列：[4] name_len + name + TypedColumn 序列化
[4] num_edge_prop_cols u32 LE
  每列：[4] name_len + name + TypedColumn 序列化

// 映射段
[8*V] vid_to_rowid u64 LE
```

**存储位置**：`{data_dir}/graphs/{graph_name}.pksg`

---

## 8. DSQP 协议扩展

```rust
// src/protocol/operation.rs
declare_dsqp_operations! {
    // ... 现有 ...
    GraphMatch,       // Cypher 子集查询
    GraphKhop,        // K-hop 遍历
    GraphShortestPath,// 最短路径
    GraphPageRank,    // PageRank
}
```

查询示例：
```json
{
  "operation": "GraphMatch",
  "pattern": {
    "nodes": [
      {"var": "a", "label": "Person", "props": {"name": "张三"}},
      {"var": "b", "label": "Person"}
    ],
    "edges": [
      {"from": "a", "to": "b", "label": "KNOWS", "direction": "OUT"}
    ]
  },
  "returns": ["b.name"]
}
```

---

## 9. 执行器统一入口

**改造前**（4 个入口）：
```
executor/graph_ops.rs     → RelationGraph 操作
executor/kg_ops.rs        → KnowledgeGraph 操作
executor/graph_rag.rs     → GraphRagEngine 操作
executor/graph_stream_ops → GraphStreamIndex 操作
```

**改造后**（1 个统一入口）：
```
executor/graph_query.rs   → 所有图查询统一入口
  ├─ RelationGraph（保持，表级关系独立）
  ├─ GraphStore::GraphMatch / Khop / ShortestPath / PageRank
  ├─ KgReasoner（底层已是 GraphStore）
  ├─ GraphRagEngine（底层已是 GraphStore）
  └─ GraphStreamIndex（底层已是 GraphStore）
```

---

## 10. 测试策略

### 10.1 单元测试

| 模块 | 测试点 |
|------|--------|
| `csr.rs` | CSR 构建正确性；邻居查找；delta 增删；compact 往返 |
| `query.rs` | K-hop 对比暴力 BFS；最短路径正确性；PageRank 收敛 |
| `planner.rs` | GraphPattern 编译成 Plan 的正确性 |

### 10.2 迁移回归测试（关键）

每个 Phase 的迁移都必须通过**现有模块的测试套件**：

```rust
// Phase 1：KnowledgeGraph 换底后，原有测试必须全过
#[test]
fn test_kg_path_query_still_works() {
    let kg = KnowledgeGraph::new();
    kg.add_triple("张三", "认识", "李四");
    kg.add_triple("李四", "认识", "王五");
    let result = kg.query_path(...);
    assert_eq!(result.len(), 2);  // 和换底前一致
}
```

### 10.3 性能基准

| 场景 | 数据规模 | 现状 | 目标 |
|------|---------|------|------|
| 3-hop 遍历 | 100 万节点 | ~1s（HashMap） | < 10ms（CSR） |
| 全图 BFS | 100 万节点 | 分钟级 | < 1s |
| PageRank 10 轮 | 100 万节点 | 不可用 | < 5s |
| GraphRAG 查询 | 10 万文档 | 含建临时图 | 去掉建图，快 30% |

---

## 11. 风险与对策

| 风险 | 严重度 | 对策 |
|------|--------|------|
| 迁移破坏现有 RAG 链路 | 高 | Phase 1-2 保持对外 API 不变（适配器模式）；每步跑全量回归 |
| CSR 不支持高效动态删除 | 中 | 软删除（墓碑）+ 周期 compact；或改用 PMA |
| Cypher 解析器工作量大 | 中 | Phase 4 只做子集（MATCH/WHERE/RETURN），不做完整 Cypher |
| GraphRagEngine 的 GNN 子模块依赖临时图 | 中 | GNN 模块最后迁移，先迁移 ripple/community/rerank |
| 四模块同时改导致混乱 | 高 | **严格顺序**：Phase 0 → 1 → 2 → 3 → 4 → 5，不并行 |

---

## 12. 与 R-Tree 计划的关系

| 维度 | R-Tree（plans/R-tree.md） | KG-plan（本文档） |
|------|--------------------------|-------------------|
| 性质 | 从 0 到 1（新建） | 从散到合（重构） |
| 风险 | 低（纯增量） | 中高（改现有代码） |
| 优先级 | P1（先做） | P2（后做） |
| 依赖 | 无 | 建议先完成 R-Tree |
| 架构思路 | 一个 IndexPlugin trait + N 个索引 | 一个 GraphStore + N 个上层能力 |

**两者同构**：都是"把散装收敛成一个底座 + N 个上层"。R-Tree 的 `IndexPlugin` trait 和 KG 的 `GraphStore` 是同一种设计哲学。

---

## 13. 关键引用

### 图存储与 CSR

1. LightGraphs.jl / Graphs.jl — CSR 邻接表的 Rust 参考实现
2. Neo4j — 属性图模型 + Cypher 查询语言
3. TigerGraph — 大规模图数据库的并行遍历
4. SNAP (Stanford Network Analysis Project) — 图算法库

### 图查询语言

5. Cypher Reference Manual — Neo4j 声明式图查询语言
6. GQL (ISO/IEC 39075:2024) — 图查询语言国际标准
7. Gremlin — Apache TinkerPop 的图遍历语言

### 图算法

8. PageRank (Brin & Page, 1998) — 网页排名，图中心性
9. Louvain Method (Blondel et al., 2008) — 社区发现
10. Dijkstra (1959) — 最短路径

### GraphRAG

11. Microsoft GraphRAG (2024) — 图增强检索生成
12. GNN-RAG (2024) — 图神经网络增强 RAG

### 2025 工业实践

13. Neo4j 5.x — 最新生产图数据库的 CSR + 属性索引
14. NebulaGraph — 分布式图数据库的存储层设计
