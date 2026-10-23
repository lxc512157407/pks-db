# plan68 — PG 全文检索 SQL 面：tsvector 求值族 + ts_headline

> 状态：**进行中**。第一批已落地（tsvector 族全清零），第二批（ts_headline 15 条）实施中。
> 水位锚：`target/slt-ledger-plan68-final/slt-ledger-latest.md`（2026-10-23）。
> 前史：FTS 诚实边界见 `crates/pks-sql-compat/src/parser/rewrite_pg_fulltext.rs` 模块头
> （2026-10-22 更正版）；`pks-fulltext` BM25 倒排只在生产写路径/检索 API，SQL 面不接线
> （本 plan 是**纯函数求值面**补全，不动索引架构）。

## 0. 定性（立项复核结论）

台账 FTS 挂账曾是"38 条需立项的架构工程"——复核后定性修正：**36 条纯函数求值面**
（tsvector 族 26 + ts_headline 10；台账总览行重复计数剔重后 24+15），一个 plan 可清，
不需要词典框架/倒排基建。两批推进：

## 1. 第一批（已完成）：tsvector 求值族

- `72829e4f7` 真实现 + `2032d90bb` 跟批修复 + `a76589d26` 行尾归一。
- 覆盖：`to_tsvector([config,] text|json)` / `json_to_tsvector` / `jsonb_to_tsvector(config, doc, filter)`。
- 核心设计（`crates/pks-sql-compat/src/tsvector_functions.rs` 模块头有完整词位语义）：
  - 词位计价模型（语料八组期望逐位反推）：选中组 = token 各占 1 位（english 停用词
    占位不产出）+ **有产出才 +1 尾槽**；未选中项（键名/数字/布尔/null）占 **0** 位；
  - 词典：simple 原样 / english 小写+停用词+弱词干化（s 剥 + 尾 e 摆：false→fals、
    foxes→fox、true 保留）。**只实现语料覆盖面，不猜完整 snowball 词表**；
  - `TypeFilter`："all"/"string"/"numeric"/"boolean"/"key"/数组并集/"[]"空。
- 改写层两轨：独立投影 `to_tsvector` 透传真 UDF；`@@`/`ts_rank` 实参位仍剥
  （`strip_tsvector_in_operand` + `prefix_to_tsvector` 跨度回退，单参/两参形态全过）。
- 测试：12 语料锚测试（模块内）+ 12 改写层测试，全绿。
- 台账战果：**806 → 839/890（90.8% → 94.3%）**；tsvector 族 exec_err+mismatch 全清零。
  - 跟批抓虫：json.slt:1916 一参 `to_tsvector('{"a":...}'::json)` 曾误走纯文本
    tokenize（键名混入词位）——UDF 一参分支补 {/[ 起手 JSON 探测后转绿。

## 2. 第二批（进行中）：ts_headline

范围：json.slt 7 + jsonb.slt 8 = 15 条 exec_err（`Invalid function 'ts_headline'`）。

语料锚（json.slt:2036+ / jsonb.slt:4443+，两文件同构）：
- 形态一（默认标记）：`ts_headline(doc, tsquery(...))` → 命中词包 `<b>..</b>`；
- 形态二（自定义标记）：第 3 参 `'StartSel = <, StopSel = >'`；
- 形态三（english 变体）：与无 config 版期望一致 → **simple 语义足够**；
- 边界：`null` 文档 → `null`；`{}` → `{}`；`[]` → `[]`；
- **双口径渲染**：json 版输出**紧凑**（`{"a":"aaa <b>bbb</b>",...}`）、jsonb 版输出
  **归一带空格**（`{"a": "aaa <b>bbb</b>", ...}`）——json 源文本保真 / jsonb 归一渲染
  既有两轨（plan65 S20）在 headline 的复刻；
- 键名不参与包裹（只字符串值内命中词加标记）；
- 第二参 `tsquery('bbb & ddd & hhh')`：`tsquery` 需进 `TS_WRAPPERS` 剥除名单
  （查询文本 `'bbb & ddd & hhh'` 透传给 headline UDF 自解析 `&` 词项）。

## 3. 残量归属（本 plan 外）

终版台账 890 = pass 839 + mismatch 32 + exec_err 19：
- exec_err 19 = ts_headline 15（第二批清偿）+ `No field named q` 2（json.slt:971/978
  SRF 别名面，历史遗留独立簇）+ `Invalid plan after Analyzer` 1（json.slt:1459
  populate_recordset 独立簇）+ jsonb_each 聚合 1；
- mismatch 32 = 列型镜像 11（plan67 等解锁）+ jsonb_pretty 3 + jsonb_set 4 +
  array_elements_text 4 + build_array/object 3 + populate_recordset 2 + count(*) 语料 3 +
  其它 2——各自独立归档，均有台账锚可查。

## 4. 版本行

v1（2026-10-23）：立项复核定性修正（36 条纯函数面）+ 第一批落地（806→839）+ 第二批设计钉版。
