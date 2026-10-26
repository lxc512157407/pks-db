# BATCH-141：字符串函数 × 长度函数同句 → 长度值翻倍的引擎级 bug（移交→已收口）

> 2026-10-25 登记 / **2026-10-27 破案收口**（BATCH-145 后续刀）。
> 收口实录见文末"破案记"——原定性"共享表达式消除/常量折叠嫌疑"全部排除，
> 真凶是方言改写触发词误中 + 逐字节 Latin-1 宽化的复合。

## 现象（三前端无关，DataFusion 执行层）

| SQL | 期望 | 实测 |
|:---|:---|:---|
| `SELECT octet_length('中文')` | 6 | 6 ✓ |
| `SELECT upper('ab'), octet_length('中文')` | AB, 6 | AB, **12** ✗ |
| `SELECT concat('a','b'), octet_length('中文')` | ab, 6 | ab, **12** ✗ |
| `SELECT upper('ab'), octet_length('abcdef')`（ASCII 串） | AB, 6 | AB, 6 ✓ |
| `SELECT upper('ab'), char_length('中文')` | AB, 2 | AB, **6** ✗ |
| `SELECT abs(-5), octet_length('中文')` | 5, 6 | 5, 6 ✓ |

## 定性

- **触发条件**：同句内存在字符串变换函数（upper/lower/concat 实测）+
  长度函数（octet_length/char_length 实测）参数含多字节 UTF-8 串。
- **ASCII 串不受影响**；abs 等非字符串函数不触发；单发长度函数不触发；
  函数位置先后无关。
- **长度值 ×2 恰好= UTF-8 字节数**（中文 6B→12；char_length 6≈"字符数被
  字节化后再膨胀"）——嫌疑：某条共享表达式消除/常量折叠/字符串规范化
  规则把长度函数的参数串替换成 upper 传播后的**重编码副本**（Latin-1
  宽化或 UTF-16 语义）。
- **前端无关**：pks-mywire（MySQL 面）与 pks-pgwire（PG 面）同 SQL 同错
  ——bug 在 `pks-datafusion` 执行层，非协议桥。
- mywire 侧 sql_index_expr.rs:264 的 `"length" => s.len()` 是**字节语义**
  （Rust str.len()），与 DF 内置 length 的字符语义并存——如果该求值器在
  链上，两口径必须二选一统一（登记为同域排查项）。

## 复现（最小）

```bash
# 任一前端；引擎同源
PKS_SERVER_API_KEY=test123 ./target/debug/pks-pgwire-server.exe --port 5433 &
psql -h <host> -p 5433 -U postgres -c "SELECT upper('ab'), octet_length('中文');"
-- 期望 6，得 12
```

## 排查建议（接手人）

1. DataFusion optimizer 规则逐个关（simplify/eliminate common expr/
   collapse project）二分定位——嫌疑最大的是常量折叠把 StringArray 与
   字节视图互转。
2. 自家 UDF 层：`math_functions`/`mysql_type_bridge` 里有无对串参数的
   预处理（utf8→binary 视图转换）挂在 upper 的实现路径上。
3. `octet_length` 若是 DF 内置，用 `EXPLAIN VERBOSE` 看同句时它的输入
   expr 是否被改写。

## 状态

**已收口（2026-10-27，commit 8c057b75c 之后）**。

## 破案记（定层实录 + 真凶）

定层五步（每步有探针背书）：
1. 纯 DF `SessionContext`（无 pks 装配）：**不复现**（tests/mojibake_repro.rs）——
   排除 DF 上游与常量折叠；
2. pks 内层 `session_context().sql()`（共享函数注册、无 rewrite 链）：不复现
   ——排除注册 UDF 污染（原排查建议 1/2 全部证伪）；
3. pks `sql_dataframe`（全量 rewrite 链）：**复现**——锁定 sql-compat parser
   的文本改写链；
4. 逐规则二分（每步断言 '中文' 保真）：锁定 `rewrite_mysql_dialect_expressions`；
5. 触发词门复算：`upper.contains("B'")` **误中**——`UPPER('ab')` 的
   `B`+闭引号构成字面 `B'` 子串（任何以 b/B 结尾的字符串字面量同罪）。

**真凶复合体**（rewrite_mysql.rs 两处同坑）：
- 门：`contains("B'")` 无词边界——`'ab'` 字面量即误中位串触发词进慢路径；
- 慢路径字符串跳过循环：`out.push(b[i] as char)` 逐字节 Latin-1 宽化——
  '中文' 的 E4 B8 AD 三字节各变 ä¸­ 三字符（hex 探针：E4B8AD → C3A4C2B8C2AD）。

**现象矩阵全解**：×2=字节数（宽化）；ASCII 不受影响（宽化对 ASCII 恒等）；
abs 不触发（无字符串字面量列→门不误中/数值返回）；char_length 6=宽化后
字符数；位置无关（跳过循环与位置无关）。

**修复**：两处（`rewrite_mysql_dialect_expressions` 主循环 +
`rewrite_mysql_limit_comma` 同族）字符串跳过循环改字节区间搬运
`out.push_str(&sql[start..i])`——与 BATCH-142 坑记档同规（禁止逐字节
`push(b as char)`，本次是第三处同病实锚）。

**回归锚**：`context/mojibake_repro_tests.rs` 两测（'ab' 触发形态字面量
保真 + octet_length=6）；harness "SELECT 字符串函数" 场景转绿
（31/3 → **32/2**）。残余 2 FAIL 均已归属（DECIMAL 立项 / sql_mode 定性）。
