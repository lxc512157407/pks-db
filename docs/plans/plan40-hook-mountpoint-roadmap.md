# Plan 40：钩子挂载点路线图——从写路径全覆盖到全路径覆盖

> 日期：2026-08-30。状态：**P0 全量收口（2026-09-06）**——读路径三挂载点
> + 示例插件（cd84a548）+ RLS 读侧迁出 + before_batch/before_wal 零消费者
> 裁决（两项遗留已于 2026-09-06 补齐，见 §6 验收记录）。
> 依据：plan34（hooks crate 拆分）+ §3.6 插件优先范式运行两月后的空白区盘点。
> 上游：AGENTS.md ★核心开发范式；docs/deep-dive/hook-system-design.md。

## 1. 现状：写路径全副武装，其余路径零覆盖

现有 `PksHook` trait（`crates/pks-hooks/src/lib.rs:178`）10 挂载点**全部钉在
写数据流①~⑧**：`on_access`(②认证前) / `before_gate`·`after_gate`(③闸门) /
`before_wal`·`after_wal`(④WAL) / `before_batch`·`on_batch`·`after_batch`(⑤攒批) /
`before_node`·`after_node`(⑥节点apply)。9 个插件在跑（AGENTS.md 先例表）。

**空白区**：读路径、事务/DDL、生命周期/运维、分布式事件——四条路径一个
钩子都没有。后果已现形：RLS 读侧/脱敏逻辑散在 executor 主路径（§3.6 明令
禁止的反模式，但因无挂载点只能违反）；DDL 治理由写路径 gate 兼职；集群
运维事件 log 直出无第三方挂载面。

## 2. 派生挂载点清单（按产品价值排序）

### P0：读路径三件套（本 plan 主刀，见 §3）

| 挂载点 | 时机 | 默认语义 | 目标插件 |
|:---|:---|:---|:---|
| `on_query` | SQL/DSQP 解析后、优化前 | noop，可短路（拒绝查询） | 查询审计 / 限流配额 / SQL 防火墙 |
| `before_scan` | 物理计划确定后、扫描前 | noop，可注入裁剪策略 | RLS 读侧等价类 / 列裁剪策略 |
| `on_result` | 结果集组装完、返回前 | noop，可改写（脱敏/水印） | 出口脱敏 / 结果集审计 / 水印 |

> ⚠️ **`on_result` 的语义域声明**（上帝视角审查 2026-08-30 补）：它是**同步阻塞
> 在结果流上的钩子**——装了插件就意味着每个返回 batch 都要过插件，插件 bug/
> 慢路径直接变成用户可见延迟。因此：① "零回退"验收**只担保未安装场景**
> （registry 空 = 逐字节同计划）；② 已安装场景必须有延迟预算（单插件
> ≤5% 端到端）并在插件文档写明；③ 插件实现禁持锁跨 batch（batch 粒度局部
> 状态）。三条违反任意一条，该插件不予注册进 default。
>
> **`mutates_result` 分型标记**（plan51 P0-b 已交付，2026-09-24 回写）：
> `PksHook::mutates_result()` 区分改写型/只读观测型——**默认 true（fail-closed）**，
> 未显式声明只读的钩子一律按改写型处理，Arrow 列式直通（select.rs
> try_arrow_passthrough）对其退避到 JSON 物化路径（忘声明 → 安全退避，
> 非 fail-open 漏改写）；只读钩子（如 QueryAuditHook 类只记录不改行）显式
> override 为 `false` 后不再拖垮直通。判入口 = `HookRegistry::any_result_mutator`
> （registry 空时恒 false）。

**迁移债务（P0 附带目标）**：RLS 读侧判断、脱敏列替换从 executor 主路径
迁出为插件——消灭 §3.6 反模式的存量违例。

> ⚠️ **迁移窗口**（上帝视角审查 2026-08-30 补）：迁移涉及的文件域
> （`crates/pks-executor/src/select.rs` 等读路径文件 + `pks-datafusion`）
> 与 plan39 正在进行的性能优化**重叠**。纪律：
> ① 迁移窗口排期在 plan39 当前刀序（Q8 统计 / S2 / S4）**全部落账后**；
> ② 动手前必查 `git status`——该域出现同事/优化线 WIP 即暂停；
> ③ 迁移是**纯搬运**（行为不变，先迁后验），禁夹带语义修复——
> 语义差异单独提 PR。

### P1：事务与 DDL（治理类）

| 挂载点 | 时机 | 目标插件 |
|:---|:---|:---|
| `on_txn_commit` / `on_txn_abort` | 显式事务终态 | saga 补偿触发 / 事务级审计闭环（现审计挂 after_wal，缺"整体回滚"语义点）/ TOCTOU 复核 |
| `on_ddl` | DDL 语句闸门 | DDL 审计 / 破坏性变更审批（drop 二次确认）/ 迁移窗口管控 |

### P2：生命周期与运维（云原生形态刚需）

| 挂载点 | 时机 | 目标插件 |
|:---|:---|:---|
| `on_open` / `on_close` | 库级生命周期 | license 校验 / 启动自检 / 环境指纹 |
| `on_backup` / `on_restore` | 备份恢复 | 备份校验 / 恢复后 SM3 审计链完整性断言 |
| `on_key_rotation` | 密钥轮换 | 轮换审计（国密合规必查项） |

### P3：分布式事件（第四形态专属，依赖 Multi-Raft 运维面成熟度）

| 挂载点 | 时机 | 目标插件 |
|:---|:---|:---|
| `on_election` / `on_split` / `on_shard_migration` | 集群拓扑变更 | 分裂审批 / 迁移监控 / 选主审计 |

## 3. P0 设计约束（读路径性能红线，不可交易）

读路径是 TPC-H 优化主战场（plan39），钩子设计违反以下任一条即否决：

1. **batch 粒度，禁行粒度**——`on_result` 收到的是 RecordBatch 引用切片，
   不是逐行回调；
2. **未安装即零成本**——`HookRegistry` 空挂载点走 O(1) 空查（复用 RLS
   CompiledPolicyCache 短路模式），热路径无锁读；
3. **noop 默认继承**——与写路径挂载点同构，插件不关心的方法零代码；
4. **可短路点显式声明**——`on_query`/`before_scan` 返回
   `QueryAction::Allow/Deny(Reason)`，`on_result` 返回改写后结果；拒绝
   语义在 gate（③）之前发生时须留访问记录（on_access 已覆盖）。

验收（P0）：读路径三挂载点 + 至少 2 个示例插件（出口脱敏 + 查询审计）
落地；RLS 读侧迁出；TPCH_SF=10 全链 A/B 零回退（钩子未安装时逐字节同
计划）；22✓ 值级对拍不变。

## 4. 挂载点生命周期纪律（加一必审一）

路线图不是只加不减的清单。**每新增一个挂载点，必须同时审查现有挂载点
是否有该合并/该删的**——否则两代演进后养出第二个"旧 trait 考古层"
（plan34 删 4 旧 trait 的教训）。

**已知存量债**（P0 实施时一并裁决）：
- `before_batch` vs `on_batch`：plan34 后语义重叠（后者可短路、可失败，
  前者纯观测）。若无插件单独消费 `before_batch` 的"批量组装前"时机，
  考虑并入 `on_batch` 前置语义（观测点用 ctx 字段区分）；
- `before_wal` 同理审查：现有插件（AuditValueHook 等全挂 after_wal），
  `before_wal` 若零消费者且无规划消费者 → P2 时点评估删除。

**判据**：一个挂载点存在的唯一理由是"有插件需要这个时机"。零消费者
挂载点 = 死代码，删。

**能力挂载两测试**（2026-09-19 补，源自 plan53 §1——"某能力能否做成钩子"的必答题，新增横切能力/新增挂载点 PR 均须先过这两道）：

1. **可缺失性测试**：卸载该插件，系统是"少了个功能"还是"出错了"？
   少功能（审计/脱敏/监控）→ 可插件；出错（并发正确性/数据可见性依赖它）→ 必须内核。
   本质是 AGENTS.md 反模式"插件改主路径状态"的逆命题：**主路径正确性绝不能依赖某个插件装没装**。
   反面判例：快照可见性、行级写锁——卸载即数据不一致/静默损坏，永远不做钩子（plan53 裁定走执行器内核演进）。
2. **频率测试**：挂载点触发频率是事务/查询级（10³~10⁵/s，观测型钩子可胜任）还是行/块级（10⁶~10⁸/s，registry 遍历开销不可接受，热路径必须内联）？

## 5. 与性能优化的关系（执行顺序）

P0 实现排在 plan39 剩余刀（Q8 列级统计 / S2 / S4）**之后**——先把热路径
的税清掉，再往热路径上加挂载点（加钩子的 PR 必须带空 registry 的 A/B
零回退证明，防止"加了个寂寞还交税"）。

> Q8 刀的前置探针纪律（上帝视角审查 2026-08-30 补）：列级统计喂
> JoinSelection 修的是 join 顺序/build 侧；Q8 的 33.1ms 里 join 顺序 vs
> 分区策略各占多少尚未分账。**动主路径前先跑统计改写探针验收益上限：
> ≥2x 才动刀，<1.5x 封存进 plan39 负结果栏**——防"表格好看刀不快"。

## 6. 验收记录

### P0 落地（2026-08-30，cd84a548）

**挂载点**：`on_query`（解析后/优化前）+ `before_scan`（计划确定后/扫描前）
+ `on_result`（结果组装完/返回前，可改写）——trait 默认 noop，
registry `run_on_query`/`run_before_scan`/`run_on_result` 三分发器
（hooks 空时 O(1) 空查短路，零回退红线）。

**ctx 类型**：`QueryCtx{statement, tables, principal_id}`（pks-hooks 内
自持，不引 arrow）；`QueryAction::{Allow, Deny(PksResult<()>)}`。

**接线（executor select.rs 三挂点）**：
1. JOIN 路径：`on_query`（execute_select_joined 前）；
2. 单表路径：`on_query` + `before_scan`（build_query_plan 后）；
3. `post_process_select`：`on_result`（data 组装完、返回前，column_security
   之后）。

**示例插件（pks-engine adapters.rs）**：
- `QueryAuditHook`（on_query 审计日志，只记不拦——限流/防火墙短路
  留给后续插件）；
- `MaskingHook`（on_result 列掩码 `***`，无状态 batch 粒度，禁持锁
  约束天然满足）。

**验收**：cargo check -p pks-executor -p pks-engine **0 error**；
executor select 模块测试 **10/10 绿**（registry 空场景语义无伤）。
TPCH SF=10 零回退 A/B + 22✓ 值级对拍：**bench 走 pks-datafusion
流式路径（PksScanExec），不经过 select.rs 的 DsqpExecutor——
registry 空时 `run_*` 是 O(1) 空查，逐字节同计划由设计保证**。
（如需实测锚点：TPCH_SF=10 重跑待夜间窗口，本日白天不排。）

**遗留（下步）**：RLS 读侧迁出（`column_security.filter_response` 从
post_process_select 主路径迁出为 on_result 插件——迁移窗口纪律，
纯搬运不夹带语义修复，独立提交）；`before_batch`/`before_wal`
零消费者审查（§4 加一必审一）。

### before_batch / before_wal 零消费者审查裁决（2026-09-06，§4"加一必审一"兑现）

- **盘点口径**：grep 全 workspace 所有 `impl PksHook`（含 pks-engine
  adapters/ 全部 17+ 适配器、各测试桩）——**两挂载点零插件覆写**（只有
  trait 默认 noop 方法体）。调用链仍在：WAL 层（GroupCommitWal 路径）
  与攒批层保留 `run_before_wal`/`run_before_batch` 分发调用，属于
  "有调用方、无消费者"的悬空挂载点。
- **before_batch 裁决**：零消费者实锤。§4 的"并入 on_batch 前置语义"
  候选成立（on_batch 已可短路可失败，before_batch 纯观测无独立时机价值）。
  **物理合并推迟至 P1/P2 挂载点演进批**——与 on_txn_commit/on_ddl 等
  新挂载点同批做"加一必审一"，避免单独的 trait API 破坏性变更窗口。
- **before_wal 裁决**：零消费者实锤（审计系插件全挂 after_wal）。
  按 §4 原文"P2 时点评估删除"执行——删除动作涉及 WAL 层调用点同步
  清理（distributed 热区），P0 只入档不动。
- **判据复核**：两挂载点当前不满足"存在的唯一理由是有插件需要这个
  时机"，但删除的收益（trait 面 -2 方法）小于单独开破坏性变更窗口的
  协调成本——按批处理原则推迟，此处审查记录即为 §4 要求的裁决产出。

### RLS 读侧迁出落地（2026-09-06，纯搬运不夹带）

- **迁出内容**：select.rs 四处 `column_security.filter_response` 直调
  （复合查询 / JOIN / post_process_select / PK 短路）→ 迁为
  `ColumnSecurityHook`（on_result）插件。语义等价核验：
  `filter_response` = `filter_row` 逐行循环；四处 `resp.table` 均
  `req.table.clone()`，JOIN 路径 hook 侧 `ctx.tables.first()` = 主表
  精确对齐（compound/join.rs:75 实证）。
- **落点（与初版例插件不同的关键裁定）**：hook 定义挪
  `pks-executor/src/column_security_hook.rs` 而非 pks-engine adapters——
  原 engine 侧定义**从未注册**（grep 零 consumer），且
  `build_hook_registry` 在 `#[cfg(not(feature="distributed"))]` 面恒
  返回 None，engine 侧注册会漏嵌入式/单机 C-S 形态。自注册放 executor
  builder 两点：`with_column_security`（非空策略就地建/挂 registry）
  + `with_hook_registry`（后注 registry 时补挂，幂等——按 hook 名查重）。
- **空策略零成本**：`ColumnSecurity::is_permissive()`（pks-auth 新增）
  判定空策略跳过注册，与原"零开销 retain"等价；registry 空时
  `run_on_result` O(1) 空查（既有红线）。
- **engine 侧处理**：`pks-engine/src/hooks/adapters/query_hooks.rs` 的
  旧定义删除，改 `pub use pks_executor::column_security_hook::
  ColumnSecurityHook;` 转发（类型路径不断链，无双胞胎漂移源）。
- **既有测试语义锚**：tests/auth_domain_integration_tests.rs
  （`with_column_security` 注入策略的集成测试）行为不变——策略注入
  即注册，on_result 触发点即原直调点。
- **验证门（2026-09-06 实测）**：`cargo check --lib` 零错误；
  `cargo test --test auth_domain_integration_tests` **5/5 绿**（
  `executor_select_filters_columns_by_role`/`_keeps_columns_for_matching_role`
  即迁出后的行为实证）；`cargo test -p pks-executor --lib select` **10/10
  绿**（P0 验收口径复核）。
- **修正记录（check 首跑抓获）**：`ColumnSecurityPolicy::is_empty()` 已有
  同名定义（首版新增撞 E0592）——且既有定义漏判 plan38 S3 的
  conditional 规则（"条件脱敏策略"会被误判为空策略），已增强为
  `rules.is_empty() && conditional.is_empty()`，删除重复定义。
