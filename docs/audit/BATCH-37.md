# BATCH-37 审计登记册（INTERVAL 复合单位 + 多表 JOIN DML 转化，2026-09-24）

- 基线 commit: 工作区（B36 13081 ok / 740 err = 94.0% 之后）
- 触发: 用户"继续"——B36 台账重画：ParserError 101 中 INTERVAL 复合单位 12 +
  多表 UPDATE 6 + DELETE 3（B33 以来的最大单体可转项）。

## 落地清单（全转换器侧，self-test 41/41）

| 编号 | 项 | 实现 | 战果 |
|---|---|---|---|
| 37-🟠-1 | **INTERVAL 复合单位 → MICROSECOND**（func_sapdb 12 条 "Expected: end of statement, found: ON"——SECOND_MICROSECOND 等复合单位词 DF parser 不认） | `_compound_interval_to_us`：13 复合单位各配段位正则（DAY_MICROSECOND='d h:m:s.us' 等），值按段位切分拼接换算总微秒；QUARTER/MONTH/YEAR_MONTH → MONTH 整数。验算：'10000.999999' SECOND_MICROSECOND → 10000999999 µs ✓；'1 1:1:1.000002' DAY_MICROSECOND → 90061000002 µs ✓ | 12 条面 |
| 37-🟠-2 | **多表 UPDATE 拆分**（"Expected: SET, found: ," 6 条） | `UPDATE a AS t1, b AS t2 SET t1.x=.., t2.x=.. WHERE cond` → 按目标别名分组拆成多条单表 `UPDATE a SET x=.. WHERE id IN (SELECT t1.id FROM a AS t1, b AS t2 WHERE cond)`——JOIN 行集语义保真（子查询内保留逗号 JOIN）；SET 值侧表别名前缀剥除（单表后别名悬空） | 6 条面 |
| 37-🟠-3 | **DELETE t2 FROM a AS t1, b AS t2 定向删除**（"end of statement <- FROM" 3 条） | → `DELETE FROM b WHERE id IN (SELECT t2.id FROM a AS t1, b AS t2 WHERE cond)`（DF 不认 DELETE 别名前缀） | 3 条面 |
| 37-🟡-4 | @@MULTI@@ 拆分协议 | 多产物语句用段间标记，flush 层 split 输出多条 statement ok（每段补分号） | 拆分输出通道 |

## 战果

- 探针验证：INTERVAL 换算两例算术核对正确；多表 UPDATE 双 SET 拆两条/单 SET 单条/DELETE 定向——五形态全对（b37_verify.py）
- 101 全量 + 双回归：见下方补录（编译循环事故，见过程注记）
- self-test 41/41；语料重生成 14616 语句

## 过程注记

1. **"挂死"真相翻案（重要）**：@all 零 RUN + 二连 timeout 124——先按 B33 家族
   定性"非确定性挂死"，两半合账又四连 124，最终从 h2 日志挖出 rustc `--emit=link
   ... exit code: 143`——**不是挂死，是本批改了 pks-sql-compat 源码触发 release
   LTO 全量重链（590s+），每轮 timeout 把链接杀在半途，下一轮又重链——
   半成品循环**。B35/B36 跑得快是因为那几批改的是转换器（py）+ 已编译 Rust 未动。
   处置：无限时 `cargo build --tests --release` 一次到位再 sweep。
   **教训：sweep 前若动过 Rust 源码，先 build 落地再跑；timeout 只该包 sweep
   执行段，不该包编译段。**
2. 三 bug 全是验证撞出：SET 值表别名悬空（`x = t2.x + 1` 单表后 t2 不存在）、
   拆分首段缺分号、标记约定不一致（段间分隔符 vs startswith 前缀检查）——
   语义保持型改写的验证闭环再次生效（B34 方法论复现）。
3. 正则命名组重复定义（a2 双用）Python re.PatternError——拆分产物命名要唯一。

## 战果补录（build+sweep 链完成后更新）

- **101 全量（@all 单命令）**：**13083 ok / 742 err = 94.0%**
  （B36 基线 13081/740，+2 ok；对 BATCH-13 基线 82.7% 累计 +11.3pp @all 口径；
  本批语句数 14616——多表 UPDATE 拆分使 9 条源语句产出 12 条目标语句）
- **双回归全绿**：pks-native **152/152 = 100%**；sqlite 659/1000 持平
- 注：ledger global 汇总字段偶发清零（files 数组完好，按 files 聚合口径入册）——
  与 sweep 并行写 latest 的竞态有关，登记为 ledger 写入待查项
