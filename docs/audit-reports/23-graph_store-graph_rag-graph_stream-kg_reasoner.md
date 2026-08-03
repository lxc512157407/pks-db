# 审计报告 23 — graph_store + graph_rag + graph_stream + kg_reasoner（图存储 + GraphRAG + 流图 + 知识图谱推理）

**范围**：`src/storage/{graph_store,graph_rag,graph_stream,kg_reasoner}`，~30 文件 ~2800 行。
**基线**：master @ 14e094de。
**审查方法**：子代理逐行全读 + 主代理亲自核验全部 🔴/🟠。
**连接**：全部接线到生产（executor/graph_query.rs、graph_ops.rs、graph_rag.rs、kg_reasoning.rs、dispatch.rs）。

---

## 保留勿动

| 项 | 位置 | 说明 |
|---|---|---|
| 零 unsafe | graph_store/ + graph_rag/ + graph_stream/ + kg_reasoner/ 全树 | grep 确认零 `unsafe`——内存安全由 borrow checker 全程保证 |
| KG 前向推理有迭代上限 | `kg_reasoner/reasoning.rs:16,29` | `DEFAULT_FORWARD_REASON_MAX_ITERATIONS = 10`，fixpoint 不会无限循环（但单轮内的工作无界——见 🔴-1） |
| CSR tombstone 幂等 | `graph_store/csr.rs:68-70` | `remove_edge` 用 `HashSet::insert` 标记墓碑——幂等（但 edge_count 非幂等，见 🟡-1） |
| 度数按需计算 | `graph_store/csr.rs:219-247` | 不存储 degree，按需过滤墓碑计算——无冗余状态可不一致 |

---

## 🔴-1 — apply_rule 笛卡尔积 join 无界，从 MCP JSON-RPC 可达 → 算法资源 DoS

**位置**：`src/storage/kg_reasoner/reasoning.rs:62-100` `apply_rule`（驱动 `forward_reason` :25-59）

**缺陷链（全链已验证 file:line）**：
1. MCP JSON-RPC `dsqp_execute` → `mcp/server/handlers.rs:87`
2. 用户 `operation:"graph"` → `tools.rs:100,104` `build_request_v2`
3. 用户 `action:"kg_forward_reason"` → `tools_route.rs:174-176` → `DsqpOperation::KgForwardReason`
4. dispatch.rs:340 → `execute_kg_forward_reason`
5. **规则来自用户输入**（`kg_reasoning.rs:119-128`）：`req.data.get("rules")` → `serde_json::from_value::<InferenceRule>` — 用户控制规则数、前提数、通配符内容
6. **图也来自用户**（dispatch.rs:336 `KgAddTriple`）：用户可预先 `kg_add` 填入 N 条三元组
7. `apply_rule`（reasoning.rs:77-94）：对每条规则的前提做**嵌套循环笛卡尔积 join**——`all_bindings` 乘性增长 O(N^k)，无 `MAX_BINDINGS` 截断
8. 每条 premise 的 `query_immutable`（query.rs:27,55）全扫描 + `.collect()` 无界——全通配符前提返回整个图

**存在的上限**：仅 fixpoint 迭代数 ≤10（reasoning.rs:16）。
**不存在的上限**：规则数 / 前提数 / 每前提匹配数 / all_bindings 大小——全部无界。

**DoS 测试覆盖**：`mcp/mcp_cpu_dos_attack_tests.rs` 不含 forward_reason/apply_rule/kg_forward_reason/InferenceRule/Cartesian——**此向量未覆盖**。

**访问控制**：`PKS_MCP_ALLOWED_OPS` 默认完全开放（tools.rs:40-55，向后兼容）。

| 反证 | 结论 |
|---|---|
| forward_reason 可能仅内部调用 | `pub fn`（reasoning.rs:25），唯一生产调用者 kg_reasoning.rs:129 ← execute_kg_forward_reason ← MCP dispatch。**可达** |
| 用户不能控制规则 | kg_reasoning.rs:119-128 从 `req.data.get("rules")` 反序列化 InferenceRule——用户完全控制 |
| 用户不能填充图 | dispatch.rs:336 `KgAddTriple` ← MCP `kg_add`——用户可控 |
| 可能有 binding 上限 | grep MAX_BINDINGS/MAX_PREMISES/MAX_RULES 在 kg_reasoner/ 内零结果 |

**无法反证**。这是真实的算法资源 DoS：单个 MCP 请求 `{rules:[<多条全通配符前提规则>]}` 针对预填充的 N 条三元组图 → O(N^k) 内存/CPU × 10 轮。

**修复**：在 apply_rule 的嵌套循环中加 `all_bindings.len()` 硬上限（如 10000），超限返回 Err；或在 execute_kg_forward_reason 入口限制规则数/前提数。

---

## 🟠 级

### 🟠-1 — ripple 传播用 boosted 分数 vs raw 分数不一致比较 → 排序失真

**位置**：`graph_rag/ripple.rs:87-92,103`

```rust
87  if let Some(&(existing_score, existing_hops)) = visited.get(&entity)
88      && existing_score >= score        // existing_score = 已 boosted 的 final_score
89      && existing_hops <= hops
90  {
91      continue;                          // ← 丢弃更优路径
92  }
...
97  let final_score = if is_hotspot {
98      score * config.hotspot_boost        // ← 1.5x 加成
99  } else { score };
103 visited.insert(entity.clone(), (final_score, hops));  // ← 存 boosted 分数
```

**失真实例**：实体 E 是热点。首路径 raw=0.5 → 存 final=0.75。后路径 raw=0.6（应 boost 到 0.9）。:88 `0.75 >= 0.6` 为真 → **丢弃 0.9 的更优路径**。`expand_neighbors`（:156-161）重复同一不一致比较。

| 反证 | 结论 |
|---|---|
| hotspot_boost 可能 ≤1 | config.hotspot_boost 默认 1.5（>1），使 boosted > raw → 必然丢弃更优 raw 路径 |
| 后路径 raw 可能不更高 | 若所有路径 raw 相同则无失真。但多跳图路径 raw 分散，存在更优路径被丢弃的实例 |

**修复**：比较前统一 boost 入站分数（或存 raw 分数而非 final）。

### 🟠-2 — KG 双图漂移：executor 写共享 KgManager，GraphRagEngine 用私有 KG

**位置**：
- 权威共享 KG：`executor/state.rs:80` `kg_graphs: RwLock<KgManager>`
- 写入共享 KG：`executor/graph_rag.rs:50-62` `kg.add_triple(...)`
- 私有 KG（推理/重排实际使用）：`graph_rag/engine.rs:60` `pub(crate) kg: KnowledgeGraph`，初始化 :83 `KnowledgeGraph::new()`（空）
- 喂入私有 KG：`executor/graph_rag.rs:45` `engine.insert_doc(...)`（自行抽取+构建）
- 推理使用私有 KG：`engine.rs:209` `graph_rerank(&fused, &self.kg, ...)`、`:237` `detect_communities(&self.kg)`

任何非 doc-insert 的变更（规则添加、forward_reason、删除、kg_ops 直写 KgManager）只更新一侧 → 推理使用的图偏离权威图。

| 反证 | 结论 |
|---|---|
| insert_doc 可能同步两边 | insert_doc 只喂私有 KG（engine.rs）；graph_rag.rs:50-62 单独写共享 KG。仅 doc-insert 路径两边都写，其他路径不同步 |
| 两个 KG 可能是同一个引用 | engine.rs:83 `KnowledgeGraph::new()` 独立实例，非引用 KgManager 的内部图 |

**修复**：GraphRagEngine 持有 KgManager 的引用/Arc，或定期同步。

### 🟠-3 — GraphStreamIndex 无持久化 → 重启数据丢失

**位置**：`graph_stream/index.rs:30-149`

无 save/write/persist/serialize_to_disk/flush/snapshot 方法。`freeze()`(:131) 和 `compact()`(:136) 都是内存操作。grep graph_stream/ 仅有 `#[derive(Serialize,Deserialize)]` 数据结构，无 I/O。重启时 `backup_v3_sections.rs:283` 重建**空**索引 `GraphStreamIndex::with_default()`。

| 反证 | 结论 |
|---|---|
| 可能有单独的持久化路径 | grep 确认 graph_stream/ 内零写入磁盘操作 |
| 数据可能从 WAL 重建 | 无 WAL replay 回填 GraphStreamIndex 的代码（报告 17 确认 WAL replay 只回放 KV，不回填流图） |

**修复**：增加 save/load 或从记录重放。

### 🟠-4 — matches_props 仅匹配 "name"，忽略所有其他属性 → Cypher 谓词静默无效

**位置**：`graph_store/pattern_engine.rs:267-277`

```rust
267  fn matches_props(&self, node: &NodePattern, vertex_label: &str) -> bool {
268      for (key, val) in &node.props {
269          if key == "name" {
270              if val.as_str() != Some(vertex_label) { return false; }
271          }
272          // 其他属性暂不支持（GraphStore 当前只有 label）
273      }
274      true   // ← 非 name 属性一律通过
275  }
```

`{age: 30}` 等谓词被静默当 always-true。`apply_filters`（:300-306）重复此行为。

| 反证 | 结论 |
|---|---|
| GraphStore 可能确实只存 label | 注释 :272 自述如此。但 Cypher 接口接受任意属性谓词 → 用户以为在过滤，实际返回全部 → **静默错误结果** |
| 应返回 error 而非静默通过 | 返回 true 让无效谓词静默通过——比 error 更危险（用户信任结果） |

**修复**：至少 warn! 日志未支持的属性，或返回明确错误。

---

## 🟡 级

| ID | 位置 | 说明 |
|---|---|---|
| 🟡-1 | `graph_store/types.rs:288-295` `remove_edge` | `edge_count -= 1`（:291-293）非幂等——重复 remove 同一 edge_id 递减两次。tombstone insert（csr.rs:69）幂等但 count 不检查"已墓碑"。无 double-decrement（度按需计算）。 |
| 🟡-2 | `graph_rag/gnn_search.rs:46` | `dim = embeddings.values().next().map(|v| v.len())` — HashMap 迭代顺序随机 → 异构维度时 dim 非确定性。下游 :54-57 用此 dim 做 fallback 向量，与实际实体维度可能不匹配。 |
| 🟡-3 | `graph_store/csr.rs:35` tombstones | `HashSet<u64>` 仅在 `compact()`(:156) 清理。两次 compact 间随 remove 单调增长，无 cap。每个 CsrAdjacency 各一份（out+in）。 |
| 🟡-4 | `kg_reasoner/graph.rs:52` derived | `HashSet<Triple>` 仅插入(reasoning.rs:52)，从不 clear/retain。迭代有上限(10)但集合大小无界——跨推理轮次累积。 |
| 🟡-5 | `graph_stream/sketch.rs:18` degree_summary | `HashMap<String, NodeDegree>` 每 add_edge 更新(sketch.rs:111,115-123)，无淘汰。随唯一节点名无限增长。 |

---

## ⚪ 级

（本模块无独立死代码项——所有子模块均有生产接线。）

---

## 系统性观察

1. **算法 DoS 是新缺陷家族**（🔴-1）：与 fsync 盲区、写了不读、修了一半并列。kg_reasoner 的笛卡尔积 join 是经典 JOIN 放大攻击的变体——用户控制规则结构 + 图大小 + 通配符宽度。现有的 DoS 测试套件不含此向量。

2. **双状态源漂移**（🟠-2）：与 24-pks_backend GC↔TimestampOracle 不接线同类——存在两个"真相源"（共享 KgManager vs 私有 KG），仅在特定路径同步。与 17-wal ARIES 死代码、18-pax delta 不读回同类——"基础设施存在但未正确连线"。

3. **内存安全无虞**（保留）：全树零 unsafe。Rust borrow checker 保证 `&mut self`（insert/remove）与 `&self`（search）不别名。这是图模块的架构优势。

4. **静默错误 > 显式错误**（🟠-4）：matches_props 对不支持的属性返回 true 而非 error——用户得到"看似正确实则错误"的结果。这与 fail-open 模式（25-crypto_guard guard.rs:261）在危害性上同类。

---

## 优先级矩阵

| 优先级 | ID | 问题 | 修复成本 |
|---|---|---|---|
| P0 | 🔴-1 | apply_rule 笛卡尔积 DoS | 中（加 binding 上限 + 规则/前提数限制） |
| P1 | 🟠-1 | ripple 分数比较不一致 | 低（统一 boost 基准） |
| P1 | 🟠-2 | KG 双图漂移 | 中（共享引用或定期同步） |
| P1 | 🟠-3 | GraphStreamIndex 无持久化 | 中（加 save/load） |
| P1 | 🟠-4 | matches_props 静默忽略 | 低（warn! 或 error） |
| P2 | 🟡-1~5 | 非幂等/非确定/无界增长 | 各低-中 |

---

## 验证门

- [x] 🔴-1 全链 file:line 已由子代理 + 主代理交叉核验（MCP handlers → tools → route → dispatch → kg_reasoning → reasoning）
- [x] apply_rule 无 binding 上限已 grep 确认（kg_reasoner/ 内零 MAX_BINDINGS）
- [x] DoS 测试未覆盖已 grep 确认
- [x] ripple.rs:87-103 已子代理读取确认 boosted-vs-raw 不一致
- [x] matches_props:267-277 已子代理读取确认仅匹配 name
- [x] 零 unsafe 已 grep 确认（全 graph 树）
- [x] 反证表无空行
- [x] 无生产可达 panic（borrow checker 保证 + 零 unsafe）
