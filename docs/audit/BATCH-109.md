# BATCH-109：慢查询生产者接线——DataFusion 路由面（读负载）

> 2026-10-21。承 BATCH-107/108。原计划项是"慢查询无生产者"，按用户纪律先做
> 五点交叉验证——**结论比预想更细：生产者存在，但只覆盖 DSQP 直译面**。

## 一、五点交叉验证（动手前）

| 面 | 检索 | 结果 |
|---|---|---|
| 提交历史 | `git log --all -i --grep="slow.query\|慢查询"` | fc4ec9960（SlowQueryLog 环形日志）、3f2e9e84d（Dashboard 慢查询页）、f83394323（阈值热调）——容器/页面/热调全在 |
| 工作区 WIP | `git status --short crates/pks-obs crates/pks-executor` | 无同事改动（本批涉及文件均干净） |
| 计划文档 | plan31 2.2 / plan26 3.5 | 落地记录与代码一致 |
| 测试语料 | `slow_query_tests.rs` / `performance_metrics_tests.rs` | 容器与判定逻辑有测试 |
| 源码 | `grep record_query_detailed` | **命中 `pks-executor/dispatch/dispatch_entry.rs:328`**——`DsqpExecutor::execute` 已埋点（含慢查询 push） |

**真正缺口**：`PksSqlRouter::route` 的 **DataFusion 路径**（JOIN/子查询/聚合/
窗口等复杂读，BI/psql/MySQL 客户端的主查询形态）从不经过 `DsqpExecutor::execute`，
因此不进 SlowQueryLog / performance metrics。Dashboard 慢查询页对读负载
近似空白，只有写与可转译简单读有数据。
"没有生产者"的初判是错的——生产者有，但只挂在一条执行路径上；这正是
"说没做必须穷尽"纪律要防的误判。

## 二、实现（`router/route.rs`）

- `route()` 拆为两层：公开入口 `route()`（计时 wrapper）+ 原逻辑
  `route_inner()`。所有调用点（pgwire / mywire / HTTP /sql / 存储过程
  重入）零改动。
- 记账条件（防双计）：
  - `Ok(RouteResult::DataFusion | DataFusionCacheHit)` → 记成功；
  - `Err(RouterError::DataFusion)` → 记失败；
  - `Ok(Dsqp)` / `Err(Dsqp)` → **不记**（executor 已记）；
  - `Multi` → 递归判定：任一内嵌 DataFusion 结果即记一次（CALL 多结果集）。
- 标签：`sql_query_meta(stmt, sql)` 给 query_type（Select/Insert/Update/
  Delete/CreateTable/Drop/AlterTable/SQL）+ 目标表（AST 零成本提取；
  无 AST 时按首关键字兜底）。SELECT 取 FROM 首表（JOIN 时为驱动表）。
- 无新依赖：`db.executor.metrics.record_query_detailed(...)` 与 DSQP 面同一
  阈值（含 `PUT /api/monitoring` 热调）与同一环形日志。

## 三、验证

| 面 | 测试 | 结果 |
|---|---|---|
| DataFusion 入账 | `datafusion_route_records_slow_query_with_table_and_type`：自连接 200 行 > 1ms 判定线 → 日志含 `query_type=Select, table=sq_metrics, success=true` | **1/1** |
| 防双计 | `dsqp_route_is_not_double_counted`：点查走 Dsqp 变体，日志 ≤1 条 | **1/1** |
| 过滤单元 | `route_has_datafusion_filters_dsqp`：四种形态 + Multi 递归 | **1/1** |
| 路由回归 | `cargo test -p pks-datafusion --features sql-compat --lib -- router::` | **439 passed / 3 failed（均与本次改动无关，见下）** |
| 编译门 | `cargo check -p pks-datafusion --features sql-compat --lib` | 0 error |

路由回归 3 条失败定性（`--features sql-compat,vector-search` 复跑后 1 条转绿）：

- `knn_bridge_probe_tests::probe_named_vector_column_indexed`：未开
  `vector-search` feature 时 vectorsearch 报 not implemented——**feature 缺失**
  （加上后绿），非代码缺陷。
- `df_jsonop::tests::at_question_at_at_rewritten`：纯函数单测
  （`rewrite_needed` 文本判定），**根本不经过 `route()`**，不可能由本批 wrapper 引入。
- `cost_routing_tests::probe_ctas_null_list_end_to_end`：CTAS JSON 数组行数为 0
  （写侧数据丢失），属同事 JSON/plan65 WIP 的既有红灯；本批 wrapper 只计时记账，
  不触碰执行或写入路径。

> 过程记录：本批测试首次构建（3m14s）时主用例已绿；随后同事 WIP 的
> `FieldDef.json_gin` 新字段波及其 `pks-auth` 干净文件导致全仓 lib-test 暂时
> 不可链接（约 20 分钟），期间未改他人文件；同事补齐后复跑 3/3 绿。

## 四、改动清单

- `crates/pks-datafusion/src/router/route.rs`：route/route_inner 拆分 +
  埋点 wrapper + `route_has_datafusion`/`sql_query_meta`/`factor_table_name`。
- `crates/pks-datafusion/src/router/slow_query_metrics_tests.rs`（新）：3 条。
- `crates/pks-datafusion/src/router/mod.rs`：测试模块注册。

## 五、边界

- 直接调用 `PksSessionContext`（绕过 router）的内部路径不记——router 是
  SQL 门的权威入口；绕过面只剩测试与少量内部回退（mywire 空结果回落），
  影响可忽略。
- 存储过程/CALL 内嵌语句各自成条（与"每条真实执行的语句"语义一致），
  外层若也走 DataFusion 会再记一条——这是嵌套语义，不是双计 bug。
- 延迟为 router 全程 wall time（含解析/改写/规划/执行），与 DSQP 面
  executor 全程口径一致。

## 六、教训

1. **"无生产者"与"生产者只覆盖一条路径"是两种缺陷**：初判来自
   `grep SlowQueryLog` 只见容器定义，没追到 executor 的 `record_query_detailed`
   调用。穷尽检索要把"写入 API 的调用方"也当检索面。
2. **埋点的双计风险必须按结果形态过滤**：同一 SQL 可能经 DSQP 或 DataFusion，
   两条路径各有埋点；wrapper 以 `RouteResult` 变体为准过滤，比"猜哪条路径"可靠。
3. **同事 WIP 共存**：lib 非测试目标编译通过而 test 目标失败时，先查
   `git status` 定位是谁的文件在变——不要为了让自己的测试跑起来去改别人的
   半成品。
