# BATCH-62 登记册（B56→顺延：--error CREATE 镜像 + expect_error 泄漏根修，2026-10-13）

- 编号说明：语料批次内部代号 B56，`docs/audit/` 顺延 **BATCH-62**。
- 基线：v12 台账 `target/slt-ledger-v12-mysql-mtr-b55/`（同集 84.22%；already exists 620 / expected_error_not_raised 656）。
- 改动面：仅 `scripts/mysql_mtr_to_slt.py`。

## 一、归因

- exists（采样 243，create 动词 223）与 not-raised（656）同根：**`--error` 期望的 CREATE TABLE 在 PKS 侧实际成功**（MySQL 因保留字/方言报错、引擎超集收下）→ 表被建 → 后续同名 CREATE 撞 exists / error 标签落空（parser.slt 函数名建表链 `--error ER_PARSE_ERROR; create table BIT_AND(a int)` 实锚）。not-found 采样 297 为 same-db 级联（前置于上述根因之一）。

## 二、修复与中途翻车自纠（本轮核心教训）

1. **镜像法**：`--error` 期望的 `CREATE [TEMPORARY] TABLE x`（非 IF NOT EXISTS）→ 输出 `DROP TABLE IF EXISTS x;`（statement ok）。终态对齐 MySQL"建表失败→表不存在"；后续 CREATE 顺利。IF NOT EXISTS 幂等不撞，不镜像。
2. **翻车 1（误镜像）**：`--error SET GLOBAL x=1` 的 SET GLOBAL 在 skip 面被吃 → **expect_error 标志泄漏**给后续无关 CREATE（mem_status_limit 的 t1 被镜像成 DROP → 17 条 not-found 级联，v13 对拍抓出）。修：handle_sql_line 两条 skip 路径（低 startswith 清单 + SKIP_LINE）同步清标志。
3. **翻车 2（nonlocal 静默失效）**：清标志赋值在闭包里只写了 `nonlocal stmt_buf`——expect_error 赋值实际创建**局部变量**，修复静默无效（mini fixture 复现实锚）。修：nonlocal 补 expect_error/strip_if_superset。这是"修订者是最大新 bug 源"铁律的当日实锤：第一版修复本身带 bug，靠最小复现链逐层定位。
4. **伴生代价定性**：镜像后 `--error CREATE` 链上的后续语句（INSERT 等）在表不存在的终态下如 MySQL 一样失败——15 文件 -50 ok 属**语义正确伴生**（type_temporal -11/warnings -4/alias -3 等），非回归。

## 三、验证（v13 台账 `target/slt-ledger-v13-mysql-mtr-b56/`，六轮接力）

- 10 代表文件对拍 +253 ok 零下跌（partition_error +118、parser +81、partition_column +31 全清、removed_features +22）。
- **v13 全量**：同集 1,304 文件 84.32% → **85.02%（+0.70pp，+493 ok）**；err 9,935 → 9,671；**already exists 620→384、not-raised 656→140**；伴生 -50（上述定性）。
- 泄漏修复后补验 4 文件：mem_status_limit 24/0 完全恢复（v13 曾 6/17）；type_temporal 等 3 文件与 v13 相同（伴生非泄漏）。
- v13 接力临时 skip 的 partition_error.slt 用修复版语料补跑：**+118 ok（312/79 → 430/21）**，与代表批一致。
- 自测 41/41；mini 链复现/修复验证 3/3。
- 七波累计：v6 76.40% → v8 80.29% → v9 80.77% → v10 82.94% → v11 83.91% → v12 84.22% → **v13 85.02%**。

## 四、跑批记录

- 自动接力器六轮（5 例挂死：flush_block_commit / innodb_pk_extension_off / lpad→masking / partition_debug_sync_stmt→partition_error / sum_distinct-big→sum_distinct 区段），累计 16 例挂死。**runner 根修（进程级看门狗）仍是第一优先级**。
- 假快照短路防线（每轮清主目录）持续有效。
- 泄漏修复版语料已重生成（1,321 文件）；全量未重挂（v13 数字 + partition_error 补跑 +118 为本轮口径；下轮全量自然覆盖）。

## 五、v13 剩余 err 结构（9,671 条）

exists 384 / not-found 级联（伴生回收后更少）/ type_coercion ~190 / Unsupported astnode 133 / Inconsistent data length 120 / Physical plan 110 / 函数面 225 / regex 75。语料侧单点矿趋尽，下一批建议转向：① 引擎侧函数注册（weight_string/aes_encrypt/utc_timestamp 系）；② type_coercion arith/Time64 面（引擎 planner）；③ runner 看门狗根修。
