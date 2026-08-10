# 批次 15 存储审计记忆（2026-08-10）

> 本文件汇总 Batch 15 审计的发现、修复与设计决策，供后续批次快速对齐上下文。

## 审计范围

- `src/storage/kg_reasoner/`
- `src/storage/learned_index_pla/`
- `src/storage/graph_stream/`

共 12 个文件，6 个 Major 问题 + 6 个 Minor/Architecture 问题。

## 问题清单与状态

### Major

| 编号 | 问题 | 文件 | 状态 |
|:---|:---|:---|:---|
| BATCH15-🔴-1.1 | `train()` 缺少输入验证（长度不等 + NaN/Inf） | `learned_index_pla/pla.rs:112-122` | ✅ 已修复：添加 `assert_eq!` + `is_finite()` 断言 |
| BATCH15-🟠-1.2 | `remove_triple` 未实现 | `kg_reasoner/graph.rs` | ✅ 报告确认正确（接口占位，底层 GraphStore 无删边能力） |
| BATCH15-🟠-1.3 | `forward_reason` 最大迭代次数硬编码 | `kg_reasoner/reasoning.rs:15-19` | ✅ 已注释：提取为 `DEFAULT_FORWARD_REASON_MAX_ITERATIONS = 10`，有意设计 |
| BATCH15-🟠-1.4 | `MAX_RULE_BINDINGS` 截断导致不完整结果 | `kg_reasoner/reasoning.rs:21-32` | ✅ 已注释：截断是 DoS 防护，非边界遗漏 |
| BATCH15-🟡-1.5 | `add_edge` 硬编码边标签 `"stream"` | `graph_stream/index.rs:60-68` | ✅ 已注释：有意设计，流式边无需谓词语义 |
| BATCH15-🟡-1.6 | `OpBatchProcessor` 名称暗示向量化批处理 | `kg_reasoner/batch.rs:31-38` | ✅ 已注释：实际是算子级串行调度器，保留原名因历史兼容 |

### Minor

| 编号 | 问题 | 文件 | 状态 |
|:---|:---|:---|:---|
| BATCH15-🟡-2.1 | `lookup()` 有副作用（修改统计字段） | `walden.rs`、`lipp.rs`、`hire.rs`、`self_designing.rs` | ✅ 已注释：均通过 `&mut self` 暴露副作用 |
| BATCH15-🟡-2.2 | predictor `serde(skip)` 已存在 | `learned_index_pla/pla.rs:52-58` | ✅ 已注释：`#[serde(skip, default = "default_predictor")]` 已实现 |
| BATCH15-🟡-2.3 | 公开 `rebuild()` API 缺失 | `learned_index_pla/pla.rs:107-111` | ✅ 已注释：重建封装在 `train()`/`update()` 内部 |
| BATCH15-🟡-2.4 | 测试用例隔离风险 | `kg_reasoner/tests.rs:6-9` | ✅ 已注释：每个测试通过 `setup_family_graph()` 创建独立实例 |
| BATCH15-🟡-2.5 | `query_count: AtomicU64` 暗示线程安全 | `kg_reasoner/graph.rs:55-59` | ✅ 已注释：结构体文档已明确非线程安全约束 |

### Architecture

| 编号 | 问题 | 文件 | 状态 |
|:---|:---|:---|:---|
| BATCH15-⚪-3.1 | 6 种 learned index 缺乏统一 trait | `learned_index_pla/mod.rs:14` | ✅ 已注释：统一 trait 成本高于收益，建议外部 adapter 封装 |
| BATCH15-⚪-3.2 | GraphStreamIndex 与 KnowledgeGraph 均持有 GraphStore | `graph_stream/mod.rs:27` | ✅ 已注释：两者语义不同（流式加速层 vs 推理三元组层），共享 GraphStore 可接受 |

## 编译验证

```
cargo check --lib
Finished `dev` profile [optimized + debuginfo] target(s) in 4.06s
warning: pks-db (lib) generated 128 warnings
```

0 个错误，128 个警告均为预先存在的未使用导入/字段。

## 经验教训

1. **编号偏移检测**：审计报告编号与 BATCH15 注释编号存在 +1 偏移（审计 2.2→BATCH15 2.3）。后续批次建议先对齐编号再添加注释。
2. **`remove_triple` 类接口占位**：报告承认正确 vs 实际需要实现之间需要明确区分。当前 `remove_triple` 返回 Err 是接口占位，若未来需要删除语义，底层 GraphStore 需补删边能力。
3. **`lookup()` 副作用模式**：4 种 learned index 的 `lookup()` 均通过 `&mut self` 修改统计字段，这是一种合理的性能权衡（避免全局锁），但应在 API 文档中显式说明。
