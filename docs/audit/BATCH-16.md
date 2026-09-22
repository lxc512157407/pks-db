# BATCH-16 审计登记册（INSERT VALUES 双引号 NULL 化 + 查询面 Collate/前缀hex 降级 + INSERT 函数降 DF + unhex/repeat UDF，2026-09-21 深夜）

- 基线 commit: 工作区（plan55 外部语料战役线第六批，接续 BATCH-14）
- 触发: BATCH-14 收尾后台账 top error = NOT NULL constraint failed（188 条）。
  归因三分：**142 条双引号字符串→NULL（主因）**、44 条 ST_* 空间函数求值 NULL、
  43 条字面 NULL（auto_increment/隐式默认语义，真方言差）。
- **第二批扩面（同深夜）**：首批收尾后 NOT NULL 剩 118 中的函数调用面
  （unhex/repeat 等 14 条）+ 查询面 Invalid function 复查。

## 落地修复

| 编号 | 定级 | file:line | 现象 | 处置 | 回归锚点 |
|------|------|-----------|------|------|-----------|
| 16-🔴-1 | 🔴 | scripts/mysql_mtr_to_slt.py `rewrite_double_quoted_strings_in_values`（新函数） | **INSERT VALUES 双引号字符串整列 NULL 化**：MySQL 默认双引号=字符串（ANSI_QUOTES 未开）；PKS DSQP 路径 sqlparser 按标准 SQL 解析双引号为标识符 → `extract_expr_value` 落 None → `unwrap_or(json!(null))` 补 NULL → NOT NULL 违约或值静默全丢（binary/archive/subselect_innodb 142 条）。BATCH-13 第四批只在 Rust 改写层修了 DF 查询路径，DSQP 写路径漏网 | 转换期改写：VALUES 体内双引号 token → 单引号（体内单引号翻倍转义）；未闭合引号原样返回不制造脏数据；SELECT 面不动（归 Rust 层管） | self-test + archive.slt 重生成抽查（`VALUES (NULL, 'foo')`） |
| 16-🟡-2 | 🟡 | 同文件 `_QUERY_COLLATE_RE` | 查询面 `expr COLLATE name` → DF "Unsupported ast node: Collate"（11 条）——collation 选择对 PKS 单一排序无语义 | 剥 COLLATE 尾巴（值断言收口防吞后续关键词）；建表面不动（归 _COL_CHARSET_RE） | ctype_ujis 重生成 collate 计 0 |
| 16-🟡-3 | 🟡 | 同文件 `_CHARSET_PREFIX_HEX_RE` | `_ucs2 x'00630025'` → DF "Unsupported ast node: Prefixed"（22 条） | 剥 `_charset` 前缀保 hex 字面量（x'..'/0x.. DF 原生认） | ctype_ucs_myisam 重生成 `_ucs2 x'` 计 0（剩余 16 条 Prefixed 为非 hex 前缀变体，量小挂账） |
| 16-🔴-4 | 🔴 | crates/pks-sql-compat/src/translator.rs extract_values_from_query | **INSERT VALUES 函数调用整值 NULL 化**：`VALUES (unhex('1F94'))` 的函数表达式 `extract_expr_value` 落 None → 补 NULL → NOT NULL 违约/值静默丢（14 条 + gis-rtree ST_* 44 条同面） | VALUES 含非常量表达式（非 Value/TypedString/一元负号）→ 显式 Err → route 层降 DataFusion（ctx.sql → insert_into 真求值；INSERT..SELECT 同款降级先例） | 跑批 NOT NULL 118→42、gis-rtree 152→50 |
| 16-🟡-5 | 🟡 | crates/pks-sql-compat/src/math_functions.rs unhex_udf_impl（新） | MySQL `unhex(str)`：DF 无此函数（encoding 只有 encode/decode）。hex 串→字节串；奇数位前补 0；非法字符 NULL（MySQL 语义不报错） | 新 UDF + functions.rs 工厂 + context.rs 注册 | unhex_udf_tests 4 测；跑批 Invalid function 'unhex' 3→0 |
| 16-🟡-6 | 🟡 | 同文件 repeat_udf_impl（新） | DF 内置 repeat 存在但类型严格（`Function 'repeat' requires String`——Int64/Binary 拒收，10 条）——MySQL 数字隐式转字符串语义缺失 | 自研 repeat UDF 同名注册覆盖内置（round 先例）：数值→十进制字符串、Binary→有损 UTF-8、NULL 任一参→NULL、n≤0→空串 | repeat_udf_tests 3 测；跑批 repeat requires String 10→0 |

## 第二批核证记录（先查 DF 再动手的方法论）

- **repeat**：DF55 内置✓但类型严格→覆盖（16-🟡-6）；**unhex**：DF55 无→自研（16-🟡-5）；
- **date_part 别名面**（year/day/weekofyear 等 MySQL 简写）：DF date_part 仅 datepart
  一个别名；语料命中仅 6 条——SQL 改写层引入风险的性价比不足，**裁决不做**；
- **timestamp()/date()/time() 字符串提取**（17 条）：DF to_date/to_time/to_timestamp
  可承载但输出渲染格式（Time64 的 MySQL "HH:MM:SS.f" 口径）需对拍验证——挂账下批；
- **NULL→auto_increment**（字面 NULL 42 条）：PKS 无列级 auto_increment 元数据
  （仅 per-table key 计数器），补齐需加列元数据+写路径语义，改动面大——**不动，诚实入账**。

## 战果（mysql-mtr-10pct 101 文件全景）

- **两批累计**：B14 基线 12442 ok / 1628 err（88.4%）→ 第一批 12531/1539（88.5%）
  → **第二批终验 12548 ok / 1522 err（88.6%）**（对 BATCH-13 的 82.7% 累计 +5.9pp）
- NOT NULL 错误 188 → 第一批 118 → **第二批 42**（-146；剩余 42 条全部为字面 NULL
  auto_increment 语义——见核证记录裁决不动）
- gis-rtree：152 → **50**（ST_* INSERT 落 DF 后 Invalid function 49 条诚实入账，
  NOT NULL 假错误清除——错误性质从"值丢失"变成"函数缺"，可观察）
- Invalid function 'unhex' 3→0；repeat 类型严格 10→0；Collate 11→0；Prefixed 22→16
- 不动项裁决：MatchAgainst 28（全文索引能力缺）、Convert USING 11（字符集转换语义）、
  CALL/TRIGGER 14（存储过程/触发器）、like_range/etag 族——真能力差距，诚实入账

## 回归验证

- pks-sql-compat **177/177**（+4 unhex +3 repeat）；`cargo check --lib` 零错误
- 转换器 self-test 25/25；语料重生成 101 文件 / 14622 语句
- pks-native 全量 sweep：152/152 = 100%（两批各验一次，零破坏）
- 台账：target/slt-ledger-b16b/（第一批终验）、slt-ledger-b16c/（第二批终验）、
  slt-ledger-b16c-pks/（pks-native）

## 过程注记

1. **内存 watchdog 首次实战熔断**：同事 5 rustc 满载（free 1.0GB）时跑批被
   watchdog 安全跳过（"可用内存低于 8192MB"）——机制按设计工作，等窗口
   （12 分钟监测循环，连续 free≥19GB）后重跑成功。
2. **`tail -8` 截断跑批日志的教训**：后台命令带管道 tail 会把 sweep 结果截掉
   只见单测尾部，误判"sweep 没跑"——跑批命令应完整落文件再 grep。
3. **双引号问题的双层结构**：BATCH-13 第四批（Rust ctx.sql 改写层）与本次
   （转换器层）是同一方言差的两面——查询面归执行期改写（引擎内所有入口受益），
   写入面归转换期（DSQP 请求构造前文本已干净）。跨层问题要在每层各查一遍，
   单层修复会漏另一半入口。
4. **BATCH-15 编号撞车**：登记时发现 BATCH-15 已被并行战役线（TPC-H 性能批）
   注册——本批改用 BATCH-16。登记册编号分配无锁，撞车即让号。
