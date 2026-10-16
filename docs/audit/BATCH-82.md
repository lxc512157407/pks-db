# BATCH-82 登记册（duckdb 线方案 B 第二刀：quantile_disc/approx_top_k UDAF，2026-10-16）

- 编号说明：duckdb-slt 方案 B（轻量收编）第二刀；BATCH-80/81 已被动态除法与跑批器死锁根修占用
- 改动面：`crates/pks-datafusion/src/mysql_type_bridge/duckdb_aggs.rs`（新）+ mod.rs/external.rs 挂载两行

## 一、方案 B 首批收益实锚（本批前置，batch4 已入库函数的验收）

同 20 文件对拍（10-11 三分片基线 vs 当前引擎）：

| 指标 | 旧引擎 | 当前引擎 | Δ |
|---|---|---|---|
| pass | 12 | **260** | **+248** |
| batch4 族 Invalid function（strftime/strptime/try_strptime/regexp_extract_all/printf/prefix/suffix/damerau_levenshtein） | 464 | **2** | -462 |
| exec_err | 568 | 152 | -416 |

## 二、本批实现（两 DuckDB 专有聚合）

照 `ordered_set_udaf` 模式（Accumulator 全量驻留 + state=List + merge 全量合并）：

- **`quantile_disc(x, frac)`**：精确离散分位。**口径经语料五点实锚锁定：`idx = floor(frac × (N-1))`**（N=非空计数）——0.5/万行→4999 ✓、0.1→999 ✓、0.0→0 ✓、1.0→9999 ✓、0.9→8999 ✓。与 PG `percentile_disc`（ceil、1 起）不同实现文件，不共用偏移。
- **`approx_top_k(x, k)`**：频次 top-k 值列表，返回 `List(x)`。精确实现（语料可数场景精确解=近似解）。**频次分布经语料真表复刻校准**：`log(1+i²)::int` 是 **log10+round**（8:4376 > 7:3845 > 6:1216 > 5:385 > 4:121 → top5=[8,7,6,5,4] 期望实锚）；平票口径为保守推断（值降序），语料无平票场景。

## 三、验证

- 2 单测绿（五点分位 + log10 分布复刻）
- 定向重跑（两文件 59 查询）：**quantile_disc Invalid 52→1、approx_top_k 5→0**；pass 42。剩余 1 条 = `any_value 嵌套聚合` 既有面（BATCH-68 HAVING 包裹与 GROUP BY 聚合交互），非本批引入，归 BATCH-68 后续。

## 四、下批矿位（方案 B 第三刀候选，按指纹排序）

| 矿 | 条数 | 形态 |
|---|---|---|
| `timestamps` 表 not found | 37 | 前置 DDL/时间戳表构造缺（test_sum 族） |
| `Could not parse string` | 7 | strptime 边缘格式 |
| interval 形态 | 6 | Unsupported interval argument |
| HUGEINT/UBIGINT 类型 | 7 | DuckDB 专有宽类型（i128 映射） |

## 五、遗留

- duckdb 全量重跑（4,040 文件）待内存大窗口——本批与 batch4 的全量收益并账
- v14 四段/innodb v4/sysvars 终版验收同窗口（BATCH-81 §五同挂）
