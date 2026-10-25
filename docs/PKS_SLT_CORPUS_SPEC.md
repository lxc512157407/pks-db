# PKS 语料编写规范

> 本规范定义 PKS-DB **自研语料**（`corpus/pks-native/`）的编写标准，基于 sqllogictest-rs **0.29.1**（`Cargo.toml` 锁定）+ slt_ext 扩展层（`tests/slt_ext/mod.rs`）。
>
> 铁律：**本规范只写已实现的行为**。每条语义都标注出处（上游 crate / slt_ext / runner）；
> 规划中的能力（plan55 的 `:var` 插值、ER_XXX 错误码表等）一律不在此出现——那些属于外部转换语料的元层，见 §6。
>
> 版本：**v3.13（2026-10-22）**——v1 初版；v2 补四形态/渲染口径/矩阵/生命周期 + §4 特性设计章；v3 外部评审收敛；v3.1 修三处口径偏差；v3.2 消内部矛盾 + 连带污染登记；v3.3 门禁可操作性定案；v3.4 可观测性收口；v3.4.1 全量自审补漏（§7 kind 词表补 `query_timeout`——runner 字面量 grep 出 24 个 kind、spec 只写了 23 个；§6 `Record::Let` 断言降级为"未验证"——runner 无 Let 分支、透传落 apply_record 兜底；§2.6 DROP 名单补全 16 项全集 + 透传白名单 11 项）；v3.5 存量合规对账（§1.4 补例外三"二元精确值直接投影"；新增 §4.4 自动生成变体语料章——生成器契约此前只在 plan55、规范侧欠账；§5 目录树补 `variant/`；§5.3 结构化头在 5 个锚点语料落地）；v3.6（2026-10-20）——§4.4 补 plan66 扩展轨道登记（differential/dsqp/scenario 规划态，未落地）；**v3.7（2026-10-21）——§4.4 A1 双通道差分落地 S1**（`scripts/slt_dualpath_gen.py` + `corpus/pks-native/differential/` 四族 300 对 + 路由 pin 测试 + 夜巡 `slt_pks_native_diff`）；§5 目录树补 `differential/`；§8 清单补差分语料纪律；首跑发现四组入 `docs/audit/BATCH-104.md`；**v3.8（2026-10-21）——BATCH-104 收口**：date 等值三处修复（含 DF Date32 值槽回写 ISO），差分 date 族恢复 75 对（新增构造边界表 DIFF_DATE_BOUNDARY），600/600 与 752/752 复验 100%，date/text 仅范围类暂裁；**v3.9（2026-10-21）——S2 B 规则 R8-R10 落地**（`variant/pairs_v3.slt` 25 query 全绿；全量 777/777），json_extract 对象路径与 E8 误报入 `docs/audit/BATCH-110.md`；**v3.10（2026-10-21）——S3 DSQP 操作矩阵落地**（`tests/dsqp_op_matrix.rs` 30 全绿，30+ 操作不变量；BulkUpsert 数组漏写与枚举测试欠账入 `docs/audit/BATCH-112.md`；**v3.11（2026-10-21）——S4 A2 变换推导 + A3 方言白名单落地**（`variant/pairs_v4.slt` 17 query 全绿；全量 794/794），MySQL `LIMIT o,c` 逗号分页静默全表返回入 `docs/audit/BATCH-114.md`（已修，三层挂接 + mysql-mtr 1210 文件复验）；**v3.13（2026-10-22）——新增 §5.4 外部语料数据资产约定**（`corpus/<族>/data/` 承载 PG regress 原始 `.data`；`COPY t FROM :'filename'` 按 **PG COPY text 语义**解析 = tab 分隔 + 无表头；目录缺失时表为空、其上的谓词断言"通过"是能力幻觉，跑批前先验数据文件在位；`pg-regress-slt` 的 15 个文件已由 plan65 S17 入库；v3.12 系同事窗口 S7 批，随其提交落地）。历史：演进与 plan55 对齐，变更摘要记入 plan55 日志，此处只留版本号；五轮评审的翻车模式与解药沉淀于 [`AUDIT-SOP.md` §10](AUDIT-SOP.md)（规范审核专章），本规范后续演进沿用其终检三项 + 集合 diff 门。

## 1. 基础语法（标准 SLT，上游 0.29.1 实测语义）

### 1.1 记录类型

| 指令 | 语义 | 示例 |
|---|---|---|
| `statement ok` | 执行 SQL，成功且**无结果集** | `statement ok\nCREATE TABLE t (id INT)` |
| `statement error [regex]` | 预期报错（匹配规则见下） | `statement error\nduplicate key` |
| `statement count N` | 成功且影响 N 行（**限制见下**） | `statement count 2` |
| `query <types> [sortmode]` | 查询 + 结果断言 | `query TI\nSELECT a, b FROM t\n----\n1 x` |
| `query error [regex]` | 预期查询报错（匹配规则同 statement error） | `query error\nunsupported` |
| `halt` | 忽略脚本剩余部分 | （自研语料一般不用） |
| `hash-threshold N` | 结果行数超 N 时折叠为 md5 hash 比对 | `hash-threshold 10000` |

**错误匹配四形态**（上游 `ExpectedError`，`parser.rs`）：

| 形态 | 写法 | 匹配规则 |
|---|---|---|
| 任意错误 | `statement error`（后无文本） | 任何报错都算命中 |
| 行内正则 | `statement error <regex>` | **正则部分匹配**（`is_match`）——正则元字符（如括号、点）需转义 |
| 多行精确 | `statement error` + `----` 下多行文本 | trim 后**逐字等值**；以两个连续空行结束 |
| SQLSTATE | `statement error (XXXXX)` | 5 位状态码——**当前 adapter 不返回 sqlstate，此形态不可用** |

错误断言建议：**优先行内正则、锚定稳定子串**（如 `duplicate key` / `not found`），不要锚定完整报错文案（文案演进会造成 `stmt_error_text_mismatch` 假警报）。
`ER_XXX` 错误码形式**不支持**——那是 MySQL MTR 语料的元层（plan55 `MtrMetaHandler` 规划项），见 §6。

**`statement count N` 限制**（重要）：语法上游原生支持，sweep 台账也有 `stmt_count_mismatch` 分类；但当前 adapter 对 UPDATE/DELETE 等写语句固定返回 `StatementComplete(0)`（`slt_corpus_runner.rs` 的 `PksSltDb::run` 非查询路径）。因此：
- `statement count N` 目前**不要用于 DML 影响行数断言**（会 mismatch）；
- DML 影响行数沿用现有模式：后续 `SELECT COUNT(*)` 复核（见 `pax/update_delete.slt`）。

**`statement ok` 下禁止跑会返回结果集的语句**：上游对"ok 但有结果集"硬报 `StatementHasResults`（plan55 spike S5 实证）。SELECT 一律用 `query` 记录。

### 1.2 类型标签

上游 `DefaultColumnType` 只认 **T / I / R** 三个字符（`column_type.rs`）；**其他任何字符（含 B、D、V）都被接受但归为 `Any`，无断言语义**。本流水线的比对是**文本级**的（两侧渲染成字符串后比对），类型标签实质上是给人读的列类型注释。⚠️ 写 `query D` / `query B` 与写 `query A` 完全等价——**不会**触发任何 decimal/blob 专用断言；不要因为"看起来像类型标签"而使用 B/D/V，统一用 T/I/R。

- 文本/NULL 混合列标 `T`，整数标 `I`，浮点标 `R`；
- Decimal / Date / Vector 等没有专用标签，建议标 `T` 或 `I`，断言按渲染文本写（见 §1.4）；
- 标签数应与投影列数一致（多标少标不报错，但会误导读者）。

### 1.3 结果序与比对

| 排序模式 | 语义 | 用法 |
|---|---|---|
| `rowsort` | 结果行整体排序后比对（消除行序差异） | **多行断言默认用它** |
| `valuesort` | 所有值拍平排序后比对（不保行分组） | 少用 |
| `nosort` | 按引擎返回序逐行比对 | 仅单行断言或确定性输出序时用 |

**不存在 `ignore`（跳过结果校验）指令**——上游没有这个机制，本流水线也没有。每条 `query` 必须给出完整期望结果。同理，想"只验证不报错"就写 `query error` / `statement ok`，没有第三条路。

已知限制：DSQP 直译路径在 ORDER BY 引用非投影列时返回扫描序（非排序序）。**多行断言统一 `rowsort`**；排序语义收紧留给 translator 修复后的专门用例。

### 1.4 值渲染口径（期望值怎么写）

比对两侧最终都是字符串，口径如下（sweep runner `slt_corpus_runner.rs` 渲染层）：

| 值 | 渲染 | 示例 |
|---|---|---|
| NULL | `NULL`（大写，SQLite/SLT 标准口径）；**PG regress 口径（`SLT_BOOL_STYLE=tf`）下渲染空串**——psql 文本输出把 NULL 打印为空，`(empty)` 与空列在 `norm_line` 后等价（BATCH-95：pg_input_error_info 的 detail/hint 空列 90 条 mismatch 的根因；产品仍返回 SQL NULL） | `4 NULL` / PG 模式 `4 ` |
| 空字符串 | 空（**无** `(empty)` 包装） | 行 `3 ` 中第二列为空串 |
| BOOLEAN | `1` / `0`（默认；`SLT_BOOL_STYLE` 可切 `t`/`f` 或 `true`/`false`） | `1` |
| 整数 | 十进制 | `301` |
| 浮点 | SQLite `%!.15g` 仿真：15 位有效数字、去尾零、整值强制保留一位小数（`3.0`） | `-2.25`、`1.0e+30` |
| Inf / NaN | `Inf` / `-Inf` / `NULL`（NaN 按 SQLite 口径输出 NULL） | `Inf` |
| Decimal / Date / Timestamp | Arrow `ArrayFormatter` 默认形态（定点无引号） | `123.45` |
| Vector | 无专用渲染；**断言投影列**（id / distance 数值列），不要断言向量本体 | `SELECT id, l2_distance(v, q)` |

浮点比对**没有 epsilon 容差**：归一化（整值浮点去 `.0` 尾、`-0`→`0`）后逐字符比对。书写建议：
- 聚合浮点期望值尽量构造整值结果（`SUM` 出 `301` 而非 `301.0000001`）；
- 必须断言非整值时按引擎渲染形态写（`%!.15g` 口径），不要手写多余尾零。

**双通道叠加限制**（与 §3 路由自动判定叠加后的硬约束）：路由无法指定，同一语义可能走 DSQP 或 DataFusion，两条路径的浮点聚合（求和顺序、Arrow 计算核 vs DSQP 标量核）可能产生末位差异——而比对无 epsilon，非整值浮点期望在通道漂移下**两头不稳定**。因此：**模式 A（§4.1 双路由对拍）与任何依赖默认路由的语料，禁止断言非整值浮点**。例外仅限三类：
- **COUNT**（对**任何列**恒整值）**、MIN / MAX**（对整数列恒整值）——无需论证；
- **作者逐 case 手算确认整值的 SUM / AVG**——不允许从"列是整数"推断（`AVG(1,2)=1.5` 非整；BIGINT SUM 溢出可能落浮点/decimal），语料注释必须写明为何整值；
- **二元精确值的直接投影 / 单步精确算术**——值本身二元精确（整数、或分母为 2 的幂的小数如 `-2.25`、`101.5`），且**无聚合**（聚合引入求和顺序）时，IEEE 754 单次运算是确定的，双通道输出位级一致、渲染逐字一致；语料注释必须论证二元精确性（如"`101.5=203/2` 精确算术无舍入"）。**不适用于**非精确值（`0.1` 类）与任何聚合形态。

已知限制登记见 §10。

### 1.5 条件指令（onlyif / skipif）

上游 `Condition` 由 sweep runner 按 label `pks-db` 求值（`conditions_skip_for_us`）：
- `onlyif pks-db` → 本记录执行；`onlyif <其他引擎>` → 跳过；
- `skipif pks-db` → 跳过。

自研语料单引擎，**通常不需要条件指令**（那是多引擎外部语料的机制）。

## 2. 扩展指令（slt_ext 预处理层）

slt_ext（`tests/slt_ext/mod.rs`）在 runner 执行前把扩展指令"编译"成标准 SLT。语义照抄 DuckDB `sqllogic_test_runner.cpp`。

> ⚠️ **只有 sweep runner 过 slt_ext**（`slt_corpus_runner.rs` 调 `preprocess_ext`）。
> 轻量门 `sqllogictest_runner.rs` 直跑上游 parser，**不认识任何扩展指令**——含扩展指令的文件在轻量门=整文件 parse 失败（上游：未知指令毒化全文件）。
> 因此：**顶层（轻量门）语料必须纯标准 SLT；用扩展指令的语料放子目录，只进 sweep**（见 §5）。

### 2.1 loop 数值循环

```sql
loop i 1 3
query I
SELECT {i}
----
{i}
endloop
```

迭代变量是 **`{i}`**（花括号形态，DuckDB 语义），不是 `:i`。含头含尾（1..=3）。**格式错误行为**（代码实证 `slt_ext/mod.rs:311-323`）：
- loop 头参数不足/非数值 → **只删头行**入账 `ext_directive_dropped`——body 与 `endloop` **不删**，留在输出流里当普通行解析：body 里未替换的 `{i}` 原样到达 DB（多半 exec_err 自然入账），孤立 `endloop` 计入 `ext_unknown_directive`；
- **缺 `endloop`（未闭合）→ 循环体吞到文件尾**（`collect_loop_body` 防御性返回已收集部分，不报错）——文件尾部记录静默丢失且无账（§10 登记），正常语料不该走到，写循环后目检配对。

### 2.2 foreach 多值循环

```sql
foreach x a b c
statement ok
INSERT INTO t VALUES ('{x}')
endloop
```

支持逗号多变量（DuckDB 同款）：`foreach type,scale INTEGER,4 DECIMAL,2` 逐值按位配对替换。
支持**嵌套**（内层递归展开，内层可引用外层变量）；**没有展开记录数上限**——写深嵌套大循环前自己算好乘积。格式错误行为同 §2.1（头行参数错=只删头行、body 留流；未闭合=吞到文件尾）。

### 2.3 变量注册与替换

```sql
set variable total 100
query I
SELECT {total} + 1
----
101
```

- 注册用 **`set variable <name> <value>`**（`set variable` 前缀缺一不可）；值侧可引用既有变量（`{name}`）；
- `test-env <name> <default>`：环境变量优先，缺省值兜底；
- 替换形态：`{name}`（主）与 `${name}`（deprecated 兼容），对注册之后的所有行生效。

### 2.4 require —— pks-native 现阶段禁用

当前实现是**保守第一刀**：`require <任何参数>` 一律**无条件文件级跳过**（`skip_ext_require` 入账，DuckDB SkipTest 语义；能力白名单后续按台账迭代）。detail 是 `require <首参数>`——**多参数只记第一个**（`require vector decimal` 记为 `require vector`，`slt_ext/mod.rs:289` `tokens.next()` 实证）；反查时按首参检索即可。

也就是说：**pks-native 语料里写 `require vector` = 这个文件永远不跑**。能力门控现阶段靠目录分层（专项目录单独跑）而不是 `require`。

### 2.5 include 内联

```sql
include common_setup.slt
```

- 相对**语料根**（`SLT_CORPUS_DIR`）解析，递归内联（`slt_ext::preprocess_ext` → `try_include`）；
- 递归深度上限 **16**。include 的两条归宿（代码实证 `slt_ext/mod.rs:293-308`）：
  - **slt_ext 正常处理到该 include** 时：深度超限（含自引用环）或目标不存在/读取失败 → **该行删除**，计入 slt_ext 统计 `directive_dropped`（runner 侧入账 kind `ext_directive_dropped`）；
  - **slt_ext 预处理整体失败**时：整个文件按失败源入账跳过。已知 Err 出口全量列举（`slt_ext/mod.rs` grep `return Err` 实证）：仅 `require`（:290）与 `require-env`（:281）不满足 → `skip_ext_require` 文件级跳过；根本轮不到 include——不存在"include 原样保留到 runner"的常态路径（runner 的 `skip_include` 是防御性兜底，见下条）；
  - runner 的 `skip_include` 分支是**防御性兜底**（上游 parser 可能产出 `Record::Include` 的遗留路径），正常语料不应出现；台账见 `skip_include` ⇒ include 未被 slt_ext 消化，人工查源文件。
- `ext_directive_dropped` 是**混合计数**：include 删除与 loop/foreach 格式错误、基础设施指令删行共用（见 §2.6），无法从台账区分归因；
- **不支持 glob**；
- 被 include 文件内的 `require` 失败会连坐整文件跳过（`skip_ext_require`，detail 含 require 参数名）。

### 2.6 基础设施指令（静默删除）

无 SQL 语义等价物的指令删行计数（slt_ext `DROP_DIRECTIVES` 全集实证：`load` / `restart` / `reconnect` / `sleep` / `unzip` / `mode` / `tags` / `reset` / `continue` / `trace` / `shell` / `python` / `copy` / `watch` / `assert` / `env`），**入账 kind 统一为 `ext_directive_dropped`**（slt_ext 内部统计字段名是 `directive_dropped`，runner 入账时加 `ext_` 前缀——两个名字同一件事，台账侧只认 `ext_directive_dropped`），不阻断。未识别顶层指令计数为 `ext_unknown_directive`，保住文件其余记录。`statement`/`query`/`halt`/`skipif`/`onlyif`/`hash-threshold`/`control`/`let`/`system`/`subtest`/`connection` 是**透传白名单**（slt_ext 不删，标准指令直通上游 parser）。

### 2.7 dollar-quote 体内空行保护

SLT parser 按空行切分 statement 块，dollar-quote（`$$` / `$tag$`）体内空行会把 SQL 截断（unterminated 伪影）。slt_ext 的 `protect_dollar_quotes` 状态机在预处理期保护：

- dollar 体内**单个空行 → 单空格**（防截断）；**连续第 2 个空行保留原样（不替换）且重置状态、视为块边界**（`open_tag` 置 None，防 SQL 字符串误判导致整文件粘连）——函数体内不要留连续两个空行；
- PG 同 tag 配对语义（`$a$` 体内出现的 `$b$` 是内容不是闭合）；dollar 不跨记录块边界。

这不是临时 workaround：它就是 plan55 `PgDollarGuard` 组件的落地实现（栈式配对状态机），职责已含"未闭合吞语句"与"已闭合内部空行截断"两类伪影。语料侧仍应避免在 `$$` 体内写空行（保护是有上限的）。

### 2.8 变量形态总结

| 形态 | 状态 | 出处 |
|---|---|---|
| `{name}` | ✅ 主形态（循环变量 + set variable 注册变量） | slt_ext |
| `${name}` | ✅ deprecated 兼容（slt_ext 认，但别新写） | slt_ext |
| `$name`（裸，无花括号） | ❌ 不支持——上游 subst 需 `control substitution on`，本流水线未启用 | plan55 spike S6 |
| `:var` / `:'var'` / `:"var"` | ❌ 不支持（原样到达 DB） | plan55 spike S6 |

## 3. 双通道与路由声明

PKS-DB 查询路由（DSQP 直译 vs DataFusion，含写后缓存失效）是 `PksSqlRouter` **自动判定**的（`route()` 私有，无 SLT 层/环境变量开关）。因此：

- **SLT 无法指定某条语句走哪条通道**，也不提供 `channel` / `route` 类指令；
- SLT 语料验证的是**默认路由下的端到端行为**（对 UPDATE/DELETE 语料这意味着：断言落在"路由后的可见状态"，多行 UPDATE 语义 + DF 通道缓存失效通过变更后 `SELECT` 复核来锚定，见 `pax/update_delete.slt` 头部锚点声明）；
- 双通道语义的**定向**验证（强制走某通道、缓存失效瞬态）由 Rust 测试承担（如 `tests/update_expr_multi_row_repro_tests.rs`），SLT 不越界。

## 4. PKS 特性测试设计（原生语料的差异化价值）

通用 SLT 语料（sqlite 官方库、DuckDB 转换）测的是"标准 SQL 正确性"；pks-native 的差异化价值在于锚定 **PKS 独有架构的接缝**。本章是已落地的设计模式与待扩展面，写新语料前先对照。

### 4.1 已落地模式（三式）

**模式 A：双路由一致性对拍**

PKS 的核心架构是双路由（DSQP 直译 + DataFusion 兜底），同一语义可用两种形态表达，断言**两条路径看到同一份数据**：

```sql
# 别名投影 → translator 拒绝 DSQP → 强制 DataFusion 路径
query TI rowsort
SELECT id, val + 0 AS v1 FROM upd_split WHERE grp = 'b'
----
...

# 同数据简单投影 → 小表走 DSQP 路径
query II rowsort
SELECT id, val FROM upd_split WHERE grp = 'b'
----
...
```

单路径语料永远发现不了"storage 已新值、DSQP 侧回放旧值"这类双源不一致（2026-09-20 双根因之二即此结构抓出）。**路径倾向是实现细节的投影，不是稳定契约**——translator 哪天支持别名投影，语料的路径意图就静默漂移（断言仍过，覆盖从对拍退化为单路由）。漂移守卫：`tests/update_expr_multi_row_repro_tests.rs` 内含"别名投影被 translator 拒绝"的路径断言——translator 行为变更时该 Rust 测试先红，提醒检查本模式语料；§4.3 的显式化指令落地后由台账接管。对拍语料仍必须在头部注释声明路径意图与依赖的实现细节（见 `pax/update_split_repro.slt` 头部）。**对拍断言禁止非整值浮点**（§1.4 双通道叠加限制）。

**模式 B：架构行为面如实固定（诚实面）**

PKS 不是标准 SQL 数据库——多形态架构的直接后果要**固定成契约**而非假装标准行为。典型：`txn/basic_txn.slt` 用 `statement error` 固定"BEGIN/COMMIT 在无 txn_id 的自动提交通道上被 DataFusion 拒绝"（跨语句事务走 HTTP 层 TxnSessionRegistry 会话粘连，Rust 侧 `sql_cross_request_txn_tests.rs` 覆盖），文件头写明分工边界。**禁止为让语料"好看"而绕过或美化引擎真实行为**（源码问题修源码，语料不改判据）。

**模式 C：回归锚点**

bug → 修 → 语料固化，SLT 层（黑盒、跨构建长期跑）与 Rust repro 测试（白盒、快速）互为印证：

- 语料头部用 §5.3 元数据格式声明 `anchors`（指向对应 Rust 测试 + 修复日期）；
- 断言写**修复后的正确语义**，不是 bug 行为（bug 行为面用模式 B 单独固定才留）；
- 同一 bug 的 SLT 断言与 Rust 断言保持同一期望值口径。

### 4.2 待扩展面（PKS 差异化能力的语料空白）

| 能力面 | SLT 可表达性 | 现状 / 阻塞 |
|---|---|---|
| REPLACE INTO（upsert）/ BulkUpsert | ✅ 纯 SQL | 未写 |
| TTL 表（结果缓存 TTL 语义） | ✅ 纯 SQL | 未写 |
| GSI（全局二级索引路由） | ✅ 纯 SQL（命中路径查询） | 未写 |
| 归属/RLS（`_pks_owner` 可见性差异） | ⚠️ 受限 | harness `run_sql` 固定 super_admin，需 runner 支持 principal 切换（类似上游 `connection` 指令） |
| 钩子面（Masking/ColumnSecurity 的 on_result 改写） | ⚠️ 受限 | 同上，principal/租户切换前置 |
| 热区↔列存双源合并（bitcask+PAX） | ✅ 纯 SQL（需 BLOCK_SIZE 量级行触发合并路径） | 未写（loop 展开可构造） |
| 向量（`::vector` / 距离操作符） | ❌ | SQL 层零语法支持，待引擎侧落地（目录不占位，见 §5） |

### 4.3 路由显式化提案（slt_ext 演进方向，未实现）

模式 A 现靠实现细节（别名投影）间接控制路径，长期应给 slt_ext 加注释锚指令把路由意图显式化（如 `# pks:route=df` / `# pks:route=dsqp`，预处理期校验"声明路径 vs 实际路径"不一致时入账）。**这是提案不是现状**——实现前语料仍按模式 A 的头部注释约定。

### 4.4 自动生成变体语料（variant/，生成器契约）

模式 A 的规模化路径：等价变体对生成器（`examples/codd_variant_pairs.rs`，CODDTest 规则版）对场景表生成确定性等价查询对 (Q, Q')，在引擎上双执行对拍——oracle 零期望值，两侧结果必须一致。落盘产物住 `corpus/pks-native/variant/`（只进 sweep，递归全目录见 §5.1）。

**规则集（现状 R1-R7）**：R1 谓词常量化（恒等列谓词 ↔ 常量/域谓词）；R2 路由形态对（简单投影走 DSQP ↔ 表达式/别名投影强制 DF——模式 A 的自动化）；R3 布尔重写（`IS TRUE` ↔ `= true`、`IN` ↔ `OR` 展开、`COUNT(*)` ↔ `COUNT(非空列)` 等）；R4 JOIN 等价（INNER JOIN ↔ 逗号等值，两侧均 DF）；R5 子查询展开（IN (SELECT) ↔ 半连接/EXISTS，NOT IN 三值逻辑）；R6 窗口 ↔ 关系重写（PARTITION 聚合窗口 ↔ 分区聚合派生表回连，两侧均 DF）；R7 字符串恒等（UPPER 幂等/LENGTH ↔ 域值 OR/TRIM/CONCAT 单位元）。分册落盘：pairs_v1.slt（R1-R3 原始面）/ pairs_v2.slt（R4-R7 + hetero_t/child_t 异构面扩面）。

**生成器契约（四要素，落盘模式 `EMIT_SLT=<dir>`）**：
1. **基线全绿才落盘**：任一 mismatch 即 panic 拒绝落盘——防把 bug 输出钉成语料；
2. **头部自标注**：生成器路径、规则集与版本、对数、**再生成命令**（引擎语义演进后刷新期望的入口）；
3. **期望值 = A 侧引擎真实输出**（pinned）——落盘后即模式 C 回归锚点的自动版，空结果按零行形态（不写 `(empty)`）；
4. **整值约束过滤器**：只构造 COUNT / MIN / MAX / 整值 SUM / 整数投影场景（§1.4 双通道禁令的机械化），生成侧杜绝非整值浮点断言。

**记录格式纪律**：每条 `query` 记录必须带类型串（T/I/R 按投影列）+ `rowsort`（如 `query II rowsort`）——**不带类型串的 `query rowsort` 会被上游 parser 把 "rowsort" 逐字符消费为 7 个 Any 标签，排序模式静默落空**（`parser.rs`/`column_type.rs` 实证，2026-09-20 v1 语料曾 51/51 踩中）；类型标签由生成器按 SETUP 表 schema 推导。

**手写与生成隔离**：variant/ 下文件是生成产物，**不手改**（再生成即覆盖）——改期望的正确路径 = 改生成器规则 → 全绿 → 重发。手写语料不进 variant/。

**后续扩展轨道（plan66；A1 已落地 S1（2026-10-21），B/C/D 规划态）**：
- A1 **双通道差分**（`scripts/slt_dualpath_gen.py`，✅ 落地）：抽外来语料行域
  + 谓词变换推导出期望（不跑引擎取输出），同一语义强制 DSQP 快路径（裸投影）
  / DF 兜底（CTE/派生表/DISTINCT/表达式别名）两形态，两侧共享同一期望块；
  落 `corpus/pks-native/differential/`（int/text/date/float 四族 300 对）。路由
  pin：每条 query 前 `# route:` 注释 + `tests/dualpath_route_pin_tests.rs` 用
  真实仲裁代码复验（A 侧非复杂且 translator 接受 / B 侧命中 complexity 守卫）；
  夜巡 `slt_pks_native_diff`（同 100% 门禁）。首跑发现见
  `docs/audit/BATCH-104.md`（四组；date 等值与 DF 值槽缺陷已修，等值类谓词
  全量恢复；date/text **范围类**暂裁——FilterOp f64 单态无字符串字典序，
  retire_when 随修复恢复）。
- B **CODD 规则 R8-R11**：向量距离对 / JSON 路径对 / 时间函数对 / 窗口帧等价
  （沿用本轮规则论证纪律，逐条 note 防"域论证捏造"）。**R8-R10 已落地
  （2026-10-21，`variant/pairs_v3.slt`，手写+变换推导，25 query 全绿）；
  R11 规划态**。探测发现 json_extract 对象路径缺口与格式门 E8 误报入
  `docs/audit/BATCH-110.md`。
- C **DSQP 操作矩阵**（`cargo test --test dsqp_op_matrix`）：30+ 协议操作的
  不变量断言（读己写/回滚/保存点/错误码/记忆/图/Saga/搜索），**已落地
  （2026-10-21，`tests/dsqp_op_matrix.rs` 30 全绿）**；结果摘要转 SLT 供夜巡
  的第二半仍待做。首跑发现入 `docs/audit/BATCH-112.md`（BulkUpsert 数组
  静默漏写已修）。
- D **场景集**：向量混合 / AS OF / 钩子（RLS/脱敏/审计/CDC）/ 国密 / 双方言 /
  多形态双入口对拍；**已落地（2026-10-21，✅）** 手写骨架 + 参数域排列 +
  双入口驱动测试对拍：`tests/scenario_*_tests.rs` 共 4 文件（crypto_gm 4 / hook_matrix
  1 / multiform 1 / time_travel 1，**7/7 全绿**）+ 4 条手工场景语料入库
  `corpus/pks-native/scenario/`（vector_hybrid / asof_time_travel / rls_policy_sql /
  dual_dialect）；oracle 仍为手工推导 / 密码学标准向量 / 双通道差分，**无引擎自存期望**；
  配套 route.rs KNN 双入口路由 + slt_corpus_runner dual_dialect 修复（见 plan66 §六）。
- **oracle 纪律**：本节四要素（基线全绿才落盘、头部自标注、整值过滤）与
  plan66 三 oracle 规则（变形关系/双通道差分/变换推导）同时适用；**禁止**引擎
  输出自存期望。

## 5. 目录组织

自研语料与外部转换语料统一住 `corpus/`（tests/ 只放 Rust 测试代码）：

```
corpus/
├── pks-native/            # 自研语料（本规范管辖）
│   ├── basis.slt          # 基础样例（顶层=轻量门，纯标准 SLT）
│   ├── pax/               # PAX 存储专项（types/update_delete/aggregation/update_*_repro）
│   ├── txn/               # 事务语句行为面（basic_txn.slt，受限子集——头部有 harness 限制说明）
│   ├── integration/       # 端到端场景（join_cte.slt：JOIN/子查询/CTE/UNION）
│   ├── variant/           # 自动生成变体语料（§4.4 生成器产物，只进 sweep，不手改）
│   ├── differential/      # 双通道差分语料（plan66 A1 生成产物：A=DSQP/B=DF 共享期望块 + 路由 pin，只进 sweep，不手改）
│   ├── scenario/          # S5 场景集语料（手写骨架 + 参数域，driver 测试双入口对拍；与 variant/ 隔离，不进生成器）
│   └── (vector/ 未建)     # ⚠️ SQL 层无 vector 语法（sql_compat 零支持），待引擎落地；
│                          #    不建占位目录（空目录毒化 sweep 台账）
├── pg-regress-slt/        # 外部转换语料（PG regress，跑批主用；含 data/ 原始数据资产，见 §5.4）
│   └── data/              # PG regress 原始 .data（COPY FROM :'filename' 的目标，15 文件 / 1.7M）
├── pg-regress-slt-norm/   # 外部转换语料（PG regress，规范化变体）
├── mysql-mtr-slt-norm/    # 外部转换语料（MySQL MTR 子集）
├── tidb-mtr-10pct/        # 外部转换语料（TiDB MTR 密度子集）
└── _retired/              # 退役语料（不进任何门，仅存档）
```

### 5.1 两个 runner 的能力矩阵（决定语料放哪）

| 能力 | 轻量门 `tests/sqllogictest_runner.rs` | sweep `tests/slt_corpus_runner.rs` |
|---|---|---|
| 扫描范围 | `corpus/pks-native/` **顶层**（不递归） | `SLT_FILES=@all` 递归全目录 |
| slt_ext 预处理 | ❌ 不过（扩展指令=整文件 parse 失败） | ✅ `preprocess_ext` |
| 失败语义 | fail-fast（panic，CI 即红） | 逐记录容错入台账（门禁旋钮见 §9） |
| 浮点归一 | ❌ 无（逐字比对） | ✅ `norm_line`（整值去 `.0`、零符号统一） |

**放置规则**：
- **回归锚点语料（修 bug 后钉行为的用例）优先放顶层**，进日常轻量门；**若需扩展指令构造数据则只进 sweep**（轻量门不认扩展指令，见 §2 开头），此时其回归覆盖依赖 sweep 的门禁旋钮（§9 `SLT_GATE_MISMATCH=1`）而非 CI fail-fast；
- **锚点语料双份模式**（需扩展指令构造大样本时的解法）：顶层放纯标准 SLT 的核心断言（小样本手工展开），子目录放扩展指令完整版（loop 构造大样本）——两份头部 `anchors` 指向同一 Rust 测试。**同步纪律**（无自动检查，靠 review）：两份 `anchors` 必须一致；子目录完整版**至少覆盖顶层核心版的断言场景**（不要求逐字超集——顶层用严匹配、完整版用宽匹配是合法差异）；修改任一份的期望值必须同步另一份，否则一份红一份绿时无法从 `anchors` 区分报警源；
- 用了扩展指令（loop/foreach/set variable/include）的语料只能放子目录，进 sweep；
- 现状记录：`pax/update_delete.slt` 等锚点语料目前在 `pax/`（只进 sweep），且均为纯标准 SLT——迁顶层待办无阻塞。

### 5.2 语料生命周期

`active`（在目录里、被门扫）→ `deprecated`（头部标注 `retire_when`，仍被扫）→ `retired`（移入 `corpus/_retired/`，任何 runner 不扫）。

- 退役条件写进语料头（如"PgDollarGuard 上线后退役空行保护依赖"）；
- 退役动作 = `git mv` 进 `_retired/` + 提交说明引用退役条件；
- 对应 Rust 侧方言转换逻辑的退役登记在 plan55 的转换登记表，两侧对齐。

### 5.3 元数据头（推荐格式）

```sql
# ---
# id: pks-native/pax/update_delete      # 物理路径形（现状约定）
# anchors:
#   - update_expr_multi_row_repro_tests.rs (2026-09-20)
# retire_when: translator ORDER BY 非投影列修复后收紧为 nosort
# notes: 多行 UPDATE 走 COUNT 复核（statement count 对 DML 恒 0，见 spec §1.1）
# ---
```

非强制（现有自由注释风格可继续用），但**锚点语料**（对应 bug 修复的回归钉）必须写 `anchors`，便于反查。`id` 现约定为物理路径形——语料迁目录（如 §5.1 的锚点迁顶层待办）时 id 会变，**迁目录必须同步改 id 并全量 grep 引用**（无自动检查，靠纪律；见 §10 登记行）。

### 5.4 外部语料数据资产（`data/`，v3.13 新增）

外部转换器（如 `scripts/pg_regress_to_slt.py`）只产出 `.slt`，**不产出被导入的
原始数据文件**；PG regress 一类语料靠 psql 变量链引用它们：

```sql
\set filename :abs_srcdir '/data/jsonb.data'
CREATE TABLE testjsonb (j jsonb);
COPY testjsonb FROM :'filename';
SELECT count(*) FROM testjsonb WHERE j @> '{"public": true}';
```

**约定**（四条）：

1. **位置与命名**：`corpus/<族>/data/<name>.data`，文件名与上游同（`PG
   src/test/regress/data/`），runner 的 `PgMetaHandler` 把 `:'filename'` 物化为
   绝对路径。runner 侧识别 `corpus/<族>/data/` 时**校验语料根名前缀**（当前
   `pg-regress*`——2026-10-22 前只认字面 `pg-regress`，导致 `pg-regress-slt`
   全量语料的变量链从不物化）。**新增语料族时必须同步该前缀守卫**，否则
   数据静默缺失。
2. **解析语义**：PG 的 `COPY … FROM` **默认 text 格式** = tab 分隔、无表头、
   反斜杠转义。`.data` 走此语义（2026-10-22 起，`rewrite_copy/copy_from.rs`
   显式传 `delimiter='\t'` + `header=false`）；**未知扩展名仍兜底 CSV 逗号**——
   这是历史坑：逗号把单列 JSON 行切碎 → INSERT 列数不匹配，且症状表现为
   "导入语句成功但数据不对"。
3. **缺数据的症状是"通过"不是"失败"**（最危险的一条）：目录缺失 → 表为空 →
   空集上的谓词断言（`@>` / `?` / `@@` 等）全部成立 → 台账记成产品能力，
   实为**能力幻觉**（plan65 S17：72 条断言在空表下"通过"，数据入库后其中
   43 条暴露为 `@@` 改写断点）。**评估任何一族能力前先 `SELECT count(*)` 验
   数据真的在位。**
4. **上游版本要反算校验，不要凭记忆**：用语料期望值反推上游 tag（pg-regress
   语料对齐 `REL_17_STABLE`——jsonb 五条计数 194/0/337/42/1 与数据文件逐条
   对上后才确认）。数据文件换版必须重跑该校验，否则整族期望值静默失效。

**当前资产**：`corpus/pg-regress-slt/data/` 15 文件 / 1.7M（agg / array /
desc / emp / hash / jsonb / onek / person / real_city / rect / streets /
stud_emp / student / tenk / tsearch），2026-10-22 plan65 S17 入库。含
`COPY … :'filename'` 的受影响语料：jsonb / aggregates / arrays /
btree_index 等。

## 6. 与外部转换语料的分层（plan55）

本规范只管 pks-native。外部转换语料（pg-regress / mysql-mtr / tidb-mtr）有自己的元层（plan55 薄元层组件），**两者不混用**：

| 能力 | pks-native（本规范） | 外部转换语料（plan55 规划/落地） |
|---|---|---|
| `:var` / `:'var'` / `:"var"` 插值 | ❌ 禁止 | `PgMetaHandler`（PG 语料，记录级替换） |
| `\set` / `\getenv` / `\if` / `\i` | ❌ 不出现 | `PgMetaHandler` 剥离转译 |
| `ER_XXX` 错误码 | ❌ 禁止 | `MtrMetaHandler` 错误码表映射 |
| `let` / `$var` | ❌ 不用 | 上游 parser 可解析（slt_ext 将 `let` 行透传，不删不展开）；但 sweep runner **无 `Record::Let` 专属分支**——透传记录落入通用 `apply_record` 兜底，变量语义是否生效未验证。MTR 语料有真实 `let $x` 用法，依赖该能力前先跑通再下结论（MTR 复用） |

原则：自研语料遇到需要元层能力的场景，先问"标准 SLT + slt_ext 能不能表达"；不能表达是 slt_ext 的能力缺口，按 plan55 迭代，**不是**在 pks-native 里混用外部元层语法的理由。

## 7. 台账（sweep runner 输出）

输出 `target/slt-ledger-*/slt-ledger-latest.json`（+ 同名 .md），真实 schema：

```jsonc
{
  "generated_unix": 1758326400,
  "corpus_root": "corpus/pks-native",
  "files_spec": "@all",
  "elapsed_secs": 12.3,
  "pass_rate": 97.8,            // (queries_pass + queries_corpus_error + queries_known_defect) / queries × 100
  "global": { /* FileStats，全 corpus 汇总 */ },
  "kind_counts": { "result_mismatch": 2, "ext_loops_expanded": 5 },
  "fingerprints": { "query_exec_error|Schema error...": 123 },  // 错误指纹→次数
  "files": [ /* FileStats 逐文件 */ ],
  "entries": [ /* LedgerEntry 失败明细，result_mismatch/known_defect_waiver/corpus_error_verified 排前 */ ]
}
```

`FileStats`：`file / bytes / stmts / stmts_ok / stmts_err / queries / queries_pass / queries_mismatch / queries_corpus_error / queries_known_defect / queries_exec_err / queries_skipped / queries_poisoned / poisoned_at / parse_error`。

> `queries_known_defect` 字段带 `#[serde(default)]`：RESUME 会反序列化上一轮 partial 台账，
> 改动前生成的台账无此字段，缺它 serde 硬失败（不是降级），RESUME 整条崩。新增同类字段须同样处理。

`LedgerEntry`：`file / line / kind / sql（截断160字）/ detail（截断200字）`。

`kind` 词表（写语料时对照排查，`slt_corpus_runner.rs` 全量 grep 字符串字面量实证 2026-09-20）：`file_parse_error / file_too_large / skip_include / skip_ext_require / stmt_error / stmt_error_text_mismatch / expected_error_not_raised / stmt_count_mismatch / stmt_timeout / query_timeout / query_exec_error / query_got_statement / result_mismatch / corpus_error_verified / known_defect_waiver / oom_guard_skip / oom_guard_halt / watchdog_halt / skip_planner_ddl / oom_test_skipped / ext_directive_dropped / ext_loops_expanded / ext_includes_resolved / ext_unknown_directive`。其中 `query_timeout` 与 `stmt_timeout` 同源双口径（60s 超时熔断，statement/query 两分支各自入账，防无限递归 CTE 毒语句）。

**两个豁免 kind 语义相反、不可混用**（2026-10-25 新增 `known_defect_waiver`）：

| kind | 根因归属 | 判定依据 | 门禁 | 台账证据 |
|---|---|---|---|---|
| `corpus_error_verified` | **语料错、引擎对** | pinned 期望经 SQLite 3.49.1 实跑复核与 SQLite 自身输出不符 | 不阻断，计入通过率分子 | `VERIFIED_CORPUS_ERRORS` 清单（file+line 锚定） |
| `known_defect_waiver` | **引擎错、语料对** | 缺陷台账已定位到 file:line 级，且有人认领 | 不阻断，计入通过率分子 | `KNOWN_DEFECT_WAIVERS` 清单（file+line + 缺陷台账指针） |

混用后果：把引擎缺陷塞进 `corpus_error_verified` 会让"待修缺陷"被误读成"语料问题"，
缺陷台账指针丢失，修复后无人摘除条目 ⇒ 真回归静默变绿。

`known_defect_waiver` 准入三条（缺一不可）：① 根因已定位到 file:line 级；② 有明确归属
（同事域 / 分支待合 / 排期），非无人认领；③ 修复合入 master 后**必须**摘除条目。

行号漂移处理：本清单锚定**本仓自有语料**（会随引擎演进重生成），与锚定只读外部语料的
`VERIFIED_CORPUS_ERRORS` 不同。行号漂移时命中数下降、退化成 mismatch 令门禁变红——这是
**期望行为**，逼迫重新确认缺陷是否仍存在，而非静默豁免。漂移后须同步更新行号并复核台账指针。

注意：`ext_loops_expanded` 是**源级循环构造数**（嵌套内层不随外层展开重复计），不是展开后记录数。

**口径说明**：
- 计数是 **slt_ext 预处理（含 loop 展开）之后**的口径——台账全口径天然"含展开"；`ext_loops_expanded` 只是构造数统计（观察参数化密度），不是分母。
- **分母口径**：`stmts` = slt_ext 预处理（含 loop 展开）后**全量，无减项**（语句记录无条件跳过路径）；`queries` = 预处理后记录数**减去条件跳过（onlyif/skipif）的查询**，即 `queries = queries_pass + queries_mismatch + queries_corpus_error + queries_exec_err`，条件跳过单独计入 `queries_skipped`（实现形态：先 +1，引擎返回 Nothing 时 -1 并转记 skipped——终态即"不在 queries 里"）。**毒化不作用于查询**（毒化标记只拦 statement 链，依赖对象的后续查询真实执行、按 exec_err/mismatch 自然入账——失败隔离设计，见 runner 头注释"拆毒化闸门"）。`queries_poisoned` 字段当前恒 0（无累加点的遗留字段），只看 `poisoned_at` 定位首个失败点即可。
- ⚠️ **失败隔离的连带污染**（上述设计的代价，未实现隔离）：前置 statement 失败（如 INSERT 挂了）后，依赖它的查询**真实执行**并按结果入账——表空则 COUNT 得 0 → mismatch；表未建成则 `table not found` → exec_err。这些**不是引擎查询能力的错**，但计入分母、拉低 pass_rate，`SLT_GATE_PASS_RATE` 门在含前置失败的文件上会误报。现行缓解：读台账先看 `stmts_err`/`poisoned_at`——非 0 文件的 pass_rate 语义被污染，门禁结论以无前置失败的文件为准。改进方向（未实现）：pass_rate 门跳过 `stmts_err > 0` 的文件，见 §10 登记；
- 跨构建对拍 pass_rate 时口径自动一致，无需换算。

## 8. 编写 Checklist

- [ ] 基础 CRUD 用 `statement ok` + `query`；SELECT 不放 `statement ok` 下（会 `StatementHasResults`）
- [ ] 多行结果用 `rowsort`；断言 ORDER BY 语义前先确认非投影列限制已修
- [ ] NULL 写 `NULL`（大写）；空串写空；bool 按 `1`/`0`；浮点按 §1.4 口径（无 epsilon）
- [ ] 错误断言用行内正则锚定稳定子串；不用 `ER_XXX`、不用 `(SQLSTATE)`
- [ ] 影响行数用 `SELECT COUNT(*)` 复核（`statement count` 对 DML 恒 0）
- [ ] 循环用 `loop`/`foreach` + `{var}`；变量用 `set variable` + `{var}`；`:var`/裸 `$var` 不支持
- [ ] 顶层文件纯标准 SLT（轻量门不过 slt_ext）；扩展指令只在子目录
- [ ] 对拍语料（模式 A）禁非整值浮点断言（§1.4 双通道叠加限制；例外三类见 §1.4）
- [ ] 回归锚点语料优先放顶层 + 头部写 `anchors`；需扩展指令则双份（§5.1）
- [ ] 自动生成语料（variant/）不手改——改规则改生成器、全绿后重发（§4.4）；生成记录必须带类型串 + rowsort（`query rowsort` 裸写 = 排序落空）
- [ ] 差分语料（differential/）同 variant 纪律：不手改，改 `scripts/slt_dualpath_gen.py` 重生成；每条 query 前 `# route:` pin 必填，`tests/dualpath_route_pin_tests.rs` 复验（仲裁变更先红；date 等值类已恢复，范围类谓词待 FilterOp 字符串范围承载后恢复，见 BATCH-104）
- [ ] `require` 禁用（= 文件级无条件跳过）；`include` 无 glob、失败静默——改名全量 grep
- [ ] dollar-quote 体内不留空行（更不留连续两行）
- [ ] 已知限制在文件头注释声明

## 9. 运行方式与门禁

```bash
# 轻量门（顶层，fail-fast，日常 CI 形态）
cargo test --test sqllogictest_runner --features sql-full -- --test-threads=1

# sweep（递归全目录，台账口径）
SLT_CORPUS_DIR=corpus/pks-native SLT_FILES="@all" SLT_LEDGER_DIR=target/slt-ledger-pks \
  cargo test --test slt_corpus_runner --features sql-full -- slt_corpus_sweep -- --test-threads=1
```

sweep 门禁旋钮（环境变量，**独立串联**——各门单独判定，任一触发即测试失败，无优先级覆盖）：
- `SLT_STRICT=1`：mismatch **和** exec_error 任一 >0 即阻断（默认只出账）；
- `SLT_GATE_MISMATCH=1`：仅 mismatch>0 阻断（正确性回归；exec_err 属 DF 能力差距，挂台账清偿不阻断）；
- `SLT_GATE_PASS_RATE=<float>`：pass_rate 低于下限即阻断（能力回归）。

评估顺序（代码事实）：未设置的变量视为不阻断（默认值 0/缺省，仍走求值分支但断言不触发）；三个门**顺序求值、首个触发即 panic**（先 STRICT 后 MISMATCH 后 PASS_RATE）——一次运行可能只暴露首个触发的门（"修一个红一个"）；pass_rate 数值在门求值前已打印进 stdout 汇总行，数值取数不受影响。

**使用策略（使用侧分层，非代码语义）**：
- CI 阻断门**只设一个**（推荐 `SLT_GATE_MISMATCH=1`；`stmts_err == 0 && queries_mismatch == 0 && queries_exec_err == 0` 的全绿期可升 `SLT_STRICT=1`——注意 mismatch 清零但 exec_err > 0 时升 STRICT 会立即被 exec_err 卡住，与"exec_err 属能力差距不清偿"的台账方针冲突，勿升）；
- `SLT_GATE_PASS_RATE` 在连带污染修复（§7 改进方向）落地前**不作 CI 阻断门**——前置 statement 失败的文件会污染分母产生误报（§10 登记）；仅作 nightly/手动的观察指标；
- 多门同设是合法的（独立串联无覆盖），但会放大短路暴露问题，不推荐。
- `SLT_MIN_AVAIL_COMMIT_MB`：内存 watchdog 阈值（默认 8192，起跑前 + 文件边界双复查，防黑屏保机器）

**版本锁定**：sqllogictest 0.29.1 锁定于 `Cargo.toml`。升级 = 先全量 sweep 对拍台账（pass_rate 与 kind_counts 无非预期漂移）再合入；slt_ext 语义与上游版本的对应关系以本规范 + `tests/slt_ext/mod.rs` 头注释为准。

## 10. 已知限制登记（截至 2026-09-20）

| 限制 | 影响 | 状态 | tracking |
|---|---|---|---|
| DSQP ORDER BY 非投影列返回扫描序 | 排序断言只能 rowsort | 待 translator 修复（`basis.slt` 头部已记） | plan55（translator 排序专项） |
| adapter 对 DML 返回 count=0 | `statement count` 不能用于 UPDATE/DELETE | 已知，DML 用 COUNT 复核 | plan55（adapter 接口） |
| 轻量门无浮点归一 | 顶层语料浮点期望需按渲染形态逐字写 | 已知分叉，暂容忍 | plan55（runner 归一层） |
| 浮点无 epsilon × 双通道叠加 | 非整值浮点断言在通道漂移下两头不稳定 | 已约束：例外仅 COUNT/MIN/MAX、逐 case 论证的 SUM/AVG、二元精确值直接投影（§1.4 例外三，v3.5） | plan55（对拍语料纪律） |
| require 无能力白名单 | `require` = 无条件跳过（detail 只记首参） | slt_ext 白名单按台账迭代 | plan55（slt_ext） |
| include 删除与指令删除共用计数 | `ext_directive_dropped` 无法区分是 include 超限还是其他指令格式错 | 精确归因需读源文件；include 改名全量 grep | plan55（slt_ext 观测粒度） |
| 模式 A 路径意图可能漂移 | 对拍覆盖静默退化为单路由 | 守卫：translator 别名拒绝单测先红（§4.1）；显式化指令见 §4.3 | plan55（§4.3 提案） |
| 锚点语料在 `pax/` 只进 sweep | 回归锚点不在日常门 | 待办：迁顶层（§5.1 规则；现有锚点均纯标准 SLT，无阻塞） | plan55（语料整理） |
| `let` 透传后变量语义未验证 | MTR 语料的 `let $x` 在本流水线是否生效未跑通；依赖前先实测 | sweep runner 无 `Record::Let` 分支，落入 apply_record 兜底（§6） | plan55（MTR 复用前置验证） |
| anchors 指向的 Rust 测试改名/删除 | 影响所有写了 `anchors` 的锚点语料（强制项）与写了 `id` 的语料（推荐项）；未写 `id` 的非锚点语料迁目录不受影响 | 无自动检查；改 Rust 测试名/迁目录时全量 grep `anchors` 与 `id` | 手动纪律 |
| `queries_poisoned` 恒 0 | 台账该列无信息量（遗留死字段） | 只看 `poisoned_at` 定位；字段清理待 runner 重构 | plan55（台账清理） |
| 前置 statement 失败连带污染 pass_rate | 依赖查询的 mismatch/exec_err 计入分母，`SLT_GATE_PASS_RATE` 误报 | 现行缓解：先看 `stmts_err`/`poisoned_at`，非 0 文件 pass_rate 语义污染；改进=门跳过 stmts_err>0 文件（§7 口径说明） | plan55（runner 门禁） |
| 空串期望值的尾随空格脆弱 | 编辑器 trim/pre-commit hook/`git diff -w` 静默破坏断言 → 假失败 | 语料侧尽量避免断言空串列；确需时确保编辑器不 trim（仓库级 `.editorconfig` 待配） | plan55（语料工具） |
| loop/foreach 未闭合吞文件尾**无账** | 文件尾部记录静默丢失，`stmts`/`queries` 变小、pass_rate 反升，无 kind 无 entry 无法反查 | 无自动检查；写循环后目检 endloop 配对；改进=新增 `ext_loop_unterminated` kind（§2.1） | plan55（slt_ext 观测） |
| include 目标不存在与深度超限共用删行计数 | 路径写错（作者 bug）在台账不可见，改名 include 后 CI 全绿 | `ext_directive_dropped` 无法区分归因，需读源文件；改进=目标不存在单独 kind `include_target_missing`（记路径，§2.5） | plan55（slt_ext 观测） |
