# 05 — 外部数据源管理增强（Dashboard 缺口）

> ✅ **已实现（2026-08-21 复核关闭）**：`ExternalSources.tsx` 已落地（注册/测试连接/编辑/注销/本地化/联邦查询）。本文转为历史规格参考。
>
> **优先级**：🟠 P1　|　**对应后端**：`crates/pks-mcp/src/admin` foreign table API
> **前端现状（2026-08-09 初版）**：`ExternalSources.tsx` 无编辑、无连接测试。

---

## 1. 后端能力

外部表 API（已实现）：

| 端点 | file:line | 方法 | 功能 |
|:---|:---|:---|:---|
| `/api/foreign/stats` | `http.rs:932` | GET | 外表统计 |
| `/api/foreign/register` | `http.rs:940` | POST | 注册外表 |
| `/api/foreign/unregister` | `http.rs:950` | POST | 注销外表 |
| `/api/foreign/localize` | `http.rs:902` | POST | 外表本地化 |
| `/api/foreign/copy` | `http.rs:912` | POST | 外表复制 |
| `/api/foreign/query` | `http.rs:922` | POST | 联邦查询 |

注册类型：`csv` / `parquet` / `json` / `postgres` / `mysql` / `sqlite` / `generic`。

---

## 2. 前端现状

`ExternalSources.tsx` 现有功能：
- ✅ 注册表单（source_id / 类型 / 文件路径 或 连接串+schema+表名）
- ✅ 本地化（外部表名 + WHERE 条件）
- ✅ 联邦查询（SQL + 结果表）
- ✅ 列表（表名/源/状态/进度/最后查询/注销）
- ❌ **注册后无法编辑**（只能注销重建）
- ❌ **无连接测试按钮**（注册前无法验证连通性，注册了才发现连不上）

---

## 3. 缺口描述

1. **无法编辑已注册源** — 连接串/表名/凭据变更只能注销重建，重建会丢失本地化状态和元数据
2. **无连接测试** — 注册 DB 类源时（postgres/mysql/sqlite），无法在保存前验证连接是否可达、凭据是否正确
3. **凭据管理薄弱** — 连接串含明文凭据，无脱敏展示

---

## 4. 建议 UI 设计

在 `ExternalSources.tsx` 现有基础上**增强**。

### 4.1 注册表单新增「测试连接」按钮

- 填完类型 + 连接信息后，点「测试连接」→ 后端尝试验证可达性
- 成功显示 ✓ + 连接信息（版本/表数），失败显示具体错误
- 需后端新增 `POST /api/foreign/test`（见 §6）

### 4.2 列表行新增「编辑」按钮

- 点编辑 → 弹窗复用注册表单，预填当前源配置
- 保存 → 更新源配置（保留 source_id 和本地化状态）
- 需后端新增 `PUT /api/foreign/register`（见 §6）

### 4.3 凭据脱敏

- 列表中 DB 类源的连接串只显示 `postgres://user:***@host:port`，点击可展开查看完整（或仅管理员可见）

---

## 5. API 对接

```
// 现有
GET  /api/foreign/stats       → { tables: [...], count, localized, federated }
POST /api/foreign/register    ← { source_id, type, path|conn_str, schema, table }（注册）
POST /api/foreign/unregister  ← { source_id }（注销）
POST /api/foreign/localize    ← { table, where_clause }
POST /api/foreign/copy        ← { ... }
POST /api/foreign/query       ← { sql }

// 需后端新增
POST /api/foreign/test        ← { type, conn_str, schema, table } → { ok: bool, error?: string, detail?: {...} }
PUT  /api/foreign/register    ← { source_id, ...更新字段 }（编辑，保留 id）
```

---

## 6. 注意事项

- **需后端补 2 个端点**：
  - `POST /api/foreign/test`（连接测试）—— 尝试连接 + list 表/schema，不持久化。需注意超时设置（外部 DB 连不上要快速失败）。
  - `PUT /api/foreign/register`（更新源）—— 当前只有 POST 注册 + 注销，无更新。
- **DB 类源 feature 门控**：postgres/mysql/sqlite 连接依赖 `datafusion-integration` feature（`datafusion-table-providers`），关 feature 时 DB 类源不可用——UI 需探测并提示。
- **连接串凭据安全**：`__foreign_tables` 元数据持久化连接串，含明文密码——测试连接和编辑时不应在日志/响应中回显完整连接串。
- **编辑 vs 注销重建**：编辑保留 source_id 和本地化状态；注销重建会丢失已本地化数据关系——优先做编辑（PUT）。
- **连接测试超时**：外部 DB 可能不可达，测试需设短超时（如 5s），避免 UI 卡死。
