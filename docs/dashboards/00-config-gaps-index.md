# Dashboard 配置缺口清单（后端可配、前端缺失）

> **目的**：梳理 PKS-DB「后端支持配置/管理、但 dashboard 前端没有对应 UI」的功能，作为后续 dashboard 开发的规格输入。
> **一个功能一篇文档**，本文件是索引。每篇独立文档含：后端能力（`file:line`）→ 前端现状 → 缺口 → 建议 UI → API 对接。
>
> **判断依据（均已亲自源码核验）**：
> - 后端配置面：`examples/pks.toml` + `src/config/subconfigs.rs` + `src/config/env_override.rs` + `src/mcp/http.rs` API 端点
> - 前端现状：`dashboard/src/App.tsx` 31 条路由 + `dashboard/src/pages/*.tsx` 逐页核验 + `dashboard/src/lib/api.ts`
>
> **当前日期**：2026-08-09

---

## 现状：前端 Config.tsx 通用编辑器

`dashboard/src/pages/Config.tsx` 是一个**通用配置编辑器**：`GET /api/config` 返回完整 `PksConfig`（`serde_json::to_value(&cfg)`，全 11 个 section 都返回），它对每个 section 渲染表单。

`SECTION_META`（`Config.tsx:6-16`）只对 9 个 section 提供友好标题：

| 有友好标题 | **无友好标题（fallback 裸名渲染）** |
|:---|:---|
| bitcask / bm25 / embed / hnsw / learning / plugins / security / semantic_cache / version | **cluster / storage / audit** |

> ⚠️ 关键区分：`cluster`/`storage`/`audit` 三个 section 在 Config.tsx 里**技术上能编辑**（fallback 渲染），但嵌套结构（`cluster.nodes` 数组、`storage.object_store`）在通用 JSON 编辑器里极难操作，且无引导性 UI。下列缺口指的是**缺少专门的、面向场景的配置/管理页面**。

---

## 缺口总表（按优先级）

| 优先级 | 功能 | 后端能力 | 前端现状 | 缺口 | 详细文档 |
|:---:|:---|:---|:---|:---|:---|
| 🔴 P0 | **集群配置与管理** | `[cluster]` 全段（`cluster.rs:29-86`）+ 运行时 API（`GET /api/cluster`·nodes + `POST` scale/drain/backup/restore）| **完全无页面**（路由 0 条集群入口）| 分布式是五大形态之一，dashboard 零集群配置/拓扑/运维 UI | [01-cluster-management.md](01-cluster-management.md) |
| 🔴 P0 | **冷层/对象存储配置** | `[storage]`（`subconfigs.rs:364-381`）+ object_store（`:312-326`）+ rpc（`:349`）| 无专门 UI（Config.tsx fallback 嵌套难编辑）| 云原生第五形态核心，S3/OSS/MinIO 冷层下沉无引导配置 | [02-cold-tier-object-storage.md](02-cold-tier-object-storage.md) |
| 🟠 P1 | **安全策略配置** | `[security]`（`subconfigs.rs:210-217`）+ 加密凭据 ENV 7 个 + provider 选择 | `Crypto.tsx` **只读展示**（tls/零化不可配）| TLS 版本/密钥零化/加密 provider 切换无配置入口 | [03-security-policy.md](03-security-policy.md) |
| 🟠 P1 | **迁移调度控制增强** | DTO 有 `enabled` + API 支持 CRUD | `MigrationSchedules.tsx` **无 enable/disable 开关、无编辑、无手动触发** | 调度规则建后只能删重建，无法启停/编辑/即时触发 | [04-migration-schedule-controls.md](04-migration-schedule-controls.md) |
| 🟠 P1 | **外部数据源管理增强** | `POST /api/foreign/register`·unregister·localize·copy·query | `ExternalSources.tsx` 无编辑、无连接测试 | 已注册源只能注销重建，注册前无法验证连通性 | [05-external-source-management.md](05-external-source-management.md) |
| 🟡 P2 | 审计配置开关 | `[audit].enabled`（`subconfigs.rs:265`）| `AuditLog.tsx` 只读日志，无配置 | 审计开关只能在 TOML/Config.tsx 改 | （见下方轻量增强） |
| 🟡 P2 | GPU 阈值补全 | 9 个阈值（`gpu/thresholds.rs`），`PUT /api/gpu/thresholds` 暴露 7 个 | `Gpu.tsx` 已有 7 个，差 scan_bytes/reduce 2 个（ENV-only）| 2 个阈值无 API 暴露 → 前端无法配 | （见下方轻量增强） |
| 🟡 P2 | Embedding 缓存/fallback UI | `[embed.cache]`·`[embed.fallback]`（`presets.rs:375-395`）| `EmbedPlayground.tsx` 已提示去 Config | 缓存 capacity/ttl、降级策略无专门友好 UI | （见下方轻量增强） |
| 🟡 P2 | 服务端系统级设置 | 启动 ENV（PKS_DATA_DIR/HOST/CONFIG_PATH/API_KEY/CORS/MCP 白名单）| `Settings.tsx` **纯客户端**（仅 API Key + LLM）| 服务端监听/数据目录/日志/CORS 等无展示与配置 | （见下方轻量增强） |

---

## 轻量增强项（P2，不值得独立大文档）

以下缺口工作量小（多为加一个开关/补几个字段），建议在对应现有页面内快速完成：

### 审计开关 — `AuditLog.tsx` 顶部加 enable/disable toggle
- 后端：`[audit].enabled`（`subconfigs.rs:265`），经 `PUT /api/config` 可热切换。
- 前端：`AuditLog.tsx`（只读日志页）顶部加一个开关，切换后调 `PUT /api/config` 更新 `audit.enabled`。

### GPU 阈值补全 — `Gpu.tsx` + 后端 `PUT /api/gpu/thresholds` 补 2 字段
- 后端 `PUT /api/gpu/thresholds`（`http.rs:624`）当前只接受 7 个阈值（distance/bm25/scan/insert/sm2_verify/sm3_hash/sm9_verify）。
- 缺 `scan_bytes`（`thresholds.rs:31`，默认 40960）+ `reduce`（`:37`，默认 50000）—— 当前 ENV-only。
- 需要：后端 API 补这 2 字段 → 前端 `Gpu.tsx` 补 2 个输入框。

### Embedding 缓存/fallback — `EmbedPlayground.tsx` 内联配置区
- 后端：`[embed.cache]`（enabled/capacity/ttl_secs）+ `[embed.fallback]`（strategy/warn_user）。
- 前端：`EmbedPlayground.tsx` 页面已文字提示"请去 Config.tsx 的 embed.cache/fallback"。建议在该页面内联一个折叠配置区，避免用户跳页。

### 服务端系统级设置 — `Settings.tsx` 增只读展示
- 后端启动期 ENV：`PKS_DATA_DIR`/`PKS_SERVER_HOST`/`PKS_CONFIG_PATH`/`PKS_SERVER_API_KEY`/`PKS_SERVER_ALLOWED_ORIGINS`/`PKS_MCP_ALLOWED_OPS`（`main.rs` + `http.rs`）。
- 前端 `Settings.tsx` 当前是纯客户端设置（数据库 API Key + LLM 配置，存 localStorage）。
- 建议：`GET /api/info` 已返回部分服务信息，可增一个只读「服务端配置」面板展示这些启动参数（大部分不可热改，仅展示 + 提示修改方式）。

---

## 开发顺序建议

1. **P0 先行**：集群管理（01）+ 冷层配置（02）—— 分布式与云原生是项目两大核心形态，dashboard 目前零覆盖。
2. **P1 跟进**：安全策略（03）+ 迁移调度控制（04）+ 外部源管理（05）—— 功能补全，提升运维体验。
3. **P2 随带**：审计开关 / GPU 阈值 / Embedding 缓存 / 系统设置 —— 工作量小，在做相关页面时顺手补。

---

## 文档约定

每篇详细文档结构统一：
1. **后端能力** — 配置项清单（`file:line` + 默认值 + 来源 TOML/ENV/API）
2. **前端现状** — 现有页面/组件覆盖了什么
3. **缺口描述** — 具体缺什么 UI
4. **建议 UI 设计** — 页面布局 / 交互 / 字段
5. **API 对接** — 调用哪些端点、请求/响应结构
6. **注意事项** — feature 门控 / ENV 限制 / 不可热改项
