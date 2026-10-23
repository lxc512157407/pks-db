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
