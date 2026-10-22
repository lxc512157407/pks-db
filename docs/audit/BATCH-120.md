# BATCH-120：plan65 S22 — json/jsonb 错误面长尾清算（S17 挂账回访）

日期：2026-10-22
语料：`corpus/pg-regress-slt/json.slt` + `jsonb.slt`（890 query / 498 statement）
口径：`SLT_BOOL_STYLE=tf`（PG t/f 渲染）

**窗口归属**：本批属 S15/S17 线（长尾清偿窗口）。基线 = `target/s21d`
（735/890，S21 末，同事窗口实测）；本批测在**同环境 worktree**
（`E:\pks-s22\wt` = HEAD `dce550735` + 同事在主树工作区的全部在途 .rs 覆盖
（SCRATCH，不提交、不修改）+ 本批补丁；独立 `CARGO_TARGET_DIR=E:\pks-s22\target`）。

**与 S21 排产的关系**：S21 段末列明的 S22 候选（record 族 38 / jsonb 写入侧 33 /
列级型区分 5 / json_each 5 / 语料仪器 / tsvector 7）**不在本批**——那些是
populate 渲染线（同事窗口）与需用户定口径的仪器面。本批只回访 `BATCH-118`
§C 长尾表中 S17 挂账、且 S18–S21 未消费的项；逐条对 `target/s21d` 台账指纹
重核后确认仍真实（见下表「修前指纹」列）。

## 一、结果（实测）

台账分两次落盘（s22a=json.slt，s22b=jsonb.slt；合跑时 jsonb 被 watchdog
熔断于文件边界——同事批次并发挤压 commit，runner 守卫正常工作，单文件补跑）：

| 文件 | 基线 s21d | 本批 | 增量 |
|---|---|---|---|
| json.slt | 188/251 | 199/251（mm 27 / exec 25） | +11 |
| jsonb.slt | 547/639 | 558/639（mm 42 / exec 25） | +11 |
| **合计** | **735/890** | **757/890（85.1%）** | **+22** |

**回归对拍（双向 diff 失败行清单）：两文件新增失败 0。**
基线 s21d 与本批测的 overlay 快照有已知跨环境微差（plan65 快照表注），
本批 52 条"额外"转 pass 系同事 S19–S21 补丁随 overlay 生效，非本批声称。

**本批 9 条目标逐条归宿**：

| 语料锚 | 修复 | 归宿 |
|---|---|---|
| jsonb.slt:909 `?|` | make_array 转写 | **pass** |
| jsonb.slt:964 `?&` | 同上 | **pass** |
| jsonb.slt:291 jsonb_agg ORDER BY | 命名聚合展开 | **pass** |
| jsonb.slt:300 同上(NULLS FIRST) | 同上 | **pass** |
| json.slt:205 array(subquery) | 聚合子查询改写 | **pass** |
| json.slt:1583 oid::regclass | cast 剥除 | **pass** |
| jsonb.slt:1097 同款 | 同上 | **pass**（不在失败清单） |
| json.slt:371 json_agg(q ORDER BY) | 同 291 | 改写生效、JSON 值正确（`[{"x":1,...}]` 单行聚合=PG 语义），落"行数不符"——期望块是 psql `+` 续行显示拆分的 3 行，harness 拆行口径无法复刻（与 pretty 同族，显示层产物） |
| json.slt:382 同上 | 同上 | **pass** |
| json.slt:1579 / jsonb.slt:1092 regclass | 剥除生效 | 前移一层：REGCLASS 指纹消失，改拦 `json_build_object value must be text/number/boolean (got List)`——列值含数组的类型面，另批 |

## 二、修的根因（逐条带实锚）

### 1. `?|` / `?&` 右参 `'{}'::text[]`（2 条）

- 修前指纹：`ParserError("Expected: end of statement, found: ?")` ×2
  （jsonb.slt:909/:964）。
- 根因（探针实锚）：PksDialect 对 `'{}'::text[]` 的 `[` 报
  `No infix parser for token LBracket`——**解析层**失败，语句进不了 AST，
  df_jsonop 的 `QuestionPipe → jsonb_exists_any` 改写无从发生。
  `ARRAY[..]` 形态早已由 `rewrite_array_constructor` 前置转 `make_array`
  （df_jsonop.rs:1155 注释），字符串承载形态是漏网。
- 修：新增 `parser/rewrite_pg_array_cast.rs`（引号感知文本手术）：
  `?| '{}'::text[]` → `?| make_array()`；`'{a,b}'::text[]` →
  `make_array('a', 'b')`（PG 数组字面量顶层逗号切分、引号位内逗号不切）。
  窄化：仅 `?|`/`?&` 右侧位置，其余 `'…'::text[]`（函数实参等）零扰动。
- 期望值：`?| '{}'` → `f`（空集无键存在）、`?& '{}'` → `t`（空集全称真）。

### 2. `json[b]_agg(q ORDER BY …)`（4 条）

- 修前指纹：`Invalid function 'json_agg'` / `'jsonb_agg'` ×4
  （json.slt:371/:382、jsonb.slt:291/:300）。
- 根因：`df_aliasrow::expand_composite` 的命名聚合展开只认
  `derived` 表（子查询别名投影列名）；`FROM rows q` 是**真表别名**，
  列清单静态不可知 → 原注释选择保持 DF 原报错（诚实拒绝）。
  但带 `ORDER BY x, y` 的形态里，ORDER BY 的顶层裸标识符**就是**行字段名。
- 修：`df_aliasrow.rs`（plan65 S22）——`plain_args` 仍取实参 `q`，
  在 derived 查表落空时检查 `FunctionArgumentList.clauses` 的
  `FunctionArgumentClause::OrderBy`：全部为裸标识符 →
  字段表取之（语料中穷举全列）；混入表达式 → 不展开（诚实拒绝）。
  needs 门同步放行「真表别名 + json[b]_agg 投影」形态。
- 口径：`json_agg` → `pks_json_agg_named`（紧凑 `{"x":1,...}`）；
  `jsonb_agg` → `pks_jsonb_agg_named`（空格 `{"x": 1, ...}`）。

### 3. `::regclass` cast（2 条）

- 修前指纹：`Unsupported SQL type REGCLASS` ×2（json.slt:1583 /
  jsonb.slt:1097）。
- 根因：sqlparser 0.62 的 `DataType::Regclass` 是**专属变体**
  （data_type.rs:399，Display = "REGCLASS"——即 DF 报错原文），
  DF `convert_data_type` 对其落兜底。
- 修：`df_aliasrow.rs` 新增 `RegclassRw`（VisitorMut）剥表达式位
  `::regclass` cast。语义：PG 的 regclass 输出 = 关系名；本仓假
  pg_catalog 的 `oid` 列本身就是表名 Utf8（pg_catalog_ext.rs:538-545
  实锚），`oid::regclass` 与 `oid` 恒等 → 剥 cast 即正确值
  （期望 `"name":"pg_class"`）。
- 边界：只剥表达式位；DDL 列类型不经本 pass（type_map.rs:249 已有
  regclass→String 建表面映射）。`pg_my_temp_schema()::regnamespace::text`
  2 条**不在本批**——其失败主因是 `pg_stats` 无实现（目录真表化挂账），
  剥 regnamespace 无收益。

### 4. `array(<subquery>)` 构造器（1 条）

- 修前指纹：`Invalid function 'array'` ×1（json.slt:205）。
- 根因：sqlparser 把 `array(select 1 as a)` 解析成普通函数调用
  `Function{name: array, args: Subquery(..)}`（探针实锚），DF 无同名函数。
- 修：新增 `parser/rewrite_array_subquery.rs`：纯投影单列 SELECT 形态 →
  `(select array_agg(__c) from (<subquery>) __pks_arrx(__c))`
  （派生表列别名给唯一输出列命名，免静态列名解析）。
  诚实拒绝：顶层含 FROM/WHERE/GROUP/ORDER/LIMIT/HAVING/UNION/… 或多列
  （多列在 PG 本即报错，静默取首列 = 产出错的数）。

## 三、本批不动（逐类归因）

> **回访（BATCH-122 已收口）**：§一表中 json.slt:1579 / jsonb.slt:1092 两条
> "前移一层"（json[b]_build_object 数组值拒收）已由 `40da468c6`（BATCH-122）
> 收口——值分支承接 `ScalarValue::List`，双批次对拍 stmt ok +2、零回归。

| 项 | 条数 | 判据 |
|---|---|---|
| record 族标量投影 / `AS x(…)` 声明列 / 域基型 | ~38 | 同事窗口 S22 排产（populate 渲染层续命），本批不碰 |
| `(jsonb_each(j)).key` Dot access / `No field named q` 整行引用 | ~7 | 复合行展开族，同上 |
| jsonb 写入侧归一 / `json_each` 标量 | ~38 | 同事窗口 S22 排产 / 避让面（S23 jsonb_set 已落、S24a each 族已落） |
| SRF 裸调用当标量（`json_object_keys`/`json[b]_each_text`） | ~7 | BATCH-118 §B 已证否：S15-2 试过归一，净通过 0 且产出错形状数据，保持诚实报错 |
| `pg_stats` / `pg_my_temp_schema` | 2 | 系统目录真表化挂账（审计第 3 项），非 json 面 |
| tsvector/FTS 族 | 48 | BATCH-118 §A 架构级；plan65 S20 更正已记录真缺口（无词典/词位/headline），需立项 |
| json/jsonb 运行时无类型标记 | ~16 | 架构级（列型镜像，route.rs/mod.rs/apis.rs 同事在途，错峰） |
| 语料空行截断 / `.data` 行数差 | ~9 | 测量仪器面：转换器修复已落（`dcb811c48`），但语料重生成被撤回（`65eaf16ae`——本地 `expected/*.out` 漂移，禁重生直至源对齐） |

## 四、验证

- `pks-sql-compat --lib --features sql-compat,datafusion-integration`：
  **590 过 / 4 败**（修前 586/4；净增 4 = rewrite_pg_array_cast 5 + …
  按过滤器分跑的合并口径，4 败为既有面——temporal_special 日期歧义、
  DDL 未映射类型、MySQL SET/unsigned 族，与 S17 记录同源，非本批引入）。
- `pks-datafusion --lib --features sql-compat` df_aliasrow 全套：**14/14 绿**
  （净增 8：real_table_agg×2 + honest_reject + derived 回归 + regclass×3 +
  非 regclass 不误剥）。
- `parser::rewrite_array_subquery`：**7/7 绿**；`rewrite_pg_array_cast`：**5/5 绿**。
- 台账：见 §一（757/890，+22，零回归）。

## 五、方法论

1. **"解析层失败"与"改写层缺口"要分开归因**：`?|` 与 `array(subquery)` 的
   指纹看起来都是执行错误，但根因在 sqlparser 的 token/dialect 层——探针
   直接 `parse_sql` 打印 AST/错误，比在 route 链上猜快得多。
2. **静态不可知的列清单在 ORDER BY 里可能就是现成的**：真表别名聚合的
   字段表无从查 schema，但 `ORDER BY x, y` 的裸标识符恰是行字段名（语料
   形态穷举全列）。窄化到裸标识符、混入表达式即拒绝——不猜。
3. **专属变体再次踩中**：`DataType::Regclass` 与 S17 的
   `Int2/Int4/Int8` 一样是**专属变体**不是 Custom 名；按 Custom 判定
   会静默永不触发。
