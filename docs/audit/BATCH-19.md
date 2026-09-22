# BATCH-19 审计登记册（反引号索引名 + NCHAR 映射 + CROSS/LEFT JOIN ON 形态 + LOCK TABLE 跳过，2026-09-21 深夜末）

- 基线 commit: 工作区（plan55 外部语料战役线第九批，接续 BATCH-18）
- 触发: 用户指示"错误太多要继续优化，层面选择按具体原因+标准行为对照"。
  B18 剩余 1303 err 逐簇归因（级联 151 / ParserError 161 / 类型推导 137），
  按"MySQL 语义 vs 标准 SQL vs PKS 现状"对照逐簇定层。

## 逐簇归因与分层裁决（本批方法论）

| 错误簇 | 量 | 根因×标准行为对照 | 分层裁决 |
|---|---|---|---|
| `key \`a\` (a) key_block_size=N` | 11 | MySQL 允许反引号索引名；标准 SQL 也是 `"name"` 标识符——**转换器剥离子句的正则不认反引号**（名模式 `[A-Za-z_$][\w$]*`） | 转换器层修（本批） |
| `NCHAR(20)` 建表报"未映射" | 5 | NCHAR = 标准 SQL NATIONAL CHAR，sqlparser 走 Custom；GEOMETRY/FIXED 同款 | translator 映射 String（本批） |
| `LEFT JOIN t3 CROSS JOIN t4 ON ...` | 37 | 标准 SQL 的 ON 只属于 INNER/LEFT/RIGHT；**MySQL 允许 CROSS JOIN 挂 ON**（myisam 语境等同 INNER） | 转换器层 CROSS→INNER（本批） |
| `LEFT (t6 CROSS JOIN ...)` 省略 JOIN | 6 | MySQL 允许连接类型关键字后直接括号嵌套；标准 SQL 必须 `LEFT JOIN (...)` | 转换器层补 JOIN（本批） |
| `LOCK TABLE m1 WRITE` | 4 | MySQL 表锁管理命令，PKS 无表级锁概念；语句在 ok 块只求不报错 | runner 跳过（本批，admin cmd 族） |
| `LEFT JOIN t2 LEFT JOIN t3 ON.. ON..` 双 ON | 10 | MySQL 嵌套 ON 语法，标准 SQL 无此形态——需拆括号改写 | 挂账（量小，形态复杂） |
| Cannot coerce Binary+Int | 32 | BIT 列算术——BATCH-11 已裁决（BIT→Bytes 后算术链路断，fast_scan panic 风险） | 引擎深水区挂账 |
| simplify_expressions non-UTF8 | 34 | hex 字面量常量折叠时 Binary→Utf8 cast 失败（Arrow 层） | 引擎深水区挂账 |
| simplify/type_coercion 其余 | ~70 | DF 优化器类型推导混合面 | 引擎深水区挂账 |

## 落地修复

| 编号 | 定级 | file:line | 现象 | 处置 | 回归锚点 |
|------|------|------|------|------|------|
| 19-🟠-1 | 🟠 | scripts/mysql_mtr_to_slt.py `_INDEX_NAME`（新） | 反引号索引名 `key \`a\` (a)` 漏剥 → ParserError 级联（myisam 11 条） | 命名 KEY/INDEX 名模式支持反引号（`` `[^`]*` `` 与标识符并列）；列定义前瞻同步 | self-test 26/26；回归 `key varchar(10), index int` 保留 |
| 19-🟠-2 | 🟠 | crates/pks-sql-compat/src/translator.rs | NCHAR/NCHAR VARYING/NVARCHAR 建表报"未映射"（fk_datatypes 5 条） | Custom 分支补映射 → String | translator 单测 183/183 |
| 19-🟠-3 | 🟠 | 同上 `CROSS JOIN t ON` 改写 | MySQL CROSS JOIN 挂 ON（37 条 found:ON 最大簇） | CROSS→INNER（后随 ON 才改；无 ON 的 CROSS JOIN 保留） | join_nested 语料 INNER JOIN t4 ON ×24 |
| 19-🟡-4 | 🟡 | 同上 `_PAREN_JOIN_RE` | `LEFT (t6 CROSS JOIN...)` 省略 JOIN 关键字（6 条 expected OUTER） | 连接类型关键字后紧跟 `(` → 补 JOIN | 语料重生成验证 |
| 19-🟡-5 | 🟡 | tests/slt_corpus_runner.rs is_mysql_admin_cmd | `LOCK TABLE m1 WRITE` ParserError | 跳过族扩 LOCK/UNLOCK TABLE | skip_admin 计账 |

## 战果（mysql-mtr-10pct 101 文件全景）

- **B18 基线 12418 ok / 1303 err（89.9%）→ B19 终验 12458 ok / 1252 err（90.3%）**：
  +40 ok / -51 err；分母 13808→13799（LOCK 跳过）
- ParserError found:ON 37 → **10**（残留为双 ON 嵌套语法，挂账）
- 反引号索引名 11 → 0；NCHAR 5 → 0
- **对 BATCH-13 基线 82.7% 累计 +7.6pp**（净 +818 ok）

## 回归验证

- pks-sql-compat 183/183；转换器 self-test 26/26；runner 19/19
- pks-native **152/152 = 100%**；sqlite select1 **659/1000 持平**
- 台账：target/slt-ledger-b19/ + b19-pks/ + b19-slt/

## 挂账清单（引擎深水区，需立项）

- 分区列类型校验（expected_error_not_raised 87 + already exists 31）
- BIT 列算术（Cannot coerce Binary+Int 32）
- hex 常量折叠 non-UTF8 cast（simplify 34）
- DF 优化器类型推导混合面（~70）
- MATCH AGAINST 全文索引（29）、空间函数族（48）、etag（25）等能力缺
