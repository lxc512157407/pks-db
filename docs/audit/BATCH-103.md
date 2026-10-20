# BATCH-103：identity 分配链三修 + 顶层 `TABLE` 语句改写

> 2026-10-21 凌晨。B102 后 identity.slt 的 `SELECT * FROM itest2/3/4`
> 全是空值——CREATE 侧 identity 列**从未置 auto_increment**（B99 只验证了
> "建表成功"未验证"分配发生"）。本批补齐 CREATE/ALTER 两处 + UPDATE
> DEFAULT 的自增分配，identity.slt query pass **0→3**；顺手补顶层
> `TABLE t` 语句改写（29 站点）。

## 一、CREATE TABLE identity → auto_increment（根修）

`ColumnOption::Generated { generation_expr: None, .. }` 在生产路径的
注释写着"暂不支持，交由默认忽略"——identity 列被建成普通可空 int，
`INSERT ... DEFAULT VALUES` 插入 NULL，`SELECT *` 物化直接报
`Column 'a' is declared as non-nullable but contains null values`（此前
因 identity.slt 建表语句成功就误判为已支持，B99 的验证边界不够深）。

修法：该分支改为 `auto_increment = true; nullable = false;`（与 serial
文本回查、ALTER 分支同口径）。GENERATED ALWAYS AS (expr) 生成列分支
不变（generation_expr 非空走 pending_generated）。

## 二、ALTER TABLE ADD COLUMN identity → auto_increment

同型分支（ALTER 的列选项循环此前只有 DialectSpecific AUTO_INCREMENT 与
DEFAULT，Generated 落 `_ => {}` 静默忽略）。补齐后
`ALTER TABLE ... ADD COLUMN c int GENERATED ALWAYS AS IDENTITY` 建出
自增列（identity.slt itest17 链路的表本体仍因 `CREATE TABLE ... OF type`
未收编而缺失，见残差）。

## 三、UPDATE `SET identity_col = DEFAULT` 取新自增值

BATCH-101 的实现对无显式 default 的列落 NULL——对 identity 列这是错的
（PG 语义 = 分配新序列值），且会把非空列污染成 NULL，后续任意 SELECT
物化报错（identity.slt itest1 实锚：`UPDATE itest1 SET a = DEFAULT`
之后 `SELECT * FROM itest1` 崩）。修法：executor 的
reset_default_cols 回填先行判断 `field.auto_increment` → 调
`next_auto_id` 分配新值；其余列维持 default/default_expr/NULL 链。

## 四、顶层 `TABLE t` → `SELECT * FROM t`

PG 简写；sqlparser 0.62 只在**查询体**支持 `SetExpr::Table`，顶层语句
拒收（`Expected: an SQL statement, found: TABLE`，bit/identity/generated/
privileges 等 29 站点）。新增 `rewrite_bare_table`（词边界 `TABLE` 后必须
空白；尾部 ORDER BY/COLLATE 原样保留），接线两处：`parse_sql` 改写链
（DSQP 路由）与 DF 会话改写链（复杂查询回落时原 SQL 也要过）。

## 五、验证

| 项 | 前 | 后 |
|---|---|---|
| identity.slt（HEAD）query pass | 0/11 | **3/11** |
| identity.slt statements | ok 104 / err 18 | ok 104 / err 18（持平，无回归） |
| itest2/3/4 `SELECT *` | 全空值 | 自增 1,2,3,4,5 正确分配 |
| bit.slt statements | ok 34 / err 10 | **ok 35 / err 9**（TABLE bit_defaults 转通） |
| bit.slt query pass | 12/33 | 12/33 维持 |
| bare_table 单测 | - | 3/3 |

## 六、残差（identity 域，登记不追）

- **identity 序列选项**（`start with 7 increment by 5`）：B99 的解析顺序
  归一让语句能跑，但**分配语义**仍用引擎默认计数器（itest3 期望 7,12，
  实得 1,2）。需把 sequence_options 落成列级身份参数并接 nextval。
- **GENERATED ALWAYS 显式值拒绝**：PG 对 ALWAYS 身份列拒绝非 OVERRIDING
  显式值；当前宽松接受（OVERRIDING 已被剥除，两者不可区分）。
- **information_schema.sequences / pg_sequence 目录**：serial/identity 列
  的伴生序列名（`itest3_a_seq`）未建；目录表也未注册。
- **CREATE TABLE ... OF type / PARTITION OF**（itest12/itest17 链路）。

## 七、改动

- `crates/pks-datafusion/src/router/route.rs`：CREATE identity 分支置
  auto_increment；ALTER ADD COLUMN 同（~20 行）。
- `crates/pks-executor/src/update/update_main.rs`：reset_default_cols 对
  auto_increment 列分配新值。
- `crates/pks-sql-compat/src/parser/rewrite_files/from_file.rs`：
  `rewrite_bare_table` +3 单测。
- `crates/pks-sql-compat/src/parser/parse_sql.rs`、
  `crates/pks-datafusion/src/context/session.rs`：接线。

## 八、教训

1. **"建表成功"≠"语义生效"**：B99 看见 identity 建表不报错就登记为已支持，
   实际标志根本没置位。验证功能要追到**行为端**（分配值/SELECT 结果），
   不能停在 DDL 不报错。
2. **同一语义的 N 个消费者要一次找全**：identity 的 auto_increment 置位
   在 CREATE、ALTER、serial 文本回查三处，B99 只做了 serial；本次两处
   补齐后分配才真正发生。
3. **DEFAULT 回填对自增列是陷阱**：通用"无默认→NULL"规则套到 identity
   列会产生 NULL 污染（非空声明+后续物化崩）。异常语义（自增/生成列）
   必须在回填层先行分流。
