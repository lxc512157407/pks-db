# BATCH-57 登记册（plan62 第二批：SQL 三值 NULL 语义缺陷实锤 + JSONB 类型面/函数收编 + 等价对拍器基建，2026-10-10）

- 基线 commit: 本轮第二批工作树（plan62 §六 2026-10-10 第二批日志同水位）
- 审核者 / 复核者: ZCode（等价对拍器 4 测试 + 翻译层 366 全量 + EXPLAIN 计划泄露复现链）
- 范围声明: plan62 F-05 等价语料基建战役中由**对拍器抓出**的源码缺陷实锤 +
  F-01/F-02③ 功能收编中值级锚定抓出的实现缺陷（四坑）。登记纪律：发现的
  行为缺陷必须闭环到回归锚点；上游（datafusion-optimizer）缺口挂账而非
  本仓可修项不入修复列。

| 编号 | 定级 | file:line | 现象 | 处置状态(修复/排除/暂不动) | commit | SLT 回归锚点(路径或"无,因为…") |
|------|------|-----------|------|--------------------------|--------|-------------------------------|
| 57-🔴-1 | 🔴 | crates/pks-sql-compat/src/translator_filters/entry.rs（merge_filter + translate_expr_to_fragment UnaryOp(Not) 臂） | **SQL 负谓词三值 NULL 缺口**：`<>` / `NOT IN` / `NOT LIKE` / `NOT ILIKE` / `NOT (比较)` 对 NULL 行错放行。根因链（等价对拍器 equiv_null_three_valued 实锤）：SQL 三值逻辑下 NULL 参与比较 = UNKNOWN → WHERE 不出行；但引擎 `$ne`/`$nin`/`$not` 是 **Mongo 风格语义**（NULL 视为不满足 → 取反放行，pks-common filter tests.rs:686 "Null Ne 1 应 true" 锚定——引擎契约不动），SQL 翻译层直译即 NULL 行错放。实测：`NOT (a > -100)` 返回 id=0/5/10/15（a 全 NULL 行），`a <= -100` 空集——两谓词 SQL 语义应同空 | **已修复（SQL 翻译层闭环）**：①merge_filter 对负算子（$ne/$nin/$not_like/$not_ilike）同对象追加 `$is_null: false` 护栏（AllOf AND 语义，NULL 行被排除、非 NULL 行不受影响）；②`NOT (叶子比较)` 走 negate_expr_leaf 互补算子下推（`>`→`<=`、`=`→`<>`、IN/像/BETWEEN/IS NULL 翻 negated 标志）——互补比较对 NULL 同为 UNKNOWN → 求假排除，三值语义自动补偿；③`NOT (AND/OR 组合)` fail-closed 回退 DataFusion（德摩根在三值逻辑下不保真，见 57-🟠-2）。引擎侧 Mongo 语义零改动（既有测试锚定 + DSQP 协议契约） | （本轮第二批提交） | tests/sql_equiv_corpus.rs::equiv_null_three_valued（`a = NULL` 空集 + `NOT (a>K)` ≡ `a<=K` 含 NULL 行两侧同排）+ equiv_corpus_120_pairs 族 13（not_eq_vs_ne / not_gt_vs_lte / not_in_vs_nin / not_like 各 3 实例）+ translator_filters/tests.rs 4 断言更新（负谓词含护栏形态锚定） |
| 57-🟠-2 | 🟠 | 上游：datafusion-optimizer 55.1.0 expr_simplifier.rs:1429 → simplify_expressions/utils.rs:285 negate_clause | **DF 德摩根规则对三值 NULL 不保真（上游缺口）**：`NOT (a > 0 AND b = 1)` 经 DF simplify 的 negate_clause 变形为 `a <= 0 OR b != 1`——NULL 参与时左侧 NOT(UNKNOWN∧x)=UNKNOWN（排除）、右侧互补比较 OR 链可能为 TRUE（放行），同一查询两种形态结果集不同（复现：EXPLAIN 该查询 logical_plan 直接显示变形产物；最小集 na(id,a,b) 三行 (0,NULL,NULL)/(1,5,1)/(2,5,0) 下两形态结果分裂 [0,2] vs []）。注意这是 **DF 上游行为**，非本仓改写（57-🔴-1 的德摩根首版曾在本仓翻同款车，对拍器抓出后已撤回） | 暂不动（上游挂账）：本仓不可修（规则在 datafusion-optimizer 内建 simplify_expressions）；NOT(AND/OR) 已 fail-closed 回退 DF，但回退后仍命中同一上游规则——**两形态等价性在该面上游修正前不可断言**。等价语料族 13 的 AND/OR 组合对已明确排除出对拍面（sql_equiv_corpus.rs 注释留档）。上游修正后（negate_clause 对含 NULL 语义的 NOT 保持保守）重新纳入对拍 | 无（登记） | tests/sql_equiv_corpus.rs 源内注释（族 13 排除理由 + 自包含复现方法）；无独立 SLT 锚，因为：这是上游行为差不是本仓回归，锚在本仓只会锚住错误基线 |
| 57-🟡-3 | 🟡 | crates/pks-sql-compat/src/math_functions/plan62_fn_batch.rs（首批值级锚定抓出的四个实现坑，均测试先行抓出未流入主干） | **值级锚定四坑**（F-02③ 批量收编）：①14 位数字日期位权差一位（10^11 应为 10^10 族——`19980131131415` 解出 y=1999）；②TIMESTAMPDIFF 用 div_euclid 向负无穷取整（QUARTER 差一年判 -6，MySQL 口径向零截断 -5）；③IS_UUID 的 hex 校验把连字符也算 hexdigit（36 位带连字符形态恒 false）；④QUOTE 测试字面量 Rust 转义写错（`"'a\'b'"` 实为 `'a'b'`）。四坑全部由 MySQL 手册/NIST 向量锚定的断言抓出——**期望值不来自被测代码**（铁律 10 的正向收益例证） | 已修复（同批内）：①位权改 10^10/10^8/10^6/10^4/10^2/10^0；②整单元改 `/`（Rust 整数除法即向零）；③重写为 split('-') 段长 + 逐段 hex 校验；④字面量双写反斜杠 | （本轮第二批提交） | crates/pks-sql-compat/src/math_functions/plan62_fn_batch.rs::tests（week_anchor_iso_and_boundary / timestampdiff_anchor_corpus / time_format_anchor / convert_tz_offset_anchor / strcmp_space_quote_anchor / is_uuid_anchor）+ sha2_nist_tests（NIST 向量） |
| 57-🟢-4 | 🟢 | crates/pks-datafusion/src/router/df_jsonop.rs（json_family_cast 剥除） | **JSON 家族 cast 的 DF 类型转换炸点**：`::jsonb`/`::json`/`::jsonpath`/`::tsvector` 在 DF convert_data_type 报 "Unsupported SQL type JSONB"（pgregress v5 台账 312+61+178 条指纹面）。JSON 文本即本引擎存储终态，cast 语义为恒等 | 已修复（cast 剥除）：json_family_cast 判定（真实变体 JSON/JSONB + Custom 形态 jsonpath/tsvector）→ 改写器剥除内层表达式；TSQUERY 同列入剥除面。注意 sqlparser 0.62 的 Expr **无 TryCast 变体**（那是 DF 侧概念，首版照抄编译错）| （本轮第二批提交） | crates/pks-datafusion/src/router/df_jsonop.rs::cast_strip_tests（jsonb/json 嵌套操作符/jsonpath 剥除 + bigint cast 不触发四断言）+ sql_compat_integration_tests.rs::jsonb_cast_end_to_end（值级：j::jsonb -> 'a' = "1" 承载口径锚定） |
| 57-🟡-5 | 🟡 | tests/slt_corpus_runner.rs run()（SET/RESET/PRAGMA 吞口只看块首词） | **多语句块的 GUC 子语句吞不到**：pgregress norm 语料的 statement ok 块常含多条语句（`SELECT ...;\nSET extra_float_digits = 0;`——normalizer 的 \getenv 替换产物与原语句同块），runner 吞口只判**首词**，SET 在第二位时透传进 router；router 多语句拆分（3e7ad0d3c，09-30）逐条执行后 SET 落 DF 报 "could not find config namespace"（aggregates.slt:4 复现实锤）。历史台账 501 条 "single SQL statement"（09-25 夜巡）是**拆分逻辑引入前**的旧账——归因时须先对台账时点 vs 修复 commit 时点，防把已修缺陷当活账立项（本条立项时即翻车一次：先按"拆分缺失"假设走了半程复现才钉死时点差） | 已修复（runner 块级预拆）：run() 对含顶层分号的块先做引号/注释感知切分，逐段过同款吞口（SET 非事务/vector GUC 收窄口径不变）后再拼回执行——SET/RESET/PRAGMA/INSTALL/LOAD 无论位次一律吞吐；非配置子语句顺序保留。验收：aggregates.slt+00_test_setup.slt 复跑 single-statement 残留 0、SET GUC 残留 0；runner 既有 25 测试全绿 | （本轮提交） | SLT_FILES="aggregates.slt,00_test_setup.slt" SLT_CORPUS_DIR=corpus/pg-regress-slt-norm 复跑台账（本轮 target/slt-probe2，验证后已清）——失败指纹分布从 single-statement/config-namespace 双零确认；无永久锚，因为：吞口行为由 runner 25 测试 + 每轮 sweep 台账持续覆盖 |

## 附：方法论注记（本册新增经验）

- **等价对拍器的抓虫效率**：F-05 语料首批落地即抓出 57-🔴-1（三值 NULL）
  与 57-🟠-2（DF 上游德摩根）两个真缺陷——前者是 mtr/pgregress 台账
  从未显式覆盖的语义面（语料多是值断言，NULL 边界行少）。EPSC 式等价
  对（同一逻辑查询两种形态对拍）是**语义不变式的系统化探针**，与
  值断言语料（锚具体值）互补。
- **三值逻辑 + Mongo 风格引擎的边界**：SQL 语义在翻译层闭环（护栏 +
  互补下推），引擎 Mongo 契约不动——这是"修源码不改测试"的反向应用：
  引擎的 Mongo 语义有独立测试锚定 + DSQP 协议消费方，不能为 SQL 单侧
  改契约；分层职责：**翻译层负责 SQL 三值语义 → Mongo 二值语义的正确
  映射**。
