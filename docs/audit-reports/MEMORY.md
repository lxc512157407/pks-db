# 存储审计记忆 — 批次 15（2026-08-10）

## 模块概况

- **kg_reasoner**：基于 GraphStore（CSR）的三元组存储 + 规则推理引擎，支持前向/后向推理。
- **learned_index_pla**：6 种学习型索引（PLA/LIPP/HIRE/WALDEN/SelfDesigning/Riemann）共存，无统一 trait。
- **graph_stream**：流式图边插入 + MinHash/Sketch 权重摘要，与 KnowledgeGraph 共享 GraphStore 底座。

## 关键决策与约束

1. **`train()` 输入验证已强化**：长度断言 + 有限值检查，拒绝 NaN/Inf 输入（`pla.rs:112-122`）。
2. **推理迭代上限已常量提取**：`DEFAULT_FORWARD_REASON_MAX_ITERATIONS = 10`（`reasoning.rs:19`）。
3. **规则推理 DoS 防护已量化**：`MAX_RULE_BINDINGS = 10_000` 截断嵌套循环 join（`reasoning.rs:32`）。
4. **`query_count: AtomicU64` 仅用于统计**：KnowledgeGraph 整体非线程安全，需外部 `RwLock` 保护（`graph.rs:31-35`）。
5. **`lookup()` 副作用模式**：4 种 learned index 通过 `&mut self` 更新统计字段，API 文档已显式标注。

## 待后续批次跟进

- 6 种 learned index 统一 trait 的 cost/benefit 重新评估（当前建议外部 adapter）。
- `remove_triple` 若需真正删除语义，需 GraphStore 补删边能力 + WAL 支持。

## 相关文件

- 详细记忆：`storage-audit-batch15-20260810.md`
- 审计 SOP：`docs/AUDIT-SOP.md`
- 架构文档：`docs/architecture.md`
