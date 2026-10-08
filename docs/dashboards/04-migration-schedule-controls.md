# 04 — 迁移调度控制增强（Dashboard 缺口）

> ⚠️ **仍为有效缺口（2026-08-21 复核确认）**：`MigrationSchedules.tsx` 的 enabled 仍仅为展示徽标（无启停开关/编辑/手动触发，grep 亲验零命中）；后端 `POST /api/migration/schedules/trigger` 已注册未用（`migration_scheduler.rs` 支持按 rule_id 立即触发，不受 enabled/cron 限制）。本篇继续作为有效规格输入，排期见 [plan26](../plans/plan26-dashboard-config-completion.md)。
>
> **优先级**：🟠 P1　|　**对应后端**：`crates/pks-mcp/src/admin` migration schedules API
> **前端现状（2026-08-09 初版）**：`MigrationSchedules.tsx` **无 enable/disable 开关、无编辑、无手动触发**。

---

## 1. 后端能力

迁移调度 API（已实现）：

| 端点 | file:line | 方法 | 功能 |
|:---|:---|:---|:---|
| `/api/migration/schedules` | `http.rs:837` | GET | 调度计划列表 |
| `/api/migration/schedules` | `http.rs:830` | POST | 创建调度计划 |
| `/api/migration/schedules` | `http.rs:844` | DELETE | 删除调度计划（`?rule_id=`）|

调度规则 DTO 含字段：`name` / `cron` / `source` / `format` / `target_table` / `write_mode` / `incremental` / `timestamp_field` / `max_retries` / `retry_backoff_secs` / `notify_url` / **`enabled`**。

> 后端 DTO **已支持 `enabled` 字段**，创建时可指定。

---

## 2. 前端现状

`MigrationSchedules.tsx` 现有功能：
- ✅ 新建规则（name/cron/source/format/target_table/write_mode/incremental/max_retries/retry_backoff_secs/notify_url）
- ✅ 规则列表（名称/cron/源→目标/写入模式/状态/增量/最后执行/删除）
- ✅ 概览卡片统计 enabled/disabled 数量
- ❌ **无 enable/disable 开关**（DTO 有 `enabled`，概览卡数了它，但 UI 无法切换）
- ❌ **无编辑已有规则**（只能删重建）
- ❌ **无「立即手动触发一次」按钮**

---

## 3. 缺口描述

1. **无法启停调度** — 概览卡统计了 enabled/disabled，但列表里无开关切换，规则建后无法暂停
2. **无法编辑规则** — 改 cron/源/目标只能删除重建（丢失 rule_id 和执行历史）
3. **无法即时触发** — 调度是 cron 定时，但有时需要「现在立刻跑一次」，无手动触发入口

---

## 4. 建议 UI 设计

在 `MigrationSchedules.tsx` 现有列表基础上**增强**，无需新建页面。

### 4.1 列表行操作列新增 3 个按钮

| 按钮 | 功能 | 实现 |
|:---|:---|:---|
| **启用/暂停** toggle | 切换 `enabled` | 需后端补 `PUT /api/migration/schedules`（见 §6）|
| **编辑** | 弹窗复用新建表单，预填现有值 → 保存更新 | 需后端补 `PUT /api/migration/schedules` |
| **立即执行** | 手动触发一次该规则 | 需后端补 `POST /api/migration/schedules/trigger` |

### 4.2 状态列改为 Toggle 开关

将列表「状态」列从纯文字改为 Switch 组件，直接切换 enabled/disabled，体验更直观。

### 4.3 编辑弹窗

复用现有新建表单（`name`/`cron`/`source`/...），改为「新建/编辑」双模式：编辑时预填当前规则值，提交调 `PUT`。

---

## 5. API 对接

```
// 现有
GET    /api/migration/schedules              → { schedules: [...] }
POST   /api/migration/schedules              ← { name, cron, source, ... }（创建）
DELETE /api/migration/schedules?rule_id=X    （删除）

// 需后端新增
PUT    /api/migration/schedules?rule_id=X    ← { enabled: false } 或 { name, cron, ... }（更新/启停）
POST   /api/migration/schedules/trigger      ← { rule_id: X }（立即触发一次）
```

---

## 6. 注意事项

- **需后端补 2 个端点**：
  - `PUT /api/migration/schedules`（更新规则字段 / 切 enabled）—— 当前只有 POST 创建 + DELETE 删除，**无更新端点**。这是主要后端工作量。
  - `POST /api/migration/schedules/trigger`（手动触发）—— 需确认 scheduler 是否支持「按 rule_id 立即执行一次」。
- **编辑 vs 删重建**：编辑保留 rule_id 和执行历史，删重建会丢历史——优先做编辑（PUT）。
- **启停 vs cron**：`enabled=false` 时 scheduler 跳过该规则，不删除——适合临时暂停场景。
- **`batch_size`/`parallelism` 等 perf 字段**：调度规则 DTO 是否含 perf 参数需确认（`PerformanceTuning` 存的是 localStorage，注入到请求体）——若调度执行不读 perf，需评估是否在规则级补 perf 字段。
