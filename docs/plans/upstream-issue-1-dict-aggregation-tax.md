# Issue 1/3 草稿：Dictionary group key 聚合税（S10 验尸数据）

> 目标仓库：apache/datafusion（尚未提交——等用户过目）
> 数据来源：pks-db plan39 S10 探针（2026-08-31 DF55 复测，探针代码 examples/dict_probe.rs）

---

## Title: Aggregation on Dictionary-encoded group keys is 27-37% slower than Utf8 (no dictionary-aware group-by)

## Body

### Summary

Aggregating on a `Dictionary(Int8, Utf8)` column is consistently **slower** than
the same aggregation on plain `Utf8`, across DataFusion 54.1.0 and 55.0.0. It
looks like the group key path casts dictionary arrays back to Utf8 at the
engine boundary, paying the unwrap cost without ever exploiting the encoding.

### Reproducer

Synthetic TPC-H `lineitem` shape, 6,000,000 rows, realistic low cardinality
(`l_returnflag` = 3 distinct values, `l_linestatus` = 2 distinct values).
Same data twice: once as `Utf8`, once as `Dictionary(Int8, Utf8)`, both loaded
as in-memory tables (no scan/IO in the measurement), 3 runs, median:

| workload | Utf8 | Dictionary(Int8, Utf8) | delta |
|---|--:|--:|---|
| group-by (l_returnflag, l_linestatus) + SUM/COUNT | 10.8 ms | 13.7 ms | **-27%** |
| equality filter + COUNT (54.1.0 run) | 2.7 ms | 3.5 ms | **-30%** |

Query shape (Q1-like):

```sql
SELECT l_returnflag, l_linestatus,
       SUM(l_quantity), SUM(l_extendedprice), COUNT(*)
FROM lineitem
GROUP BY l_returnflag, l_linestatus
```

### Expectation

For 3/2-distinct group keys the dictionary codes are effectively the group ids.
A dictionary-aware group-by could aggregate on the codes (`Int8`) directly and
materialize at most `distinct-values` strings — closer to "free" than to "27%
slower". DuckDB's DICTIONARY vector type gets this for free on the same shape.

### Environment

- datafusion 55.0.0 (also measured on 54.1.0: 14.0 vs 10.2 ms, -37%)
- Windows, rustc 1.95, in-memory MemTable (no Parquet involved)

### Related

- #23280 (aggregation-focused dictionary SLT tests) — the tests being landed
  suggest this area is active; this report adds a quantified regression-style
  data point with realistic TPC-H cardinalities.
- arrow-rs `compute::take` optimizations were suggested in earlier discussions
  of dictionary group keys.

Happy to turn the probe into a PR-able `datafusion-cli` / sqllogictest
reproducer if that's useful.

---

# 附：S13 探针判定记录（2026-08-31）

- 计划期 dump（51 处命中）：`dyn_filter[*] inner = Literal(Boolean(true))` —— 全是"未就绪"占位
- 执行期 dump（首批 batch）：`current() = Literal(Boolean(true))` —— **membership InList 从未 update 到达 scan 侧**
- DF55 `PushdownStrategy` 三态：Empty / InList（build 侧 ≤128KB 且 ≤150 distinct）/ Map（大 build 侧 hash 表引用）
  —— Q18 形态（6M 行 build 侧）只可能走 Map；但 Map 的 update 链没有抵达我们
  自定义 `PksScanExec`（ExecutionPlan filter_pushdown 协议消费者）
- 结论：membership 管道存在、scan 侧协议已接，**断点在 join→DynamicFilter update 的触发条件**
  （下一步：本地 clone 在 exec.rs update 调用点加 trace 定位断链，顺手做
  max_distinct_values=150 放宽 A/B）
