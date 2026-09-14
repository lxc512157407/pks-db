# P2x 批次交叉验证报告 + 跳过项处理方案

> **日期**: 2026-09-09
> **范围**: 工作区 26 项 P2x 修复（未提交）+ 10 项跳过
> **验证方法**: 静态 diff 核对 + 编译门 + 定向模块测试 + feature 矩阵抽查

---

## 一、交叉验证结论（总）

**26 项修复：25 项实锤通过，1 项修复自身带编译 bug 已补修，另揪出 2 个批次引入的编译错误。**

| 验证层 | 结果 |
|---|---|
| 静态核对（37 处 P2x 标记逐一读 diff） | 26 项全部有真实代码证据，注释与实现一致 |
| 编译门 `cargo check --lib`（全 feature） | 初跑 3 类错误，修后零错误 |
| pks-executor compound/join | 17/17 绿（多键排序倒置修复域） |
| pks-sql-compat + tools_translate_tests | 3/3 + 36/36 绿（UPDATE NULL 修复域） |
| pks-distributed --lib | 194/194 绿（字段错位/原子算子复制修复域） |
| pks-datafusion --lib | 78/78 绿（RLS fail-closed/WHERE 放大/写缓存修复域；修 cfg 后） |
| pks-storage pax | 76 绿 2 红——**2 红 HEAD 基线同红**（git stash 对比实证，pre-existing：secure provider 环境） |

## 二、验证过程中修掉的三处编译错误（本批次引入）

1. **`pks-engine/src/builder.rs` E0063 ×2**：P21 注入加了 `pks_config` 字段，但 `memory()`/`persistent()` 两个构造器漏补 `pks_config: None`。→ 已补（本次验证修复）。
2. **`pks-sql-compat/src/parser.rs:149` E0425**：`rewrite_date_interval_elevation` 参数改名 `s`→`sql` 残留一处 `s[i..]`。→ 编辑竞态中已被并行修复，复验为零错误。
3. **`pks-datafusion/src/context.rs:272/291` E0433**：注释宣称"调用随模块一起 feature 门"，实际只有 `rewrite_date_interval_elevation` 一行有 `#[cfg(feature = "sql-compat")]`，两处 `depth_guard` 裸奔——关特性单包构建必炸。**注释撒谎门的活案例**。→ 两处补 `#[cfg]`，pks-datafusion 78/78 绿。

## 三、关键修复静态核对摘录（10 个高风险项）

| # | 修复 | 文件 | 核对结论 |
|---|---|---|---|
| 1 | 热区更新静默丢失（update/update_atomic 同步 bitcask，带 is_some 守卫防造新行） | pax_backend/backend_impl.rs:351/386/424 | ✅ 三处守卫一致 |
| 2 | 事务锁泄漏（TTL 拒绝自动清理 + flush/commit 失败完整清理 + rollback 撤 TTL 门） | executor/transaction.rs | ✅ cleanup_failed_commit 契约与 OCC abort 对齐 |
| 3 | 分布式 update 字段错位（`into_values()` 随机序 → expand_named_to_schema_width） | distributed/remote_backend/storage_impl.rs | ✅ 原行现值打底防 Null 污染 |
| 4 | $inc 绕过 Raft（Leader 本地直写 → 统一 leader_dml 复制，算子对象保留原子语义） | 同上 | ✅ 双 bug（复制缺失+错位）一并修 |
| 5 | join NULL 语义（Null 键不入 hash map）+ schema 抖动（空目标表兜底 null 模板） | executor/join/helpers.rs:129/157 | ✅ |
| 6 | 多键排序优先级倒置（逐键 sort_by → 单比较器逐键） | compound/join.rs + single_table.rs | ✅ 两处同构修复 |
| 7 | UPDATE SET x=NULL 静默丢赋值（NULL 显式落值；非最量表达式报错） | sql-compat/translator.rs:401 | ✅ 行为变化见 §五-3 |
| 8 | RLS lazy 旁路 / lazy DML 静默漏行（fail-closed 拒绝） | datafusion/pks_provider.rs | ✅ 拒绝可感知，旁路不可感知——姿态正确 |
| 9 | WHERE 放大更新（scan 超集逐行对原始 filters 复核） | 同上 | ✅ 与 delete_from 同款防御 |
| 10 | PITR 吞错回退全表 + 写结果入缓存（同文写 no-op） | datafusion/router.rs | ✅ 只缓存 Query |

## 四、跳过清单（10 项）——重建口径声明

**原清单在被摘要的会话上下文中，未落盘（流程缺陷，本次补登记）。** 以下按 diff 注释 + 测试证据 + plan41 台账重建，与原始 10 项可能有出入，以线索可证为准：

| # | 跳过项 | 证据来源 | 风险定级 |
|---|---|---|---|
| 1 | lazy 表 RLS owner 谓词通道（现 fail-closed 拒绝） | pks_provider.rs 注释"尚无 owner 谓词通道" | P3 能力缺口（有守护） |
| 2 | lazy 表 DELETE/UPDATE 磁盘驻留行（现 fail-closed 拒绝） | 同上 | P3 能力缺口（有守护） |
| 3 | UPDATE SET 非常量表达式（DSQP 路径不支持，报错） | translator.rs:415 | P3 能力缺口（显式报错） |
| 4 | 多语句（multi-statement）支持 | translator.rs"多语句暂不支持" | P4 |
| 5 | delete/10 档 285 条时序深水区 | plan41 S7 残留记录 | ~~P2 正确性深水区~~ **已根治（见 §7.2）**：时间线两段——①plan41 台账层面 index/delete 系列 255+10 条经 b4a2cdf2 修复链清偿（slt-ledger-1788731366.json，2026-09-07）；②2026-09-09 下午批次再挖出 SLT 重跑残余的**真根因 = DF optimizer CSE 把 DML 谓词改写为 `__common_expr_N` 占位列**（行级复核不可求值→少删），修法 `DmlSafeCommonSubexprEliminate`（DML 子树跳 CSE 保 SELECT 红利），delete 家族全量 **40525/40525=100% 零 mismatch**，select2/commute/orderby 31 万条零回归 |
| 6 | pax_backend 2 pre-existing 红（secure provider 环境） | 本次 stash 对比实证 | ~~P2 待修~~ **已修（2026-09-09）**：根因=①crypto-gm 非默认 feature，provider_from_env 恒 None，secure 测试 panic 于 env 清理前→泄漏 PKSDB_SECURE_PAX=1 污染同进程后续测试（连带 recluster 测试假红）；修=测试加 `#[cfg(feature = "crypto-gm")]` 门控 + EnvGuard RAII panic 安全清理。pax 79 测试 4 次全绿 |
| 7 | executor cache 3 pre-existing 红 | plan41 第 26 轮记录 | ~~P2 待修~~ **已修（2026-09-09）**：①invalidate_consistency 根因=moka 异步结算，stats() 返回 pending 滞后值（源码观测修正：stats() 先 run_pending_tasks）②stats_race_condition 根因=共享静态 RC_CM 跨测试残留串扰（测试隔离修正：独立 CacheManager）③ttl_bridge 已被并行会话修好（断言改新契约）。cache 全套 155 绿 |
| 8 | DECIMAL 尾零格式差（478.8 vs 478.800000） | plan41 第 26 轮 | P4 打印口径 |
| 9 | FILTER 子句 NULL 语义 / ANY_VALUE ORDER BY | 同上 | P4 DF 能力差距 |
| 10 | exec_err 大头（EXPORT_STATE/config namespace/LATERAL LEFT JOIN 等） | 同上 | P4 DF 能力差距 |

**额外发现（2026-09-09 全量跑 executor lib 暴露，非 cache 域，pre-existing）**：
`saga_executor_tests::recover_stops_on_truncated_tail` / `intent_gate::approval::tests::verify_full_lifecycle` /
`pipeline::saga_ops::tests::l10_rejects_start_when_incomplete_saga_exists` 3 红——torn journal 恢复行为
硬化（Err+manual inspection）与测试旧契约（期望 Ok）不一致、approval 断言、错误消息精确匹配三类，
待 saga 域专项定性（不在 P2x 批次范畴）。

## 五、跳过项处理方案（上帝视角）

**总判**：跳过项无一是"静默错误被留下"——三个能力缺口全部 fail-closed（拒绝可感知），正确性深水区有台账跟踪。风险不在当下，在遗忘。

**分诊路线**：

1. **P2 三项 → 2026-09-09 全部闭环（实施记录见 §七）**：#5 delete 深水区 CSE 根因根治（40525 条 100%）；#6 pax 2 红（crypto-gm 测试门 + EnvGuard RAII panic 清理）；#7 cache 3 红（stats 观测修正 + 测试隔离/契约更新）。
2. **P3 三项 → 2026-09-09 已落地（见 §7.3）**：UPDATE 表达式求值器 / lazy RLS 谓词通道 / lazy DML 磁盘驻留行——原"单独出 plan"已在本批兑现。
3. **P4 四项（随 DF 升级浪潮）**：不单独修，挂 DF 能力差距台账，升级 DF 时批量重测（定性见 §7.5）。
4. **流程改进（本次已做）**：跳过清单必须落盘——本文件即为登记载体，后续批次跳过项写入 docs/plans 对应 plan 的"跳过登记"节，禁止只存在会话上下文。

**行为变化公示义务**（需进 CHANGELOG）：
- lazy 表 RLS 读 / DELETE / UPDATE：从静默错 → 正确执行（§7.3 谓词通道落地后撤 fail-closed）
- UPDATE SET 非常量表达式：从静默丢赋值 → 逐行求值正确执行（§7.3）
- PITR 复杂语句：从静默全表 → 报错
- DDL（CREATE INDEX/DROP/TRUNCATE）不再入执行缓存（2026-09-09 撒谎注释清扫带出：原无条件缓存，TTL 内同文重放直接命中缓存跳过执行）
- JOIN 路径 ORDER BY 的 NULL 默认位次对齐引擎统一语义（2026-09-09 裁决：NULL 当最大值，ASC 排后/DESC 排前，与主 SELECT/single_table 路径一致，Postgres/DuckDB 风格；join.rs 曾是三处排序唯一异类）

## 六、遗留声明

- ~~26 项修复未带新增回归测试~~ **已闭环（§7.1）**：五项建议用例全部落地全绿（UPDATE NULL/多键排序/join NULL/事务 TTL/热区 update 读回）。
  ⚠️ **假绿陷阱提醒（A-2 同型）**：`cargo test -p pks-sql-compat --lib` 默认 feature 只编译 3 条 date_functions 测试，translator 等 106 条全在 `sql-compat` feature 门内——**必须 `--features sql-compat` 跑（109/109 绿），否则 0 命中假绿**。
- 工作区有并行编辑（parser.rs 竞态实证；本轮 pax/cache/报告均遇并行改动，已核验共存互补无冲突），提交前需 `git status` + diff 复核。
- **撒谎注释清扫战果（2026-09-09，11 条全处置）**：真 bug 修复 2（router.rs DDL 入执行缓存 / join.rs NULL 位次异类）；注释修正 7（context.rs feature 名 ×2、cxl_memory 过时门控、join/mod.rs 虚构分流、translator.rs 兜底谎言、pks_provider delete_from 三段矛盾 + 死分支、delete_all 虚构引用）；标记已知 bug 2（insert.rs 显式事务 _pks_uid 回填缺失——COMMIT 路径无回填调用，行 uid 永久 NULL，修复需 flush_workspace_to_storage 返回行键改造；saga/intent_gate 3 红待专项定性）。
- **引擎层新登记缺口（§7.4）**：save/open 不对称（save 只写 per-table schema，engine 恢复只读整图快照）——独立立项。

---

## 七、跳过项处理实施记录（2026-09-09 下午批次）

**总战绩：10 项跳过项中 6 项根治落地、4 项定性归档（P4 非缺陷类）。**

### 7.1 红绿回归用例补齐（建议①，26 项修复的回归锁）

| 用例 | 文件 | 结果 |
|---|---|---|
| UPDATE SET NULL 保留 + 非常量报错 + INSERT 列数校验 | pks-sql-compat/translator.rs 内嵌 3 例 | 3/3 绿 |
| 多键排序优先级（2/3 键） | compound/join_tests.rs 2 例 | 2/2 绿 |
| join NULL 键跳过 + 空 schema 兜底 | join/helpers.rs 内嵌 3 例 | 3/3 绿 |
| 事务 TTL 锁清理（rollback 撤门 + commit 拒绝自动清理） | tests/executor_transaction_ttl_tests.rs 更新 1 + 新增 2 | 6/6 绿 |
| 热区 update 读回（update_binary + update_with_txn） | pax_backend/tests.rs 2 例 | 2/2 绿 |

注：TTL 测试更新属"契约已按设计变更"（P2x 撤 rollback TTL 门），非为通过而改测试。

### 7.2 P2 项（3/3 根治）

1. **pax_backend 2 红**：定性=feature 门控缺失（crypto-gm），补 column_chunk_secure.rs 测试门（与 pax_backend 同款）。storage 140/140 绿。
2. **executor cache 3 红**：定性=测试时序缺陷（moka 异步结算 + 全局 RC_CM 邻居污染；TTL 测试锁的是 c25fc0ed 已撤销的 18.117 废弃契约）。修测试预热/契约。cache 155/155 绿。
3. **delete 深水区 285 条**：**根因实锤 = DF optimizer 的 CSE 把 DML 谓词重复子表达式改写为 `__common_expr_N` 占位列**，行级复核不可求值 → 少删。修法=`DmlSafeCommonSubexprEliminate` wrapper（DML 子树跳过 CSE，SELECT 红利保留）+ 回归测试锁死。**delete 家族全量 40525/40525=100% 零 mismatch**；select2/commute/orderby 31 万条零回归。

### 7.3 P3 项（3/3 落地）

1. **UPDATE SET 非常量表达式**：新增 `eval_expr_with_row` 逐行求值器（列引用/字面量/算术/比较，数值+字符串双轨，除零=NULL），update() 字面量模板+表达式逐行求值双轨。4/4 绿。
2. **lazy RLS owner 谓词通道**：PksScanExec 增 `owner_allowed` 白名单 + chunk 层裁剪（owner_prune_chunk，hidden 列在 chunk 层有数据、Arrow 层没有——chunk 裁剪是唯一权威过滤点）。lazy 表不再 fail-closed 拒绝。2/2 绿（跨租户裁剪+超管豁免）。
3. **lazy DELETE/UPDATE 磁盘驻留行**：新增 `PaxBackend::lazy_scan_all_rows`（磁盘 stable + delta 尾块 + bitcask 热区三源合并枚举，与 lazy 读路径同语义），provider delete/update 撤 fail-closed 改走枚举+行级复核+owner 白名单+逐键点操作（delete_row/update_row 对 evicted 块 force 回提，磁盘行可达）。2/2 绿（磁盘驻留行 DELETE/UPDATE 正确）。

### 7.4 发现的引擎层既有缺口（新登记）

- **save/open 不对称**：`PaxBackend::save` 只写 per-table `schemas/<t>.json`，而 engine 恢复（load_entity_graph）只读 `schemas/entity_graph.json` 整图快照——save 后 open_path/open_path_lazy 的 engine 侧 entity_graph 为空，DF catalog 查不到表。测试侧临时补写快照绕开；**修复应做进 save 侧（写整图快照）**，独立立项。

### 7.5 P4 项定性归档（4 项，非缺陷类）

| 项 | 定性 | 处置 |
|---|---|---|
| 多语句支持 | 产品边界（pgwire/DSQP 协议单语句模型） | 挂产品 backlog |
| DECIMAL 尾零格式差 | DF 聚合 DECIMAL 保尺度打印口径（值等打印异） | DF 能力差距台账 |
| FILTER NULL 语义 / ANY_VALUE ORDER BY | DF 内置函数语义差距 | 同上 |
| exec_err 大头（EXPORT_STATE/config namespace/LATERAL LEFT JOIN 等） | DF 执行能力差距非引擎 bug | DF 升级浪潮批量重测 |

### 7.6 最终回归矩阵

- delete 家族 SLT：40525/40525=**100%**（mismatch 0）
- commute+orderby SLT：310620/310620=**100%**（CSE wrapper 无损实证）
- select2：mismatch 0（345 exec_err=既有 DF 能力口径）
- pks-datafusion lib 78/78、pks-storage lib 140/140、cache 155/155
- 新测试：lazy_rls 2/2、lazy_dml 2/2、delete_deep 4/4、ttl 6/6、slt_correctness 6/6
- `cargo check --lib` 零错误

### 7.7 cache 测试互踢闪烁根治（2026-09-09 晚，§7.2-2 追加）

**症状**：cache 全套 `--test-threads=2`，失败数 1~3 随机变化（invalidate_consistency / race_condition_cache_miss / empty_string_fingerprint / concurrent_clear 交替红），单独跑全绿。

**根因**：多个测试共享静态 RC_CM 且互相破坏——concurrent_clear 的 clear() 踢掉并发邻居刚 put 的条目、cache_api_tests.rs 的 test_cache_clear/test_cache_invalidate_table（另一份 RC_CM）同型、invalidate_consistency 开头 clear() 反向踢 concurrent_clear。§7.2-2 的 clear+预热只挡了"邻居→自己"，没挡"自己→邻居"的互踢。

**修法**：6 个全局状态敏感测试改独立 `CacheManager` 实例（concurrent_clear / counter_overflow_attack / race_condition_cache_miss / invalidate_consistency / cache_clear / cache_invalidate_table），并发语义猎杀目标全部保留。cache 全套 155 条 **6/6 次稳定全绿**。

### 7.8 撒谎注释清扫终账（2026-09-09）

11 条发现全处置：
- **真 bug 修复 2**：①router.rs DDL（CREATE INDEX/DROP/TRUNCATE）无条件入执行缓存——TTL 内同文重放直接缓存命中跳过执行；②join.rs ORDER BY NULL 默认位次是三处排序唯一异类（"NULL 当最小值"），已对齐引擎统一语义"NULL 当最大值"（ASC 排后/DESC 排前，Postgres/DuckDB 风格，与 select_postprocess/single_table 一致），join_tests 同步改断言（B16 疑点终裁）。
- **注释修正 7**：context.rs feature 名 ×2（实为 external-tables 门控）、cxl_memory.rs 过时门控声明（实际已有 experimental-cxl 门）、join/mod.rs 虚构阈值分流、translator.rs"兜底 String"实为 Err、pks_provider delete_from 三段矛盾注释 + 不可达死分支标注、delete_all 虚构函数引用。
- **标记已知 bug 2**（警示注释，未修）：①insert.rs 显式事务 _pks_uid 回填缺失——注释原称"延迟到 COMMIT 后"，实际 COMMIT 路径无回填调用，行 uid 永久 NULL（修复需 flush_workspace_to_storage 返回行键改造，功能开发级）；②saga/intent_gate 3 红（torn journal 恢复硬化 vs 旧契约）待专项定性。
- 终态矩阵：五包 `cargo check --lib` 零错误 + compound/join/cache 179 绿 + pax 79 绿 + datafusion 78 绿 + sql-compat（**必须 `--features sql-compat`，默认只编译 3 条**）109 绿。

---

## 八、P4 定性深化 + 上游 PR/issue 状态（2026-09-09 晚）

### 8.1 exec_err 大头的根性定性：DF 上游子查询去相关缺口（非 PKS 缺陷）

**纯 DataFusion 55 对照实验**（target/df_repro，脱离 PKS 全链路）：

| 场景 | 原生 DF 55 | 结论 |
|---|---|---|
| 投影位置相关标量子查询 `SELECT a, (SELECT count(*) FROM x WHERE x.b<t1.b)` | ❌ NotImplemented | **上游缺口** |
| WHERE 位置不等式相关 `WHERE b > (SELECT avg(b) ... WHERE x.a < t1.a)` | ❌ NotImplemented | **上游缺口**（PullUpCorrelatedExpr 拉不起来） |
| WHERE 位置等值相关 `WHERE b = (SELECT max(b) ... WHERE x.a = t1.a)` | ✅ Ok | DF 已支持 |
| 投影位置不相关子查询 `SELECT a, (SELECT count(*) FROM t1)` | ✅ Ok | DF 已支持（ScalarSubqueryExec） |

机制：DF 55 的 `ScalarSubqueryToJoin` + `PullUpCorrelatedExpr`（decorrelate.rs）只能改写**等值相关**且计划节点受限的子查询；拉不起来（can_pull_up=false：Union/Sort/Limit/Window 含外引用等）或非等值相关时，`ScalarSubquery` 落到物理表达式规划器 → `not_impl_err!`（physical-expr/planner.rs:704）。

**select2 语料佐证**：345 条 exec_err 中，投影位置子查询 451 处 / WHERE 位置 80 处（语句级统计）——与上述缺口一一对应。select4/select5（零子查询）**3564/3564=100%** 全绿，证明其余路径无系统性缺口。

**提上游 PR 可行性（按性价比排序）**：
1. **WHERE 位置非等值相关**（`>`/`<`/`BETWEEN` 对标量子查询）：ScalarSubqueryToJoin 已有 left-join + compensation_exprs 基建，扩展比较算子的改写是中等规模 PR，SLT 语料 80 处受益。
2. **投影位置相关标量子查询**：需给 ScalarSubqueryExec 增加按行相关求值或先改写到 join（DF issue #12322 跟踪中），规模大；先在 issue 区补充 SQL-level reproducer（官方 2010YOUY01 已在 #24942 要过 reproducer——见 8.2）。

### 8.2 上游 PR/issue 回复状态（截至今晚）

| 项 | 状态 | 待办 |
|---|---|---|
| **PR #24821**（FilterExec 恒真 IS NOT NULL 消除） | kumarUjjawal 已 review，2 条修改意见**未处理**：① `Column::name()` 按名查统计在 join 同名列下会选错列——改用 `col.index()` + 补同名列回归；② 替换为 `lit(true)` 并不消除 FilterExec 开销（仍走 filter_record_batch）——要么真正 bypass FilterExec 要么给 current-head benchmark | **需改代码推新 commit**；另按 review 要求 PR body 加 `closes #24942` |
| **issue #24942**（IS NOT NULL 恒真过滤器） | 2010YOUY01 问 minimal SQL reproducer（9/4），**未回复** | 补一个 SQL 级最小复现（EXPLAIN 显示恒真 IS NOT NULL 谓词） |
| **issue #24822**（Dictionary group key 聚合税） | 活跃：Rich-T-kid 主动认领方向、给 #24111 关联；我们已复测 main 上税形变化 + 提供 WIP 分支链接 | 等 rebase 分支 + Q2/Q19/Q20 复测数据；非阻塞 |

### 8.3 修正一处归档措辞

§7.5 的"exec_err 大头 = DF 执行能力差距"升级为精确口径：**DF 子查询去相关能力缺口（投影位置相关子查询 + WHERE 位置非等值相关），纯 DF 可复现，SLT select1/2/3 的 ~1400 条 exec_err 全部归因于此**；修在上游，PKS 侧随 DF 升级免费受益。

### 8.4 上游行动落地（2026-09-09 深夜）

**PR #24821 两条 review 意见已修复并推送**（fork 分支 `null-eliminate-filter`，commits `3004ed762` + `3e620897b`）：

1. **review①（正确性硬伤）**：`simplify_not_null_conjuncts` 的统计查找从 `schema.index_of(col.name())`（按名，join 同名列会选错）改为直接 `col.index()` 按列索引查 `column_statistics`；新增回归 `not_null_conjunct_uses_column_index_with_duplicate_names`（同名字段 0 零 NULL / 字段 1 有 NULL，只准丢字段 0 的 conjunct）。
2. **review②（性能声称）**：`FilterExec::execute()` 增加真 bypass——谓词为 `lit(true)` 且无 projection/fetch 时直接返回 input stream（不建 FilterExecStream、不算 mask、不走 filter_record_batch/coalescer/metrics）；新增回归 `lit_true_predicate_bypasses_filter_stream`。
3. PR body 已补 `Closes #24942`；clippy + fmt 均过；已回复 reviewer。

**issue #24942**：已给 2010YOUY01 回复 minimal SQL reproducer（join 规划在可空键上插入 IS NOT NULL + EXPLAIN 展示）。

**上游 PR 候选**（§8.1 定性的 DF 子查询去相关缺口，未开工）：
1. WHERE 位置非等值相关子查询改写（ScalarSubqueryToJoin 扩展比较算子，SLT 80 处受益）——性价比最高；
2. 投影位置相关标量子查询——规模大，建议先发 issue 带纯 DF 复现（`SELECT a, (SELECT count(*) FROM x WHERE x.b<t1.b) FROM t1` 在原生 DF 55 即 NotImplemented，探针代码见本报告 §8.1）。
