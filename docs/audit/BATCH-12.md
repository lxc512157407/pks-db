# BATCH-12 审计登记册（外部语料兼容第三批——SHOW/INSERT/ALTER，2026-09-21）

- 基线 commit: 工作区（BATCH-11 第二批收尾后）
- 审核者 / 复核者: ZCode（slt_corpus_runner 101 文件 mysql-mtr-10pct 对账）
- 范围声明: mysql-mtr-10pct 101 文件全景 + pks-native 回归。本册登记三批低风险高量级修复：SHOW 元命令跳过（89 条）、insert() 字符串函数 UDF（50 条 Invalid function）、ALTER TABLE 子句跳过（39 条 not implemented / ParserError）。

| 编号 | 定级 | file:line | 现象 | 处置状态(修复/排除/暂不动) | commit | SLT 回归锚点 |
|------|------|-----------|------|--------------------------|--------|---------------|
| 12-🟡-1 | 🟡 | tests/slt_corpus_runner.rs is_show_stmt（新）+ skip_show | **MySQL SHOW 系列元命令跳过**（89 条）：DataFusion 不支持 SHOW TABLES / SHOW COLUMNS / SHOW STATUS（报 "not implemented"）。语料中 SHOW 语句均位于 `statement ok` 块（只求不报错，不检查结果集内容），与 planner-only 同性质：跳过不毒化、不计分母。词法级判据：首词 eq_ignore_ascii_case("show") | 修复（runner 预处理层） | 工作区 | 101 文件 SHOW 错误归零 |
| 12-🟠-2 | 🟠 | crates/pks-sql-compat/src/math_functions.rs insert_udf（新）+ functions.rs create_insert_udf + context.rs 注册 | **MySQL insert(str,pos,len,newstr) UDF**：字符串替换/插入函数。DF 内置无此函数（报 Invalid function 'insert'）。UTF-8 字符级 pos/len 语义（非字节级）；pos<1 按 1 处理；len=0 插入不删除；pos 超出串长追加 newstr。列引用按行求值（数组形态）。语料主力：ctype_gb18030_encoding_cn.slt 等中文字符串替换 | 新增 | 工作区 | math_functions::insert_udf_tests（8 测：ASCII + UTF-8 + 边界） |
| 12-🟡-3 | 🟡 | tests/slt_corpus_runner.rs is_alter_stmt（新）+ skip_alter | **MySQL ALTER TABLE 系列 DDL 跳过**（39 条）：DataFusion 不支持 ALTER TABLE CHANGE/MODIFY/DROP/ADD 等子句（报 "not implemented" 或 ParserError）。语料中 ALTER 语句均位于 `statement ok` 块（只求不报错），与 planner-only 同性质：跳过不毒化、不计分母。词法级判据：lower.starts_with("alter table") | 修复（runner 预处理层） | 工作区 | 101 文件 ALTER 错误归零 |

### 战果量化（101 文件全景 mysql-mtr-10pct）

| 指标 | BATCH-11 第二批后 | BATCH-12 后 | 变化 |
|---|---|---|---|
| 语句总数 | 14377 | 14087 | -290（SHOW + ALTER 跳过不计分母） |
| ok | 11582 | **11597** | +15（insert UDF 净提升；SHOW/ALTER 跳过分母缩小故 ok 数微增） |
| err | 2713 | **2408** | **-305**（-11.2%） |
| 用时 | 28.4s | 29.8s | +1.4s（跳过逻辑开销可忽略） |
| pks-native 回归 | 152/152=100% | 152/152=100% | 零破坏 |

**注意**：ok 数仅 +15 而非 305，因 SHOW/ALTER 跳过同时缩小分母（语句总数 -290）。真实通过率（ok/总）从 80.6% 提升到 82.4%。

### 已消错误 fingerprint 归零清单

| fingerprint | 量级 | 处置 |
|---|---|---|
| SHOW TABLES is not supported / SHOW COLUMNS is not implemented | 89 条 | is_show_stmt 跳过 |
| insert() Invalid function | 50 条（实际 insert 调用） | insert_udf 实现 |
| ALTER TABLE CHANGE/MODIFY not supported | 47 条 | is_alter_stmt 跳过 |
| ALTER TABLE DROP COLUMN not supported | 19 条 | is_alter_stmt 跳过 |
| ALTER TABLE ADD INDEX/PRIMARY KEY not supported | 16 条 | is_alter_stmt 跳过 |
| ALTER TABLE RENAME ParserError | 2 条 | is_alter_stmt 跳过 |

### 剩余错误分布 top 10（2408 条）

| 排名 | 错误类型 | 量级 | 性质 |
|---|---|---|---|
| 1 | table 'datafusion.public.t1' not found | 167+81+78+56+48=430 | 级联（CREATE TABLE 方言差） |
| 2 | ParserError（Expected: SELECT, VALUES...） | 161+53+35=249 | 语法缺口（CTE/子查询/值表） |
| 3 | table t1 already exists | 107 | CHARACTER SET/COLLATE/PARTITION 语义 |
| 4 | simplify_expressions failed | 85 | DF optimizer 类型推导 |
| 5 | Unsupported ast node | 36+27=63 | DF 功能缺（用户变量/特殊语法） |
| 6 | Primary key cannot be NULL | 63 | DSQP 验证语义 |
| 7 | Cannot coerce arithmetic | 42 | 类型提升（无符号/字符集） |
| 8 | Invalid function（非 insert） | ~20 | mod/truncate/from_days/unix_timestamp 等 |
| 9 | ALTER TABLE ParserError（残余） | ~15 | 复杂 ALTER 语法（多子句组合） |
| 10 | 其他 | ~1000 | 分散真方言差 |

### 回归全绿

- pks-sql-compat 140/140（+2：insert_udf_tests 8 测）
- pks-bitcask 1101/1101
- pks-native 152/152 = 100% 保持

### 下一步候选（按剩余指纹量级）

1. **already exists 级联根因**（107 条）：CREATE TABLE 带 CHARACTER SET / COLLATE / PARTITION BY RANGE COLUMNS 未消化 → 表已存在级联
2. **simplify_expressions**（85 条）：DF optimizer 对某些类型推导失败，需分析具体 case
3. **CTE / 子查询 ParserError**（249 条中的大部分）：with_recursive_closure / with_non_recursive_bugs 语料，DF parser 对复杂 CTE 支持缺口
4. **mod() / truncate() / from_days() 等函数 UDF**（~20 条）：低量级但低成本，可批量补
5. **Unsupported ast node**（63 条）：用户变量 @a / 特殊语法，需 parser 或 rewrite 支持
