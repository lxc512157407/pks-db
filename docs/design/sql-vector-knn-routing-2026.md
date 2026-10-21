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

## 4.2 建议方案：post-filter + 候选过采样（待评审）

要让带过滤的 KNN 吃到 ANN 且**保持语义精确**，正确做法是**后置精确过滤**而非塞进 metadata：

1. 命中 KNN 形态后，向 `VectorSearch` 取 **过采样候选池** `top_k_ann = min(N, max(k * F, 底数))`
   （F 建议 10~20；`N`=store 行数，全表小于候选池时等价全量）。
2. `knn_fetch_rows` 回读候选行（含 WHERE 涉及的列 + 投影列）。
3. **在回读结果上执行 SQL 谓词的精确求值**（须复用 DSQP `execute_select` 已有的谓词求值实现，
   不另写第二套——复用铁律）。
4. 按 ANN 距离序稳定保留前 k 条返回。

**诚实边界（必须对外声明）**：ANN 是近似召回，若候选池内满足谓词的行 < k，
则返回少于 k 行，而 DataFusion 精确扫会返回满 k 行。
这与 pgvector 的 pre/post-filter 权衡同构（PG 靠 `hnsw.iterative_scan` 提高召回），
不是 PKS 独有缺陷——但**一旦采用必须在文档与 EXPLAIN 中标明近似性**，且提供
"结果行不足 k 时回落精确扫"或"始终精确扫"的显式开关供业务选择。

取舍：
- 好处：带过滤 KNN 从 O(N) 精确扫降到 ANN 对数级 + 候选线性过滤，是本 docs §0.1 唯一的真实收益点。
- 代价：新增谓词求值接线 + 近似性语义引入 + 回填/编解码复杂度。**需评审后再实施。**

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
`route_knn_stmt`（route.rs:4174，plan66 S5 / BATCH-116）实现并有 `knn_bridge_probe_tests.rs` 覆盖。

剩余项按价值排序：

1. **（新 P1'）带 WHERE 的 KNN 吃 ANN：post-filter + 过采样**（见 §4.2）。
   ⚠️ 必须先做架构评审：引入近似性语义 + 谓词求值接线。**不可走 §4.1 的 metadata filters。**
2. **P2 Bind 参数**：扩展协议向量走占位符（`$1`/`?`），从 Bind payload 取向量字面量。
   当前桥接只认 SQL 文本字面量，psql/JDBC 客户端直连会走不到 ANN 路（会落 DF 精确扫）。
3. **P3 回落与 EXPLAIN**：不可映射谓词回落 DF（已实现）、EXPLAIN 展示"向量 KNN 扫描 +
   过滤下推"、失败语义补全。

## 10. 验证

- 端到端：人用 `psql` / `psycopg2` 直连 PKS PG 端口，发
  `SELECT id, emb <=> '[...]' AS d FROM t WHERE category=3 ORDER BY d LIMIT 10`，
  断言返回 top-k 且满足 `category=3`，延迟与 DSQP 协议路同量级。
- 回归：现有 pgwire SLT / 集成测试不退化；向量 SQL 不得污染非向量 SELECT 路径。
- 与 `docs/benchmarks/pks-vs-pgvector-headtohead-2026.md` 的口径对齐，
  补"人用 SQL 直连"一组，证明原生融合在 SQL 面也成立。
