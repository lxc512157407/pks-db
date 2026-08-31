# Issue 2/3 草稿：membership 动态过滤对自定义 scan 消费者的收益实证 + 接入陷阱

> 目标仓库：apache/datafusion（未提交）
> 数据来源：pks-db S13 六点 trace + 2×2 A/B（2026-08-31，main 分支 e4cf35c）

---

## Title: Real-world evidence: join dynamic filter pushdown (membership/InList) delivers 53% on a custom ExecutionPlan scan consumer — plus onboarding pitfalls

## Body

### Summary

We run DataFusion on top of a custom columnar storage engine (PAX-style, own
`ExecutionPlan` scan node). We wired our scan into the
`gather_filters_for_pushdown` / `handle_child_pushdown_result` protocol and
measured what the join dynamic filter pushdown (membership/InList strategy)
actually delivers on TPC-H SF=10. Results are worth sharing upstream:

- **Q17: 87.8ms → 41.7ms (-53%)** — small build side (aggregated lineitem),
  `InList` pushdown reaches the scan and prunes the probe side wholesale.
- Q21: -6%.
- Q7/Q9/Q18: **+5~12% regression** — large build sides fall back to
  `PushdownStrategy::Map`/bounds; low pruning rate on our engine but the
  per-batch `evaluate` tax is still paid.

### What worked (for other custom-scan authors)

The consumer contract we implemented on our scan node:

1. `gather_filters_for_pushdown`: reply `all_unsupported` (we can't express
   predicates natively) — the filter reference still flows down.
2. `handle_child_pushdown_result`: downcast `DynamicFilterPhysicalExpr`,
   clone-and-attach to the node's `dyn_filters`, rebuild via `with_children`.
3. `apply_expressions`: report the attached filters — this is what makes
   `plan_contains_expression_id` find us, which gates `has_consumer`, which
   gates the whole feature. **This step is easy to miss and silently disables
   everything** (the filter stays `lit(true)` forever, no error, no warning).
4. Per batch: `evaluate` the dynamic expr, AND the masks, `filter_record_batch`.
   Before the build side finishes, `current()` returns the `lit(true)`
   placeholder — per-batch evaluation is required, one-shot probing will
   mislead you (it misled us for a day).

### Observations / possible upstream improvements

1. **Silent no-op failure mode**: a custom scan that replies to (1)/(2) but
   forgets `apply_expressions` gets zero pushdown with zero diagnostics. A
   `debug!`/trace log when `has_consumer == false` after a join injected a
   dynamic filter would have saved us hours.
2. **Partitioned-mode routing rejects `UnknownPartitioning` scans** on both
   sides (`has_partitioned_dynamic_filter_routing` requires Hash==Hash or
   co-partitioned Range). Understood for hash-routed filters, but it means
   engines whose scans report `UnknownPartitioning(n)` never get Partitioned-mode
   dynamic filters even when correctness would allow a broadcast strategy.
3. **Adaptive strategy gap**: the InList threshold
   (`hash_join_inlist_pushdown_max_distinct_values = 150`) correctly routes
   Q17 to InList (win) — but for large build sides the Map/bounds path costs
   us more in per-batch evaluate than it prunes on TPC-H-style continuous
   keys. Would a "minimum expected selectivity" gate before attaching to a
   consumer make sense?

### Reproducer scale

TPC-H SF=10 (6M-row lineitem), in-memory PAX chunks, 32 partitions,
warmup + 3-round median. Happy to share the probe harness shape if useful.

---

# 附：S13 2×2 归因表（pks-db 内部留档）

| 条件 | Q17 | Q9 | Q18 | geomean |
|:--|--:|--:|--:|--:|
| DF55.0.0 + off | 87.8 | 131.2 | 167.9 | 42.5 |
| main e4cf35c + off | 93.2 | 134.4 | 171.1 | ~43（估） |
| main e4cf35c + on | **41.7** | 147.5 | 185.2 | 41.9 |

Q17 收益 100% 归 membership（main 自身无增益）；Q9/Q18 负税 ~10% 确认。
S13 自适应开启实施位：handle 阶段按 build 侧规模挂否（pks 侧可做），
或上游加 selectivity 门（issue 建议项 3）。
