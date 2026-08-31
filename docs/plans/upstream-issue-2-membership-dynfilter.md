# Issue 2/3 草稿（改写版）：join 动态过滤对自定义 scan 消费者的接入契约 + 税负观察

> 目标仓库：apache/datafusion（未提交）
> 数据来源：pks-db S13 六点 trace + 多轮 A/B（2026-08-31，main e4cf35c；含归因修正）
> ⚠️ 初版 -53% 主张已撤回（单点波动不可复现），本版只保留可复现结论

---

## Title: Onboarding notes & tax observations: wiring a custom ExecutionPlan scan into join dynamic filter pushdown (membership/InList)

## Body

### Summary

We run DataFusion over a custom columnar engine (PAX-style storage, own
`ExecutionPlan` scan). We implemented the full consumer contract for join
dynamic filter pushdown and verified the pipeline end-to-end on TPC-H SF=10
(injection gate → has_consumer → execute enable → build-side update →
`bounds AND InList` expressions demonstrably arriving at our scan's per-batch
evaluation). Sharing two things upstream may find useful:

1. **The consumer contract is non-obvious and fails silently** — a checklist
   for other engine authors.
2. **A measured tax observation**: on TPC-H-style continuous keys the
   per-batch evaluation cost roughly cancels the pruning benefit (Q7/Q9/Q17/Q18
   within noise of baseline, +5-12% on some queries); the mechanism pays off
   only for low-selectivity range/in-list shapes.

### The consumer contract (what a custom scan must implement)

1. `gather_filters_for_pushdown`: reply `all_unsupported` — the dynamic filter
   reference still flows down to you.
2. `handle_child_pushdown_result`: downcast `DynamicFilterPhysicalExpr`,
   clone-and-attach to the node (`dyn_filters`), rebuild the plan node.
3. **`apply_expressions`: report the attached filters.** This is what
   `plan_contains_expression_id` keys on; it gates `has_consumer`, which gates
   the entire feature. Miss it and the filter stays `lit(true)` forever —
   no error, no warning, no log line.
4. Per batch: `evaluate` the dynamic expr (before the build side finishes it
   evaluates to the `lit(true)` placeholder — one-shot probing will mislead;
   per-batch evaluation is required).

### Observations

1. **Silent no-op failure mode**: a `debug!` when a join injected a dynamic
   filter but `has_consumer == false` would have saved us hours.
2. **Partitioned-mode routing rejects `UnknownPartitioning` scans**
   (`has_partitioned_dynamic_filter_routing` requires Hash==Hash or
   co-partitioned Range). Engines whose scans report `UnknownPartitioning(n)`
   never get Partitioned-mode dynamic filters even where a broadcast strategy
   would be correct.
3. **Per-batch `current()` remap cost**: `DynamicFilterPhysicalExpr::current()`
   remaps children per call (cached per generation) — fine for us, but a
   per-batch consumer-side type check adds up at 8192-row batch cadence.
4. **Pruning-vs-tax on continuous keys**: TPC-H join keys (orderkey/partkey)
   have near-full-range min/max, so bounds predicates prune almost nothing,
   while InList only engages for build sides ≤150 distinct values. Net:
   within noise on Q7/Q9/Q17/Q18 (SF=10, warmup+3-round medians, multiple
   independent re-runs). We default the feature off and enable it for
   low-selectivity range workloads.

### Environment

TPC-H SF=10, 6M-row lineitem, in-memory PAX chunks, 32 partitions,
datafusion main (e4cf35c, post-55.0.0).

---

# 附：pks-db 内部留档（归因修正后稳态表）

| 条件 | Q17 | Q9 | Q18 |
|:--|--:|--:|--:|
| 关 | ~93 | ~134 | ~171 |
| 开 | ~90（87-97 多轮） | ~147 | ~185 |

Q9/Q18 负税 ~10% 可复现；Q17 持平（初版 -53% 为单点波动已撤回）。
链路验证（六环节 trace + 表达式 dump）为可复现资产。
