# Issue 3/3 草稿：join 键 IS NOT NULL 全量下推在无统计 provider 上不可消除

> 目标仓库：apache/datafusion（未提交）
> 数据来源：pks-db plan39 Q8 探针（explain 输出，2026-08-30）

---

## Title: Join-key `IS NOT NULL` filters survive to execution when the provider can't prove non-nullability — 6M-row eval + full batch copy per query

## Body

### Summary

On TPC-H SF=10 via a custom `TableProvider`/`ExecutionPlan` (PAX columnar
engine), every join query carries a `FilterExec: l_suppkey IS NOT NULL OR NULL`
with **selectivity = 100% (6.00M/6.00M)** — the filter passes every row but
still costs a full evaluation plus a full 280MB batch copy per scan. Root cause
chain:

1. Our DDL defaults columns to nullable, so join-key nullability is `true`.
2. DataFusion (correctly) builds the null-rejecting `IS NOT NULL` filter for
   inner-join keys and pushes it to the scan.
3. Nothing can eliminate it: the optimizer needs proof of non-nullability
   (constraints or statistics), and a custom provider that reports no column
   statistics gets no such proof.

### What we checked

- The filter is genuinely 100%-pass on this data (TPC-H keys are never NULL).
- `show statistics`-style pruning paths require the provider to report
  `ColumnStatistics.null_count = Some(0)` (or a NOT NULL constraint) — the
  standard custom-provider path leaves this unset.

### Suggestions

1. **Make null-count-based elimination work for pushdown filters**, not just
   scan pruning: if `null_count == Exact(0)` is reported, the pushed
   `IS NOT NULL` FilterExec should be removed by an optimizer rule
   (if this exists today, it did not fire for us — worth a doc note on what
   a provider must implement for it to engage).
2. Alternatively/additionally: **a `FilterExec` fast path when the predicate
   is provably all-true on the batch statistics path** (e.g. cache the
   null_count of the first batch per column and skip re-evaluation).
   A 100%-selectivity filter paying a full copy is a measurable tax on
   memory-resident engines.
3. Documentation angle: a short guide on "how to make your custom provider
   statistic-aware enough for filter elimination" would cover null_count,
   min/max, and distinct_count with the optimizer rules each unlocks.

### Measured impact (our engine)

TPC-H SF=10, 22-query suite: every join query pays ~5-10ms per 6M-row scan
(eval + copy). Not dominant for us (scan decode is bigger), but for
memory-resident providers it's pure overhead that upstream elimination
would remove entirely.

---

# 附：pks-db 内部留档

- 探针证据：plan39 §S11 Q8 段（explain selectivity=100% 6.00M/6.00M）
- 我们侧已判"不过 2x 门"（解码税是大头），此 issue 定位=低成本上游改进
  + provider 统计文档，非我们的性能救命稻草
- 若未来做 FORBP 帧头 chunk 级 null 计数，本刀在我们侧零成本复活
  （provider 上报 Exact(0) → 优化器消过滤器）
