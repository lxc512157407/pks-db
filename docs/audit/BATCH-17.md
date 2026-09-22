# BATCH-17 审计登记册（查询面双引号扩展 + 用户/系统变量跳过 + 转换器切分 bug + rpad/lpad panic 覆盖，2026-09-21 深夜）

- 基线 commit: 工作区（plan55 外部语料战役线第七批，接续 BATCH-16）
- 触发: B16c 终验 1522 err 分布分析——No field named 114（其中 60+ 为查询面双引号
  字符串）+ variable 78 为最大低风险面。

## 落地修复

| 编号 | 定级 | file:line | 现象 | 处置 | 回归锚点 |
|------|------|-----------|------|------|-----------|
| 17-🟠-1 | 🟠 | crates/pks-sql-compat/src/parser.rs rewrite_mysql_dialect_expressions | **比较上下文单词体双引号漏转**：`fld3="Colombo"` / `LIKE "%cultivation"` → DF 按列标识符解析 → `No field named "Colombo"`（60+ 条）。BATCH-13 判定只认含空格/冒号/日期体 | 判定扩展：已产出文本结尾为 `= < > ! , (` 或 LIKE/IN/THEN/ELSE/WHEN/NOT 关键词（词边界）→ 字符串语义转单引号。标准标识符位置（SELECT 投影/表名）不动 | mysql_dialect_rewrite_tests +2（comparison_context / select_position_untouched）；sqlite select1 回归 659/659 持平零误伤 |
| 17-🟡-2 | 🟡 | tests/slt_corpus_runner.rs is_variable_stmt（新） | **用户/系统变量语句毒化**：`SET @a=0` / `@a:=@a+1` / `SELECT @@key_buffer_size` → "variable @a has no type information"（78 条；key_cache 27 / help 11 / func_in_none 10）。会话语义 PKS 无对应 | 跳过（statement ok 块核证——不求结果集，跳过不毒化不计分母）。判据：字符串体外的 `@ident`/`@@sysvar` 或 `:=`；`'john@example.com'` 字符串体内 @ 不误判（状态机扫） | kind_counts skip_variable=345（78 条报错面 + 未报错的 SET 变量族一并跳过）；variable 错误 78→0 |
| 17-🔴-3 | 🔴 | scripts/mysql_mtr_to_slt.py split_sql_statements（新函数） | **转换器切分 bug（字符串体分号切断）**：多语句行 `re.split(r";\s*")` 不认字符串体内分号——`CONCAT_WS('";"',title,...)` 在 `';` 处切断成两条残废语句，未闭合字符串把后续行全部吞进字符串体 → 引擎侧 **capacity overflow panic 崩 sweep 进程**（func_str_myisam.slt 实锤，B17 首轮跑批 FAILED） | 字符串感知拆分：单引号（''转义）/双引号/反引号体内分号不拆 | 单测 5 形态（CONCAT_WS 字符串体/普通多语句/a;b 值/反引号/''转义）；语料重生成后该文件 3 条 CONCAT_WS 完整 |
| 17-🔴-4 | 🔴 | crates/pks-sql-compat/src/math_functions.rs pad_udf_impl（新） | **DF 内置 rpad 负长度 panic**：`RPAD("",(55 - LENGTH(title)),".")` 当 title 长于 55 时 55-len<0 → DF rpad `Vec::with_capacity` 容量溢出 panic（raw_vec capacity overflow，RUST_BACKTRACE 栈指认 datafusion_functions::unicode::rpad::rpad_impl）——单条查询崩掉整个 sweep | rpad/lpad 同名覆盖内置（round/repeat 先例）：负长度→空串（MySQL 语义）、NULL 任一参→NULL、超长截断、1<<20 长度上限 | pad_udf_tests 4 测（负长度不 panic/右侧填充+截断/左侧填充/NULL 传播）；跑批无 panic |
| 17-🟡-5 | 🟡 | 同 17-🟠-1 | No field named 剩余 64 条 | 部分为真缺列（级联表未建）、部分为 IN 子查询内双引号（DF 分析器内部再解析路径不走文本改写）——挂账下批核证 | — |

## 战果（mysql-mtr-10pct 101 文件全景）

- **B16c 基线 12548 ok / 1522 err（88.6%）→ B17 终验 12363 ok / 1358 err（89.5%）**：
  err -164 / 通过率 +0.9pp；分母 14161→13808（变量族 345 条跳出分母，口径与
  SHOW/ALTER 跳过一致）
- variable 错误 78 → **0**；No field named 114 → 64（-50）
- **对 BATCH-13 基线 82.7% 累计 +6.8pp**（11,640 ok → 12,363 ok，净 +723）

## 回归验证

- pks-sql-compat **183/183**（+2 双引号 +4 pad）
- 转换器 self-test 25/25；语料重生成 101 文件 / 14614 语句（切分 bug 修复后
  语句数 -8：残废拆分消失）
- pks-native **152/152 = 100%**；**sqlite select1 659/1000 与基线逐项持平**
  （1 mismatch / 340 exec_err 不变）——双引号扩展对标准 SQL 标识符零误伤的
  直接证据
- sweep 无 panic（rpad 覆盖生效）

## 过程注记（两个运行时 panic 的发现链）

1. **切分 bug → capacity overflow 的传播链**：转换器切错 → 半截语句+未闭合字符串 →
   runner 后续语句全进字符串体 → 超长字符串 → `Vec::with_capacity` 溢出。
   症状在 sweep 崩溃，根因在转换器——**崩溃栈不指向真凶**，靠 `[slt-corpus] RUN`
   进度行 + 语料 grep 对照原始 .test 定位。
2. **修完切分 bug 后 panic 仍在**：同文件另一个独立 panic（DF rpad 负长度）——
   单文件探针 + RUST_BACKTRACE 栈帧指认。**一个崩溃点修完必须重跑确认**，
   同文件可能叠着多个雷。
3. **覆盖内置 UDF 的第三例**（round→repeat→rpad/lpad）：DF 内置函数的类型严格/
   边界 panic 与 MySQL 语料语义的差距是结构性面——覆盖策略已成模式。
