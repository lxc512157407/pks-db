# PG OLAP 功能面追评与补齐（2026-10-03）

> 决策文档 [`oltp-track-decision-20261002.md`](oltp-track-decision-20261002.md) 组合路线
> （`通用 OLTP × 强多模态`）的分析侧执行报告。OLAP 是 PKS 主场（PAX 列存 +
> DataFusion 55），本文给出**受理面矩阵 + 值级对拍 + 两个真实缺陷修复 + 两件
> PG 聚合补齐**，全部带可复现测试锚点。

## 结论速览

| 层 | 结果 |
|:---|:---|
| 受理面矩阵（32 项 PG 核心分析语句，真实 router 分发） | **32/32 通过**（`tests/olap_pg_matrix.rs`） |
| 值级对拍（PG 语义手算期望） | **全绿**（`tests/olap_pg_values.rs`：mode/percentile_disc/GS/ROLLUP/窗口帧/递归 CTE/FILTER/DISTINCT ON） |
| 发现并修复的产品 bug | **1 个**：`dedup_projection_names` 大写 FROM 失明 → 双列 GROUP BY 全灭 |
| 补齐的 PG 聚合 | **2 个 UDAF**：`percentile_disc` / `mode()`（含 WITHIN GROUP） |

对组合路线的含义：分析侧的受理面**已经打平 PG 常用集**（窗口/CTE/递归/GROUPING
SETS/ROLLUP/CUBE/FILTER/LATERAL/ordered-set 聚合全套），剩余差距不在 SQL 语义
而在执行面（EXPLAIN ANALYZE、CBO、物化视图接线——见 §5 待办）。

## 1. 受理面矩阵（32 项）

探针方法：`_olap_sales` 表（24 行，3 region × 2 cat）灌数后经
`PksSqlRouter::execute`（真实 DSQP/DataFusion 双路由仲裁）逐条执行，验收
可执行 + 行形状。覆盖：

- **聚合增强**：GROUP BY+HAVING、FILTER 聚合、GROUPING SETS、ROLLUP、CUBE、
  DISTINCT ON、聚合内 ORDER BY
- **窗口函数**：ROW_NUMBER、RANK/DENSE_RANK、LAG/LEAD、ROWS 帧、RANGE 帧、
  GROUPS 帧、NTILE、命名 WINDOW、FIRST/LAST_VALUE
- **子查询/CTE**：WITH、RECURSIVE、LATERAL、标量子查询、EXISTS、INTERSECT
- **统计**：stddev/var/corr、percentile_cont、percentile_disc、mode、top-k
- **技巧**：CASE 透视、透视+ROLLUP、自 JOIN 聚合、UNION ALL 合计行

两处矩阵期望值经探针输出修正（GROUPING SETS=6 行、ROLLUP=10 行——PG 语义
正确值，初版手算错误，引擎行为无误）。

## 2. 缺陷修复：大写 FROM 失明杀死双列 GROUP BY（🔴）

**现象**：`SELECT a.region, b.cat, count(*) FROM t a JOIN t b ... GROUP BY a.region, b.cat`
报 `ParserError("Expected: end of statement, found: as")`——所有**大写 FROM**
+ 双列 GROUP BY 的查询全灭（单列侥幸通过）。DF 裸会话同 SQL 正常。

**根因链**（PksSessionContext::sql 文本预处理链的
`dedup_projection_names`，BATCH-49 引入）：
1. `dedup_rewrite.rs:116` 的投影区终点预判 `c == b'f'` **大小写敏感**——
   大写 `FROM` 的 F 是 `b'F'`，预判失明，终点扫描越过 FROM；
2. `GROUP BY a.region, b.cat` 被吞进"投影列表"，第二列与前文列名判重；
3. 注入 `cat as __pks_dup2` 产出非法 SQL（错误里的 `as` 即此），列号与
   GROUP BY 后第一列精确对上。

**修复**：预判改 `c.to_ascii_lowercase() == b'f'`（一行）。
**回归固化**：`context/dedup_uppercase_from_regression_tests.rs`（三种大小写
形态零动作 + 真重复名仍消重）。

**定位方法记录**（值得沉淀）：七层排除法——DF 裸会话 → recursion_limit 配置
→ new_with_default_features → UDTF 注册 → UDF 全名单 → analyzer/optimizer
规则 → 文本改写链逐环零动作断言 → crate 内直达 pub(crate) 函数——最后在
crate 内单测复现改写行为实锤。教训：`#[cfg(test)]` crate 内测试对 pub(crate)
的可达性是外部测试的盲区，定位"会话级装配"问题时必须进 crate。

## 3. PG 聚合补齐：percentile_disc / mode（UDAF）

DF 55 内置只有 `percentile_cont`；`percentile_disc`/`mode` 缺失（矩阵最初
2/32 失败项）。补齐：

- `mysql_type_bridge/ordered_set_udaf.rs`：`OrderedSetAcc`（全量收集→evaluate
  排序求值；state=List 全量合并）。percentile_disc 取第 `ceil(f·N)` 位输入
  原值；mode 平票取最小（PG 确定语义）；空集返 NULL。
- **DF 55 参数序事实**（调试实锤，源码 datafusion-sql function.rs WITHIN GROUP
  分支）：SqlToRel 把排序列 **prepend 到首参** `args=(sort_col, fraction...)`；
  accumulator 数据取首参、分位从末参提取（空批 evaluate 法，零 downcast）。
- **mode() 无参形态**被 DF 的 `is_builtin_ordered_set` 硬编码白名单拦（连
  UDAF 的 `supports_within_group_clause` 都问不到）——补文本改写
  `rewrite_mode_within_group.rs`：`mode() WITHIN GROUP (ORDER BY x)` →
  `mode(x) WITHIN GROUP (...)`（3 项单测含矩阵原 SQL）。
- 两个 UDAF 声明 `supports_within_group_clause()=true`。

值级验证（olap_pg_values）：mode 三值平票=0 ✅；percentile_disc(0.5/1.0/0.25)
= 120/240/0 ✅；空集 NULL ✅。

## 4. 值级对拍（PG 语义手算）

east 组 sum=360（id1..8）、全表 3000、递归 CTE sum=15、FILTER 计数=8、
累计窗首行=10、DISTINCT ON——全部命中。（两处期望值初版手算错，探针输出
纠偏后引擎值全对——手算基准本身也要对拍。）

## 5. 待办与边界

> **2026-10-20 核验更正**：本条“EXPLAIN ANALYZE / CBO / 物化视图接线不在本次
> 范围”是 2026-10-03 时点结论，现状已变（以代码为准）：
> - 物化视图**已接**：`router/route.rs:3219` CREATE MATERIALIZED VIEW（CTAS
>   真表 + views 存 `MATERIALIZED:` marker）、`router/apis.rs:499` REFRESH
>   MATERIALIZED VIEW 前置拦截；
> - CBO 统计**已接**：`pks_provider/provider_trait.rs` `statistics()` 填实时
>   num_rows + ANALYZE 列级 ColumnStatistics（plan64 切片5）；
> - EXPLAIN ANALYZE **可用**：pgwire Explain 分类放行给 DF 原生执行，
>   PksScanExec 的 output_rows/elapsed_compute 指标可读（回归锚
>   `explain_analyze_runs_and_reports_metrics`）。
> 仍成立的边界：pks-matview 独立 crate 未被 router 调用（路由侧走 CTAS 语义）。
- **既有失败隔离**：`slt_correctness_regression_tests::delete_mixed_predicate_
  no_truncate_escalation` 当前红——定责为同事在途 WIP（失败路径的
  filter/mod.rs +42 行、select_core.rs +83 行全在未提交脏面；逐一 stash 本
  文档全部改动均不救活）。不改别人 WIP，留待其合入。
- **UDAF 内存口径**：全量驻留（array_agg 同级）；大表高基数场景如成瓶颈，
  后续可换 histogram merge（PG 对 percentile_cont 的做法）。

## 6. 验证状态

- `cargo check --lib` 全仓零错误（同事 pks-mcp WIP 之外）。
- 新增测试：`tests/olap_pg_matrix.rs`（32 项矩阵）、`tests/olap_pg_values.rs`
  （值级）、`context/dedup_uppercase_from_regression_tests.rs`（大写 FROM
  回归）、`rewrite_mode_within_group.rs` 内嵌 4 单测、bridge 既有 30 测复跑绿。
