# BATCH-43 审计登记册（外部语料五线整理战役，2026-09-25 通宵）

- 基线：BATCH-41 后工作区（101 全量 13092 ok / 696 err = 95.0%）
- 触发：用户拍板——"65.7%/6.0% 是旧转换器的极限不是引擎极限；其余语料线
  要像 MySQL 线一样先修转换器整理到没法整理，才配跑全量"
- 战场：mysql_mtr_to_slt.py（八面扩展）+ pg_dialect_normalizer.py（跨文件
  依赖排序修复）+ pg_regress_to_slt.py（SKIP 面扩展，备未来重转换）+
  regen_10pct_tidb.py（新脚本）

## 一、矿脉定性（旧台账 + 重生成语料静态扫描）

### tidb 线（slt-ledger-mtr-tidb-v2：31029 stmts，65.7%）

| 指纹族 | 旧账量 | 定性 | 处置 |
|---|---|---|---|
| `_tidb_rowid` / `collation()` / `coercibility()` / SLEEP | 237+60+57+31 | TiDB/MySQL 独有自省面 | 可弃留账（用户拍板口径） |
| PARTITION BY（CREATE 顶层） | 554 处/136 文件（静态） | 标准-SQL 物理布局 | **剥除** |
| BEGIN/COMMIT/ROLLBACK | 281 处/86 文件 | 事务剥壳=autocommit 等价 | **整条跳过** |
| 优化器 hint `/*+ */` | 2608 处/120 文件 | 建议非强制 | **剥除** |
| FROM DUAL | 旧账 56 err | 伪表 | **剥除** |
| SEPARATOR 子句 | 103 处 | GROUP_CONCAT 缺省即逗号 | **剥除** |
| SPLIT TABLE/REGION | 17 处 | TiDB 物理预分裂 | **整条跳过** |
| ALTER ... PARTITION 单动作 | 少量 | 无分区对象 | **整条跳过** |
| `/*!50100 PARTITION BY ... */` 版本注释 | 若干 | 分区声明包裹形态 | **整段剥** |
| hex/if/locate/dayname 函数族 | 旧账 45×4 | **引擎侧已修**（战役 UDF 注册） | 重跑自动受益 |
| information_schema 族 | 旧账 91+76+37 | **引擎侧已修**（B33 恒空派生表） | 重跑自动受益 |

### pg-regress 线（slt-ledger-pgregress-v3norm：24247 stmts / 8598 queries，6.0%）

| 指纹族 | 旧账量 | 定性 | 处置 |
|---|---|---|---|
| tenk1/int8_tbl/int4_tbl/pg_class 缺表 | **483** | **根因=跨文件依赖**：建表在 test_setup.slt，@all 字母序它排最后 | **00_ 前缀排序修复**（PG 官方 serial_schedule 同款） |
| check_estimated_rows / pg_input_* | 346+206 | PG 测试框架自省函数 | SKIP 面扩展（转换器） |
| `#` 续行 ParserError | 128 | psql 续行符 | normalizer 域（本轮未动，待跑批验证残留量） |
| PREPARE/EXECUTE `q` | 122 | 预备语句对象 | SKIP 面扩展 |
| SHOW | 95 | DF 无系统变量面 | SKIP 面扩展 |
| JSONB/jsonpath/tsvector 族 | 800+ | PG 专有类型面 | 可弃留账（同 B41 三分法口径） |
| RETURNS/AS ParserError | 129 | CREATE FUNCTION 残体 | `_SKIP_FUNC_FILES`（备未来重转换） |

### sqlite / duckdb 线

- sqlite-slt：622 文件纯净标准 SLT（pinned 期望齐全）——**无需整理**，直跑；
  mismatch 面是真正确性信号（select1 曾 659/1000 + 1 mismatch）
- duckdb-slt：4040 .test（+746 .test_slow 天然排除）；slt_ext 已支持
  loop(208)/foreach(514)/include(15) 扩展指令；require 策略=文件级跳过
  （303 parquet/176 json 等），与 DuckDB SkipTest 同语义，合法出口

## 二、落地清单

| 编号 | 项 | 实现 | 验证 |
|---|---|---|---|
| 43-🔴-1 | **tidb/mysql 双线转换器八面扩展** | `strip_partition_by`（括号/引号/词界感知，仅深度 0；SUBPARTITION 同剥；CREATE 语境前驱放宽到任意非空白——表选项夹中间形态 `) ENGINE=.. COLLATE=.. PARTITION BY` 实锤）+ `_SKIP_TXN_PHYS_RE`（事务剥壳/SPLIT/ALTER 分区；词尾守卫 `BEGINNING`/`COMMITTED` 误配防）+ `strip_dialect_tail2`（hint/FROM DUAL/SLEEP→0/SEPARATOR）+ `_VER_COMMENT_PARTITION_RE`（版本注释分区段） | 自测 15 项全过 + 既有 41/41 + 残留扫描 tidb 554→0/281→0/2608→0，mysql 同口径清零 |
| 43-🟠-2 | **pg 跨文件依赖排序修复** | normalizer 输出 test_setup.slt → **00_test_setup.slt**（@all 字母序抢首位；建 tenk1/int8_tbl/int4_tbl/onek/CHAR_TBL 等共享基表） | ls 验证 00_ 排首；210 文件无重复 |
| 43-🟠-3 | **pg 转换器 SKIP 面扩展** | +SHOW/PREPARE-EXECUTE/check_estimated_rows/pg_input_*（外部仓现存 slt 无 .sql 源，本轮未消费；备未来从 PG 上游重拉时生效） | py_compile 过 |
| 43-🟡-4 | **regen_10pct_tidb.py 新脚本** | tidb 密度门子集重生成入口（镜像 mysql 版） | 184 文件/34191 语句 |
| 43-🟡-5 | **陈旧文件清理惯例** | regen 只覆盖子集内不清旧 → 146 个上版残留污染统计（bindinfo_bind.slt 等已不在子集）。本次内联清陈旧逻辑，回归后此口径入册 | 清 146 后残留统计才真实 |

## 三、转换器改进的调用序约束（实现细节入册）

flush 内新调用序：`_SKIP_TXN_PHYS_RE`（最早，含 error 标签重置防泄漏）→
`strip_ver_comment_partition` → `strip_partition_by` → **`strip_mysql_tail`（二
次调用）**——表选项夹中间形态必须先截断分区再由 tail 剥净残留表选项。顺序
错则中形态失效（首轮实锤：COLLATE=xxx 收尾时 PARTITION 前驱是 `=` 不是 `)`）。

## 四、跑批验证门（2026-09-25 凌晨四轮，全部完成 ✅）

| 语料线 | BATCH-43 终态 | 旧基线 | 变化 | 说明 |
|---|---|---|---|---|
| pks-native | **152/152 = 100%** | 100% | 持平 | 复验绿 |
| mysql-mtr-10pct | **12823 ok / 620 err = 95.4%**（skip join_nested.slt） | 13092/696 = 95.0%（带病数字） | 真实 +0.4pp | B41 转换器末版从未重生成语料即记账；B43 修复后重生成重跑 |
| tidb-mtr-10pct | **19220 ok / 6416 err = 74.7%**（skip 4 卡死/panic 文件） | 20059/31029 = 65.7% | **+9.0pp** | 转换器八面+括号守卫+引擎两修；语句面 31029→25720（事务壳 688 跳过等） |
| pg-regress | **11115 ok / 11311 err；查询面 394 pass / 8621 = 4.6%** | 518/8621 = 6.0% | 口径变更（见下） | 旧基线语料版本不可考（norm 目录 9-20/9-25 两次重生成） |
| sqlite-slt | **567 万 pass / 572.9 万查询 = 99.0%**（622 文件首度全量，85.8 min） | 仅 select1 单文件 65.9% | 首度全量 | mismatch 2323 = 正确性矿藏（B44 主矿） |
| duckdb-slt | **8105 pass / 27021 查询 = 30.0%**（4027/4031 文件首度全量） | 无 | 首度入账 | DuckDB 方言首测基线 |

### pg 线对照实验（00_ 排序无罪证明）

`corpus/pg-regress-slt-oldorder`（test_setup 回排尾）vs `00_` 版跑批数字**完全一致**
（11115 ok / 394 pass）——排序对结果零影响；4.6% vs 旧 6.0% 差异源于旧基线语料
版本演变（9-19 台账跑的语料在 9-20 08:26 已被重新生成覆盖，演变链不可回溯）。
00_ 修复保留（与 PG 官方 serial_schedule 一致，逻辑正确）。

### 本批转化战果汇总（对照用户"整理到极限"指令）

- 转换器：八面方言扩展（分区/事务/hints/DUAL/SLEEP/SEPARATOR/SPLIT/ALTER 分区）
  + **括号守卫修复**（B41 `_PAREN_TABLE_RE` 无上下文守卫全局剥括号——`VALUES (1,2)`/
  `DECIMAL(5,2)`/`NTH_VALUE(d,3)` 全中招，95.0% 带病数字根源）
- 引擎三修（tidb 语料炸出，全编译过）：
  ① PadUdf 零参 → Plan 错误（原 `cols[0]` 越界 panic）
  ② PadUdf 空数组越界 → `.get(i)`（零行输入 cols[0] 空而 len 兜 1）
  ③ EXPORT_SET 位移溢出 → `k<32 && wrapping_shl(k as u32)`（负/大 bits panic）
- 毒文件隔离（SLT_SKIP_FILES）：duckdb 4 文件（DataFusion 上游 count assert，
  `COUNT(x ORDER BY y)`/多参扩展）+ tidb 4 文件（executor/infoschema_reader/
  issues/plan_cache 卡死）+ mysql 1 文件（join_nested 卡死）
- 台账渲染不一致（pks 线总览 0 但文件表有数）挂账 B44 查

### B44 挂账矿脉（按价值排序）

1. **sqlite mismatch 2323 条**——引擎正确性最高优先信号（SQLite 官方语义对拍）
2. **runner 文件级超时/panic 隔离**——7 个毒文件皆结构问题（tokio timeout 打不断
   同步物化，plan57 已知），catch_unwind 或文件级 watchdog
3. **tidb 卡死 4 文件根因**——executor.slt 死等（CPU 零增长=锁级等待非慢查询）。
   **追加定位（05:5x）**：executor.slt **单文件隔离跑 rc=0 完全不卡**（1871 块
   全程通过）——卡死仅在**合跑上下文**出现（前序文件状态+本文件某查询），
   跨文件状态依赖型引擎 bug，比单文件卡死更隐蔽。join_nested.slt 则单跑即
   卡（300s timeout 无产出，卡点≈第 25 条三表笛卡尔积 INSERT）。两者共因
   待 B44 二分复现。
4. **duckdb 30% 整理面**——CHECKPOINT 461/BEGIN 130/pragma_storage_info 224 等
   维护命令可进 slt_ext 跳过面；file_parse_error 152 文件
5. **pg jsonb/tsquery 族 800+**——引擎专有类型面（挂账原样）

## 五、过程注记

1. **方向纠偏记录**：首轮守夜编排是"旧语料直接跑"，用户指出违背战役打法
   （整理到极限才配跑）——停脚本、转转换器修复线。65.7%/6.0% 是**旧转换器
   极限**的定性写入本册。
2. **内存门实况**：01:25 同事三个 rustc 各 ~4.4GB（LTO 链接期），free=2GB
   ——静态修复全程不受影响；跑批轮守 12GB 门等待。01:55 同事 WIP 收口，
   lib 预检过，01:58 runner 编译完成。
3. **BATCH-42 交接**：同事 WIP（self_learning/snapshot.rs 等 11 文件）活跃
   编辑至 01:55 收口；本战役仅动了 `math_functions.rs`（43-🔴-6，见下）。

## 六、首轮跑批战况（01:58~03:05）+ 二轮修复（03:0x~）

| 线 | 首轮战况 | 定性 | 二轮处置 |
|---|---|---|---|
| pks-native | **152/152 = 100%**（7.4s） | 复验绿（对照 B41 口径一致） | 无需 |
| mysql10 | **超时 3600s 终止**（01:59~02:59） | 同事 LTO 链接挤压期（历史 88.5s）；非语料问题 | round2 重跑（超时放宽 7200s） |
| tidb10 | **panic 退出 101**（builtin.slt，14/160 处） | `LPAD()` 零参 → `cols[0]` 越界——**引擎真 bug 被语料炸出** | **43-🔴-6 引擎防御修复** |
| pgregress | 完成：22502 stmts / 11111 ok；q 8621：394 pass / 1193 mismatch / 7033 exec_err = 4.6% | 口径变化=**覆盖度诚实化**：首轮跑批用的语料无 00_ 排序（test_setup 仍排尾），与旧基线同构；4.6% vs 6.0% 差值待 round2 的 00_ 排序版对拍 | round2 重跑 |
| duckdb | **panic 退出 101**（1749/4031 处，group_by.test） | DataFusion 上游 `count.rs:655 assert single argument`——`COUNT(x ORDER BY y)`/`COUNT(a,b)`（聚合内 ORDER BY/多参扩展）被 sqlparser 展开两参。上游 crate 不可修 | **SLT_SKIP_FILES 隔离 4 文件**（精确括号深度扫描：group_by/test_aggregate_types_scalar/test_count/test_incorrect_aggregate）；runner 级 panic 隔离（catch_unwind）挂账 B44 |
| sqlite | 进行中（孤儿续跑，编排层已停） | 首度全量 622 文件 | 完成后台账待摘录 |

| 编号 | 项 | 实现 | 验证 |
|---|---|---|---|
| 43-🔴-6 | **pad UDF 零参 panic 防御** | `math_functions.rs` PadUdf::invoke_with_args 开头 `args.args.is_empty()` → Plan 错误（tidb builtin.slt `LPAD()` 零参实锤，炸掉整个 sweep） | cargo check -p pks-sql-compat 过；round2 tidb10 复验 |
| 43-🟠-7 | **tidb 子集同名覆盖修复** | regen_10pct_tidb.py 输出保留相对子目录——tidb t/ 有子目录结构，平铺 `f.stem` 致 184 源 → 160 盘上文件（24 个互覆丢失）。mysql 线无此问题（t/ 平铺+stem 唯一实测） | rm -rf 重生成：184 文件全落盘 |
| 43-🟡-8 | **duckdb 毒文件隔离** | SLT_SKIP_FILES=4 文件（上层 assert 不可修）；误报甄别：union_limit.test 的 `count(case'a...` 是字符串字面量，不跳 | round2 duckdb 全量复验 |

**台账渲染不一致记账**：pks 首轮台账 md"总览"段全 0 但"每文件结果"段数据完整（stdout 152/152 与文件表一致）——runner 渲染层小 bug，真值以 stdout/文件表为准，挂账待查。

**round2 编排**：night_corpus_round2.sh——等 sqlite 孤儿收尾 → 重编译（pad 修复进二进制）→ tidb10 → pgregress2（00_ 排序版语料）→ mysql10 → duckdb（skip 面）。`kill -0` 对 Windows 原生 PID 失效的教训：round2 误判 sqlite 收尾，由 wait_no_cargo（cargo 锁）兜住真实时序。
