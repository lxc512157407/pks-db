# SLT / mysql-mtr 跑批 runbook（从 memory 下沉，2026-10-07）

> 目的：把 God-mode 会话里沉淀的跑批经验固定成可执行文档，避免每次重踩数小时的坑。
> 来源：`.workbuddy/memory/MEMORY.md` §七（2026-09~10 实测）。

## 0 全语料库跑批总览（2026-10-13 盘点口径）

九条线合计约 8,352 个可执行文件，2026-10-14 零头清尾后已跑过至少一轮 **8,352/8,352（100%）**；10-13 深夜三例盘错纠正 + 10-14 两例零头清尾，详见下方纠正条目。各线最近全量台账：

| 语料线 | 可执行文件 | 已跑 | 覆盖 | stmt 通过率 | 最近台账 |
|---|---|---|---|---|---|
| mysql-mtr 主线（本表 §2） | 1,321 | 1,321 | **100%**（2026-10-14 solo 13 目录单跑收账：12 个挂死清单/临时跳过文件全部"单跑干净"复证实锚；func_str space-panic 根修后全文件跑通 702/967，见第六例） | v20 主集 **85.96%**（61,561/71,620 全量口径；B65 DROP TABLES +16 → v20 同集 -24 归同事引擎漂移）→ v21 分段 937 文件零回归（B67 upsert 修复待主宗文件恢复收账后计入）+ solo 12 文件合计 3,034/3,391（89.5%；单文件态与 @all 态不可比，见第五例）+ func_str4 全文件 702/967 | 10-15 `slt-ledger-v19-mysql-mtr-b65` + `slt-ledger-mtr-solo-*` 14 目录（挂死 skip 累计 gis-rtree/partition_debug_sync/gis 三文件） |
| mysql suite·engines_funcs | 291 | 291 | 100% | 92.5%（94,272/101,939） | `suite-enginesfuncs-v1` |
| mysql suite·innodb | 709（10-13 晚重生成后 697） | 709（v1 代际全量）；697 新代际 695 跑完（10-14，v3-clean；毒文件 1 + filter 疑点 1，见 §2） | 100%（v1 代际）/ 99.7%（v3-clean） | v1 63.9% → B59 列清单 70.4% → B61 json UDF 75.8% → B62 SET 语义 **80.4%**（17,081/21,240） | 10-14 `suite-innodb-v5-set` 合成（主体+40 段+尾段逐跑；import 族大文件分段调度教训 §2）；注：`suite-innodb-v1/v2` 目录曾两会话撞名混写，v3-clean 为干净代际 |
| mysql suite·sys_vars | 739（norm 10-13 晚重写） | 739 | 100% | v1 代际 57.8% → 新代际（B59 列清单后）**78.3%**（2,267/2,894；err 813→150、pfs not-found 197→0、No-field-named 114→0） | 10-14 `suite-sysvars-v3-clean`（85s 单轮直通） |
| sqlite-slt（§1） | 622 | 622 | 100%（evidence 12+index 214+random 391+select1~5） | random/ **98.8%**（3,818,532/3,865,685 查询口径，mismatch 仅 578；夜跑台账总览假零、成绩系逐文件行重算）；非 random 部分语句收编口径 ~100%；10-14 v6b 复跑收口：182 文件 queries **99.95%**（1,678,504/1,679,268）/ stmts 100%（3,930/3,930），见下方 v6b 条目 | random: 09-25 `night-sqlite`；增量复核: 10-12 `v6-sqlite-chunk00~14`（覆盖 214 交集）+ 10-14 `v6b-sqlite-chunk00~06`（182 复跑收口） |
| duckdb-slt | 4,040（含 10 个 OOM 用例设计排除） | 4,040 | 100%（10 个 `oom_test_skipped` 见第三例纠正；2026-10-14 patch10 其中 4 个误伤文件已真跑入账，第四例；group_by.test 聚合 ORDER BY panic 根修后跑通，第六例） | stmt 86.0% / 查询对账 37.6% | 09-25 `night-duckdb-v2` + 10-11 三分片（1791665895/…596/…7490）+ 10-14 `slt-ledger-duckdb-patch10c/d/e` |
| pg-regress | 210 | 210 | **100%**（2026-10-14 patch2b 补 rangetypes+window） | 55.9%（12,779/22,856，plan63 进行时；patch2b 两文件 416 查询 11 pass 系 range 类型深水区，未入大盘） | 10-13 `pgregress-v13-seg1~4` + 10-14 `slt-ledger-pgregress-patch2b` |
| pgvector | 14 | 14 | 100% | 100%（473/473） | 10-09 `pgvector-v12` |
| tidb-mtr | 406（260 主线+146 子目录） | 406 | 100% | 主线 73.7%（27,445/37,229）+ 子目录 75.4%（20,651/27,400）= 合计 74.4%（48,096/64,629） | 主线 10-08 `tidb-full-v1` / 子目录 10-13 `tidb-subdir-v1+v2`（见 §2 毒文件区收口条目） |

- **口径警示**：各线"通过率"不可直接横比——sqlite 100% 是语句收编口径（查询对账另算）、duckdb 查询对账 37.6%、pg-regress 是共享 catalog 根修后的进行时数字。
- **【2026-10-13 深夜盘错纠正】innodb/sys_vars 并非"整线未跑"**：两线 10-08 04:19/04:22 已有 v1 全量台账（innodb 709 文件 63.9%、sys_vars 739 文件 57.8%，与 plan60 首跑表一致）。当日早间盘点写成"0 跑/无台账"是**只读上一版盘点、未核 `target/slt-ledger-suite-*` 目录实数**所致——同款"文档↔现实偏差，自查查不出"陷阱（铁律 10 同族）。教训：盘点覆盖面必须数台账目录 latest.md 的每文件行数对拍语料文件数，不能转录任何二手结论（含本表自身旧版本）。
- **【2026-10-13 深夜同族第二例：sqlite random/ "182 个待跑"亦错】**：random/ 391 文件 9-25 夜跑 `night-sqlite` 已全量入账（391/391 集合精确对拍，键形 `random/<sub>/<file>.test`）。两个坑叠加：①**台账键带 `random/` 前缀而磁盘相对路径不带**，前缀不归一的对拍会误报"全未跑"；②该台账总览**假零**（10-02 前落盘 bug，见 §2 口径警示），成绩须从逐文件行重算——random/ 真实查询 pass **98.8%**（3.87M 查询、mismatch 仅 578、exec_err 46,568）。
- **【2026-10-14 v6b：random/ 182 个文件 10-14 引擎代际复跑收口】**虽然第二例已证 random/ 391 文件 9-25 `night-sqlite` 全量入账（"182 待跑"系盘错），仍以 10-14 引擎代际（B59 判定加固同代）分片复跑了其中 182 个（v6 十五分片并集 440 ∪ 语料 622 对差所得：random 四子目录 177——aggregates 9/expr 27/groupby 14/select 127——加根下 select1~5，260.4MB）。跑批口径：7 片 × 26 文件、`SLT_RESUME=1` 断点续跑、PowerShell 外驱内存门（起跑前 commit 余量+物理 free 双口径 ≥12GB，不达标等 60s 重试）。**结果：182/182 零跨片重叠、无 panic/毒化；stmts 3,930/3,930=100%；queries 1,678,504/1,679,268=99.95%**（mismatch 20 / corpus_err 7 / exec_err 726 / 条件跳过 414,542）。exec_err 指纹三族：HAVING/GROUP BY 校验 403、物理计划不支持 logical 节点 237、投影列重名 76（矿位候选）。台账 `slt-ledger-v6b-sqlite-chunk00~06`。**跑批事故一则**：同事 rustc 编译尖峰曾把物理 free 打到 178MB、commit 余量 633MB——runner 内存 watchdog 双口径熔断 13 次（每次熔断前增量台账已落盘），resume 接力每轮 +1~26 文件补完，**分片+断点续跑对同事内存挤压免疫**（与 §2 mysql-mtr @all 挂死接力器同款方法论，sqlite 线实测零成果损失）。
- **【2026-10-15 补验：index/random/10 mismatch 矿已采完（label-415 族 = 语料侧期望错，非引擎 bug）】**v6b 收口只覆盖 random/ 四子目录+select1~5；`index/` 214 文件仍是 10-12 v6 引擎口径。抽 index/random/10/slt_good_1/6/7 三文件（30,000 查询）以 10-15 引擎复跑（台账 `slt-ledger-idxrand10-recheck`）：**mismatch 235→0、exec_err 1,185→180、（pass+认可）99.4%**——9-25 台账中该族 mismatch 已被 B44~B58 波次引擎修复吸收；剩余 470 条为 `corpus_error_verified`（**label-415 族**：语料生成器把语义不等价查询标同一 label 共享期望 hash，BATCH-44 双实证定论，认可清单域）。**后续见 random/index mismatch 先对照 `docs/audit/BATCH-44.md` 认可清单再定性，勿当引擎矿位重挖。**
- **【2026-10-15 v6b exec_err 三族分诊定案（726 条明细归因；chunk01 447 + chunk06 239，其余 chunk 明细截断只留指纹）】**①**HAVING/SELECT 不在 GROUP BY 403 条**（391+12）：`GROUP BY col1 HAVING ... col2 ...` 形态——SQLite 方言允许 HAVING/SELECT 引用非分组列（裸列取任意行值），DF 严格 SQL 语义拒绝；**可改写器收编**（候选：HAVING 内非分组裸列包一层 `min()`/`first_value()` 或按 SQLite 语义做 any_value 化，需与真实语义对拍后立项）。②**ScalarSubquery 物理计划不支持 237 条**：全部集中于 chunk06 单文件 `random/select/slt_good_80.test`（SQLite 官方 select tests 形态：投影列含 `(SELECT count(*) FROM t1 AS x WHERE x.c>t1.c ...)` 相关标量子查询 + CASE WHEN 混合）——DF `ScalarSubquery` 逻辑表达式无物理实现，**引擎侧缺口**（相关子查询 decorrelation/下推，量大非小修，立项级）；同文件 1.48MB 独占一片时建议单独跑批观察。③**dup-projection 39 条**：`SELECT col2, CAST(col2 AS INTEGER)` / `SELECT -col2, -(+col2)` 同名表达式对——DF 要求投影名唯一，SQLite 允许重名；**可改写器收编**（投影表达式重名自动加序号别名 `_pks_1`）。零星：divide-by-zero 4（`/0` SQLite 返 NULL vs DF 报错——语义对齐候选）、qualified/unqualified 混名 5（Schema 解析严格度）。**矿位优先级：③ 改写成本最低 > ① 语义对拍后收编 > ② 引擎立项**。
- **待开垦大块（两例盘错纠正后，整块级缺口已清零）**：2026-10-14 零头清尾 + 两处引擎 panic 根修（第六例）后**全语料库 8,352/8,352 全覆盖且无 panic 中断**（mysql-mtr 12 solo 收账 + func_str 全文件跑通 + pg-regress 2 补跑 + duckdb 5 补跑；仅 4 个 duckdb 真炸弹文件维持 OOM 设计排除——正确行为非缺口）。
- **【2026-10-13 深夜第三例：duckdb "缺 10 个"亦为口径误报】**：10 个文件（`test_limit0`、`create_table_as_abort`、`cte_filter_pusher`、`test_cte_hash_join_exchange`、`virtual/group_by`、`test_range_function` 等）在 9-25 `night-duckdb-v2` 台账 JSON 里均有条目，kind 统一为 **`oom_test_skipped`**——含 ≥10^9 行 range/generate_series 大生成器、意图制造 OOM 的用例，runner **设计性排除**，非待跑缺口。duckdb 线实为 4,040/4,040 全覆盖（10 个 OOM 用例除外）。教训补充：**覆盖对拍不能只数 md 每文件表行**——skip 类条目（`oom_test_skipped` 等）只落 JSON 明细、不进 md 表，md 行数 < JSON files 数 ≠ 有缺口；对拍以 JSON `"file"` 键集合为准。
- **mysql-mtr 主线九波改写曲线**（v6→v15，同集可比口径）：76.40% → 80.29%（v8，IS 恒空派生表）→ 80.77%（v9，类型强制面）→ 82.94%（v10，ParserError 四层清剿）→ 83.91%（v11，系统表读面）→ 84.22%（v12，会话用户函数）→ 85.02%（v13，--error CREATE 镜像）→ 85.30%（v14，时间函数+rlike）→ 85.74%（v15，引擎函数注册+服务面映射）→ 85.75%（v16，json UDF）→ 86.05%（v17，hex→encode 旧映射回改直通 +209）→ 85.96%（v18，B64 LIKE-hex unhex +34）→ **86.01%**（v19，B65 DROP TABLES 复数变体归一 +16/+127 stmts；table already-exists 清零）。累计 +9.61pp（v19 口径）。各波登记册：`docs/audit/BATCH-58.md` ~ `BATCH-69.md`（内部代号 B52~B59、B61~B63；B60=同事 sqlite random 批）。
- **【B59 suite 两线 IS 列清单收编（2026-10-14）】**两 suite 线用主线管线重生成后，`_INFO_SCHEMA_COLS` 补 13 表（innodb_metrics 族/data_locks/tablespaces 等，MySQL 官方列定义）：sys_vars 57.8%→**78.3%**、innodb 63.9%→**70.4%**。innodb 残余主宗为引擎面：json_extract/json_set 未注册 1,476 + ENUM 值域校验过严 999 + MemberAccess 291——后续引擎侧立项候选。跑批事故三则入 §2。
- **【2026-10-14 第四例：duckdb 10 个"OOM 设计排除"里 6 个系 `is_dangerous_sql` 误伤，判定已根修 + 4 文件补跑入账】**旧判"首参字面量 ≥10 位即炸弹"把 i32/i64 边界对（`range(2147473647, 2147483647)` 跨度 1 万行、`range(4611686018427387904, 4611686018427388904, 1)` 跨度 1001 行）误判成炸弹。10 文件逐个算跨度定级：**4 个真炸弹**（`create_table_as_abort` range(1e16)、`cte_filter_pusher` range(1e9)、`test_cte_hash_join_exchange` range(i64::MAX)、`test_range_function` range(0,u64::MAX)）维持排除；**1 个引擎 panic**（`generated_columns/virtual/group_by`——`last()` 聚合走 DF count.rs:655 `update_batch` 断言炸，`Invalid function 'last'`+panic 双实锚，挂引擎侧）；**5 个补跑入账**（`patch10c`：struct_bitpacking/struct 2 文件；`patch10d`：test_sum/sum 2 文件——含负数参数 `range(-999,1000,1)` 二次误伤修正；patch2b 联带验证）。**runner 修三点**（`tests/slt_corpus_runner.rs`，13 单测绿）：①跨度感知（单参 N/双参 |b-a|/三参 |b-a|/|s|，纯字面量跨度 ≥10^9 才拦）；②负数带符号解析（不落保守分支）；③词边界（`numrange(`/`int4range(` 等以 `range(` 结尾的函数名不再被子串误中——pg-regress patch2b 实锚 rangetypes 150 处误拦同一根因）；表达式参数（`now()`/`g+10`/浮点）不拦、看门狗兜底。教训：保守分支"解析不出即炸弹"把 PG/MySQL 边界值用例成族误杀，真炸弹全部是纯数字字面量形态。
- **【2026-10-14 第五例：pg-regress 补齐 208→210 + mysql-mtr 挂死清单 solo 收账】**①pg-regress `rangetypes.slt`/`window.slt` 从未进任何台账（对拍 v13 四段并集实锚；两文件此前分别被 `generate_series(now(),...)` 表达式参数保守分支与 `numrange(`/`int8range(` 词边界缺失误拦——第四例修判定后以 v13 同款口径 `00_test_setup.slt` 前缀+`SLT_SHARED_CATALOG=1` 跑通：416 查询 11 pass / 123 mismatch / 282 exec_err，错误大头 test_range_gist/spgist not found + textrange 类型缺口，入 plan63 批 C 矿位）。②mysql-mtr 主线 12 个挂死清单/临时跳过文件**逐文件独立进程单跑**（`slt-ledger-mtr-solo-<name>` 独立台账目录）：12/12 单跑干净落账（create 598/526、union 853/759、lock_multi 337/311、partition_datatype 359/345、update 286/237、loaddata 240/210、type_float 201/173、join_nested 313/280、generated_invisible_primary_key 129/119、variables_debug 16/16、create-big_myisam 6/6、variables_community 0 条——2 条 show global status 落 `skip_show` 合法跳过；全 skip 文件误触 harness assert 的豁免缺口已修，见 §2 复跑纪律区）——**"单跑干净、@all 长跑挂死"第三次复证实锚**，挂死根因仍指向跨文件 catalog 长跑态（BATCH-61 接力器方案不变）。③`func_str.slt` panic 根修见第六例（真凶 space 非 repeat）。
- **【2026-10-14 第六例：两处引擎 panic 根修清零（"不留活茬"收尾）】**①**space() 4GB 物化 panic**（`func_str.slt:1836` 实锚，panic 真凶不是 repeat——repeat UDF 的 max_allowed_packet 守卫早于 BATCH-49 已修且逐条验证工作正常；二分复现钉死 `space(4294967295)` 无守卫物化 4GB → arrow StringArray i32 offset 溢出）：`plan62_fn_batch.rs` space 分支补同款 64MiB 守卫（超限报 `max_allowed_packet` 语义错误），2 回归钉（huge_count 超限报错 / normal+negative 语义不误伤）。修复后 func_str.slt **全文件 967 stmts 跑通**（702 ok / 265 err，此前 160 err 即 panic 断），台账 `mtr-solo-func_str4`。②**聚合内 ORDER BY panic**（duckdb group_by.test 实锚；`Invalid function 'last'` 是诱饵，真凶 `count(bar ORDER BY foo)` + GROUP BY——DF 55.1 的 sql-to-plan 把聚合内 ORDER BY 表达式**作为附加参数**传 count → GroupsAccumulator `single argument to update_batch` 断言 panic，进程级不可 catch；无 GROUP BY 走普通 Accumulator 不炸故最小复现需加 GROUP BY）：新增 `rewrite_strip_agg_order_by`（`pks-sql-compat/src/parser/rewrite_partition.rs`，AST 层剥 `FunctionArgumentClause::OrderBy`，白名单限 count/sum/avg/min/max 等已收编聚合，list_agg 等 order-sensitive 族不越权）挂 session.rs 两条改写链（frame_exclude 后、order_by_all 前），4 单测（剥除/查询级保留/快路径零扰动/order-sensitive 保护）。修复后 group_by.test 跑通（14 查询 6 pass / 8 exec_err，台账 `duckdb-patch10e`）。**测试验证陷阱实录**：`cargo test -p pks-sql-compat --features datafusion-integration` 只开单 feature 时 `math_functions` 模块整模块不编译（lib.rs 需 sql-compat 双门），早前"6 passed"是 date_functions 撞名 plan62 测试——space 修复当时根本没被验证；**跑 crate 内测试先核模块 cfg 门再下结论**。

## 1 sqlite-slt 语料与耗时模型

- 语料根：`../pks-corpus/external/sqlite-slt`，**622 文件 ~1066MB**。
  - `evidence` 12、`index` 214、**`random` 391/651MB**、根下 `select1~5`。
- **耗时 ≈ 18 s/MB，与字节体积强相关**（不是行数、不是 SQL 条数）。
  ⇒ 全量约 **5.3h**（早期"全量 3.5h"估算是错的，别再引用）。
- `@all` 单次跑不完被杀则**颗粒无收**：runner 只在末尾打一次汇总。
  ⇒ 必须等距抽样：

```bash
find . -name '*.test' | sed 's|^\./||' | sort | awk 'NR%10==5'   # 62 文件 / 104MB
paste -sd,                                                        # 拼成 SLT_FILES 值
```

- 62 文件样本：95%CI 约 **±7.5%** ⇒ **只当区间估计，不当精确门禁**。
- 绕过 cargo 直接跑已构建 exe 省重编译（同样板指尖逐步编译成本可观）。
- 环境变量：
  - `SLT_BOUNDARY_STATS=1`：逐文件耗时 + free 曲线（诊断挂死/内存误判）
  - `SLT_EXPECT_FILES`：文件数护栏
  - `SLT_MIN_AVAIL_COMMIT_MB`：默认 8192；**内存受挤压时会误判成挂死**，用 `df` 核实真实剩余
- 确定性慢点（位置可复现，非随机超时）：`random/select/`、`random/expr/`（多次停在 52~54/62）。
- **耗时模型 v6b 复测（2026-10-14）**：random/ 182 文件 260.4MB 实测纯跑 ~1.9h ≈ **26 s/MB**，比 18 s/MB 模型慢 ~44%——v6b 全是 random/ 大文件（1~2MB/个、单文件 45~57s），模型原标定混有 evidence/index 小文件拉低了均值。**random/ 子目录按 26 s/MB 估，全库口径维持 18 s/MB。**
- **分片+断点续跑跑批法（v6b 实锚，2026-10-14）**：同事任务内存挤压下整段跑批会被 watchdog 熔断打断，可靠形态 = 文件清单分片（~26 文件/片）+ `SLT_RESUME=1`（回载 `-partial` 增量台账、已完成文件跳过、统计并入总账）+ 外驱脚本起跑前内存门（commit 余量+物理 free 双口径，≥12GB 才起）+ 每片 `SLT_EXPECT_FILES` 护栏核账。实测机器被打到 phys 178MB 期间零成果损失，恢复后自动接力补完（v6b 13 次熔断全兜住）。对拍用脚本：`target/v6_sqlite_ran_files.txt`（v6 并集）与 `target/v6b_sqlite_ran_files.txt`（v6b 并集）。

## 2 mysql-mtr

- runner：`tests/slt_corpus_runner.rs::slt_corpus_sweep`，`SLT_FILES=@all` 顺序跑
  `SLT_CORPUS_DIR=corpus/mysql-mtr-slt-norm`（**1321 文件**，2026-10-13 起；原始 1543 个 .test 中 222 个 MTR 指令密集全 skip 被诚实移出），每 10 文件落增量台账。
- 排除：`SLT_SKIP_FILES="a.slt,b.slt"`。
- **卡死判定**：进程存活但台账停滞、stderr 定格在某 `(N/total) RUN x.slt`
  = 死循环/挂起（不是内存阈值误判，务必 `df` 确认）。
- **已知死循环 skip 清单（v9 全量 10 文件版，2026-10-13 更新）**：
  - `create.slt`、`create-big_myisam.slt`（都建 `t1` 等表，@all 跨文件 catalog 状态触发；单跑干净）
  - `join_nested.slt`（三表笛卡尔积 INSERT，BATCH-44 定案）
  - `loaddata.slt`、`partition_datatype.slt`、`type_float.slt`、`update.slt`（2026-10 增补，同款"单跑干净、@all 挂死"）
  - `generated_invisible_primary_key.slt`（v8 挂死 @402 位）、`lock_multi.slt`（v8 挂死 @212 位）——2026-10-12 增补，单跑干净（12/26 err）
  - `union.slt`——2026-10-13 v9 挂死 @1245 位（首跑卡死，CPU 8s 零推进双采实锤；单跑 3.5s 干净 769/929）
  - duckdb 4 文件（plan_cache / count assert，BATCH-43）
  - 【挂死规律，2026-10-13 更新至 18 例】v8×2（402/212）+ v9×1（1245）+ v10×2（809/1248）+ v11×5 + v13×5 + v15×2（variables 区段，第 17/18 例）——挂死位置分散、候选文件单跑全干净 → **进程长跑态随机踩中**而非特定文件毒。
  - 【B59 suite 线跑批事故三则（2026-10-14，suite-innodb v3-clean）】①**台账目录撞名**：`slt-ledger-suite-innodb-v1/v2` 与同事 10-08 产线同名，两会话并发混写 partial——收尾数字必须换名重跑（v3-clean sysvars 78.3% 与撞名代际一致纯属侥幸，innodb 侧已不可信）；**台账目录名带会话后缀是纪律**。②**新死相 rc=0xC0000409（栈溢出崩溃）**：与挂死不同族，长跑态三连崩同点，二分定位毒文件 `transportable_tbsp-debug.slt`（solo 复现：`set session debug="+d,ib_discard_before_commit_crash"` 崩溃注入点 324 语句，超看门狗+语句级 timeout 兜不住）——入 suite 线毒文件清单。③**python 接力器自身 MemoryError 阵亡**：系统内存挤压期监控进程也吃紧，接力器应捕获 MemoryError 优雅降级。另 `alter_tablespace_partition.slt` 单跑 expand=1→filter=0 无打印路径被拒（`range(col1 * 2)` 表达式参数经源码走查不应判炸弹——runner filter 面疑点，低价值不深挖，已登记）。
  - 【BATCH-64 看门狗边界，2026-10-13 实测】runner 已加文件级看门狗（`SLT_FILE_TIMEOUT_SECS` 默认 300s，超时落账 `file_timeout_halt` 继续下一文件），但 v15 两例挂死**未被兜住**——挂死形态阻塞在 await 点之外，tokio 协作式取消无法中断。**真根修需语句执行线程与看门狗线程分离（硬杀）或独立子进程**，已挂账。过渡方案：外部 python 接力器（CPU 双采 + 台账停滞判定 → taskkill → SLT_RESUME 接力 + 挂点后首文件临时 skip；每轮起跑前**清空主目录台账**防"回载态假快照"短路——taskkill 收尾钩子会把含 done 集的回载总账落主目录，下轮 RESUME 读到即全跳过假完成，BATCH-61 实锚）。
  - tidb `ddl.slt`（2026-10-08，见下）
  - 【口径警示（BATCH-59）】跨批次 pass 率对比必须用**同文件集**（common set）；全量口径受 skip 清单扩容/全 skip 文件移除影响不可直接比（v10 移除 25 个 MTR 指令密集全 skip 文件）
  - 【2026-10-12 排查沉淀：duckdb 台账"全零"≠没跑】台账总览零 + 错误指纹有数 = 10-02 前落盘 bug（`tests/slt_corpus_runner.rs` 台账归零修复，见该函数注释）的假零，真实产出在**同轮日志 stdout 汇总**（target 下 night-corpus 系列 duckdb 日志）与逐文件表（假零总览不影响 files 数组真值，slt-ledger-night-duckdb-v2 即证）。duckdb 真成绩看 10-02 后台账：10-11 三分片并集 27466 查询 pass 37.6% / stmt ok 86.0%（台账 1791665895、1791666596、1791667490 三份）。**归因警示（同文件对拍实证）**：runner 本就每文件新建内存库（run_file 内 PksSltDb::new，无跨文件共享 catalog）；parallelism 目录 09-25 全错（2121 查询全 exec_err）→ 10-05 全对（2121 全 pass）是**引擎版本差**（concurrent_checkpoint_insert.test 用 loop+ATTACH 自造 db0~db100，09-25 引擎不支持，10-05 前已修），不是"分片 vs @all 跑批模式"差异——判读跨轮成绩必须锚定引擎提交时间，别把引擎进步错记成跑批模式收益。
  - 【2026-10-08 新增，tidb-mtr-slt-norm 库】`ddl.slt`——@all 上下文卡死于第 51 文件（增量台账 28min 零进展、进程存活）；单文件复跑 1.02s 干净，与 create.slt 同款模式；skip 后 259 文件全程无卡死（台账 `slt-ledger-tidb-full-v1`）。**各库 skip 清单独立维护**（SLT_SKIP_FILES 按文件名匹配，跨库同名文件会被误伤）。
  - 【2026-10-13 子目录线收口（tidb-mtr-subdir-slt-norm 库）】v1（10-09）@all 跑至 118/146 `planner_core_plan_cache.slt` 时 `mod_op.rs:84` 越界 panic（`mod(a,5)` 标量×空数组混参广播）——runner 恢复继续但 **panic 文件不入账**，台账只收 145/146；10-10 提交 `4a8ee313d`（UDF 行数口径同族加固 15 处）已根修，10-13 单文件复跑干净（563 stmt / 516 ok / 47 err，无 panic，台账 `slt-ledger-tidb-subdir-v2`）。**全量口径 = v1 145 + v2 补 1 = 146/146，20,651/27,400 = 75.4%**。三个教训：①**plan60 首跑表曾记"146 已跑"实为 145 入账**——panic 文件不落账，"文件集 @all"声称必须对拍台账 files 数组实数（文档↔代码一致性门禁 pass3 同理）；②补跑验证 panic 根修后**不必整线重跑**（单文件即证修复，其余 145 个无 panic 足迹）；③v2 复跑 @all 时在 27/130 `executor_infoschema_reader.slt` 处挂死（CPU 双采冻结，与同事 release 跑批同时段竞争）——该文件 v1 已入账且单跑干净，判"长跑态随机踩中"（挂死规律第 19 例，佐证 §2 看门狗边界条目：await 点外阻塞，文件级看门狗兜不住）；另注意同事 WIP runner（tests/slt_corpus_runner.rs MM 态）filter 口径 146→130（16 文件判不可执行），**跑批引用 runner 行为前先核对该 WIP 归属与口径**。
- **【2026-10-14 solo 12 文件指纹归因（下一波矿位，`slt-ledger-mtr-solo-*` 13 目录并集）】**合计 2,982 ok / 334 err（89.9%，单文件态；与 @all 态不可比）。Top 矿位：①**Prepare/Execute AST 不支持 41 条**（`Unsupported ast node in sqltorel: Prepare/Execute` 族——type_float/loaddata/update 主力，引擎面缺口）；②**type_coercion 17**（union.slt 同族混型投影）；③**create_table refuses to overwrite 23**（t1/t2 already exists——solo 单文件态下 drop-then-create 序列跨 MTR 块边界失效，与 @all 跨文件态同款 DSQP 守卫语义，登记）；④未注册函数族：coercibility 10 / load_file 8 / benchmark 8 / read_csv 7（引擎 UDF 第四组候选）；⑤`$mysqltest_` 变量残留 ParserError 8（转换器 B53 状态机漏网形态）。func_str.slt panic 前正常执行段另有 ord/encode/instr/binary-literal 族 160 err（已在 v15 主集指纹内，不重复计）。
- **复跑纪律**：
  - 带 `SLT_SKIP_FILES` 跳过上述死循环清单
  - `SLT_MAX_ENTRIES_PER_FILE=200000` 防单文件台账过大
  - 跑完失败指纹 Top30 → 下一批工作项矿（登记 plan60 §9.3）
  - 直接跑已构建 exe（`D:\pks-cache\pks-db\target\release\deps\slt_corpus_runner-*.exe` 最新 hash），省 cargo 重编译；**改过 runner/tests 或引擎源码后必须先 `cargo build --release --test slt_corpus_runner --features sql-full`** 再用新 exe
  - 【2026-10-14 编译环境两条】①主 target 同名 exe 被同事接力器占用时 link.exe 1104（文件锁），改 `CARGO_TARGET_DIR=E:/pks-tmp-target` 外置编译绕开（本会话 +3.11GB 增量，E 盘余量足、目录同事共有，未清——深夜 GC 候选）；②workspace lib 被同事 WIP 中间态（fn_tail.rs E0277，18:21 UTC 已自修）挡编译时等几分钟重试即可，别去碰别人 WIP 文件。
  - 【2026-10-14 runner 豁免修正】"一个记录都没执行到"断言的合法出口从 `skip_ext_require` 扩为三类并集（+`skip_show`/`skip_variable`，variables_community.slt 全 skip 误爆实锚；skip_mtr_brace/skip_planner_ddl 等实锚到再扩，防无证据扩张）。

## 3 mysql-mtr 改写管线（九波收编，2026-10-12~13）

双层管线：`.test` --`scripts/mysql_mtr_to_slt.py`--> `corpus/mysql-mtr-slt` --`scripts/mysql_dialect_normalizer.py -o`--> `corpus/mysql-mtr-slt-norm`。改完脚本必须双层重生成 + 清 stale（norm 目录按 mtime>4min 删）+ 重挂全量验证。已收编面（细节见各 BATCH 登记册）：

| 波 | 登记册 | 主要收编面 |
|---|---|---|
| B51 | BATCH-58 | information_schema 未知表恒空派生表（33 表列清单） |
| B52 | BATCH-58 | GROUP_CONCAT→string_agg 补参 / IS 谓词守卫 / 边界字面量饱和 / now(n)/from_unixtime/regexp 族 |
| B53 | BATCH-59 | MTR 指令 SKIP_LINE 扩 14 分支 / let+skip 双吞并状态机 / 孤儿段白名单（ParserError -45.5%） |
| B54 | BATCH-60 | mysql/performance_schema/sys 读面恒空派生表（33 表 + 别名让位） |
| B55 | BATCH-61 | user()/current_user() 字面量化 / ALTER 单列去括 |
| B56 | BATCH-62 | --error CREATE→DROP 镜像（exists/not-raised 主宗）+ expect_error 泄漏根修 |
| B57 | BATCH-63 | 时间函数带参/别名 / rlike→regexp_like |
| B58 | BATCH-64 | 引擎 UDF 第三组（found_rows/weight_string/aes 穿透）+ 服务面字面量化 |

自测：`python scripts/mysql_mtr_to_slt.py --self-test`（41 用例）+ `python scripts/mysql_dialect_normalizer.py --self-test`（14 用例）——改脚本后先跑自测再重生成。

## 4 相关文档
- `docs/PKS_SLT_CORPUS_SPEC.md`：pks-native 语料 / runner 契约（§5.4 外部语料数据资产）
- `docs/plans/plan55-superset-runner.md`
- `docs/audit/BATCH-47.md`、`BATCH-48.md`（失败分析与 RED/YELLOW 定案）

## 5 跑批前必查（2026-10-22 补，四条铁律 + 环境清单）

前三条是「不查就会得出错误结论」的级别——它们不产生失败，只产生**看起来正常的
错误台账**。

1. **数据资产在位**（`corpus/<族>/data/`）。`COPY t FROM :'filename'` 的数据
   文件缺失时表是空的，空集上的谓词断言全部"通过" → 台账把幻觉记成能力。
   plan65 S17 实锚：jsonb 语料 72 条 `@>`/`?`/`@@` 断言在空表下"通过"，数据
   入库后其中 43 条立刻暴露为 `@@` 改写断点。**评估某族能力前先
   `SELECT count(*)`。** 详见 `PKS_SLT_CORPUS_SPEC.md` §5.4。
2. **布尔渲染样式**：`SLT_BOOL_STYLE=tf`（PG 语料期望 `t`/`f`）。默认值 `01`
   是 SQLite 口径的 `1`/`0`，跑 PG 语料会凭空造约 40 条假 mismatch——按这些
   指纹排产会把投资方向带偏（2026-10-22 S15 排产前校准才看清真缺口）。
3. **探针跑批前确认二进制是新的**。编译失败时 `cargo test` 会退回跑旧二进
   制，输出看似正常的台账——按旧结论改代码等于白改一轮（2026-10-22 S17 踩
   到：探针结果实为上一版产物）。跑批命令里把 `error[`/`panicked` 一并
   grep 出来，或先 `--no-run` 确认编译通过。
4. **台账目录每次换新**（`SLT_LEDGER_DIR=target/slt-ledger-<批次>`），否则
   读到的是上一批的 `slt-ledger-latest.*`——与上一条同源的错误结论。

**环境变量清单**（sweep runner）：

| 变量 | 作用 | 备注 |
|:--|:--|:--|
| `SLT_CORPUS_DIR` | 语料根 | 如 `corpus/pg-regress-slt`（根名须匹配 runner 的前缀守卫，见 SPEC §5.4） |
| `SLT_FILES` | 文件子集 | 逗号分隔；`@all` 递归全目录 |
| `SLT_LEDGER_DIR` | 台账输出 | 每批换目录（铁律 4） |
| `SLT_BOOL_STYLE` | 布尔渲染 | **PG 语料必须 `tf`**（铁律 2） |
| `SLT_MAX_ENTRIES_PER_FILE` | 明细上限 | 默认 50 会截断，排查期调到 300~400 |
| `SLT_SHARED_CATALOG` | 共享 catalog | 跨文件共享态跑批 |

**构建环境**（本机，F/D 盘与网络约束）：`TMPDIR=TEMP=TMP=E:/tmp`（D 盘满会
ENOSPC，表现为 cargo 莫名失败）、`CARGO_TARGET_DIR=E:/pks-iso-target`、
`CARGO_HOME=F:/rust/cargo`、一律 `--offline`（在线会撞 crates.io 403 后卡住）。
共享检出上他人 WIP 若编译不过，临时 `git checkout -- <file>` 到 HEAD、跑完
用备份归还（勿直接删其改动）。
