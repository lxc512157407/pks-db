# SQL 向量 KNN 路由到 DSQP 原生融合路径 —— 设计方案（2026-10-22）

> 状态：**P1 主体已落地**（plan66 S5 / BATCH-116，commit `f6cf47fec`），本文档 §4 已按
> 实证修正——**原「WHERE → filters」方案被撤销**（会致静默 0 行，见 §4.1 历史实锤）。
> 背景：用户指出"机器人走 DSQP，但人如果直接走 PG 协议用 SQL 也应该能跑通向量查询"，
> 并进一步问"SQL 进 pgwire 能否直接下沉给 DSQP 而不经转换"。
> 结论：**架构上"SQL 下沉给 DSQP"已经是主干**，无需另建并行子系统。

## 0.1 实测结论（2026-10-22 探针实证，非推断）

`crates/pks-datafusion/src/router/knn_bridge_probe_tests.rs\::probe_knn_with_where_current_state`
以「逐步偏离查询向量」的可辨距数据实测两条路：

| SQL 形态 | 执行路径 | 实测结果 | 是否跑通 |
|---|---|---|---|
| `ORDER BY emb <=> '[...]' LIMIT k`（**无 WHERE**） | `route_knn_stmt` → DSQP `VectorSearch`（**ANN 索引**）→ 主键回读投影 | top3 = `[0,1,2]`（严格近邻序） | ✅ ANN 加速 |
| `WHERE cat=1 ORDER BY emb <=> '[...]' LIMIT k`（**有 WHERE**） | 桥接显式拒 WHERE → **DataFusion 精确扫**（`df_vectorop` 把 `<=>` 改写为 `cosine_distance` UDF） | rows=3, ids=`[1,3,5]`（过滤正确且距离升序） | ✅ **语义精确**，仅不吃 ANN |

**因此用户的担心"人用 SQL 是否跑得通"已被证伪：早就跑通了。**
真实缺口**不是功能，是性能**——带过滤的 KNN 吃不到 ANN 索引加速
（恰是 `docs/benchmarks/pks-vs-pgvector-headtohead-2026.md` 里 B 场景那组）。

## 0. 架构事实（已代码核实，2026-10-22 修正）

用户直觉"SQL 能否直接下沉给 DSQP 不用转化"——答案分两层：

1. **严格"零转换"不可行**：`DsqpExecutor` 只吃 `DsqpRequest`/`DsqpOperation`
   （`crates/pks-common/src/protocol_types/operation/mod.rs` 宏生成），**不解析 SQL 字符串**。
   任何 SQL 进 DSQP 都必须先翻译成 `DsqpOperation`。但这一层**不是新东西**：
   - DML（INSERT/UPDATE/DELETE）走 `translate_statement_to_dsqp_with_schema`
     （`core_exec.rs:288`）；
   - HTTP/AI 网关的 `PksSqlRouter`（route.rs:898）路由内核是
     **"简单查询 → DSQP 转译执行；否则 DataFusion 兜底"**，`Statement::Query`
     被翻译成 `DsqpOperation::Select`（`DsqpExecutor::execute_select` 是完整原生查询执行体）；
   - **pgwire 的 SELECT 也走同一条路**：`SqlCategory::Query` → `plan_and_execute_routed`
     → `try_router_fast_path` → `router.execute(sql)` → 可返回 `RouteResult::Dsqp(resp)`
     （走 DSQP）或回落 `RouteResult::DataFusion`（复杂查询）。
2. **所以"统一下沉 DSQP"是现状主干，不是新架构**。pgwire 的 SELECT 已经是
   "先试 DSQP、回落 DataFusion"的双路；唯一例外是**向量相似度 ORDER BY 尚未被识别**，
   会透传到 DataFusion 后因无向量算子而失败。

> 修正前稿误称"人走 PG 向量 SQL 是断的/直接报错"——机制上不准确：它先过
> `PksSqlRouter`，只有快路径前置条件（裸列投影 `simple_projection_names`）不满足或
> 翻译不识别向量排序时才回落 DataFusion。真实缺口是**窄的、点状的**。

## 1. 问题陈述（修正后）

人通过 `pks-pgwire` 发的 `SELECT ... ORDER BY emb <=> ? LIMIT 10 WHERE cat=?`：

- 走 `route_and_execute` → `SqlCategory::Query` → `plan_and_execute_routed`
  → `try_router_fast_path`（`core_exec.rs:510`）。
- 快路径前置 `simple_projection_names(sql)`（`core_exec.rs:411`）要求**裸列投影**
  （`SELECT a,b` 而非 `SELECT *`/表达式/含距离列）→ 失败即回落 DataFusion。
- 即便投影是裸列、进了 `router.execute`，`PksSqlRouter` 的 DSQP 翻译
  （`Statement::Query` → `DsqpOperation::Select` → `execute_select`）**只做列式结构化查询**，
  不识别向量相似度 `ORDER BY emb <=> q`；`execute_select` 是扫表/过滤/排序引擎，
  不认识 `<=>` 向量算子 → 要么回落 DataFusion，要么结果语义错误。
- **DataFusion 侧没有原生向量距离算子**，但 `df_vectorop` 改写层会把 `<=>`/`<->`
  翻译成 `cosine_distance`/`l2_distance` UDF 供 DF 执行——所以**不是报错，而是降级为
  全表精确扫**：语义正确，代价是 O(N) 且吃不到 HNSW 索引。
- 结果（实测，见 §0.1）：无 WHERE 时走 DSQP ANN；**有 WHERE 时走 DF 精确扫，结果正确**。
  **缺口是性能，不是功能。**

对照：DSQP/AI 协议路的 `DsqpExecutor::execute_vector_search`
（`crates/pks-executor/src/vector_ops/search_ops.rs:28`）才是真正的原生融合路径
（向量 + `filters` 元数据过滤 + 分页一体，对应 HybridSearch 的向量侧）。
**缺口 = 让 pgwire 的 SELECT 在已有 `PksSqlRouter` DSQP 翻译里识别向量 ORDER BY，
改为 emit `VectorSearch`/`VectorSearchWithFilters`，与 AI 协议路共用同一执行内核。**


## 2. 目标

**扩展已有 `PksSqlRouter` 的 DSQP 翻译**（而非新建并行 KNN 子系统）：在它把
`Statement::Query` 译为 `DsqpOperation::Select` 时，额外识别向量相似度
`ORDER BY <vec_col> <op> <const>`，改为 emit `VectorSearch`/`VectorSearchWithFilters`
（WHERE → `filters`）。让人用 SQL 也能跑通**原生融合**向量查询（含过滤、分页），
与 DSQP/AI 协议路共享同一执行内核、同一套安全/owner 过滤。

> 设计约束：复用现有双路框架（简单→DSQP，复杂→DataFusion）。向量 KNN 识别只是
> `PksSqlRouter` 翻译的一个新分支，不是 pgwire 层面的独立拦截层。

## 3. 检测规则（SQL 模式）

识别点在 `PksSqlRouter` 把 `Statement::Query` 译为 `DsqpOperation` 的翻译函数内
（route.rs:824 附近 `Statement::Query => (DsqpOperation::Select, ...)` 的分支）：
在产出 `Select` 之前先判定是否为向量 KNN 模式，若是则 emit `VectorSearch`
（含 WHERE 可映射谓词时 emit `VectorSearchWithFilters`），否则维持原 `Select` 行为。

```
SELECT <proj>
FROM <table>
[WHERE <predicates>]
ORDER BY <vec_col> <op> <const|bind>   -- 唯一 ORDER BY，且为向量距离算子
[LIMIT <k>]
```

- `<op>` 映射（对齐 PG `vector` / pgvector 语义）：
  | 算子 | 距离度量 | 备注 |
  |------|----------|------|
  | `<=>` | Cosine | PKS 默认；返回 1−cosine 距离 |
  | `<->` | L2      | 欧氏距离 |
  | `<#>` | InnerProduct | 内积（最大内积搜索 MIPS） |
  - 多 ORDER BY / ORDER BY 非向量列 → 不识别，回落 DataFusion。
  - `<const|bind>`：字面量或扩展协议 Bind 参数（见 §6）。
- `LIMIT k` → `top_k`（缺省默认 10，对齐 pgvector）。
- `WHERE` 谓词 → 见 §4 映射。

## 4.1 ⚠️ 撤销：WHERE → DSQP `filters`（历史方案，实锤有害）

本稿初版主张 "`WHERE category=3` → `filters{category: 3}`"。经代码核实**该方案必须撤销**：

- DSQP `execute_vector_search` 的 `filters` 走 `match_binary_meta`（`search_ops_helpers.rs:20`），
  匹配对象是**向量元数据**二进制 KV，并非 SQL 行。
- 而向量元数据的写入侧 `extract_vector_with_meta`（`vector_ops/index_ops.rs:201`）
  只有**两个来源**：① 显式 `$vector_meta` 字段 ② `OWNER_FIELD`（`_pks_owner`）。
  **普通业务列（`category`/`price`）根本不进元数据。**
- 后果：`meta_lookup(meta_bytes, "category")` 恒 `None` → `match_binary_meta` 返回 false
  → **全行不匹配 → 返回 0 行**。这是**静默错误结果**，比报错更危险。
- 该坑不是本次推论——`route_knn_stmt` 函数头已记载 plan64 4A 的实锤教训，
  并因此**有意**在 `sel.selection.is_some()` 处拒 WHERE、交 DataFusion 精确扫。

> 附带修正：初稿称支持 `price > 100 AND price < 200` → `range(100,200)`。
> 事实是 `match_binary_meta` **只有标量等值 + `{"$in":[...]}` 两种语义，根本无 range 能力**。

## 4.2 已实现（2026-10-22）：post-filter + 候选过采样

要让带过滤的 KNN 吃到 ANN 且**保持语义精确**，正确做法是**后置精确过滤**而非塞进 metadata：

1. 命中 KNN 形态后，向 `VectorSearch` 取 **过采样候选池** `top_k_ann = min(N, max(k * F, 底数))`
   （`OVERSAMPLE=20`、`MIN_CANDIDATES=200`；`N`=store 行数，全表小于候选池时等价全量）。
2. `knn_fetch_rows` 回读候选行（整行——WHERE 列与向量列常不在投影里）。
3. 在候选行上执行 SQL 谓词的**精确求值**（实现见 §4.3）。
4. 在候选行上 **Rust 侧重算精确距离**（与 SQL UDF 同一实现体）升序排序，
   保留前 k 条返回。

**诚实边界（必须对外声明）**：ANN 是近似召回，若候选池内满足谓词的行 < k，
则返回少于 k 行，而 DataFusion 精确扫会返回满 k 行。
这与 pgvector 的 pre/post-filter 权衡同构（PG 靠 `hnsw.iterative_scan` 提高召回），
不是 PKS 独有缺陷——但**一旦采用必须在文档与 EXPLAIN 中标明近似性**，且提供
"结果行不足 k 时回落精确扫"或"始终精确扫"的显式开关供业务选择。

取舍：
- 好处：带过滤 KNN 从 O(N) 精确扫降到 ANN 对数级 + 候选线性过滤，是本 docs §0.1 唯一的真实收益点。
- 代价：新增谓词求值接线 + 近似性语义引入。已由显式开关 `PKS_SQL_KNN_POSTFILTER=0|off`
  （关 = 永远精确全扫）兜住，业务可显式在「性能」与「绝对召回」间取舍。

### 4.3 Stage 2 的形态修正：候选直读，而非 SQL 二次查（2026-10-22 同日）

首版实现的 Stage 2 是「把候选 id 拼成 `pk IN (...)`，交 DataFusion 二次执行」。
**实测（代码核实）该形态拿不到第二阶段应有的收益**：

- `pks_provider::supports_filters_pushdown` 的判定基元 `try_push_filter_with_scalar`
  只识别六个二元算子（`Eq/NotEq/Lt/LtEq/Gt/GtEq`），**`IN` 列表不在其中**；
- ⇒ 该谓词被标 `Unsupported` ⇒ 优化器不把谓词交给 scan，scan 也不据此做主键裁剪；
- ⇒ Stage 2 实为 **O(N) 全表扫 + 逐行 FilterExec**。AND 短路虽然省掉了未命中行的距离
  UDF，**但全表扫描与谓词求值仍是 O(N)** —— 候选池没有换来任何 I/O 收益。

修正形态：候选 id 直接走 `knn_fetch_rows`（主键点查，候选数次），取出的行在 Rust 侧
由 `router/knn_predicate.rs` 求值 WHERE。第二阶段从 O(N) 降到 **O(候选)**。

谓词求值器的边界纪律（保守正确）：**只对自己完全有把握的形式**返回真假
（`AND/OR/NOT`、括号、六个比较算子、列 vs 字面量；支持字面量在左的翻转、列名大小写不敏感、
整数走 i128 精确比较）；函数表达式、列 vs 列、NULL 参与、跨型比较、`IN`、`LIKE`… 一律返回
「不支持」⇒ **整句回落** DataFusion 精确路径。**绝不把不支持的形式按「未命中」吞掉**——
那会表现为静默 0 行，是本仓历史上反复出现的失效形态。

> 注意必须**取整行**再投影：`SELECT id FROM t WHERE cat = 3` 是最常见形状，若只读
> 投影列，谓词就找不到 `cat` → 恒回落 → 优化形同虚设。投影在谓词求值之后做。

顺序语义：输出序 = 候选行**精确距离升序**（Rust 侧重算，`cosine_distance_pure` /
`l2_distance_pure`，与 SQL UDF 同一实现体），谓词过滤不改变相对序，等价于候选集内的
`ORDER BY dist LIMIT k`。由 `knn_postfilter_three_paths_agree`（候选直读 / SQL 二次查 /
全表精确扫三路径逐行对拍）与 `knn_postfilter_unsupported_predicate_falls_back` 双重守线。

**为什么不采信 ANN 出口序（2026-10-23 实证修正）**：executor `execute_vector_search`
末尾的「对外契约守卫」按 score **降序**排（`b.1.partial_cmp(&a.1)`，方向经独立小程序实证），
而 score 语义随 TransQL 意图分类**动态漂移**——rerank 开（非 Exact 意图）时是
`1/(1+dist)` 相似度，降序 = 最近在前 ✓；**rerank 关（Exact 意图）时退化为原始距离，
降序 = 最远在前** ✗。分类器是在线学习 softmax + 历史策略融合，同特征集确定性、
不同特征集可能翻转（F47-F50「score 语义定稿」遗留的非 rerank 分支不一致）。
桥接若直接采信出口序，撞上 Exact 意图会把最远候选当 top-k **静默返回错误结果**。
自算精确距离后，桥接正确性与 executor 的顺序契约/意图彻底解耦，顺带覆盖
PDX/turbo_quant 近似距离路径（其分数是量化近似值，序不可信）。无 WHERE 的
直查路径同样改造（`order_rows_by_exact_distance`）。

开关：`PKS_SQL_KNN_POSTFILTER_ROWS=0|off|false` 可关闭候选直读、退回 SQL 二次查（对拍/排障用）。

### 4.4 收益实测（DIM=64：2026-10-22 首轮 / DIM=128：2026-10-23 复跑，均带正确性闸门）

DIM=64 首轮（N=20K / 300 查询，release）：

| # | 路径 | avg | p50 | p95 |
|---|---|---:|---:|---:|
| A | 纯 ANN（无 WHERE） | 45.7µs | 40µs | 74µs |
| B | WHERE + pf OFF（全表精确扫） | 41,886µs | 41,615µs | 44,917µs |
| P4 | WHERE + pf ON **旧形态**（SQL 二次查） | 43,995µs | 43,147µs | 51,903µs |
| B' | WHERE + pf ON **新形态**（候选直读） | 450.6µs | 354µs | 886µs |

DIM=128 复跑（N=20K / **1000** 查询，与 PG 对拍同口径；**新增正确性闸门**：
B' 与全表精确扫逐查询同果才计分，固定种子故断言稳定）：

| # | 路径 | avg | p50 | p95 |
|---|---|---:|---:|---:|
| A | 纯 ANN（无 WHERE） | 90.0µs | 84µs | 162µs |
| B | WHERE + pf OFF（全表精确扫） | 166,669µs | 149,156µs | 348,670µs |
| P4 | WHERE + pf ON **旧形态**（SQL 二次查） | 120,642µs | 91,553µs | 224,388µs |
| B' | WHERE + pf ON **新形态**（候选直读） | 490.2µs | 440µs | 746µs |

- 本次改动净收益 **P4 → B'**：DIM=64 **121.9x** / DIM=128 **208.1x**；
  端到端 **B → B'**：117.6x / 339.0x。
- **P4 / B ≈ 1.0 ⇒ 旧形态相对全精确扫无实质收益**（全表扫主导），与 §4.3 的代码层推断一致。
- 完整口径、坑位与「勿跨 DIM 口径比较」的警告见
  [`docs/benchmarks/knn-postfilter-candidate-read-2026.md`](../benchmarks/knn-postfilter-candidate-read-2026.md)。

### 4.5 EXPLAIN 标示 —— **已实现**（P3）

> 实现见 `route.rs` 的 `knn_shape()` / `try_knn_explain()` / `render_knn_explain()`
> 与 pgwire 面 `try_explain_knn` 钩子（`handlers_impl.rs` 的 `SqlCategory::Explain` 分支）。

`EXPLAIN <KNN 查询>` 不再落 DataFusion 的全表精确扫计划（那会**说谎**——实际
执行走 ANN 桥接），而是渲染 ANN 桥接计划文本（单列 `QUERY PLAN`）：

```
Vector KNN Plan (ANN bridge)
  Scan: VectorSearch ANN on t.embedding (metric=cosine, operator=<=>, store_rows=250)
  Stage 1 [ANN]: oversampled candidates ann_k = 200 = min(n=250, max(k*20, 200))
  Stage 2 [exact]: fetch candidate rows by PK (direct row read, NOT a table scan)
  Stage 3 [exact]: Rust-side predicate eval of WHERE (cat = 3) per candidate row
  Stage 4 [order]: Rust-side exact distance recompute (cosine_distance_pure, same impl as SQL UDF) + sort + LIMIT 10
  Approx boundary: candidates are ANN-produced; true top-k outside candidates => fewer than k rows
```

设计要点：

1. **探测与执行共用同一判据**：`route_knn_stmt` 与 `try_knn_explain` 都调
   `knn_shape()`（纯 AST + 实体目录探测）——EXPLAIN 展示的路径就是实际执行
   的路径，不存在两套判据漂移。Stage 2/4 的文案随「谓词可否行级求值」
   （`statically_supported`）与顺序语义（§4.3 鲁棒化后的精确重算）如实切换。
2. **回落态如实呈现**：渲染时同样取 store 行数按 `ann_k = min(n, max(k*20,200))`
   同式判定——小表（`ann_k >= n`，执行层实际回落 DF 精确扫）渲染的是
   `Fallback: DataFusion full-table exact scan` 计划，**绝不展示一条不会
   执行的路径**。
3. **近似性边界强制声明**（§4.2 诚实边界的要求落地）：候选集由 ANN 产生，
   真实 top-k 整体落在候选集外时结果少于 k 行——计划文本中恒列此项。
4. **双面接线**：route() 主链 KNN 拦截前（SDK/HTTP 面）+ pgwire
   `SqlCategory::Explain` 分支的 `try_explain_knn` 钩子（此前该分支纯
   `plan_and_execute`，psql/JDBC 的 EXPLAIN 完全不过 router）。Binary 结果
   编码按 `value_to_binary_has_face` 降级 Text（与 `plan_and_execute_fmt` 同口径）。
5. 不拦截 `EXPLAIN ANALYZE`（真执行+实测统计，交 DataFusion 原路）；不拦截
   非 KNN 查询。

**验证**：`explain_knn_query_shows_ann_bridge_plan`（大表三阶段 / 无 WHERE 直查 /
小表回落三形态断言）。⚠️坑：`record_batches_to_rows` 出行是 `{列名: 值}` **对象**
不是裸字符串（`to_json.rs:137`），断言须 `out[0].get("QUERY PLAN").as_str()`。

## 5. 投影 / 结果编码

- 投影列照常取 `SELECT` 列表；向量距离作为附加列返回
  （列名 `distance` 或 `_pks_score`，与 DSQP 响应 `score` 对齐）。
- `top_k` / `filters` / `table` / `vector`(由 `<const|bind>` 解析) 组装为
  `DsqpRequest{operation: VectorSearch, ...}`，调用 `db.execute(req)`（与
  `try_router_fast_path` 调 `router.execute` 同构）。
- 命中后按投影列从 `resp.data`（行 HashMap）取值编码 `DataRow`，与现有快路径一致。

## 6. 扩展协议 Bind 参数

`route_and_execute_fmt` 已支持 Binary 结果编码。Bind 参数（查询向量常走
`$1`/`?`）需在 KNN 识别阶段拿到解析后的参数值——pgwire 扩展协议把 Bind 参数
作为 `PksSessionContext` 上下文传入。实现时需从 Bind  payload 取向量字面量
（文本 `"[0.1,0.2,...]"` 或二进制 f32 数组）。**风险点**：参数类型/编码解析
需与现有占位符处理（`placeholder.rs`）对齐。

## 7. 失败与回落语义（fail-closed）

- 表无向量索引 / `<vec_col>` 非向量类型 → 诚实报错（`42P01`/功能不支持），
  不静默空集（历史缺陷：无 store 时 VectorSearch 返回静默空集已修，见
  `state_accessors.rs:13`）。
- WHERE 含不可映射谓词 → 回落 DataFusion 精确扫（正确但慢，符合"诚实边界"）。
- 多表 / JOIN + 向量 → 不识别，走 DataFusion 原路。

## 8. 与 DSQP 协议路的一致性

- 复用 `execute_vector_search` 全链路：owner 读过滤（`apply_owner_read_filter`）、
  `index_rebuild_lock` 读锁、TransQL 自适应（见性能快赢方案，将移出热路径）、
  `with_vector` 回读等——**SQL 路不应另写一套向量执行**，只做"SQL→DsqpRequest"
  的翻译层。
- EXPLAIN：向量 SQL 的 EXPLAIN 应显示"向量 KNN 扫描 + 过滤下推"，与 DSQP 侧
  `PruningMetrics`/EXPLAIN 候选率口径统一。

## 9. 实现分期（修正：按已交付状态重排）

**已交付（无需再做）**：P1 的识别+翻译主体、`<->`/`<=>` 度量绑定、裸列/*/列别名投影、
LIMIT→top_k、主键回读投影、非 VECTOR 列与 store 度量不符时的诚实回落——均由
`route_knn_stmt`（route.rs:4610，plan66 S5 / BATCH-116）实现并有 `knn_bridge_probe_tests.rs` 覆盖。

剩余项已全部交付（`PKS_SQL_KNN_POSTFILTER_ROWS` 开关保留仅用于对拍/排障）：

1. **✅ P1' 带 WHERE 的 KNN 吃 ANN：post-filter + 过采样** —— 见 §4.2 / §4.3。
   走 candidate oversample + **候选主键直读 + Rust 侧谓词求值**（`router/knn_predicate.rs`），
   并诚实标注近似性边界；`ann_k >= n` 或 `ann_k <= k` 时主动放弃（不如直接精确扫）。
2. **✅ P2 Bind 参数**：pgwire 扩展协议占位符 `$n` 已在 AST 层回填
   （`substitute_placeholders_ast`，含 ORDER BY 分支），KNN 桥接因此拿到文本字面量。
3. **✅ P3 回落与 EXPLAIN**：`try_knn_explain` 在 `route()` 中**先于** `route_knn_stmt`
   生效（route.rs:1013），判据与 `knn_shape` 共用 ⇒ 计划所标示路径 = 实际执行路径；
   Stage 2/4 文案随 `PKS_SQL_KNN_POSTFILTER_ROWS`、谓词可求值性与精确重算语义如实切换
   （§4.5）。
   `try_explain_knn(sql)` 是对外便利入口（供 pgwire/HTTP 面直接取计划批次）。

> ⚠️ 旧文案称「EXPLAIN 显示全表扫而实际走 ANN 桥接」的不一致已不复存在；若再观察到
> 计划与实际不符，属于**新的漂移**，应作为缺陷立案而非沿用本文档的旧结论。

## 10. 验证

- 单元：`knn_predicate_tests.rs` 覆盖等值/范围/AND/OR/NOT/括号/字面量在左/大小写回退/
  i128 大整数精确比较，以及**认怂面**（列 vs 列、函数、NULL、缺列、跨型、`IN`、`LIKE`
  、`IS NULL`、算数表达式 ⇒ 一律回落）。
- 端到端一致性：`knn_postfilter_three_paths_agree` —— 候选直读 / SQL 二次查 / 全表精确扫
  **三路径逐行同果**（投影与 `SELECT *` 双形态），`knn_postfilter_unsupported_predicate_falls_back`
  保证不支持的形式照实出结果而非静默 0 行。
- 顺序鲁棒性：`knn_no_where_bridge_returns_exact_nearest` —— 无 WHERE 直查对拍暴力精确
  top-k（不采信 executor 出口序，见 §4.3 的顺序契约论证）。
- EXPLAIN 标示：`explain_knn_query_shows_ann_bridge_plan`（大表三阶段 / 无 WHERE /
  小表回落三形态断言）。
- 测试卫生（2026-10-23）：本文件多个测试用 `unsafe set_var` 切 `PKS_SQL_KNN_*` 开关
  对拍不同路径，而 `route.rs` 的 post-filter 执行与 EXPLAIN 渲染在查询时**实时读**这些开关
  （`knn_postfilter_enabled` 等每次调用都 `std::env::var`）。并行 lib 测试共享进程 env，
  并发测试设 `PKS_SQL_KNN_POSTFILTER=0` 会把 explain 测试的计划渲染进 Fallback 分支，使其
  偶发「缺 Stage 1」断言失败（单跑全绿、全套偶红，有实证）。已在 `knn_bridge_probe_tests.rs`
  加进程级 `ENV_LOCK` 互斥：所有执行 KNN 查询 / EXPLAIN 渲染的测试**全程持锁**，入口先
  `knn_switches_reset` 把三个开关复位到默认态。副作用是本文件 KNN 测试互相串行——可接受
  （单条 ≤ 500 行内存库，毫秒~秒级），且串行化同时消掉一类**假绿**：不持锁的测试可能在被
  污染的开关态下跑，断言值虽对、覆盖的却已不是目标路径。
- 性能：`bench_knn_postfilter_gain`（`#[ignore]`，N=20K / DIM=128 / Q=1000，与 PG 对拍同口径）
  四组分位对照 + **正确性闸门**（B' 与全表精确扫逐查询同果才计分，固定种子故稳定）。
- 回归：现有 pgwire SLT / 集成测试不退化；向量 SQL 不得污染非向量 SELECT 路径。
- 与 `docs/benchmarks/pks-vs-pgvector-headtohead-2026.md` 的口径对齐，
  补"人用 SQL 直连"一组，证明原生融合在 SQL 面也成立。
