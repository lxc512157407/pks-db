# BATCH-110：plan66 S2 首探测两处——json_extract 对象路径静默 NULL / 格式门 E8 字面量误报

> 2026-10-21。plan66 S2（B 规则扩面 R8-R10）探测轮发现，均由探针语料
> 直接实锤（`target/probes/pairs_v3_probe.slt`，不入库）。pairs_v3 语料
> 25 query 落盘后全绿（R9 的 json_extract 对象路径面依赖 §一修复）。

## 一、`json_extract(j, '$.a')` 对象路径静默返回 NULL（🟠 静默错答案）

**现象**（探针）：`SELECT json_extract('{"a":1}', '$.a')` → **NULL**（MySQL
语义应为 `1`）；`json_extract('[10,20]', '$[1]')` → `20`（数组下标正常）。
对象路径在 `::json` / `::jsonb` 形态同样 NULL。

**根因**（`crates/pks-sql-compat/src/math_functions/fn_tail.rs`）：BATCH-66
实现走 `parse_json_array_index`——只解析 `$[N]`，其它路径形态 `None` →
NULL。当时按 MySQL 语料调用普查（1,135 处全 `$[N]`）收敛实现，对象路径
能力缺口没有语料覆盖，故长期无信号。

**修复**：新增 `json_path_get` 通用导航——`$` 起点后支持 `.key` /
`."key"` / `[N]` / `['key']` 段串联，末值按 JSON 文本渲染（字符串带引号、
数值原样，与 BATCH-66 `$[N]` 口径一致）；`json_extract` 改用之。
`json_set` / `json_replace` / `json_remove` 保持数组语义**未动**（写面只
支持数组下标，越界规则已 pinned）。

**语义边界**：通配/递归路径（`$.a[*]`、`$**.a`）不支持 → NULL。MySQL 语料
中唯一非数组形态 `json_extract(trace,"$.steps[*].statement_parameters")`
属此边界，行为与修复前一致（仍 NULL），无既有语料漂移。

**回归**：`math_functions::fn_tail::json_s3_tests::json_extract_path_forms`
（数组下标回归 + 对象/嵌套/混合 + 缺键/非法路径/NULL）；语料锚点 =
`corpus/pks-native/variant/pairs_v3.slt` R9 六对（`->>` ↔ `json_extract`）。

## 二、格式门 E8 对 SQL 字面量误报（🟠 门禁自身缺陷，16 条 FP）

**现象**：pairs_v3 首次入库 lint——16 条 `E8 外部元层语法` ERROR，命中行
全是 `'{"a":1}'::json` / `'1996-02-29 13:45:00'` 等**正常 SQL 字面量**。

**根因**（`scripts/check_slt_corpus_format.py`）：E8 原正则
`(:'\w+|:\"?\w+|\\set|\\getenv)` 无边界约束——①单引号字面量内部的冒号
（JSON 成员 `:1`、时间 `:45`）被当 psql 变量；②`::type` cast 的第二冒号
（`::jsonb` → `:jsonb`）同样命中。pks-native 此前从未出现 cast/JSON 字面量，
所以从未暴露。

**修复**：扫描前剥单引号字面量（`(?<!:)` lookbehind 保留 `:'var'` 形态，
否则 psql 变量被当字面量吞掉、真阳性漏报），并把正则收紧为
`(?<![:\w]):(?:'ident'|"ident"|ident)`（排除 `::` 与 `a:b`），`\set`/
`\getenv` 保留词边界。

**验证**：10 组真/假阳性矩阵（`:var` / `:'var'` / `:"var"` / `\set` 命中；
`a::jsonb` / JSON 字面量 / 时间字面量 / `jsonb '{}'` / `x:y` 不命中）全过；
corpus/pks-native 17 文件 lint ERROR 0 / WARN 0。

## 验证与锚点

- 探针：`target/probes/pairs_v3_probe.slt`（R8-R10 语法/渲染面，临时件）。
- 独立验证：`json_path_get` 12 组路径矩阵在隔离 crate 跑通（撞车窗口临时件，
  非仓库产物）；正式单测见上。
- 语料：`corpus/pks-native/variant/pairs_v3.slt`（R8 8 / R9 8 / R10 9 =
  25 query）首跑 25/25；全量 `pks-native @all` **777/777**（100%，0 mismatch
  / 0 exec_err）；格式 lint 0/0。
- `retire_when`：JSON 路径语义（含通配路径支持）或 E8 规则重新评审时复审。

## 待修

1. 【挂起】通配/递归 JSON 路径（`$.a[*]`）未支持——MySQL 语料 1 处；
   需要时按 MySQL PATH 语义补（当前 fail-NULL，不算错答案但不完整）。
2. 【已完成】R11 窗口帧等价未入本轮（plan66 S2 定义为 R8-R10；R11 留
   S2b/S5 窗口面）。
