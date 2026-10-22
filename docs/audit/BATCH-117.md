# BATCH-117：plan66 S7 扩面探针——DF 渲染缺 Utf8View/Int32 分支、filter `$eq` 算子静默空集、A12 半成品 E0502

> 2026-10-22。plan66 S7（八项留白收口轮）探测与落地过程中实锤，探针件
> `tests/probe_r11_dialect.rs`（留档，不入库为常驻断言）。§五为同日第二轮
> （vector_hybrid 3 红根因收口），探针件 `tests/probe_null_vec_dist.rs`。

## 一、`array_value_to_json` 缺 Utf8View / Int8/16/32 分支（🟠 类型名泄漏渲染）

**现象**（探针）：`SELECT CAST(id AS VARCHAR) FROM t` 整列渲染为字符串
`"Utf8View"`；`SELECT EXTRACT(YEAR FROM DATE '2024-02-29')` 渲染 `"Int32"`——
值全部丢失，类型名当值输出。

**根因**：`crates/pks-datafusion/src/arrow_conv/to_json.rs` 的
`array_value_to_json`（:299）downcast 分支清单缺 `StringViewArray` /
`Int32Array` / `Int16Array` / `Int8Array`——CAST 产 Utf8View（DF 54+）、
date_part/EXTRACT 产 Int32，落兜底分支 `format!("{:?}", data_type())`。
同族四连（历史三次先例：Float32 2026-09-13 / UInt64 2026-09-20 / LargeUtf8
plan62 F-02②），均为同模式补分支修复。

**影响面**：A3 方言白名单 CAST/EXTRACT 互译整族不可断言（期望值无法与
类型名字符串对拍）；任何走 DF 的 `::TEXT` 投影查询渲染错值。

**修复**：补四个 downcast 分支（StringViewArray 全路径名，其余进 use 清单）。
同族兜底注释已更新。

**回归锚**：
- `corpus/pks-native/variant/pairs_v6_a3.slt`（CAST('2024-02-29')/EXTRACT
  期望 `2024-02-29`/`2024`——修复前为 `Utf8View`/`Int32` 字符串，query 红）；
- 探针 `tests/probe_r11_dialect.rs` 留档（probe_a3_cast/probe_a3_date_literal）。

## 二、filter 显式 `$eq` 算子解析丢弃 → 静默空集（🟠 fail-open）

**现象**（S7 compound OR 不变量首跑）：`filters = {"$or": [{"id": {"$eq": 1}},
{"id": 2}]}` 命中仅 `{"id":2}` 分支——`$eq` 分支行全部丢失。

**根因**：`crates/pks-common/src/protocol_types/filter/parser/object_ops.rs`
的"取值→构造"映射批无 `$eq` 条目——`{"col": {"$eq": v}}` 落兜底
`FilterOp::Eq(整对象)`，`eval_filter_op(I64(1), Eq({"$eq":1}))` 恒 false。
而 `dispatch_validate.rs` 的 `validate_filter_operator_keys` 把 `$eq` 列为
合法算子（valid_ops 清单）——**校验放行 + 求值丢弃** = 静默空集，与
BATCH-114（LIMIT 子句静默丢）同族 fail-open。

**修复**：映射批加 `("$eq", map.get("$eq"))` 条目 + `build_simple_op` 加
`"$eq" => FilterOp::Eq(op.clone())`（与裸值形态 `{"col": v}` 同构语义）。

**回归锚**：
- 单元：`build_simple_op_eq_explicit_matches_scalar`（pks-common filter
  parser tests——修复前断言红：`Eq(Object {"$eq": Number(1)})`）；
- 集成：`tests/join_autoinfer_dualpath_tests.rs::s7_compound_or_main_filter_...`
  （$or 分支内混用裸值/$eq 两形态，修复前仅命中裸值分支）。

## 三、A12 后台线程重建半成品 E0502（🟡 编译断链，最小修复）

**现象**：工作区 `search_ops.rs`（同事 WIP，A12 漂移重建改后台线程）E0502
编译错——`config()` 返回的借用与 `mem::replace(&mut s.router.hnsw, ...)` 的
可变借用冲突，全链（pks-executor 及下游全部测试）无法编译。

**处置**：非本人 WIP 域，最小修复不抢功——`(cfg.dim, cfg.metric)` 先拷值、
`vectors.len()` 先拷出，保留同事的后台线程设计原样。文件 11 分钟无写入、
无编译进程在跑（半成品滞留判定依据）。

## 四、行为边界实锚（非缺陷，登记防误判）

1. **CONCAT NULL 语义按 MySQL 口径**：`CONCAT(NULL, 'z')` = `'z'`（NULL 参数
   视为空串）；PG `||` 才 NULL 传染——A3 白名单两侧不互译（pairs_v6_a3.slt
   note 实锚）。
2. **同名表达式双投影 DF 计划错**：`SELECT CAST(x AS DATE), DATE x` 两列
   同内部名触发 "Projections require unique expression names"——互证对
   拆两条单投影（pairs_v3 先例）。
3. **A46 查询扩展捎带**：TextSearch 有查询历史后，`tokenize_and_expand`
   把预测热门词并入 token——`brown` 查询可捎带 quick 文档（{1,3,4}）。
   H4 不变量按包含方向断言 + 冷索引首查恰等（dsqp_op_matrix.rs H4 note）。
4. **DSQP Select 未知字段过滤 = SQL 语义空集**（非报错）：A-82-5 文档化
   选择；dry_run 才有 FIELD_NOT_FOUND 智能错误（s7_smart_error 测试钉两态）。
5. **标量子查询对照面不可达**：R11 手工累计子查询 = `ScalarSubquery`
   物理计划不支持（BATCH-66 已登记 237 条）——pairs_v5_r11.slt retire_when
   指向 BATCH-66 清偿。
6. **TestDbBuilder TEST_LOCK 不可重入**：同测试内二次 `build()` 死锁
   （MutexGuard 非重入，H4 首跑挂死实锚）——冷查询改"同实例首查"实现。

## 五、vector 列 NULL 行距离恒 0.0（🟠→已修，2026-10-22 第二轮）

**现象**（S7 收口后全量 sweep 911 query 中 vector_hybrid.slt 3 条红）：
`emb <-> '[0,0,0]'` 对 emb=NULL 行返回 **0.0**（应 NULL）→ NULL 行误命中
距离谓词（`WHERE 距离 < 6` count=4 应 3；GROUP BY 聚合多出 c 组）。

**归因过程**（探针 `tests/probe_null_vec_dist.rs`，关键三步）：
1. `emb IS NULL`=true、裸投影=NULL——存储层 NULL 正确；
2. 同列进 `l2_distance`（df_vectorop 改写后形态）得 0.0——NULL 在 UDF
   数组路径丢失；
3. LENGTH(emb) 报错暴露物理形态 `FixedSizeList(3 x Float32)`——NULL 行经
   `ScalarValue::try_from_array` → `value(0)` 得到**子数组**，而 Arrow
   `value()` 切片不继承父 null 位 → 子数组 `null_count()==0` → 旧检查不
   命中 → `values()`（默认 0 填充）读成 `[0,0,0]` → L2 自距离 = 0。

**根因**：`crates/pks-sql-compat/src/vector_sql_functions.rs`
`scalar_to_vec_f32` 的 List/LargeList/FixedSizeList 分支只看子数组，
不看**父数组行级 null 位**。**干净文件，非同事 WIP**（S7 收口时曾按
"route.rs 同事施工面"误挂账，本轮探针实锤纠正——同事的 KNN 桥接路径
（⑤⑥）反而正确排除 NULL 行，红的三条全走 DF UDF 路径）。

**修复**（三处，同文件）：
1. List 族三分支：父数组 `arr.is_null(0)` 先判（行级 NULL 真挂点）；
2. `f32_array_to_vec` Float32/Int64/Decimal128 分支补子级 null 防御
   （首版只修子级不奏效——单测 `columnar_null_row_propagates` 抓到
   `value()` 不继承父 null 位，补父级判定后才绿；两级都留）；
3. `ScalarValue::Null` 裸分支（`NULL::vector` 形态曾报 "expected vector
   text or list of floats, got NULL"）+ `to_vector_impl` 的
   `Ok(None)` 被 `ok_or_else` 转报错 "null input"（PG `NULL::vector`=NULL）。

**回归锚**：
- 单元：`columnar_null_row_propagates`（pks-sql-compat，三锚：FixedSizeList
  null 子数组 / 裸 Null 标量 / to_vector NULL——首版修复被其中第一锚打红）；
- 语料：`corpus/pks-native/scenario/vector_hybrid.slt` 13/13（修复前
  :110/:117/:123 三红）；
- 探针：`tests/probe_null_vec_dist.rs` ①-⑥ 留档（①NULL/②3/③无c组/④NULL/
  ⑤⑥KNN 不受扰）。

**影响面核验**：pgvector-slt halfvec+cast（45 条红主产地）修复前后逐条
一致（14 mismatch/89.4% 不变，临时 revert 对照实测）——NULL 修复对该语料
零扰动；其 t/f 渲染长尾是 c8bba60c9（359/361）之后其他批次回潮，另行归因。

**验证**（2026-10-22）：pks-native 全量 **911/911=100%**（S7 收口时 3 红
→0）；pks-sql-compat --lib（datafusion-integration）107/107。

**载体注记（2026-10-22 提交时补）**：本节源码修复的 `vector_sql_functions.rs`
改动不在 master 工作树——随同事 KNN 快路径同文件收进分支
`knn-fastpath-20261022`（`723f8cc95`，隔离 worktree `E:/pks-iso/knn-fastpath`）。
该分支合入 master 前：`vector_hybrid.slt` 三条 query 在 master 夜巡维持红；
探针 `tests/probe_null_vec_dist.rs` 暂不入库（断言修复后行为，master 上必红）。
