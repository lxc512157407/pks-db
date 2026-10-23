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
| C | 语料预处理块内 dollar-quote 段剥除（`is_dollar_quote_corpse` 思路） | plan63 | 0 命中 | `pks-datafusion/src/router/procedural.rs` | **DIRTY（同事 WIP）** |
| D | `create.slt` root-cause：跨文件 catalog 泄漏 | plan61 | 独立议题 | 调查型（读 only） | 安全 |
| E | F9③ 读读 journal 串行一致性 | plan61 | 阻塞于同事 journal WIP 脏面 | journal 模块 | 阻塞 |
| F | asctime **PST 缩写形态**渲染（基础 asctime 已落地，PST 形态待核） | plan64 | 待核（timezone.rs CLEAN） | `pks-common/.../timezone.rs` | CLEAN |

## 2. 冲突评估

- **A / B / C** 落点均为同事当前**脏文件**（route.rs / pg_catalog_ext.rs / procedural.rs）。
  硬动手 = 与同事 WIP 同文件同区域碰撞，违反"不夹带同事 WIP / 不制造不可审查回归"铁律。
  → 列为 **Phase 1**，须等同事退出对应 WIP 后再实施。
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
6. **C**：语料预处理块内 dollar-quote 段剥除。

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
- A / B / C：仍落同事脏文件（Phase 1）；E：阻塞于同事 journal WIP。
