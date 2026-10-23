# plan69 — 收口残余 consolidate 与分阶段完成计划

> 派生自 plan53 / plan60 / plan61 / plan62 / plan63 / plan64 的"未做"残余。
> 触发：用户指令"没做的整理一个 plan 开始完成"（2026-10-23）。
> 核心纪律：所有"未做"判定**以 HEAD 已提交代码 grep 实证为准**，不采信计划文档过期的残余注记。

## 0. 前置核查结论（关键纠偏）

对 plan53/60/61/62/63/64 登记册备注所列残余项，逐一在 HEAD 已提交代码中 grep 复核，发现
**计划文档残余注记大量过期**——以下项已在 HEAD 落地（grep 命中），不应再列为未做：

| 项 | HEAD 实证 | 结论 |
|---|---|---|
| PIVOT / UNPIVOT (G-11/G-19) | `router/pivot.rs` 存在，142/46 命中 | **已落地** |
| CREATE TYPE / DOMAIN (G-12) | 39/48 命中 | **已落地** |
| DEFERRABLE (G-13) | 16 命中 | **已落地** |
| TEMPORARY TABLE (G-15) | 12 命中 | **已落地** |
| COLLATE (G-16) | 36 命中 | 有支撑 |
| asctime 基础渲染 | `timezone.rs` 含 `format_timestamptz_asctime`（3 命中，且文件 CLEAN 已提交） | **已落地** |

> 教训：计划文档残余注记相对代码严重滞后；任何"残余/未做"声明须先 `git grep` 实证。

## 1. 经代码核验确属"真未做"的残余项（HEAD 0 命中）

| 编号 | 项 | 来源 plan | HEAD 实证 | 落点文件 | 文件脏状态 |
|---|---|---|---|---|---|
| A | `pg_indexes` / `pg_amop` / `pg_trigger` / `pg_enum` / `pg_opclass` / `pg_roles` 视图 | plan63 | 0 命中 | `pks-datafusion/src/context/pg_catalog_ext.rs` | **DIRTY（同事 WIP）** |
| B | `justify_interval` / `justify_days` / `justify_hours` UDF | plan64 | 0 命中 | 需 parser/SqlToRel（`router/route.rs`） | **DIRTY（同事 WIP）** |
| C | 语料预处理块内 dollar-quote 段剥除（`is_dollar_quote_corpse` 思路） | plan63 | **已落地**（见 §7.1；计划文档"DIRTY/未做"注记过期，落点实为 `tests/slt_corpus_runner.rs` 非 `procedural.rs`） | `tests/slt_corpus_runner.rs:2186-2216`（`is_dollar_quote_corpse`/`strip_dollar_quote_corpse`）+ 调用点 2679-2715 | 已提交（CLEAN） |
| D | `create.slt` root-cause：跨文件 catalog 泄漏 | plan61 | 独立议题 | 调查型（读 only） | 安全 |
| E | F9③ 读读 journal 串行一致性 | plan61 | 阻塞于同事 journal WIP 脏面 | journal 模块 | 阻塞 |
| F | asctime **PST 缩写形态**渲染（基础 asctime 已落地，PST 形态待核） | plan64 | 待核（timezone.rs CLEAN） | `pks-common/.../timezone.rs` | CLEAN |

## 2. 冲突评估

- **A / B** 落点均为同事当前**脏文件**（route.rs / pg_catalog_ext.rs）。
  硬动手 = 与同事 WIP 同文件同区域碰撞，违反"不夹带同事 WIP / 不制造不可审查回归"铁律。
  → 列为 **Phase 1**，须等同事退出对应 WIP 后再实施。
- **C** 经 2026-10-23 22:13 复核为**假未做**（同 §0 过期残余）：`is_dollar_quote_corpse`/`strip_dollar_quote_corpse` 已于 plan63 批 E-2（2026-10-12）落入 `tests/slt_corpus_runner.rs:2186-2216` 并接入语料路径（2679-2715，ledger 计数）。落点非 `procedural.rs`、状态已提交 CLEAN。故 C 已从 Phase 1 移除。
- **D** 为独立调查议题，读 only 可推进，无碰撞风险。
- **E** 阻塞于同事 journal WIP 脏面，纯等。
- **F** 落点在 CLEAN 文件，可独立核验后补（若确缺）。

## 3. 分阶段执行序

### Phase 0（本窗口安全动手，不碰同事脏面）
1. **D**：调查 `create.slt` 跨文件 catalog 泄漏根因，产出根因报告（独立、读 only）。
2. **F**：在 CLEAN 的 `timezone.rs` 核验 PST 缩写形态是否真缺；若确缺且改动面干净，直接补实现 + 单测。
3. 为 **A / B / C** 准备设计稿与**独立探针测试**（置于新文件，不碰脏面），供同事退出 WIP 后即装即合。

### Phase 1（同事 WIP 退出后）
4. **A**：pg_catalog 视图族补 `pg_indexes`/`pg_amop`/`pg_trigger`/`pg_enum`/`pg_opclass`/`pg_roles`。
5. **B**：justify_* UDF 经 SqlToRel 接线。
6. **C**：~~语料预处理块内 dollar-quote 段剥除~~ — 已勘误为已落地（见 §7.1），非 Phase 1 项。

## 4. 源计划处置（登记册）

plan53 / 53§2.3 / 60 / 61 / 62 / 63 / 64 核心已 HEAD 实证落地，其过期残余项 consolidate 至本 plan；
登记册对应行标 `done` 并注记"残余→plan69"。plan65/66 按用户指示维持 `in-progress`。

## 5. 证据链

- 8 个原登记 hash（`af0957d80` / `0ae97a965` / `0e5326f8b` / `b34e7abd2` / `0a1af2126` / `7d3b23376` / `0dde234cc` / `5bfc500ee`）全部 `git cat-file -e` 通过且 `git merge-base --is-ancestor` 确认可达 HEAD。
- 各"真未做"项 HEAD grep 0 命中（见 §1 表）。
- 脏文件判定以 `git diff HEAD` 非空为准（修正 `git status` 退出码恒 0 的误判）。

## 6. Phase 0 交付物（2026-10-23）

### 6.1 D — create.slt 跨文件 catalog 泄漏根因报告

**结论先行**：create.slt 本身**不是**确定性死循环（单文件 1.26s 干净跑完、648 语句全过；@all 上下文挂死是张冠李戴，见 `sql-compat-longtail-registry-20261008.md` §五.1）。真实触发点 = `CREATE TABLE ... LIKE` 类语句 + 跨文件 catalog 状态累积；非确定性（三跑两过一挂、插桩即消失）指向**共享引擎/目录路径的锁竞争/持锁竞态**，非语法层死循环。

**机制（据当前代码实证，修正 2026-10-08 旧论）**：
- 旧论"runner 是 current_thread tokio，timeout 永不触发"**已失效**：当前 runner 为 `HardKillPool` 常驻 OS 线程池，每 worker 持独立 multi-thread runtime（2 worker），看门狗 `tokio::time::timeout` 跑在**外层独立 runtime**（`tests/slt_corpus_runner.rs:3441-3472`，BATCH-81/BATCH-86 改革 2026-10-15/17）。故 60s 超时**会触发**并遗弃挂死文件——旧"永久挂死全跑批"是改革前行为。
- **真正泄漏点（catalog 幂等守卫）**：`PksSessionContext::register_all`（`crates/pks-datafusion/src/context/session.rs:21`）带 `table_exist` 幂等守卫——"catalog 已有同表名则跳过重注册"（`session.rs:155` 注释"幂等守卫：catalog 已有同表名则跳过"）；`pg_catalog_ext.rs:85` 亦记"register_all 的 table_exist 守卫只跳过"。默认每文件 `PksSltDb::new()`（`slt_corpus_runner.rs:2595`）若**未真正重建 SessionContext 目录**，则文件 N 建好的 `t1/t2/t3` provider 残留进文件 N+1 的 catalog。此与 `foreign_table_routing_tests.rs:237` 注释"stale PksTableProvider 未摘除，同名 CREATE 后 register_all 的 table_exist 幂等守卫会跳过重注册"**完全吻合——即跨文件 catalog 泄漏的确证机制**。
- **挂死触发链**：文件 N+1 的 `CREATE TABLE ... LIKE t2` / 重 CREATE `t1` 解析到残留目录 → stale provider 不一致 → 在 `schema_lock` 等同步原语上争执 → 锁竞争挂死。改革前无超时=永久挂；改革后=60s 遗弃该文件。无论哪种，后果都是 **@all 跑批完整性被破坏**（文件被静默遗弃/跳过，台账不完整）——正是 plan61 §六.3 挂账的"阻塞全量跑批完整性"。

**当前处置**：`SLT_SKIP_FILES` 维持跳过 create.slt / create-big_myisam.slt / join_nested 三文件（防跑批被打断）。根因仍属独立议题（非 create.slt 语义问题）。

**未决 / 下一步（Phase 1 或独立题）**：
1. 确认 `PksSltDb::new()` 是否真重建 SessionContext 目录；若复用，则每文件入口须显式 DROP/重建目录或摘除 stale provider（根治跨文件泄漏）。
2. `schema_lock` 持锁方栈级证据（`SLT_LOCK_DIAG=1` 已在 create_table 锁等待前哨布点，仍待栈迹）。
3. 根治后撤 `SLT_SKIP_FILES` 三文件，复跑 @all 验完整性。

### 6.2 F — asctime PST 缩写形态核验结论

**结论：已落地，非缺口（HEAD grep 0 命中时的"待核"是过期判定）。**
- `format_timestamptz_asctime`（`timezone.rs:286`）输出 `asctime + " " + abbr`，`abbr` 取 `to_local` 缩写。
- `PST8PDT` 冬季 → `abbr="PST"`（`pst_has_dst` 测试，`timezone.rs:371`）；固定偏移 `PST` 经 `pg_abbreviation` 表（`timezone.rs:125`）亦得 `abbr="PST"`。
- **实测实证（本窗口 `cargo test -p pks-common --lib timezone`，6 passed）**：`asctime_formats` 断言 `"Wed Dec 26 12:05:06 2001 PST"` 通过。
- 故 F 无需补实现；与 §0 已勘误的"过期残余"同理，仅文档待核标记滞后。

### 6.3 Phase 0 收口状态
- D：根因报告已交付（§6.1），真修复属 Phase 1 / 独立题。
- F：核验完成，确为已落地（无代码改动）。
- C：勘误为已落地（§7.1），非未做。
- A / B：仍落同事脏文件（Phase 1，见 §7）；E：阻塞于同事 journal WIP。

## 7. Phase 1 复核与同事 WIP 处置（2026-10-23 22:13）

用户指令"看他们是否还在改动，是否完成；长久没改动就可以改"。本窗口复核结果如下。

### 7.1 C 已落地（假未做，关闭）
- `grep is_dollar_quote_corpse` → `tests/slt_corpus_runner.rs:2186/2191/2196` + 调用 2679-2715（plan63 批 E-2，2026-10-12）。
- 功能完整、已接入语料路径（ledger 计数 `dollar_quote_corpse_stripped`/`skip_dollar_quote_corpse`），落点非 `procedural.rs`、文件已提交 CLEAN。
- 结论：C 同 §0 过期残余，关闭，无代码改动。

### 7.2 A / B / E 仍阻塞于同事未提交 WIP（实测证据）
对 A/B 落点文件做"工作树 vs HEAD（忽略 EOL）/ vs 其最后触及 commit"三方比对：

| 文件 | 工作树 vs HEAD（忽略EOL） | 工作树 vs 最后commit | 最后commit | 工作树 mtime | 同事最近活动 |
|---|---|---|---|---|---|
| `context/pg_catalog_ext.rs` (A) | 60/2 真改动 | 60/2（=同上） | `7e8f67e34`（10-21） | 2026-10-23 18:54 | HEAD 已前进至 `734091eac`（22:13，同事活跃提交，但**未触及本文件**） |
| `router/route.rs` (B) | 961/59 真改动 | 961/59（=同上） | `8394223dc`（10-22） | 2026-10-23 18:54 | 同上 |
| `router/procedural.rs` (C 旧判) | **空（纯 CRLF 噪声）** | 空 | `9bc0883af` | 18:54 | — |

- 两文件"工作树 vs HEAD" == "工作树 vs 最后commit"，说明**工作树在该文件上领先于已提交态 = 含同事未提交 WIP**，且自 18:54 写入后**未被再改**（idle ~3.5h）；同事 22:13 的提交落在其它文件（slt-runner/jsonb_set/plan68/sequence 等），**未触碰 A/B 落点**。
- 同事 WIP 内容（与本项目标无关、落在同文件不同区域）：
  - `pg_catalog_ext.rs`：实现 `pg_sequences` 目录视图（改 `register_pg_catalog`/`build_table` 签名加 `sequences` 形参）——属序列批，非本项目标 `pg_indexes`/`pg_amop`。
  - `route.rs`：KNN post-filter + `try_alter_sequence`/`normalize_sequence_ident` 等——属 KNN/序列批，非本项目标 `justify_*` UDF。
- **E**：F9③ journal 串行一致性，仍阻塞于同事 journal 模块 WIP（本窗口未变）。

### 7.3 处置结论（用户拍板：preserve-extend）
- **C/D/F 已全交付**（见 §6/§7.1）。
- 用户指令"长久没改动就可以改"：A/B 落点 idle 3.5h，但含同事未提交 WIP；用户拍板走 **preserve-extend**（基于工作树改写，保留同事 WIP + 叠加 plan69 实现），并以 `cargo check` 验证可编译后提交。
- **A/B 已交付**（见 §7.4）。E（F9③ journal 串行一致性）仍阻塞于同事 journal 模块 WIP，不在本窗口范围。

### 7.4 A/B 已交付（preserve-extend，2026-10-23）
**A — pg_catalog 视图族**（`pg_catalog_ext.rs`，保留同事 `pg_sequences` WIP 一并带入）：
- `PG_CATALOG_TABLES` 增 `pg_indexes`/`pg_amop`/`pg_opclass`/`pg_trigger`/`pg_enum`/`pg_roles`。
- `build_table` 增 6 个 arm，均按 PG 列集返回**诚实空表**（0 行，正确 schema）——与既有 `pg_operator`/`pg_cast` 空表族同口径（引擎无对应目录面，保 join/计数断言不炸，不伪绿）。

**B — justify_* 区间归一化 UDF**（`pg_time_fns.rs` 新增 + `external.rs` 注册，紧邻 `pg_sleep`/`date_subtract`）：
- `justify_interval_udf` / `justify_days_udf` / `justify_hours_udf`（interval → interval）。
- 语义：`justify_hours` 仅 24h→day；`justify_days`/`justify_interval` 再按 30 天/月 折 days→months（PG 口径）。
- 入参接受 Arrow `IntervalMonthDayNano` 或文本，出参归一化 `IntervalMonthDayNano`。

**验证**：`CARGO_TARGET_DIR=/f/datachain/pks-iso-target cargo check -p pks-datafusion --features sql-compat` → **Finished，仅既有 dead-code 警告，无错误**（确认同事 WIP 半自洽、A/B 叠加可编译）。提交方式：私有 index plumbing（hash-object 工作树现状），仅含本窗口 3 代码文件 + 本文档，零夹带其它同事文件。

### 7.5 A/B 运行时坐实 + B 两处语义修正（2026-10-23 23:20）

§7.4 的 B 仅 `cargo check` 通过；本轮按语料 `corpus/pg-regress-slt/interval.slt:396-418` 七条实证做运行时钉定，发现并修正两处语义偏差（均属"编译过但行为错"类，正是运行时验证的价值所在）：

1. **溢出静默钳位 → 报错**：旧实现 months/days 超 i32 时 clamp 到边界（输出错误值）。PG 对 `justify_hours('2147483647 days 24 hrs')` / `justify_days('2147483647 months 30 days')` 原样报 `ERROR: interval out of range`（语料 `statement error` 实证）。修正：归一化后做 i32 范围检查，超限 → `Execution("interval out of range")`。**顺序要点**：范围检查在 days→months 折叠**之后**——`justify_interval('2147483647 days 24 hrs')` 折叠成 `71582788 mons + 8 days` 后仍在 i32 内，PG 正常返回（语料 query 实证），不能误报。
2. **justify_interval 符号借位调整**：PG 文档口径 = justify_days + justify_hours + **"additional sign adjustments"**。混合符号字段沿 月→日(30)→时间(24h) 链借位成同号：`justify_interval('1 month -1 hour')` → `29 days 23 hours`（语料:405 实证）。旧实现无此步、输出 `1 month -1 hour`（错）。justify_interval 与 justify_days **不等价**（文件头注释已同步勘误）。

**运行时验证（全绿）**：
- 单测：`cargo test -p pks-sql-compat --features sql-compat --lib pg_time_fns` → **10 passed**——语料七条（4 query 值 + 2 overflow error + 符号借位 + 负向溢出折叠）+ 文本入参（`parse_pg_interval_text`）+ 错误路径（参数量/类型/坏文本）+ 负数 C 截断对称（`-25h` → `-1 day -1 hour`）。
- e2e（新文件 `crates/pks-datafusion/tests/plan69_pg_catalog_views_tests.rs`）：六视图 `SELECT *` 恒 0 行 + `count(*)` 恒 0（诚实空表）；`(VALUES(1)) LEFT JOIN pg_indexes` 左行存活不炸（设计目的实证——pg_class 是用户表目录、空内存库恒 0 行，故左侧用 VALUES 保底）；justify_* 全链路冒烟（router 注册→interval 字面量解析→UDF 调用成功，overflow 用例端到端传播 `out of range` 错误而非静默值）。
- 语料对拍（`SLT_FILES=interval.slt`，**ledger 数字为准**）：queries 124 = pass 53 + mismatch 13 + exec_err 58；stmts 194/181。
  - **5 条 justify `statement error` 用例全过**——out-of-range 正确传播（旧实现会静默钳值成错误结果）。
  - 7 条 justify query 全 mismatch，但**均为渲染层**：ledger 实证 `expected [@ 6 mons 5 days 4 hours 3 mins 2 secs] got [6 mons 5 days 04:03:02]`——三元组一致，差在 IntervalStyle 渲染；L415/L431 甚至只差转换器 `@ ` 标记前缀、值完全一致。
  - **零回归**：同文件 11 条 result_mismatch 中另 4 条（L83/88 错误信息缺 SQLSTATE 后缀、L672 `interval '1.234' second` 小数秒截断、L846 普通 interval 字面量 verbose 风格）均为既有缺口、早于本次改动。
- 全量回归：`cargo test -p pks-sql-compat --features sql-compat --lib` → **639 passed / 6 failed**；基线实证（临时还原本次改动重跑）同样 6 failed / 629 passed ⇒ 6 失败全在**同事未提交 WIP 区**（jsonb_functions/parser/translator/type_map，约 50 文件在途），本次改动零回归、+10 新测试全过。
- **plan65 S1 缺口精确化**（本轮语料实证收敛，供 S1 直接取用）：interval 渲染需补三样——① verbose 时间格式 `4 hours 3 mins 2 secs`（现输出 `04:03:02`）；② 负区间 `ago` 后缀风格（现为 `-x -y -z` 减号形态）；③ `@ ` 转换器标记处理（L415/L431 值已对、只差标记，最快可摘）。L672 小数秒截断是独立既有渲染精度 bug，不属 justify。

> 注：years 是**渲染概念**（PG postgres_verbose 把 months/12 显示为 years）；Arrow 载体三元组 `(71582788 mons, 8 days, 0)` 即 PG 存储态，渲染形态归 plan65 S1 IntervalStyle 轨。
