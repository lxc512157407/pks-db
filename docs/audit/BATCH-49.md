# BATCH-49：工作区全量代码评审处置轮（夜间端到端 review + 深夜攻坚）

> 2026-09-25 夜 ~ 09-26 凌晨。对当时工作区（BATCH-41~48 + 性能二十六~三十期，
> 32 改 + 15 新文件，净增 ~6700 行）按顶级开源标准做端到端 code review；
> 本文登记发现、处置与验证闭环。评审口径：`--ignore-all-space` 消 CRLF
> 噪声后逐行精读 + 涉声明的源码交叉核验。

## 一、评审发现 → 修复（已落地，验证绿）

| 编号 | 级别 | 发现 | 处置 | 验证 |
|:---|:---|:---|:---|:---|
| 49-🔴-1 | P1 | `mysql_type_bridge` IS TRUE/FALSE 四变体 NULL 语义错：`IS NOT TRUE/FALSE` 裸比较改写在 WHERE 面错丢 NULL 行（MySQL：`NULL IS NOT TRUE`=true 恒保留）；头注释把错误当设计写 | 四变体重写为 NULL 安全构造（`IS NOT TRUE`→`(col=0) OR (col IS NULL)` 等）+ 注释勘误 | 单测 `is_not_true_keeps_null_rows`/`is_true_is_false_bare_comparison` 绿 |
| 49-🔴-2 | P1 | BIT 算术桥接**三层无效**（详见二节根因实录）：原版规则挂错阶段 + cast 链不可行 + 值语义声明不实 | **双层架构**重做（二节）；`Cannot coerce arithmetic Binary+Int64` 语料四文件 **68 → 0** | worktree 六轮对拍（三节）+ 11 单测绿 |
| 49-🟠-3 | P2 | b44 探针零值断言（纯 eprintln 常绿，虚假覆盖） | P1~P6 六形态按三值逻辑补断言（10/10/0/1(hpnyu)/0/1(ejyzs) 行） | `b44_probe_sqlite_mismatch_forms` 全绿——引擎六形态语义确认正确 |
| 49-🟠-4 | P2 | slt_ext 事务壳吞吐对全语料生效：pg/mtr 语料的 BEGIN/ROLLBACK 是真实行为断言面，全局吞吐把"引擎无事务面"从 stmt_error 洗白成 ok | 事务壳判定独立 `is_txn_shell`（词边界），仅 DuckDB 语料根门控；独立计数器 `txn_shell_swallowed` 入账 | `--test slt_corpus_runner` 编译绿；duckdb 夜巡计数待观察 |
| 49-🟠-5 | P2 | `pax_stream` cluster_rows 全表行内存缓冲无防御（bulk 大 SF 直接 OOM 全机） | `push_row` 行数上限（默认 10M，`PKS_CLUSTER_BUFFER_MAX_ROWS` 可调，OnceLock 缓存 env），超限 InvalidData 报错优于 OOM | `cluster_buffer_cap_rejects_overflow` 单测绿（#[serial]） |
| 49-🟡-6 | P3 | `from_days` 的 `epoch_days as i32` 静默截断（极端 n 产错日期而非 NULL，与"越界→NULL"声明不符） | `i32::try_from().ok()?` 域守卫 | `from_days_of_forms` 绿（含 MySQL 文档基准 730669→2000-07-03） |
| 49-🟡-7 | P3 | date_functions.rs:1648 行粘连（Edit 吞换行已知翻车模式） | 拆行 | 编译绿 |
| 49-🟡-8 | P3 | router.rs BATCH-45 注释陈述已被 B47 证伪的机制（"persist_insert_batch 半程写入"）当事实 | 注释勘误：失效是防御性正确，机制疑点已被 B47 证伪（语句原子成立） | — |
| 49-🔴-9 | P1 | **REPEAT 无界分配崩溃**（HEAD 既有）：`REPEAT(0125, 200000000)` 在 math_functions.rs 的 `String::with_capacity(len*n)` 无上限/无溢出检查 → 1.2e17 字节分配失败 → 进程 abort（tidb issues.slt 装载段实锤，挡整文件）——DoS 级 | 对齐 MySQL max_allowed_packet 语义：结果超 64MiB 报 Execution 错（SLT expected 本就是 Error）+ `checked_mul` 防溢出回绕 | `repeat_huge_count_errors_not_allocates` 单测绿；**issues.slt 全文件复跑 EXIT=0 不再崩**（此前 abort）——顺带解锁该文件全部后续语句 |

## 二、49-🔴-2 根因实录：BIT 算术桥为什么修了三层才通

对拍驱动（worktree + 独立 target，绕开主仓同事 WIP 编译断裂），三层依次揭出：

1. **OptimizerRule 挂载位错**（BATCH-43 原版）：`Cannot coerce arithmetic` 出自
   analyzer 的 type_coercion——发生在所有 optimizer 规则**之前**，规则永远
   轮不到。→ 改 AnalyzerRule 插 type_coercion 前。
2. **AnalyzerRule 上链仍零触发**：规则确实在链上（`[b49-rules]` dump 实证，
   排 type_coercion 之前），但 `[b49-bridge] analyze hit` 零打印。
   `state.create_logical_plan("select a+0 from t1")` 直接 Err——**炸点在
   SqlToRel 构造 Projection 求输出类型**（`Expr::get_type` →
   `BinaryTypeCoercion::solve`，expr-common/binary.rs:339），analyzer 从未
   见到该 plan。**规则层（analyzer/optimizer 任何形态）对此面不可达。**
3. **正确架构 = 双层**：
   - **文本层**（`PksSessionContext::sql` rewrite 链**链首**，create_logical_plan
     之前）：`rewrite_bit_arith_text_sql` 五形态窄匹配——①Bytes 列 op 数字
     （含 WHERE 谓词比较符与函数参数位）→`BIN_TO_NUM(CAST(col AS TEXT))`；
     ②原始 `b'位串'` op 数字→`BIN_TO_NUM('位串')`（挂链首位串改写前——
     `b'101'+0`=5 与常量 `'101'+0`=101 同形异义，前缀是唯一区分）；
     ④`X'hex'`/⑤`0xHEX`（含双边位或）→`CAST(CONV('h',16,10) AS BIGINT)`
     （CONV 为 fn_tail 已注册件）。字符串字面量挖洞保护（常量内形态零动作）。
   - **规则层**（AnalyzerRule，本文件）：数值列 IS TRUE/FALSE + LIKE 数值
     左操作数——这两面 SqlToRel 不求算术类型，到得了 analyzer，规则有效。
   - 值语义：`BIN_TO_NUM`（Oracle 同名同语义，基数 2 位串解析，b''=0，
     非位串→NULL）会话注册双面共用。
   - 另勘误：原版头注释"字节解释为小端整数"不实——BIT 列实存位串 ASCII
     文本（parser b'101'→'101' + translator `Dt::Bit→Bytes`）；
     `CAST(Binary AS BIGINT)` 在 arrow 56.2.1 cast 矩阵 `_ => Err`
     （DF55 `cast_to` 透传），旧链自身就 plan_err。

## 三、端到端验证（worktree：HEAD b1497361 + 本次修复文件，独立 target）

SLT 四文件实跑（type_bit_myisam/varbinary/archive_bitfield/type_bit_innodb，
mysql-mtr-slt 语料，`--test-threads=1`）六轮对拍数字：

| 轮次 | 版本 | `Cannot coerce arithmetic Binary+Int64` |
|:---|:---|:---|
| 1 | 原版（OptimizerRule） | 68 |
| 3 | AnalyzerRule + 输入 schema 口径 | 68（炸点在 SqlToRel，规则不可达） |
| 4 | 文本桥 v1（列形态+位串改写后匹配） | 8 |
| 6 | 文本桥 v3（五形态+比较符+hex+挖洞+原始前缀） | **0** |

四文件 stmt_error 总数 104 → 87；`a+0` 相关残余 5 条均为**独立病面**（登记
未修）：①268 行 CTAS 列型（`create table t1 select * from t2` 后 Bytes 列不
入 entity_graph 列集）；②406/412 join+group by 形态（group 列名校验/sum 签名
——已越过 coercion 层）；③451 `bin()` UDF 仅标量（fn_tail 简化件限制，桥已
生效）；④682 EXPLAIN 展开 Schema 错误。
单测：bridge 11 项（含"规则层不得桥 Binary 算术"反向契约、'101'+0 同形
异义防误伤）、cluster 上限 1 项、from_days 1 项、b44 探针六断言——全绿。
主仓验证：storage check 绿、sql-compat lib check 绿（from_days 主仓跑绿过）；
datafusion/executor 链在主仓被同事活跃 WIP 编译断裂挡住（read_csv 拆分/
backend_delta/copy_engine/manager_init 陆续中间态——均非本次文件），以
worktree 干净基线验证为准。

**IS TRUE/FALSE（×15）与 LIKE 数值左操作数（×4）面验收**（终版，主仓 +
worktree 双口径）：规则目标面在错误台账**零出现**——mysql-mtr 九文件主仓
终验（EXIT=0，`Cannot coerce arithmetic`=0）含 func_bitwise_ops 的
`GREATEST(...) IS TRUE`；tidb `expression/issues.slt` 修复 REPEAT 崩溃后
全文件复跑，`(col % col) IS FALSE` 目标形态成功执行（不在错误台账）。
残余 IS TRUE/FALSE 错误均为非规则面（字面量 NULL/TRUE 的 Projection 唯一
性错、IN 子查询 Boolean 面——独立病，登记）。

## 四、核验为正确、无需动的项（防重复怀疑）

- BATCH-45 失败路径缓存失效修复本体 + b45/b47 语句原子性契约断言。
- 归档测试改动合规（matview Insert 幂等与源码一致；aeris B121 源码先演进、
  测试追平陈旧断言）。
- Cargo.lock +serde 边 = pks-fulltext 前次提交漏更 lock 的顺带补齐，非脱钩。
- nightly_watch 裸 exit 修复 + tasks.json 配套；fuzz_env setup 真实存在。
- 存储 perf 三刀（zstd DCtx 复用/DICT 两遍法/FSST 估容）语义不变性成立。

## 五、上帝视角自审（交付后追加，2026-09-26 晨）

对全部"已完成"声称做怀疑一切式复核，结果：

**抓出一个真缺口并修复**：
- 49-🔴-10 文本桥**列作用域**缺陷：`bytes_cols` 原为全库并集——同文件内
  表 X 的列 `a` 是 Bytes、表 Y 的列 `a` 是 Int64 时，`select a+0 from Y`
  （合法 Int64 算术）会被误桥成 `BIN_TO_NUM('123')` → **NULL——静默错值
  不报错**（SLT statement ok 块无值断言，炸不出来）。修复：同名冲突列
  整名跳过（无法消歧时不桥，回到原行为）；`bit_arith_bridge_skips_`
  `ambiguous_column_names` 回归测试钉死（冲突列零动作 + 无冲突 Bytes
  列不受牵连）。

**核验通过的关键面**：
- REPEAT 数组路径：invoke_with_args 把数组物化成标量逐行走 `repeat_of`
  （上限守卫全覆盖，无绕行路径）。
- 崩溃量级数学闭环：1.2e17 = 6e8（内层 REPEAT 产物）× 2e8（外层 count）
  ——嵌套放大形态，修复后内层即被 64MiB 上限拦截。
- 主仓最终形态全部单测：bridge 11 + 冲突消歧 1 + repeat 4 + from_days 1 +
  cluster 1 + b44 六断言 1 = **19 项全绿**（此前部分只在 worktree 口径）。
- duckdb 事务壳门控**实测**：`alter/add_col/test_add_col_chain.test` 跑通
  （19 passed），台账 `ext_txn_shell_swallowed: 1` 独立落账（不再与 DDL
  吞吐混账）。
- 过程性收获：duckdb `statement ok con1`（连接标签）语料 runner 0 记录
  → "一个记录都没执行到" 守卫 panic——**既有格式面**（con 标签不识别），
  登记（与 B49 无关，换无标签文件验证通过）。

## 六、显式不处置项

- **B48 探针残留**（insert.rs/backend_helpers.rs）：B48 调查进行中（同窗口
  `b48_drop_recreate_race` 在跑），收口后按 BATCH-15 先例清理。
- **BATCH-15 期数乱序 + 09-26 日期疑点**：战役日志活跃 WIP，不代改。
- **b47 探针 Box::leak×100**：测试代码无害。

## 七、变更清单（全部 Edit 叠加，无 reset；主仓文件）

- `crates/pks-datafusion/src/mysql_type_bridge.rs`（重写：双层架构+11 单测）
- `crates/pks-datafusion/src/context.rs`（AnalyzerRule 插位/文本桥链首挂载
  ×2 入口/bin_to_num 注册/rewrite_bit_arith_text 方法）
- `crates/pks-datafusion/src/router.rs`（BATCH-45 注释勘误 + b44 六断言）
- `crates/pks-storage/src/pax_backend/utils/pax_stream.rs`（cluster 上限+单测）
- `crates/pks-sql-compat/src/date_functions.rs`（行粘连 + from_days 域守卫 + 单测）
- `tests/slt_ext/mod.rs`（事务壳门控）+ `tests/slt_corpus_runner.rs`（计数器接线）

对拍基建（临时，已清理）：worktree `F:/pks-tmp/wt-b49` + 独立 target
`F:/pks-tmp/target-b49`——主仓同事 WIP 编译断裂期间的全链验证场。
