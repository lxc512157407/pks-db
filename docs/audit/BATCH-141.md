# BATCH-141：字符串函数 × 长度函数同句 → 长度值翻倍的引擎级 bug（移交）

> 2026-10-25。BATCH-140 差分对拍暴露（mywire LENGTH→octet_length 改写后
> "SELECT 字符串函数"场景仍 FAIL，追根发现与改写无关的预存在分叉）。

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

**移交（非 BATCH-140 域）**：本批（mywire LENGTH 改写）在 harness 中将
该场景的 LENGTH 项已对齐（`LENGTH('中文')=6` 与 MySQL 一致），残留 FAIL
即本 bug 的投影。修复后 harness 应全绿该场景。
