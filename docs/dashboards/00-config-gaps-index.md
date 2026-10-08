# Dashboard 配置缺口清单（后端可配、前端缺失）

> **目的**：梳理 PKS-DB「后端支持配置/管理、但 dashboard 前端没有对应 UI」的功能，作为 dashboard 开发的规格输入。
> **一个功能一篇文档**，本文件是索引。
>
> **状态基线**：2026-08-21 复核（逐页面 grep 亲验关键特征）。初版判断依据见文末。
> **继任计划**：本清单的存量缺口已并入 [`docs/plans/plan26-dashboard-config-completion.md`](../plans/plan26-dashboard-config-completion.md)（含热切换分类学 A/B/C、apply_config 增量化、生效可视化等结构性工作），后续以 plan26 为准。

---

## 一、初版五大缺口的实现状态（2026-08-21 复核）

| 初版优先级 | 功能 | 状态 | 复核依据（亲验） |
|:---:|:---|:---|:---|
| 🔴 P0 | **集群配置与管理**（01） | ✅ **已实现** | `Cluster.tsx` 三 Tab（拓扑/集群配置/运维操作），replication_factor/auto_split/cdc_enabled 等 18 处命中 |
| 🔴 P0 | **冷层/对象存储配置**（02） | ✅ **已实现**（留一个断点） | `StorageTier.tsx` cold_tier/object_store 等 49 处命中；但页面调用的 `GET /api/storage/stats`·`POST /api/storage/test` 后端 handler 已写未路由（404）→ plan26 阶段 0.2 |
| 🟠 P1 | **安全策略配置**（03） | ✅ **已实现**（留两个断点） | `Crypto.tsx` 安全策略 Tab，tls_min_version/actuate_whitelist/key_zeroize 命中；但 `PUT /api/crypto/sign`·`GET /api/crypto/env` 后端零路由（404）→ plan26 阶段 0.3/0.4 |
| 🟠 P1 | **迁移调度控制增强**（04） | ⚠️ **部分实现，仍为真缺口** | `MigrationSchedules.tsx` 的 enabled 仅展示（:207 徽标），无启停开关、无手动触发、无编辑（setScheduleEnabled/scheduleTrigger 零命中）；后端 trigger 端点已注册未用（`migration_scheduler.rs:279` 支持按 rule_id 立即触发） |
| 🟠 P1 | **外部数据源管理增强**（05） | ✅ **已实现** | `ExternalSources.tsx` 测试连接/编辑/注销/本地化/联邦查询 25 处命中 |

01/02/03/05 四篇详细文档保留作历史参考；04 篇仍是有效规格输入。

---

## 二、2026-08-21 盘点新增缺口（→ 已并入 plan26）

配置面全量盘点（后端四层：pks.toml 12 段 > env 覆盖 > Admin API > builder）发现四类新问题：

| 类别 | 性质 | 代表 | 状态（2026-08-22） |
|:---|:---|:---|:---|
| A. 前后端断点 | bug 级：前端调用 404 | `PUT /api/crypto/sign`、`GET /api/crypto/env`、`/api/storage/stats\|test` | ✅ 已修复（plan26 阶段 0.2/0.3/0.4） |
| B. 假热切换 | bug 级：能保存不生效 | `apply_config`（`crates/pks-engine/src/builder/builder_config.rs`）只消费 bitcask 5 项；hnsw/bm25/semantic_cache/learning/security 段只打 warn | ✅ 已清零（plan26 阶段 1.2 增量 diff + 阶段 2 A 类接线 / C 类明确拒绝 / unwired 提示） |
| C. 无入口配置域 | 功能缺失 | 限流/监控/WAL 攒批窗口/分层阈值/RLS 运行时切换/会话策略/hook 挂载视图/审计保留期 | ✅ 已补齐（plan26 阶段 3.1-3.9） |
| D. 结构性缺陷 | 地基问题 | apply_config 命令式早退无原子性；dashboard dist 无嵌入载体（仅 dev 代理可用）；配置层级遮蔽无可视化 | ✅ 已修复（plan26 阶段 0.1 嵌入 + 1.2 + 3.1/3.2） |

另：`Spatial.tsx`（163 行）未注册路由，为死页面，plan26 阶段 4 处理。

---

## 三、轻量增强项状态（初版 P2 遗留 → 2026-08-22 plan26 阶段 4 复核）

| 项 | 状态（2026-08-22） |
|:---|:---|
| 审计开关（AuditLog.tsx 顶部 toggle） | ✅ 已实现（plan26 3.9，8dd61e60/7ea622d4）：状态卡 + retention 徽标 + 链校验三态；enabled 本身归 C 类（GC 线程构建期接线） |
| GPU 阈值补 scan_bytes/reduce | ✅ 已实现（plan26 4.1，3a996853）：setter 扩 2 参 + GET/PUT/回显透出，Gpu.tsx 动态渲染自动跟上 |
| Embedding 缓存/fallback 内联配置区 | ✅ 已实现（plan26 4.2，3d314712）：EmbedPlayground 折叠配置区（读 GET /api/config · 存 PUT /api/config，C 类标注重启生效；apply_config_diff 补 embed unwired 臂消除静默假热切换） |
| 服务端启动参数只读面板 | ✅ 已实现（plan26 4.3，90f99279）：GET /api/system/env（8 项 bool 化，不回传值）+ Settings 表格面板 |
| 前端校验镜像（validate() 同步） | ✅ 核验已存在：Config.tsx `validateConfig()` 六条规则与后端一一对应（region/rls/hnsw.m/k1/b/max_entries），零缺口 |
| feature 编译期门控灰显 | ✅ 核验 + 补强：Gpu.tsx 已消费 `feature_enabled`；Crypto 页 404 文案补"编译期决定"说明 |
| Spatial.tsx 死页面 | ✅ 已删除（无残留引用） |

---

## 四、开发顺序（现行）

以 [`docs/plans/plan26-dashboard-config-completion.md`](../plans/plan26-dashboard-config-completion.md) 为准：
轮 1 = 断点修复 + dashboard 嵌入载体 + apply_config 增量化地基；轮 2 = 假热切换清零（分类管控）；轮 3 = 生效可视化 + 新配置域；轮 4 = 轻量项 + 文档纠偏 + 快照回滚。
04 迁移调度启停/触发排在轮 3 之后的随带项（后端能力齐备，纯前端工作）。

---

## 附：初版判断依据（2026-08-09，历史存档）

- 后端配置面：`examples/pks.toml` + `crates/pks-config/src/subconfigs.rs` + `crates/pks-config/src/env_override.rs` + `crates/pks-mcp/src/http_helpers.rs` API 端点
- 前端现状：`dashboard/src/App.tsx` 路由 + `dashboard/src/pages/*.tsx` 逐页核验 + `dashboard/src/lib/api.ts`
