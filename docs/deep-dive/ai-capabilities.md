# AI 能力深度解析

> 面向研究者和高级开发者。本文档深入剖析 PKS-DB 为 AI Agent 场景提供的核心能力子系统，涵盖记忆管理、无冲突多副本、Saga 补偿事务、Pipeline 工作流、安全沙箱、知识图谱、Graph RAG 与自动嵌入管线。

---

## 目录

- [Agent Memory System（Agent 记忆系统）](#agent-memory-systemagent-记忆系统)
- [CRDT 多副本](#crdt-多副本)
- [Saga 补偿事务](#saga-补偿事务)
- [Pipeline 工作流](#pipeline-工作流)
- [Sandbox 安全沙箱](#sandbox-安全沙箱)
- [知识图谱与 Graph RAG](#知识图谱与-graph-rag)
- [Auto-Embedding 自动向量化](#auto-embedding-自动向量化)

---

## Agent Memory System

**源码位置**: [`agent_memory.rs`](../../crates/pks-ai/src/agent_memory.rs)

PKS-DB 实现了完整的双层级 AI Agent 记忆系统。其设计结合了两大顶会论文的思想：Generative Agents（Park et al., UIST 2023）的"记忆检索与衰减"机制，以及 MemGPT（Packer et al., ICLR 2024）的"LLM 操作系统式"分级记忆管理。

### MemoryEntry 结构体

每条记忆由 `MemoryEntry` 描述，包含唯一 ID、内容、类型、重要性、访问次数与元数据：

```rust
pub struct MemoryEntry {
    pub id: u64,
    pub content: String,
    pub memory_type: MemoryType, // ShortTerm | LongTerm
    pub importance: f32,          // 0.0 - 1.0
    pub access_count: u32,
    pub metadata: HashMap<String, Value>,
}
```

`memory_type` 取 `ShortTerm`（短期）或 `LongTerm`（长期），默认为 `LongTerm`。

### 双层级记忆模型

| 层级 | 生命周期 | 索引 | 适用场景 |
|------|----------|------|----------|
| **短期记忆 (ShortTerm)** | 会话级 | 内存 + TTL 自动过期 | 当前对话上下文、临时偏好 |
| **长期记忆 (LongTerm)** | 持久化 | 自动 BM25 + 向量索引 | 用户画像、历史事实 |

短期记忆复用 [`storage::ttl`](../../crates/pks-storage/src/ttl.rs) 的自动过期机制；长期记忆持久化到磁盘并自动建立双索引（关键词 + 语义），支持混合检索。

### 重要性计算

基于 Generative Agents 论文的衰减公式 `importance = recency × frequency × relevance`，PKS-DB 实现了简化版本：

```rust
/// importance = base × (1 + access_count × 0.1)，上限 1.0
pub fn calculate_importance(access_count: u32, base: f32) -> f32 {
    (base * (1.0 + access_count as f32 * 0.1)).min(1.0)
}
```

重要性评分示例：

| access_count | base | 计算值 | 说明 |
|:---:|:---:|:---:|---|
| 0 | 0.5 | 0.5 | 初始重要性 |
| 5 | 0.5 | 0.75 | 被访问 5 次后提升 |
| 100 | 0.5 | 1.0 | 达到上限（capped） |

### 相关度评分

记忆召回时用 `relevance_score` 计算内容与查询的关键词匹配度（0.0–1.0），作为召回排序的基础信号。

### DSQP 用法

```json
// 记住（remember）
{"operation": "remember", "table": "agent_mem",
 "data": {"content": "用户喜欢Python"}, "ttl": 3600}

// 回忆（recall）
{"operation": "recall", "table": "agent_mem",
 "query_text": "用户喜欢什么", "top_k": 5}

// 遗忘（forget）
{"operation": "forget", "table": "agent_mem", "filters": {"id": 42}}
```

!!! note "论文支撑"
    - **MemGPT** (Packer et al., ICLR 2024)：将上下文窗口视为"主存"，数据库视为"磁盘"的分级 LLM 记忆管理。
    - **Generative Agents** (Park et al., UIST 2023)：记忆的 recency × frequency × relevance 三因子检索与时间衰减。

---

## CRDT 多副本

**源码位置**: [`crates/pks-bitcask/src/crdt.rs`](../../crates/pks-bitcask/src/crdt.rs)（合并语义见同目录 `crdt_merge.rs`）

基于 ICLP'26 论文 "A Datalog Framework for CRDTs"（arXiv:2605.31569），为多 AI Agent 的共享状态提供无冲突复制能力。

### VectorClock（向量时钟）

向量时钟用于追踪因果顺序，是所有 CRDT 类型的基石：

```rust
pub struct VectorClock {
    pub clocks: HashMap<ReplicaId, u64>,
}
```

核心方法：

| 方法 | 语义 |
|------|------|
| `increment(replica_id)` | 递增本副本的计数器 |
| `merge(other)` | 对每个副本取 `max(self, other)` |
| `happens_before(other)` | 判断因果先序：`self ≤ other` 且至少一个严格小于 |
| `is_concurrent(other)` | 无因果关系（并发） |

### CRDT 类型实现

PKS-DB 实现了三种经典 CRDT：

| 类型 | 结构 | 合并语义 | 典型用途 |
|------|------|----------|----------|
| **G-Counter** | `HashMap<ReplicaId, u64>` | 各副本取 max，总值求和 | 全局点赞计数、访问统计 |
| **LWW-Register** | `value + timestamp + replica_id` | 时间戳大的胜出；相同时 replica_id 字典序裁决 | 最后写入胜出的配置更新 |
| **OR-Set** | `element → tags` + tombstones | 合并墓碑后保留未被删除的 tag | 多 Agent 共享标签集合 |

OR-Set 的 add/remove 语义最为精妙：每次 add 分配唯一 tag，remove 将所有 tag 加入墓碑。合并时先合并墓碑，再保留非墓碑 tag：

```rust
pub fn merge(&mut self, other: &OrSet) {
    // 1. 合并墓碑
    for tag in &other.tombstones { ... }
    // 2. 合并元素（跳过墓碑 tag）
    for (element, tags) in &other.elements { ... }
    // 3. 清理墓碑中的残留元素
    self.elements.retain(|_, tags| !tags.is_empty());
}
```

### 通用数据合并

`merge_data` 函数根据 JSON 类型自动选择策略：数字取 max（G-Counter 语义）、字符串 LWW 覆盖、嵌套结构递归合并。

```json
// 多 Agent 写入共享表
{"operation": "insert", "table": "shared", "data": {"key": "v1"}, "replica_id": "agent-1"}
// 合并
{"operation": "merge", "table": "shared", "data": {...}, "replica_id": "agent-2"}
```

!!! tip "适用场景"
    多个 AI Agent 并发修改同一共享知识库、跨设备会话同步、离线优先架构。

---

## Saga 补偿事务

**源码位置**: [`saga/`](../../crates/pks-storage/src/saga/)

PKS-DB 用 Saga 模式实现跨表/跨操作的长事务，核心是"正向执行 + 反向补偿"。

### 数据类型

- **`SagaStep`**：步骤名、操作类型、目标表、filters、data、可选向量/文本
- **`SagaStepResult`**：步骤名、成功标志、影响行数、错误信息
- **`SagaResult`**：总步骤数、完成数、失败步骤名、错误原因、是否已补偿

### 执行流程

[`executor.rs`](../../crates/pks-storage/src/saga/executor.rs) 中的 `SagaExecutor` 按以下流程编排：

```
1. 按 steps 数组顺序执行每个 DSQP 操作
2. 若某步失败：
   a. 记录失败步骤名和错误
   b. 查找已完成步骤的补偿操作（compensations 映射）
   c. 按【逆序】执行补偿
3. 返回完整的 SagaResult（含补偿结果摘要）
```

```rust
pub fn failure_with_compensation(
    step_results: Vec<SagaStepResult>,
    failed_name: String,
    error: String,
    compensation_results: Vec<SagaStepResult>,
) -> SagaResult { ... }
```

!!! warning "补偿语义"
    补偿操作必须是**幂等**且**业务可逆**的（如 insert → delete、charge → refund），而非严格的数据库回滚。

---

## Pipeline 工作流

**源码位置**: [`pipeline.rs`](../../crates/pks-executor/src/pipeline/) · [`pipeline_ops.rs`](../../crates/pks-executor/src/pipeline/pipeline_ops.rs)

Pipeline 是比 Saga 更通用的操作编排机制，支持串行/并行/条件/重试/循环。

### PipelineStep

```rust
pub struct PipelineStep {
    pub name: String,
    pub operation: String,
    pub table: String,
    pub filters: HashMap<String, Value>,
    pub data: HashMap<String, Value>,
    pub when: Option<WhenCondition>,  // 条件表达式
    pub retry: Option<RetryPolicy>,   // 重试策略
    pub repeat: Option<RepeatPolicy>, // 循环策略
    ...
}
```

### 条件执行（DSQP v1.5 结构化条件）

`WhenCondition` 采用 JSON 结构化条件，而非字符串模板，AI 生成准确率更高：

```json
{
  "name": "查VIP",
  "operation": "query",
  "table": "vip",
  "when": {
    "and": [
      {"step": "查用户", "field": "status", "operator": "equals", "value": "success"},
      {"step": "查用户", "field": "result_count", "operator": "greaterThan", "value": 0}
    ]
  }
}
```

支持的叶子算子：`equals`、`notEquals`、`greaterThan(OrEqual)`、`lessThan(OrEqual)`、`contains`、`exists`、`isEmpty`。组合算子：`and`、`or`、`not`。

### 错误策略

| 策略 | 行为 |
|------|------|
| `FailFast` | 首个错误即中止（默认） |
| `Continue` | 收集所有错误继续执行 |
| `Abort` | 立即中止 |

| Pipeline vs Saga | 串行 | 并行 | 条件 | 重试 | 循环 | 补偿 |
|:---:|:---:|:---:|:---:|:---:|:---:|:---:|
| **Saga** | ✓ | | | | | ✓ |
| **Pipeline** | ✓ | ✓ | ✓ | ✓ | ✓ | |

---

## Sandbox 安全沙箱

**源码位置**: [`crates/pks-storage/src/sandbox.rs`](../../crates/pks-storage/src/sandbox.rs)

为多租户 AI Agent 提供操作级安全控制的四层防护。

### SandboxPolicy

```rust
pub struct SandboxPolicy {
    pub agent_id: String,
    pub allowed_operations: Vec<String>,  // 操作白名单
    pub allowed_tables: Vec<String>,       // 表级权限（空=全部允许）
    pub max_qps: u64,                      // 速率限制（0=不限）
    pub row_filter: Option<Value>,         // 行级过滤条件
}
```

### 四层安全防护

| 防护层 | 检查逻辑 | 效果 |
|--------|----------|------|
| **操作白名单** | `allowed_operations.contains(op)` | 限制可执行的 DSQP 操作 |
| **表级权限** | `allowed_tables.contains(table)` | 限制可访问的表 |
| **行级过滤** | `row_filter` 自动注入查询 | 数据隔离（租户不可见） |
| **速率限制** | 滑动窗口 QPS 检查 | 防止 Agent 滥用 |

速率限制使用 `SandboxState` 中的 `query_count` 和 `window_start` 实现滑动窗口：

```rust
if state.policy.max_qps > 0 {
    let elapsed = state.window_start.elapsed().as_secs();
    if elapsed >= 1 {
        state.window_start = Instant::now();
        state.window_count = 0;
    }
    state.window_count += 1;
    if state.window_count > state.policy.max_qps { return denied; }
}
```

`SandboxRegistry` 是全局注册表，提供 `register` / `check` / `get_policy` / `unregister` / `list` 方法。

---

## 知识图谱与 Graph RAG

### KG Reasoner（知识图谱推理引擎）

**源码位置**: [`kg_reasoner/`](../../crates/pks-graph/src/storage/kg_reasoner/)

基于 SIGMOD'25 "Atom" 论文设计，核心是三元组存储（Subject-Predicate-Object）+ 嵌入式推理。

| 模块 | 功能 |
|------|------|
| [`graph.rs`](../../crates/pks-graph/src/storage/kg_reasoner/graph.rs) | `KnowledgeGraph` 三元组存储 |
| [`query.rs`](../../crates/pks-graph/src/storage/kg_reasoner/query.rs) | SPARQL-like 模式查询（TriplePattern 匹配） |
| [`reasoning.rs`](../../crates/pks-graph/src/storage/kg_reasoner/reasoning.rs) | 前向链接推理、传递闭包计算 |
| [`batch.rs`](../../crates/pks-graph/src/storage/kg_reasoner/batch.rs) | 算子级批处理（BatchOp + ScheduleMode） |
| [`manager.rs`](../../crates/pks-graph/src/storage/kg_reasoner/manager.rs) | KgManager 统一管理 |

### Graph RAG（图增强检索）

**源码位置**: [`graph_rag/`](../../crates/pks-graph/src/storage/graph_rag/)

Graph RAG 通过知识图谱结构增强传统向量检索。

| 模块 | 功能 |
|------|------|
| [`extractor.rs`](../../crates/pks-graph/src/storage/graph_rag/extractor.rs) | 实体/关系抽取（共现窗口 + 模式匹配） |
| [`ripple.rs`](../../crates/pks-graph/src/storage/graph_rag/ripple.rs) | 语义涟漪搜索（BFS 多跳扩展 + 热点加成） |
| [`community.rs`](../../crates/pks-graph/src/storage/graph_rag/community.rs) | 社区发现（简化 Louvain 算法）用于摘要 |
| [`rerank.rs`](../../crates/pks-graph/src/storage/graph_rag/rerank.rs) | 图感知重排序（社区 + 连接度 + 路径验证） |
| [`engine.rs`](../../crates/pks-graph/src/storage/graph_rag/engine.rs) | GraphRagEngine 统一编排 |

涟漪搜索是核心创新点：从查询实体出发，沿图谱边做 BFS 扩散，结合节点热度做衰减加权，实现多跳推理。

---

## Auto-Embedding 自动向量化

**源码位置**: [`auto_embed/`](../../crates/pks-graph/src/storage/auto_embed/)

零侵入式的自动向量化管线，当字段标记为 auto-embed 时，插入文本自动生成并存储向量。

### 三种 Provider

| Provider | 特点 | 场景 |
|----------|------|------|
| `PassthroughProvider` | 默认，直接透传用户向量 | 用户自带向量的场景 |
| `DummyProvider` | 纯 Rust 哈希嵌入，零依赖 | 测试/演示 |
| `RemoteProvider` | 调用远程 API（OpenAI/Cohere 等） | 生产环境（需 `remote-embed` feature） |

### 核心组件

- [`config.rs`](../../crates/pks-graph/src/storage/auto_embed/config.rs)：`EmbedConfig`（provider、model、dim、batch_size）
- [`manager.rs`](../../crates/pks-graph/src/storage/auto_embed/manager.rs)：`AutoEmbedManager` — 插入时检测文本字段 → `provider.embed(text)` → 自动生成向量
- [`provider.rs`](../../crates/pks-graph/src/storage/auto_embed/provider.rs)：`EmbeddingProvider` trait，支持 `embed_batch()` 攒批推理

写入路径集成：

```
HybridSearcher::insert()
  → 检测 text 字段
  → provider.embed(text)
  → 自动生成并存储向量
```

!!! tip "设计原则"
    Auto-Embedding 遵循"零侵入"原则：默认 PassthroughProvider 不做任何嵌入，现有代码零开销、无变化。
