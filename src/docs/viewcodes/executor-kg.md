# executor/kg_ops + kg_reasoning + storage/kg_reasoner 模块审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-07
> 审核者：ZCode
> 审核范围：
> - `src/executor/kg_ops.rs` (148L) — 三元组增删
> - `src/executor/kg_reasoning.rs` (192L) — 路径查询/传递闭包/前向推理/统计
> - `src/storage/kg_reasoner/` (1319L) — 类型定义/图存储/推理引擎/查询优化/全局管理器
> 合计约 1559 行

---

## 0. 范围与基线

| 项 | 内容 |
|---|---|
| 模块职责 | 知识图谱三元组 CRUD + 路径推理/传递闭包/前向规则推理/统计 |
| 生产入口 | `execute_kg_add_triple` / `execute_kg_query` / `execute_kg_path_query` / `execute_kg_transitive_closure` / `execute_kg_forward_reason` / `execute_kg_stats` |
| 调用方 | `dispatch.rs:331-336`（全量接线） |
| 对外 API | `DsqpOperation::Kg*` 通过 dispatch 路由；`GraphRagEngine` 通过 `shared_arc` 共享同一份 `Arc<RwLock<KnowledgeGraph>>` |
| 测试 | `kg_reasoner/tests.rs` / `kg_reasoner/batch_tests.rs` / `kg_reasoner/manager_tests.rs` / `executor/kg_reasoning_tests.rs` |

---

## 1. 架构与调用链验证

### 1.1 执行路径

```
dispatch.rs (DsqpOperation::Kg*)
  ├─ kg_ops.rs:24   execute_kg_add_triple      ← kg_add_triple
  ├─ kg_ops.rs:93   execute_kg_query           ← kg_query
  ├─ kg_reasoning.rs:31 execute_kg_path_query         ← kg_path_query
  ├─ kg_reasoning.rs:72 execute_kg_transitive_closure  ← kg_transitive_closure
  ├─ kg_reasoning.rs:113 execute_kg_forward_reason     ← kg_forward_reason
  └─ kg_reasoning.rs:164 execute_kg_stats              ← kg_stats

存储层调用链：
  kg_ops / kg_reasoning
    → KgManager::get_or_create / get / get_mut / shared_arc
      → KnowledgeGraph::add_triple / query_immutable / path_query / transitive_closure / forward_reason / stats
        → GraphStore CSR 邻居查找 (out_neighbors_all / in_neighbors_all / edge_label / edge_endpoints)
        → predicate_to_eids 轻量倒排
```

### 1.2 反证（铁律 3）

- 6 个 `execute_kg_*` **唯一**生产调用点 = `dispatch.rs:331-336`（grep 全仓共 6 处）。
- `backward_chain` **唯一**生产调用点 = `storage/kg_reasoner/batch.rs`（Atom 算子级批处理），非 executor 直接路由。
- `GraphRagEngine::with_shared_kg` **唯一**构造点 = `executor/graph_rag.rs:56`，`shared_kg` 来自 `kg_graphs().write().shared_arc(table)`。
- `KgManager::shared_arc` **唯一**调用点 = `executor/graph_rag.rs:49-52`。

**结论**：KG 全链路接线完整，executor → KgManager → KnowledgeGraph → GraphStore 四层架构清晰。

---

## 2. 保留勿动（已验证正确）

| 项 | 位置 | 说明 |
|---|---|---|
| DoS 防护 — 规则数上限 | `kg_reasoning.rs:122` | `MAX_RULES_PER_REQUEST = 256`，防止单请求海量规则注入 |
| DoS 防护 — 绑定数上限 | `reasoning.rs:24` | `MAX_RULE_BINDINGS = 10_000`，嵌套循环 join 笛卡尔积截断点 |
| 查询优化 — 四路策略 | `query.rs:27-101` | subject/object/predicate/wildcard 分别走 CSR 出边/入边/倒排/全图扫描 |
| 幂等去重 — 添加前检查 | `graph.rs:122-125` | `contains_triple` O(degree) 检查，避免重复三元组 |
| 并发安全 — 读写锁分层 | `manager.rs:31-47` | 外层 `RwLock<KgManager>` 保护 HashMap，内层 `Arc<RwLock<KnowledgeGraph>>` 保护单图 |
| 双图漂移修复 | `graph_rag.rs:46-56` / `manager.rs:54-60` | `shared_arc` 返回 Arc 引用，GraphRagEngine 与 KgManager 共享同一份图 |
| CSR 冻结/压缩 | `graph.rs:276-288` | `freeze`/`compact` 批量导入后加速查询 |
| AtomicU64 查询计数 | `graph.rs:54` / `query.rs:15-17` | `query_count` 支持 `&self` 只读统计路径 |
| `?` 变量通配 | `types.rs:41-61` / `query.rs:28-29` | `?` 前缀识别变量，`bindings` 返回模式到实际值映射 |

---

## 3. 发现项（按 AUDIT-SOP 12 类）

### 🟡-1 — `forward_reason` 忽略 `add_triple` 返回值，导致 `new_triples` 可能被高计

**位置**：`reasoning.rs:59-63`

```rust
for triple in to_add {
    self.derived.insert(triple.clone());
    self.add_triple(triple);  // ← 返回值被忽略！
    new_triples += 1;
}
```

**问题**：`add_triple` 返回 `bool`（`false` = 三元组已存在），但此处无条件 `new_triples += 1`。虽然在单轮 `forward_reason` 内部 `to_add` 已通过 `!self.contains_triple && !self.derived.contains` 去重，`add_triple` 理论上应恒返回 `true`。但存在两种边缘场景导致 `add_triple` 返回 `false`：
1. 前序迭代已将该三元组加入 base graph（`contains_triple` 在 `to_add` 构建与 `add_triple` 调用之间被其他逻辑修改）。
2. `GraphStore::add_edge` 在内部返回已存在的 edge id（实现层行为，当前未验证但理论上可能）。

**影响**：`new_triples` 可能大于实际新增三元组数，导致 `DsqpResponse` 中 `total` / `derived_triples` 字段虚高。对后续依赖 `new_triples` 的业务逻辑产生误导。

**修复建议**：改为 `if self.add_triple(triple) { new_triples += 1; }` 或分离 `derived.insert` 与 `add_triple` 的语义（前者只记缓存，后者只写 base graph）。

---

### 🟡-2 — `KgManager` 的 `get_or_create` / `get` / `get_mut` 在 RwLock poison 时 panic

**位置**：`manager.rs:36` / `manager.rs:41` / `manager.rs:46`

```rust
pub fn get_or_create(&mut self, name: &str) -> RwLockWriteGuard<'_, KnowledgeGraph> {
    self.graphs
        .entry(name.to_string())
        .or_insert_with(|| Arc::new(RwLock::new(KnowledgeGraph::new())))
        .write()          // ← panic on poison
        .unwrap()         // ← explicit unwrap
}

pub fn get(&self, name: &str) -> Option<RwLockReadGuard<'_, KnowledgeGraph>> {
    self.graphs.get(name).map(|arc| arc.read().unwrap())  // ← panic on poison
}

pub fn get_mut(&mut self, name: &str) -> Option<RwLockWriteGuard<'_, KnowledgeGraph>> {
    self.graphs.get(name).map(|arc| arc.write().unwrap()) // ← panic on poison
}
```

**问题**：`RwLock::write()` / `RwLock::read()` 在 lock 被 poison 时返回 `PoisonError`，随后 `unwrap()` 将整个进程 panic。知识图谱推理异常（如前向推理规则 panic）即可 poison 对应表的 `RwLock`，后续所有 `kg_add_triple` / `kg_query` 操作全部崩溃。

**影响**：单点 poison 导致整张 KG 表不可用，属于可用性级缺陷。

**修复建议**：将 `unwrap()` 改为 `map_err(|e| PksError::Internal(format!("知识图谱锁中毒: {}", e)))`，在 executor 层捕获并返回 `DsqpResponse` error，或实现 poison 恢复逻辑（`PoisonError::into_inner`）。

---

### 🟡-3 — `TriplePattern::matches` 将 `?` 前缀字符串视为变量，literal `?` 无法查询

**位置**：`types.rs:41-61`

```rust
pub fn matches(&self, triple: &Triple) -> bool {
    if let Some(ref s) = self.subject
        && !s.starts_with('?')
        && s != &triple.subject
    { return false; }
    // predicate / object 同理
    true
}
```

**问题**：`?` 是 SPARQL/Cypher 风格的变量通配符约定，但未在文档中声明。若用户实体名本身以 `?` 开头（如 MCP 工具名 `?tool`、或某些命名空间），无法精确匹配——所有 `?` 前缀字段被当作 wildcard。

**影响**：极低概率触发（以 `?` 开头的实体名罕见），但属于静默语义陷阱：用户输入 `?foo` 期望精确匹配，实际返回所有匹配其余字段的三元组。

**修复建议**：在 `TriplePattern` 增加 `use_wildcard: bool` 字段，或改用显式变量占位符（如 `$var`）并保留 `?` 为 literal。

---

### 🟡-4 — `execute_kg_add_triple` 批量模式静默跳过无 `subject`/`predicate`/`object` 键的条目

**位置**：`kg_ops.rs:50-64`

```rust
if let Some(entries) = req.data.get("entries").and_then(|v| v.as_array()) {
    for entry in entries {
        if let Some(map) = entry.as_object() {
            let s = map.get("subject").and_then(|v| v.as_str()).unwrap_or(subject);
            let p = map.get("predicate").and_then(|v| v.as_str()).unwrap_or(predicate);
            let o = map.get("object").and_then(|v| v.as_str()).unwrap_or(object);
            if graph.add_triple(Triple::new(s, p, o)) {
                added += 1;
            }
        }
    }
}
```

**问题**：当 `entries` 数组中某个元素是 `{}`（空对象）或仅包含非 `subject`/`predicate`/`object` 字段（如 `{"foo": "bar"}`）时，`s`/`p`/`o` 会退化为请求级默认值。这意味着一条完全不同的三元组被静默添加，且用户无法区分哪些条目使用了默认值。

**影响**：
- 数据污染：空对象条目意外添加 `(subject, predicate, object)` 默认三元组。
- 审计盲区：`added` 计数包含这些意外三元组，用户以为 `N` 条都被正确处理。

**修复建议**：对 `entries` 中缺少 `subject`/`predicate`/`object` 的条目返回 `ValidationError`，或至少跳过并记录 warning。

---

## 4. 测试覆盖评估

| 测试文件 | 测试数 | 覆盖范围 | 缺口 |
|---|---|---|---|
| `storage/kg_reasoner/tests.rs` | ~15 | TriplePattern::matches / KnowledgeGraph::add_triple/remove_triple/query/path_query/transitive_closure/forward_reason | **不覆盖** `KgManager` poison 场景 / `query_immutable` 四路策略分支覆盖 |
| `storage/kg_reasoner/batch_tests.rs` | ~10 | BatchOp / OpBatchProcessor / ScheduleMode | 覆盖 batch 算子，不覆盖 reasoning 本身 |
| `storage/kg_reasoner/manager_tests.rs` | ~5 | KgManager::get_or_create / list / export/import | 不覆盖 poison / shared_arc 并发 |
| `executor/kg_reasoning_tests.rs` | ~8 | execute_kg_path_query / transitive_closure / forward_reason / stats | **不覆盖** `forward_reason` new_triples 计数正确性 / `KgManager` 可用性 |

**缺口说明**：
- 🟡-1（`forward_reason` 高计）无回归测试。
- 🟡-2（`KgManager` poison）无测试。
- `query_immutable` predicate-only 路径在 `kg_reasoner/tests.rs` 中无独立覆盖（仅被 `forward_reason` 间接触发）。

---

## 5. 审计总结

| 严重度 | 数量 | 说明 |
|---|---|---|
| 🔴 P0 | 0 | 无内存安全 / 崩溃 / 数据丢失级缺陷 |
| 🟠 P1 | 0 | 无安全绕过 / 事务一致性破坏 |
| 🟡 P2 | 4 | 计数正确性 (1)、可用性 (1)、数据质量 (1)、语义陷阱 (1) |
| ⚪ P3 | 0 | 无 |

**整体评价**：`kg_ops` + `kg_reasoning` 架构成熟，GraphStore CSR 底座 + 四路查询优化 + DoS 防护（规则数/绑定数双上限）均到位。主要风险集中在 `forward_reason` 的计数正确性（🟡-1）和 `KgManager` 的 poison 可用性（🟡-2）。前者属于逻辑瑕疵，后者属于生产可用性隐患。

---

## 6. 文件清单

| 文件 | 行数 | 状态 |
|---|---|---|
| `src/executor/kg_ops.rs` | 148 | 已读 |
| `src/executor/kg_reasoning.rs` | 192 | 已读 |
| `src/storage/kg_reasoner/mod.rs` | 32 | 已读 |
| `src/storage/kg_reasoner/types.rs` | 168 | 已读 |
| `src/storage/kg_reasoner/graph.rs` | 289 | 已读 |
| `src/storage/kg_reasoner/reasoning.rs` | 300 | 已读 |
| `src/storage/kg_reasoner/query.rs` | 103 | 已读 |
| `src/storage/kg_reasoner/manager.rs` | 87 | 已读 |
| `src/storage/kg_reasoner/batch.rs` | ~120 | 已 grep（backward_chain 调用方） |
| `src/executor/graph_rag.rs` | ~120 | 已读（shared_arc 调用方） |
| `src/executor/dispatch.rs` | :331-336 | 已 grep（生产接线） |
| 合计 | ~1559 | — |
