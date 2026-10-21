# BATCH-114：plan66 S4 探测——MySQL `LIMIT o, c` 逗号分页静默丢 limit 子句（全表返回）

> 2026-10-21。plan66 S4（A2 变换推导 + A3 方言白名单）探测轮发现，由
> 探针语料直接实锤（`target/probes/s4_limit_probe.slt` / `s4_limit_full_probe.slt`，
> 不入库）。

## 一、`LIMIT offset, count` 逗号形态静默返回全表（🔴 静默多数据）

**现象**（探针，5 行表）：`SELECT id FROM t ORDER BY id LIMIT 2, 2` →
**全部 5 行**（应 2 行）；`LIMIT 3, 0` → 5 行（应 0 行）；`LIMIT 0, 3` →
5 行（应 3 行）。同表 `LIMIT 3` / `LIMIT 3 OFFSET 0` 正常。

**根因**：sqlparser 的 Generic/PG 方言**不认** MySQL 逗号分页形态——解析
不报错而是**静默丢弃整个 limit 子句**，查询变全表扫描。执行链无任何告警。
mysql-mtr 语料中 12 处逗号 LIMIT（derived/select_found/explain）全部被
转换器登记为 `statement ok`（无期望值），缺陷长期无信号。

**修复**（三层挂接）：
1. `rewrite_mysql_limit_comma`（`crates/pks-sql-compat/src/parser/rewrite_mysql.rs`）：
   文本层归一 `LIMIT o, c` → `LIMIT c OFFSET o`。词边界匹配、跳过单引号
   字面量体、无空格形态（`LIMIT 0,20`）支持；非逗号形态零扰动。
2. `PksSqlRouter::execute` 入口（`router/apis.rs`）：**所有 SQL 入口**
   parse 前归一（DSQP 直译 / DF 兜底 / 缓存键同吃）。
3. `PksSessionContext::sql` / `sql_dataframe` 改写链（`context/session.rs`
   两处）：DF 直连路径同源挂接。

**为什么不走 AST 层**：解析本身失败/丢子句，AST 早已缺失，无从改起——
文本层（parse 前）是唯一挂点（与 rewrite_mysql_dialect_expressions 同模式）。

**语义口径**：`LIMIT o, c ≡ LIMIT c OFFSET o`；`LIMIT 0` 恒空集（limit
优先于 offset，MySQL/PG 同口径；protocol validate.rs "limit=0 合法" 注记
的语义边界由 e2e 测试钉住）。

**回归**：
- 单测 `tests/mysql_limit_comma_tests.rs`：改写形态 4 断言 + 零扰动 6 断言
  （单 LIMIT / OFFSET 形态 / IN 列表 / 字符串字面量体内不改 / 子查询内改写）。
- e2e `tests/limit_zero_semantics_tests.rs`：7 断言（LIMIT 0 恒空集 /
  LIMIT 3 OFFSET 3 → 2 行 / 逗号三形态）。修复前 `LIMIT 2,2` 返回 5 行。
- 语料锚点：`corpus/pks-native/variant/pairs_v4.slt` A3 两条
  （`LIMIT 1, 2` ↔ `LIMIT 2 OFFSET 1` 同期望 {2,3}）。

**mysql-mtr 全量复验**（1210 文件，fix 后 sweep，用时 47min）：12 处
逗号 LIMIT 语句行全部 `statement ok`（此前同样 ok——因为语句无期望值；
修复保证的是语义正确而非 ok 状态变化）；全量 statement ok 率 86.91%
（58010/67358），逗号 LIMIT 相关 0 错误。三个残余 stmt_error 与本修复无关
（merge_myisam 是建表失败连锁、outfile 是 OUTFILE 语法、func_if/partition_pruning
是 GROUP BY/子查询 ParserError）。

## 二、A3 方言白名单首轮实测面（登记，无缺陷）

S4 探针对 A2/A3 候选形态全量探测，结果（`target/probes/s4_xform_probe.slt`）：
- **A2 全部形态通过**：AND 交换、比较镜像（`25 > val`）、字面量等值镜像
  （`30 = val`）、投影列序交换、德摩根（受限域）。
- **A3 通过**：反引号标识符、IFNULL↔COALESCE、双引号字符串。
- **德摩根边界（语料纪律）**：三值逻辑下 `NOT(a AND b)` 与 `NOT a OR
  NOT b` 在 NULL 行**不等价**（前者 TRUE、后者 NULL）——A2 语料只在
  `IS NOT NULL` 门内断言等价（探针实测 NULL 行归属差异后定域）。
- A3 白名单首轮限于语义确定交集：标识符引用/分页/NULL 合并/字符串引号。
  `LIMIT o,c` 本是白名单成员，探测即抓出 §一缺陷——**白名单逐项探测
  先行、再进语料**的流程价值实证。

## 验证与锚点

- 探针：`target/probes/s4_{xform,demorgan,limit,limit_zero,limit_full}_probe.slt`
  （五轮，临时件）。
- 语料：`corpus/pks-native/variant/pairs_v4.slt`（A2 10 + A3 7 = 17 query
  首跑全绿；全量 pks-native @all **794/794** = 100%）。
- 单测/e2e：见 §一。
- `retire_when`：LIMIT 分页语义变更或方言白名单重评审。

## 待修/边界

1. 【边界】A3 白名单扩面（CAST 方言、字符串拼接 ||/CONCAT、日期字面量
   互译）按 S4 后续切片探测后进语料——本轮只落首轮确定交集。
2. 【观察】`LIMIT o, c` 与 `LIMIT c OFFSET o` 在**极端 offset**（超
   ABSOLUTE_MAX_LIMIT）下的行为归 protocol 校验，未另测。
