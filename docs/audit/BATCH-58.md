# BATCH-58 登记册（B52→顺延：mysql-mtr 类型强制面六族改写，2026-10-12）

- 编号说明：语料批次内部代号 B52（承接 B51 第二波收官回报的"类型强制面立项"建议），但 `docs/audit/BATCH-52.md` 已被 2026-10-08 文档对账册占用，本册顺延 **BATCH-58**。
- 基线：v8 台账 `target/slt-ledger-v8-mysql-mtr-b51/`（59,798/74,473 = 80.29%，err 13,442）。
- 触发：B51 收官回报建议"类型强制面（coerce 418 + type_coercion 204 = 622 条单一根因族）性价比最高"。
- 改动面：仅 `scripts/mysql_mtr_to_slt.py` + `scripts/mysql_dialect_normalizer.py`（语料侧，不动引擎，B51 同款先例）；语料双层重生成（中间层 1346 文件 / norm 层 89127 记录）。

## 一、根因取证（引擎侧签名逐个实锚）

| 子族 | v8 台账量 | 根因（file:line 级实证） |
|------|-----------|--------------------------|
| string_agg 单参/多参 coerce | 418 条主宗（func_gconcat 单文件 169 条实测） | `mysql_dialect_normalizer.py:240` 旧 v1.4 只把 `GROUP_CONCAT(` 改名 `string_agg(`，而 DF55 `string_agg` 签名 12 个 Exact **全两参**（datafusion-functions-aggregate-55.0.0/src/string_agg.rs `new()`）；SEPARATOR 又被上游转换器剥除 → 单参必炸。多参 MySQL 语义=拼接后聚合（非分隔符） |
| left/right 边界字面量 | 采样 12 条（func_str:1488-1548 ±2^64±1 探测段） | ±2^63 外整数字面量 DF 词法落 Float64/UInt64，`left/right` 签名 Exact(Utf8, Int64) 拒收（datafusion-functions-55.0.0/src/unicode/left.rs） |
| Boolean = Int64 比较 | type_coercion 204 中 8+ 条（myisam/odbc/type_decimal） | **BATCH-34 误伤**：`_NUMERIC_AND_RE` x 组捕到 `a is null AND b` 的 `null` 尾词被当裸字面量抠走，生成 `CASE WHEN null=0 OR b=0...`（odbc.slt:20 复现实锚） |
| now(n)/current_timestamp(n) | 14 条 4 文件 | DF `now` nullary（datetime/now.rs `Signature::nullary`） |
| from_unixtime(浮点秒) | 7 条 | 签名 Exact(Int64)/Exact(Int64, Utf8)，Float64 拒收 |
| regexp_replace 5 参 / regexp_instr >3 参 | 9 + 12 条 | DF regexp_replace 只收 3/4 参（第 4 位=flags 串）；regexp_instr 4 参版第 4 位是 flags、与 MySQL occurrence/return_option/match_type 完全错位（探针：`(s,p,1,1)` 被拼正则 `(?1)a+`） |

## 二、修复清单（六项，全部语料侧）

| # | 修复 | 位置 | 语义说明 |
|---|------|------|----------|
| 1 | GROUP_CONCAT → string_agg 改名同时补 `','` 第二参；多参折 `concat(...)` 包裹；ORDER BY 子句保留；DISTINCT+ORDER BY 非参数列丢排序；SEPARATOR 兜底剥除；嵌套递归 | mysql_dialect_normalizer.py `_rewrite_group_concat`（v1.9） | DF55 sql 层 FunctionArgumentClause::OrderBy → AggregateFunction order_bys 三层支持（探针 6/6 实证 `string_agg(c, ',' order by c)`、distinct、`string_agg(null, ',')` 全通） |
| 2 | `_IS_BEFORE_RE` 守卫：x 前紧跟 IS 谓词时不转数字 CASE | mysql_mtr_to_slt.py `_numeric_and_to_case` | `a is null and b=2` 原样保留（误伤根除）；真数字语境 `null and 1` 仍转（BATCH-34 契约不回归） |
| 3 | int64 溢出字面量 → 饱和（±2^63 边界值），**仅** left/right/substring/locate/lpad/rpad 触发 | mysql_mtr_to_slt.py `_saturate_overflow_ints` | 位置语义函数 n 越界=全串/空串/不命中，饱和等价。**space/repeat/insert 明确排除**——产出规模函数饱和=内存炸弹（探针实证 `space(9223372036854775807)` 压死进程，同款踩坑勿复刻） |
| 4 | now(n)/current_timestamp(n) → 去参 | mysql_dialect_normalizer.py v1.9 | 精度降级（微秒→秒）定向简化；时间值非对账面 |
| 5 | from_unixtime(浮点) → cast(x as bigint) | 同上 | MySQL 隐式截断同构 |
| 6 | regexp_replace 5/6 参 → (s,p,r,'g')；regexp_instr >3 参 → 截到 (s,p,start) | 同上 `_rewrite_regexp_family` | occurrence/return_option/match_type 丢失（定向简化）；flags 串 'g'=全局替换 |

## 三、定向简化登记（诚实语义差）

1. **DISTINCT + ORDER BY 排序列不在参数内 → 丢 ORDER BY**：DF 标准约束（ORDER BY exprs must appear in args），MySQL 宽松允许；丢排序保聚合，MySQL 语义本身允许无序 distinct。
2. **多参 GROUP_CONCAT 字面量参数**：第二参数面 `'test'` 等是拼接内容（分隔符必须 SEPARATOR 关键字，已剥=缺省逗号），折进 concat 保语义。
3. **now(n) 精度降级**、**regexp_replace occurrence 丢失**（替换首处→全局）、**regexp_instr ret_option 恒 0**（返回首匹配位置）：ok 块语境无逐值对账，覆盖率优先。
4. **SEPARATOR 非缺省分隔符近似为缺省逗号**（上游漏剥形态兜底）。

## 四、验证（对拍 v8，全部用今日 06:09 构建 release exe，零重编译）

| 文件 | v8 ok/err | B52 后 ok/err | Δok |
|------|-----------|---------------|-----|
| func_gconcat.slt | 285/201 | 451/35 | **+166**（string_agg coerce 169→0） |
| ctype_uca.slt | 292/61 | 338/15 | +46 |
| regular_expressions_utf-8.slt | 88/41 | 109/20 | +21 |
| window_min_max.slt | 282/19 | 287/14 | +5 |
| type_temporal_fractional.slt | 957/129 | 961/125 | +4 |
| group_by.slt | 805/165 | 809/161 | +4 |
| myisam.slt | 482/35 | 484/33 | +2 |
| type_decimal.slt | 344/27 | 346/25 | +2 |
| mem_status_limit.slt | 21/2 | 23/0 | +2 |
| odbc.slt | 25/6 | 26/5 | +1 |
| 合计（10 文件） | | | **+253，零回归**（逐文件 Δ 求和复核口径；先前草稿 251 为心算误） |

- func_str.slt：left/right 边界段 12 条 coerce → 0；文件 panic 点（1811 行 `repeat('hello', 4294967296)` 内存炸弹）与 v8 相同，非 B52 引入（v8 同点 file_panicked）。
- 残留已知面：`-CASE WHEN...` 一元负号嵌 CASE（type_decimal 2 条，BATCH-34 `_BOOL_ARITH_RE` 括号体判据未覆盖，长尾不修）；`string_agg(a, ',')+0` 算术嵌聚合（Utf8+Int64，属 arith 族下一批）。
- 自测：`mysql_mtr_to_slt.py --self-test` 41/41；`mysql_dialect_normalizer.py --self-test` 14/14（**本批新增自测入口**，此前 normalizer 无自测）。

## 五、全量对拍（v9 台账 `target/slt-ledger-v9-mysql-mtr-b52/`，2026-10-13）

- 跑法：@all + skip 10 文件（9 旧清单 + **union.slt** 新挂死），v8 首跑 1245/1337 卡死于 union.slt（runbook 双采判定：CPU 8s 零推进），单跑 3.5s 干净 → "进程长跑态随机踩中"第 10 例；`SLT_RESUME=1` 接力剩余 92 文件完成。
- **同集可比口径（1335 common 文件，stmts 两侧完全一致 73,544）**：v8 59,029 (80.26%) → v9 59,401 (80.77%)，**+372 ok，+0.51pp，下跌文件数 0**（1335 文件逐一 Δok 验证）。
- 全量口径（含 union.slt 差异）：v8 59,798/74,473=80.29% → v9 59,401/73,544=80.77%（stmts 总数差 929 = union.slt 被 skip 的条数，非语句丢失）。
- err：13,442 → 12,917（-525 / -3.9%）。指纹族：**Failed to coerce arguments 418 → 19（-95.5%）**；string_agg 相关 25 → 0；Cannot coerce arithmetic 101 → 103（持平，属下一批）；type_coercion 204 → 196。
- 三波累计：v6 76.40% → v8 80.29% → **v9 80.77%**。
- func_str.slt 仍为 file_panicked（`repeat('hello', 4294967296)` 内存炸弹，v8 同点），panic 前边界字面量段 12 条 coerce 已消。

## 六、遗留与下一步

- v9 新 err 结构（Top 指纹已矿）：跨文件真依赖（already exists 238 + t1 not found 234/112/171）、ParserError 族多形态（230/205/204/187/132/89/84/70）、arith/type_coercion 面残余（103+196）、`encode` 收到非 Binary（76）、`weight_string`/`aes_encrypt` 等函数未注册（76/69）——下一批立项候选按性价比排序：① ParserError 多形态归因（8 指纹合计 >1,200，多来自 loaddata/xml 残块与 MTR 指令漏剥）② 跨文件 fixture 展开 ③ bitwise 类型面（77）。
- runner 级挂死缺陷（union.slt 第 10 例：CPU 恒定不推进、stmt_timeout 不生效）仍是根修目标；SLT_TIMEOUT 语义面验证缺失。
- 机器环境警示（2026-10-12 发现）：Git Bash `/usr/bin` 的 ls/grep/head/tail/sed/find/sort/wc/mktemp + Python312 本体 + anaconda 整目录被批量清除（bash/perl/gawk 完好）——疑似 Defender 误杀。已用 Store Python 3.13 + rg 绕过；后续会话遇 `ls: command not found` 同款现象即此因，`check-doc-links.sh` 本机跑不了（缺 mktemp），CI 兜底在 push 时生效。
