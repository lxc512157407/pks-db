基于你的项目结构（Rust 后端 + HTTP API + 嵌入式定位）和需求（通过 Dashboard 可视化配置），我设计一个 **轻量级、可嵌入、配置优先的 Dashboard**。

---

## 📊 Dashboard 功能定位

| 类别 | 核心功能 | 优先级 |
|------|----------|--------|
| **配置管理** | 查看/修改服务器配置，动态生效 | P0 |
| **表管理** | 创建、删除、查看表结构 | P0 |
| **数据浏览** | 查看表数据，简单过滤/分页 | P0 |
| **集群状态** | 节点列表、角色、健康状态（分布式） | P1 |
| **性能监控** | QPS、延迟、内存、磁盘（基础） | P1 |
| **备份/恢复** | 触发备份、查看备份列表 | P2 |

**核心设计理念**：配置优先，可看可改。所有配置项通过 Dashboard 修改后，能持久化到配置文件并热重载。

---

## 🏗️ 技术架构（Vite + React + shadcn/ui）

```
pks-db/                          # Rust 项目根目录
├── src/                         # Rust 后端（已有）
│   └── server/                  # HTTP 服务（已有）
│       ├── admin_api.rs         # 新增 Admin API 路由
│       └── static.rs            # 嵌入 Dashboard 静态文件
├── dashboard/                   # 新增 Dashboard 前端项目
│   ├── index.html
│   ├── package.json
│   ├── vite.config.ts
│   ├── tailwind.config.js
│   ├── src/
│   │   ├── main.tsx
│   │   ├── App.tsx
│   │   ├── routes/              # 页面路由
│   │   ├── components/          # 复用组件（shadcn/ui）
│   │   ├── lib/                 # API 调用、工具函数
│   │   └── types/               # TypeScript 类型
│   └── dist/                    # 构建产物（嵌入 Rust）
└── Cargo.toml                   # 包含 include_bytes! 嵌入
```

---

## 🔌 后端 API 设计（扩展已有 HTTP 服务）

| 端点 | 方法 | 功能 |
|------|------|------|
| `/api/config` | GET | 获取当前完整配置（JSON） |
| `/api/config` | PUT | 更新配置项（部分更新） |
| `/api/config/reload` | POST | 热重载配置 |
| `/api/tables` | GET | 列出所有表 |
| `/api/tables/:name` | DELETE | 删除表 |
| `/api/tables/:name/schema` | GET | 获取表结构 |
| `/api/data/:table` | GET | 查询表数据（支持分页/过滤） |
| `/api/cluster/nodes` | GET | 集群节点列表（分布式） |
| `/api/metrics` | GET | 基础监控指标 |

**配置格式**：与现有 `pks-db.toml` 保持一致，Dashboard 修改后写入文件并触发 `reload`。

---

## 🖥️ Dashboard 页面设计（导航菜单）

```
Dashboard
├── 首页（Overview）
│   ├── 系统状态（运行时间、版本）
│   ├── 快速操作（创建表、备份）
│   └── 关键指标卡片（QPS、内存、磁盘）
├── 配置管理
│   ├── 服务器配置（端口、数据目录、日志级别）
│   ├── 存储配置（引擎类型、压缩、WAL 设置）
│   ├── 集群配置（节点地址、Raft 参数）
│   └── 高级配置（性能调优参数）
├── 表管理
│   ├── 表列表（名称、行数、大小）
│   ├── 创建表（字段定义、索引、分片键）
│   ├── 查看表结构（字段、类型、索引）
│   └── 删除表（确认）
├── 数据浏览
│   ├── 选择表
│   ├── 数据表格（分页、排序、过滤）
│   └── 行详情（查看/编辑）
├── 集群状态（分布式）
│   ├── 节点列表（角色、状态、地址）
│   ├── Leader 信息
│   └── 分片分布
└── 监控（可选）
    ├── QPS 趋势图
    ├── 延迟分布
    └── 资源使用（内存、磁盘）
```

---

## ⚙️ 配置管理可视化方案

### 1. 配置文件结构（`pks-db.toml`）

```toml
[server]
host = "127.0.0.1"
port = 3000

[storage]
engine = "pax"              # pax / bitcask
compression = "lz4"         # none / lz4 / zstd
wal_enabled = true
wal_sync_interval_ms = 100

[cluster]
enabled = false
raft_port = 3001
nodes = ["node1:3001", "node2:3001", "node3:3001"]

[performance]
max_connections = 1000
batch_size = 10000
```

### 2. Dashboard 配置页面设计

- **分组展示**：按 `[server]`、`[storage]` 等分组，每项有说明和输入控件（文本框、下拉框、开关）
- **实时校验**：类型校验（端口、数字范围）
- **保存流程**：点击保存 → 调用 `PUT /api/config` → 后端写入文件 → 返回成功 → 提示用户重启或热重载
- **热重载**：支持热重载的配置（如日志级别、连接数）自动生效；需要重启的配置（如端口）提示重启

---

## 🧩 前端组件选型（shadcn/ui 组件）

| 页面 | 使用的 shadcn/ui 组件 |
|------|----------------------|
| 首页 | Card、Badge、Button、Progress |
| 配置管理 | Form、Input、Select、Switch、Tabs、Card |
| 表管理 | Table、Dialog、AlertDialog、Button |
| 数据浏览 | Table、Pagination、Input（搜索）、Select（过滤） |
| 集群状态 | Table、Badge、Card |

---

## 🔒 安全考虑（初版简化）

- **认证**：初版不内置认证，Dashboard 默认绑定 `127.0.0.1`，仅供本地访问
- **生产环境**：建议用户配置反向代理（如 nginx）添加基本认证，或使用云平台的安全组
- **后续**：可扩展 Token 认证（JWT）或 OAuth2

---

## 🚀 开发与部署流程

### 开发阶段
```bash
cd dashboard
npm install
npm run dev          # 开发模式，代理 API 到 Rust 后端
```

### 构建阶段
```bash
npm run build        # 生成 dist/ 目录
```

### 嵌入 Rust
```rust
// 在 Rust 中嵌入
static DASHBOARD_HTML: &[u8] = include_bytes!("../dashboard/dist/index.html");
static DASHBOARD_ASSETS: &[u8] = include_bytes!("../dashboard/dist/assets/...");
// 通过 HTTP 服务 /dashboard 路由提供
```

---

## 📋 开发计划（建议顺序）

| 阶段 | 任务 | 工作量 |
|------|------|--------|
| **1** | 搭建 Vite + React + shadcn/ui 项目，配置路由 | 半天 |
| **2** | 实现后端 Admin API（配置读写、表列表、数据查询） | 2-3 天 |
| **3** | 实现 Dashboard 首页 + 配置管理页面 | 2 天 |
| **4** | 实现表管理 + 数据浏览页面 | 2 天 |
| **5** | 实现集群状态 + 监控（可选） | 1-2 天 |
| **6** | 嵌入 Rust，调整路由，部署验证 | 1 天 |

**总计**：约 1-2 周（单人前端 + 后端配合）

---

## 💡 关键收益

- **配置可视化**：降低运维门槛，DBA 和非技术人员也能管理
- **快速定位问题**：通过 Dashboard 查看集群状态和日志（后续可扩展）
- **提升产品完整度**：与其他数据库产品（如 Redis Insight、MongoDB Compass）对标，增强竞争力

---

## 📝 总结

这个 Dashboard 设计以**配置管理**为核心，兼顾数据浏览和集群监控，技术上轻量、可嵌入，符合你的嵌入式定位。如果你同意这个方向，我们可以开始搭建脚手架并实现第一个 API。
基于对顶级数据库管理工具（如 MongoDB Compass、Redis Insight、MySQL Workbench、pgAdmin、DBeaver）的功能分析，你的 Dashboard 设计已经覆盖了**核心骨架**，但距离“顶级项目”的完整度，还差以下 8 个关键功能模块。

---

## 🎯 你的 Dashboard 已覆盖（基础扎实）

| 模块 | 状态 | 对标参考 |
|------|------|----------|
| 配置管理（可视化） | ✅ 已规划 | MySQL Workbench 服务器配置 |
| 表管理（CRUD + Schema） | ✅ 已规划 | DBeaver Schema Browser |
| 数据浏览（分页/过滤） | ✅ 已规划 | MongoDB Compass 数据浏览 |
| 集群状态 | ✅ 已规划 | MariaDB Enterprise Manager 拓扑可视化 |
| 基础监控（QPS/内存/磁盘） | ✅ 已规划 | Redis Insight 性能监控 |

---

## 🔴 缺失的关键模块（按优先级排序）

### P0 - 必须补齐（否则不算完整产品）

#### 1. **SQL / DSQP 查询编辑器**
- **缺失**：你的设计中没有查询编辑器。
- **对标**：pgAdmin 的 Query Tool（语法高亮、自动补全、查询历史、EXPLAIN 可视化）；DBeaver 的 SQL Editor（代码补全、查询模板、格式化）。
- **你的版本**：支持 DSQP + SQL 双模式，带语法高亮、自动补全、查询历史、执行计划可视化。

#### 2. **慢查询分析与性能洞察**
- **缺失**：没有慢查询日志查看、执行计划分析、索引建议。
- **对标**：华为 DAS 的慢查询日志分析；OceanBase 的 Query Performance Analysis 仪表板。
- **你的版本**：慢查询列表（耗时/扫描行数/执行时间）+ 执行计划可视化 + 索引建议。

#### 3. **数据导入/导出**
- **缺失**：没有批量数据导入导出功能。
- **对标**：phpMyAdmin 的导入导出；DBeaver 的任务调度器（导出/导入/脚本执行）。
- **你的版本**：支持 CSV/JSON/Parquet 格式导入导出，支持大文件分批处理。

#### 4. **用户与权限管理**
- **缺失**：没有用户创建、角色分配、权限管理界面。
- **对标**：MySQL Workbench 的用户管理；pgAdmin 的 Roles 管理。
- **你的版本**：用户列表 + 创建/删除 + 全局/表级权限配置。

---

### P1 - 强烈建议（拉开与竞品差距）

#### 5. **Schema 可视化（ER 图）**
- **缺失**：没有图形化的 Schema 设计器。
- **对标**：MySQL Workbench 的 ERD Designer；DBeaver 的 ER 图。
- **你的版本**：自动生成表关系 ER 图，支持拖拽式 Schema 设计。

#### 6. **备份与恢复**
- **缺失**：没有备份触发、备份列表、恢复操作界面。
- **对标**：MySQL Workbench 的备份与恢复；pgAdmin 的备份管理。
- **你的版本**：触发备份 + 备份列表 + 一键恢复 + 定时备份策略配置。

#### 7. **操作审计日志**
- **缺失**：没有操作历史记录。
- **对标**：MariaDB Enterprise Manager 的审计功能。
- **你的版本**：记录所有 Dashboard 操作（谁/何时/做了什么），支持过滤和导出。

---

### P2 - 锦上添花（差异化竞争力）

#### 8. **AI 辅助功能**
- **缺失**：没有 AI 辅助查询/诊断。
- **对标**：DBeaver AI Assistant（SQL 建议、问题解答、错误诊断）。
- **你的版本**：自然语言生成 DSQP/SQL + 自动问题诊断 + 智能索引建议。

---

## 📊 完整功能矩阵（修正版）

| 类别 | 你的设计 | 顶级工具标准 | 差距 |
|------|----------|-------------|------|
| **查询编辑器** | ❌ 无 | ✅ 必须 | **P0** |
| **慢查询分析** | ❌ 无 | ✅ 必须 | **P0** |
| **数据导入/导出** | ❌ 无 | ✅ 必须 | **P0** |
| **用户/权限管理** | ❌ 无 | ✅ 必须 | **P0** |
| **配置管理** | ✅ 有 | ✅ 有 | 已覆盖 |
| **表管理** | ✅ 有 | ✅ 有 | 已覆盖 |
| **数据浏览** | ✅ 有 | ✅ 有 | 已覆盖 |
| **集群状态** | ✅ 有 | ✅ 有 | 已覆盖 |
| **基础监控** | ✅ 有 | ✅ 有 | 已覆盖 |
| **Schema 可视化** | ❌ 无 | ⚠️ 推荐 | **P1** |
| **备份/恢复** | ❌ 无 | ⚠️ 推荐 | **P1** |
| **审计日志** | ❌ 无 | ⚠️ 推荐 | **P1** |
| **AI 辅助** | ❌ 无 | 💡 差异化 | **P2** |

---

## 🚀 建议开发顺序

```
Phase 1（2周）：P0 模块
├── SQL/DSQP 查询编辑器（语法高亮 + 自动补全 + 执行）
├── 慢查询分析（慢查询列表 + 执行计划可视化）
├── 数据导入/导出（CSV/JSON）
└── 用户/权限管理（CRUD + 权限配置）

Phase 2（1周）：P1 模块
├── Schema 可视化（ER 图自动生成）
├── 备份/恢复（触发 + 列表 + 一键恢复）
└── 操作审计日志

Phase 3（可选）：P2 模块
└── AI 辅助（自然语言 → DSQP/SQL）
```

---

## 💎 总结

你的 Dashboard 设计**骨架完整，方向正确**。补齐 **P0 的 4 个模块**（查询编辑器、慢查询分析、导入导出、用户管理），就能达到 **“生产级可用”** 的标准。再加上 P1 的 3 个模块（ER 图、备份恢复、审计日志），就能**对标顶级工具**。

**一句话**：核心功能不缺，但“查询”和“诊断”是顶级 Dashboard 的命脉，必须优先补齐。
基于你的技术产品定位和不同用户群体的偏好，我为你设计 **5 套差异化的主题方案**，从“最安全”到“最有野心”都有。

---

## 🔮 5 套主题方案一览

| # | 主题名称 | 主色 | 定位 | 适合用户 |
|---|---------|------|------|----------|
| 1 | **Deep Space** | 蓝紫渐变 | 最安全、最现代 | 所有人（默认推荐） |
| 2 | **Nightfall** | 深绿 + 金 | 沉稳、数据密集型 | 金融/运维团队 |
| 3 | **Aurora** | 青蓝 + 粉紫 | 年轻、有活力 | AI/初创团队 |
| 4 | **Slate** | 冷灰 + 蓝 | 极简、专业 | 企业级/大型团队 |
| 5 | **Ember** | 橙红 + 深炭 | 热力、能量感 | 监控/告警场景 |

---

## 1️⃣ 方案一：Deep Space

**定位**：最安全、最现代、AI 原生

| 层级 | 颜色 |
|------|------|
| **主色** | `#8B5CF6` → `#4F46E5` |
| **背景** | `#0A0A0A` |
| **卡片** | `#18181B` |
| **文字** | `#FAFAFA` / `#A1A1AA` |
| **强调** | 紫/蓝渐变发光 |

```css
/* tailwind.config.js */
primary: { 50: "#F5F3FF", 100: "#EDE9FE", 200: "#DDD6FE", 300: "#C4B5FD", 
           400: "#A78BFA", 500: "#8B5CF6", 600: "#7C3AED", 700: "#6D28D9", 
           800: "#5B21B6", 900: "#4C1D95", 950: "#2E1065" }
background: "#0A0A0A"
card: "#18181B"
card-foreground: "#FAFAFA"
muted: "#3F3F46"
muted-foreground: "#A1A1AA"
border: "#3F3F46"
ring: "#8B5CF6"
```

---

## 2️⃣ 方案二：Nightfall

**定位**：沉稳、专业、数据密集型

| 层级 | 颜色 |
|------|------|
| **主色** | `#10B981` → `#F59E0B` |
| **背景** | `#0F0F0F` |
| **卡片** | `#1A1A1A` |
| **文字** | `#F3F4F6` / `#9CA3AF` |
| **强调** | 翠绿/金，低调奢华 |

```css
primary: { 50: "#ECFDF5", 100: "#D1FAE5", 200: "#A7F3D0", 300: "#6EE7B7", 
           400: "#34D399", 500: "#10B981", 600: "#059669", 700: "#047857", 
           800: "#065F46", 900: "#064E3B", 950: "#022C22" }
background: "#0F0F0F"
card: "#1A1A1A"
card-foreground: "#F3F4F6"
muted: "#27272A"
muted-foreground: "#9CA3AF"
border: "#27272A"
ring: "#10B981"
```

---

## 3️⃣ 方案三：Aurora

**定位**：年轻、活力、AI 原生

| 层级 | 颜色 |
|------|------|
| **主色** | `#06B6D4` → `#D946EF` |
| **背景** | `#0A0A0A` |
| **卡片** | `#18181B` |
| **文字** | `#FAFAFA` / `#A1A1AA` |
| **强调** | 青/粉渐变，霓虹感 |

```css
primary: { 50: "#ECFEFF", 100: "#CFFAFE", 200: "#A5F3FC", 300: "#67E8F9", 
           400: "#22D3EE", 500: "#06B6D4", 600: "#0891B2", 700: "#0E7490", 
           800: "#155E75", 900: "#164E63", 950: "#083344" }
secondary: { 500: "#D946EF" }
background: "#0A0A0A"
card: "#18181B"
card-foreground: "#FAFAFA"
muted: "#3F3F46"
muted-foreground: "#A1A1AA"
border: "#3F3F46"
ring: "#06B6D4"
```

---

## 4️⃣ 方案四：Slate

**定位**：极简、专业、企业级

| 层级 | 颜色 |
|------|------|
| **主色** | `#64748B` → `#3B82F6` |
| **背景** | `#0C0C0C` |
| **卡片** | `#161616` |
| **文字** | `#F8FAFC` / `#94A3B8` |
| **强调** | 冷灰/蓝，干净克制 |

```css
primary: { 50: "#F8FAFC", 100: "#F1F5F9", 200: "#E2E8F0", 300: "#CBD5E1", 
           400: "#94A3B8", 500: "#64748B", 600: "#475569", 700: "#334155", 
           800: "#1E293B", 900: "#0F172A", 950: "#020617" }
background: "#0C0C0C"
card: "#161616"
card-foreground: "#F8FAFC"
muted: "#1E293B"
muted-foreground: "#94A3B8"
border: "#1E293B"
ring: "#3B82F6"
```

---

## 5️⃣ 方案五：Ember

**定位**：热力、能量、监控场景

| 层级 | 颜色 |
|------|------|
| **主色** | `#F97316` → `#DC2626` |
| **背景** | `#0A0A0A` |
| **卡片** | `#1C1917` |
| **文字** | `#FAFAFA` / `#A1A1AA` |
| **强调** | 橙/红渐变，热力图感 |

```css
primary: { 50: "#FFF7ED", 100: "#FFEDD5", 200: "#FED7AA", 300: "#FDBA74", 
           400: "#FB923C", 500: "#F97316", 600: "#EA580C", 700: "#C2410C", 
           800: "#9A3412", 900: "#7C2D12", 950: "#431407" }
background: "#0A0A0A"
card: "#1C1917"
card-foreground: "#FAFAFA"
muted: "#3F3F46"
muted-foreground: "#A1A1AA"
border: "#3F3F46"
ring: "#F97316"
```

---

## 🎯 选择建议

| 你的偏好 | 推荐方案 |
|----------|----------|
| 想要最安全、最通用的选择 | **Deep Space** |
| 目标用户是金融/数据密集型 | **Nightfall** |
| 想要年轻、AI 原生感 | **Aurora** |
| 目标用户是企业级/大型团队 | **Slate** |
| 有监控/告警场景 | **Ember** |

---

## 🛠️ 如何切换主题

在 `dashboard/src/` 中维护多套主题配置：

```ts
// themes.ts
export const themes = {
  deepSpace: { ... },
  nightfall: { ... },
  aurora: { ... },
  slate: { ... },
  ember: { ... },
}

// 用户切换 → 动态更新 CSS 变量
```

用户可在 Dashboard 设置中一键切换，偏好存 localStorage。

---

## 💎 总结

| 方案 | 一句话定位 |
|------|-----------|
| **Deep Space** | 最安全、最现代、默认推荐 |
| **Nightfall** | 沉稳、数据密集型、金融级 |
| **Aurora** | 年轻、活力、AI 原生感 |
| **Slate** | 极简、专业、企业级 |
| **Ember** | 热力、监控、能量感 |

**建议**：先以 **Deep Space** 作为默认主题，其他作为可选项，用户可在设置中切换。

---

# 📋 第四部分：完整功能模块盘点 & 落地实施方案（v2.0 — AI 原生重定位）

> 本部分基于对 `f:\datachain\pks-db` 全量源码（76 个 DSQP 操作、6 类引擎、6 大向量索引、完整图谱/知识图谱/GraphRAG、SM 国密全家桶、Vulkan GPU 加速、MCP 协议）的真实盘点，**重新对标 Milvus Attu 3.0 / Qdrant / Weaviate / Neo4j Bloom / NebulaGraph Studio / Redis Insight** 等顶级 AI 原生数据库看板，并给出**可执行落地**的 API 端点、前端路由、对话窗口方案。

---

## 🧩 一、pks-db 真实能力盘点（可纳入 Dashboard 的资产）

> 凡是"✅ 强可展示"或"✅ 可配置"的能力，必须进入 Dashboard 模块矩阵。标记"⚙️ 库级"的说明后端已实现但尚未暴露 HTTP 接口（Dashboard 需要补 API）。

### 1.1 协议与协议层

| 能力 | 后端实现 | 状态 | Dashboard 可做什么 |
|------|---------|------|-------------------|
| **DSQP v1.5**（73 个操作） | `src/protocol/operation.rs` + `request.rs` + `response.rs` | ✅ HTTP `/dsqp` 已暴露 | 协议说明 + 操作清单 + 请求/响应示例 + EXPLAIN 可视化 |
| **SQL 兼容**（14+ 方言） | `src/sql_compat/`（feature `sql-compat`） | ✅ HTTP `/sql` 已暴露 | SQL 编辑器（Monaco 语法高亮） |
| **MCP JSON-RPC 2.0** | `src/mcp/server/` | ✅ HTTP `/mcp` 已暴露 | MCP 资源浏览器 + 工具测试台 |
| **SSE 事件推送** | `src/mcp/http_sse.rs` + `/dsqp/events/:id` | ✅ 已暴露 | 实时事件流面板（用于 Watch / Subscribe / Observe） |
| **会话管理**（UUIDv4, 1h TTL, 10k 上限） | `src/mcp/http_session.rs` | ✅ 已暴露 | 活跃会话列表 + 强制下线 |
| **API Key 鉴权**（常时比较） | `src/mcp/http_security.rs` | ✅ 已暴露 | 鉴权状态显示 + 重新生成 Key |
| **限流**（`RateLimitConfig`） | `src/protocol/rate_limiter.rs` | ✅ 已暴露 | 实时 QPS 限流面板 + 阈值调整 |
| **幂等缓存**（24h TTL） | `src/protocol/` `IdempotencyCache` | ✅ 已暴露 | 幂等键命中率展示 |
| **审计日志**（`audit_log.rs`） | `src/protocol/audit_log.rs` | ✅ MCP `pks://audit` 已暴露 | 审计查询 + 过滤 + 导出 |

### 1.2 存储引擎

| 引擎 | 后端实现 | 状态 | Dashboard 可做什么 |
|------|---------|------|-------------------|
| **Bitcask**（自研，含 VLog KV 分离、Region 管理） | `src/storage/bitcask/` | ✅ 已暴露（建表/查询） | 引擎切换 + Region 列表 + GC 状态 + VLog 大小 |
| **PAX**（列存混合：RLE 压缩、列式压缩、并发扫描、Double Buffer、PAX-WAL） | `src/storage/pax_*.rs` + `pax_wal/` | ✅ 已暴露 | PAX 块视图 + 压缩率 + Dirty Bitmap + 增量 Checkpoint |
| **Tiered Store**（冷热分层） | `src/storage/tiered_store.rs` | ✅ 已暴露 | 冷热数据迁移图 + 命中统计 |
| **WAL**（`GroupCommitWal` + Checkpoint） | `src/storage/wal/` | ⚙️ 库级 | WAL 写入速率、Checkpoint 状态、Recovery 演练 |
| **Snapshot** | `src/storage/snapshot.rs` | ⚙️ 库级 | 快照列表 + 创建/恢复 + 一致性校验 |
| **Compact** | `src/storage/compact.rs` | ⚙️ 库级 | 手动触发 + 进度展示 + 历史记录 |
| **MVCC SI 事务** | `src/storage/transaction*.rs` + `tests/mvcc_si_tests.rs` | ✅ 已暴露 | 事务列表 + 隔离级别配置 + 死锁检测 |
| **TTL**（`TtlManager`） | `src/storage/ttl.rs` | ✅ 已暴露 | TTL 索引 + 自动清理任务 + 命中率 |
| **Sandbox**（`SandboxRegistry`） | `src/storage/sandbox.rs` | ✅ 已暴露 | 沙盒列表 + 配额 + 资源限制 |
| **CRDT**（冲突合并） | `src/storage/crdt.rs` + `crdt_merge.rs` | ✅ 已暴露 | CRDT 类型选择 + 合并冲突解决 UI |
| **GC Worker**（`GcWorker` / `NoopGcWorker`） | `src/storage/gc_worker/` | ⚙️ 库级 | GC 任务调度 + 策略切换 |

### 1.3 向量能力（AI 数据库核心）

| 能力 | 后端实现 | 状态 | Dashboard 可做什么 |
|------|---------|------|-------------------|
| **HNSW**（含 PQ 压缩、SHG 早停、FAVOR 过滤、Norm-Adaptive MIPS、LEANN、FastHNSW+PG） | `src/storage/vector/hnsw/` | ✅ 已暴露 | 索引参数面板（m/m0/ef_construction/ef_search/dim/pq_m）+ 索引状态 |
| **IVF²**（VLDB 2025，含属性倒排） | `src/storage/vector/ivf2.rs` | ✅ 已暴露 | nlist/nprobe + 聚类分布图 + 属性过滤 |
| **CrackIVF**（VLDB 2025） | `src/storage/vector/crack_ivf.rs` | ✅ 已暴露 | 自适应查询调参 |
| **IVF-PQ**（32:1 压缩） | `src/storage/vector/ivf_pq.rs` | ✅ 已暴露 | 压缩率/精度平衡面板 |
| **DiskANN**（SIGMOD 2019，Vamana 图 + PQ） | `src/storage/vector/diskann/` | ✅ 已暴露 | 磁盘索引参数（R/L/alpha）+ 内存占用 + 自动选择建议 |
| **自动索引选择**（`select_index_type`） | `src/storage/vector/diskann/index.rs` | ✅ 已暴露 | 索引类型选择器（<10K 暴力/10K-1M HNSW/>1M DiskANN） |
| **距离度量**（Cosine/L2/Dot，NEON SIMD） | `src/storage/vector/distance.rs` + `distance_neon.rs` | ✅ 已暴露 | 度量选择 + 距离分布热力图 |
| **混合检索**（BM25 + HNSW + RRF） | `src/storage/bm25/hybrid.rs` + `src/executor/hybrid_search.rs` | ✅ 已暴露 | 检索 Playground（同时展示稀疏/稠密/融合分数） |
| **混合模式自动选择** | `rrf.rs::auto_select_mode` | ✅ 已暴露 | 模式选择策略可视化 |
| **批量向量检索 / 范围检索** | `execute_batch_vector_search` / `execute_vector_range_search` | ✅ 已暴露 | 批量任务进度 + 范围分数筛选 |
| **GPU 距离计算**（`batch_distance`） | `src/storage/gpu/public_api.rs` | ✅ 已暴露 | GPU 加速开关 + 阈值配置 + 性能对比 |
| **GPTuner**（GPU 辅助参数调优） | `src/storage/vector/gptuner.rs` | ✅ 已暴露 | 自动调参 + 推荐报告 |
| **LiTune**（SIGMOD 2025 强化学习调参） | `src/storage/vector/litune.rs` | ✅ 已暴露 | RL 调参进度 + 收益曲线 |
| **SelfLearning**（ES 进化策略） | `src/storage/vector/self_learning.rs` | ✅ 已暴露 | 进化代数 + 适应度曲线 |
| **TransqlEngine**（NL 查询意图推断） | `src/storage/vector/transql.rs` | ✅ 已暴露 | NL→向量检索（Copilot 本地降级方案） |
| **SVFusion**（CPU-GPU 协同引擎） | `src/storage/vector/svfusion.rs` | ✅ 已暴露 | CPU/GPU 流量分配实时面板 |
| **向量水印** | `src/storage/vector/watermark.rs` | ✅ 已暴露 | 水印注册 + 验证任务 |
| **向量 RBAC** | `src/storage/vector/rbac.rs` | ✅ 已暴露 | 向量级权限矩阵（用户/角色/集合三元组） |
| **向量流式引擎** | `src/storage/vector/stream.rs` | ✅ 已暴露 | 流式算子链路图 + 实时事件 |

### 1.4 图 & 知识图谱 & RAG

| 能力 | 后端实现 | 状态 | Dashboard 可做什么 |
|------|---------|------|-------------------|
| **GraphStore**（CSR 压缩图 + Cypher 子集解析） | `src/storage/graph_store/` | ✅ 已暴露 | **图谱可视化浏览器**（核心模块） |
| **GraphStream**（Hourglass 草图） | `src/storage/graph_stream.rs` | ✅ 已暴露 | 边流监控 + 热点节点 |
| **图模式匹配 / K 跳 / 最短路径 / PageRank** | `src/executor/graph_query.rs` | ✅ 已暴露 | 图算法面板 + 结果可视化 |
| **知识图谱**（`KgManager`，支持三元组/路径查询/传递闭包/前向推理） | `src/storage/kg_reasoner/` + `src/executor/kg_*.rs` | ✅ 已暴露 | 三元组浏览器 + 推理链路可视化 |
| **GraphRAG**（`GraphRagEngine`：实体抽取 + 涟漪扩散 + Louvain 社区 + 图感知重排 + GNN-RAG） | `src/storage/graph_rag/` + `src/executor/graph_rag.rs` | ✅ 已暴露 | **GraphRAG Playground**（核心模块） + 社区可视化 |
| **Auto-Embedding**（批量向量化） | `src/storage/auto_embed/` + `src/executor/auto_embed.rs` | ✅ 已暴露 | 嵌入任务队列 + 失败重试 |

### 1.5 AI Agent Memory

| 能力 | 后端实现 | 状态 | Dashboard 可做什么 |
|------|---------|------|-------------------|
| **Remember**（短期 TTL + 长期 BM25+Vector） | `src/storage/agent_memory.rs` + `src/executor/agent_memory.rs` | ✅ 已暴露 | 记忆列表 + 重要性衰减曲线 + 容量分布 |
| **Recall**（BM25 检索） | 同上 | ✅ 已暴露 | 召回测试场 |
| **Forget** | 同上 | ✅ 已暴露 | 过期清理策略 + 手动删除 |
| **Observe / Subscribe / Actuate**（事件订阅） | `src/executor/agent_memory.rs` + `agent_memory_helpers.rs` | ✅ 已暴露 | 活跃订阅列表 + SSE 实时事件 |
| **重要性计算**（Generative Agents 公式） | `src/storage/agent_memory.rs::calculate_importance` | ✅ 已暴露 | 重要性分数热力图 |

### 1.6 国密（SM2/SM3/SM4/SM9）

| 能力 | 后端实现 | 状态 | Dashboard 可做什么 |
|------|---------|------|-------------------|
| **SM2**（签名/加密/密钥交换，PKCS#8/SPKI PEM） | `src/crypto/sm2/` | ⚙️ 库级 | 密钥库管理（生成/导入/导出/轮转） |
| **SM3**（AVX2 多缓冲哈希 + HMAC） | `src/crypto/sm3/` | ⚙️ 库级 | 哈希性能基准 + KAT 验证入口 |
| **SM4**（bitsliced/AVX2/AVX2-CT/GCM/XTS） | `src/crypto/sm4/` | ⚙️ 库级 | 算法选择 + 加密吞吐量对比 |
| **SM9**（IBE 身份基 + 签名 + 密钥封装 + R-ate Pairing + CP-ABE） | `src/crypto/sm9/` | ⚙️ 库级 | KGC 管理 + 用户密钥列表 + 配对性能 |
| **CryptoGuard**（SM4-GCM 记录加密 + SM2 签名 + SM3 完整性） | `src/storage/crypto_guard.rs` | ✅ 已暴露（`last_integrity_hash`） | 完整性哈希链 + 加密记录状态 |
| **Hedged Nonce**（抗 RNG 故障） | `src/crypto/hedged_nonce.rs` | ⚙️ 库级 | Nonce 重放保护状态 |

### 1.7 GPU 加速

| 能力 | 后端实现 | 状态 | Dashboard 可做什么 |
|------|---------|------|-------------------|
| **Vulkan Compute**（自研，国产 GPU 兼容：摩尔线程/景嘉微） | `src/storage/gpu/` | ✅ 已暴露 | GPU 设备信息 + 可用性 + 算子调用统计 |
| **算子**：batch_distance / batch_bm25_score / batch_sm3_hash / batch_sm2_scalar_mul / batch_sm9_scalar_mul | `public_api.rs` | ✅ 已暴露 | 各算子调用次数 + 加速比 + 阈值配置 |
| **动态阈值**（7 个 `AtomicUsize`） | `src/storage/gpu/thresholds.rs` | ✅ 已暴露 | 阈值实时调整（distance/bm25/scan/reduce/insert/crypto） |
| **RL 调参器**（`gpu_threshold_rl`） | `src/storage/gpu/gpu_threshold_rl.rs` | ✅ 已暴露 | RL 训练进度 + 阈值推荐 |
| **WGSL 着色器**：batch_insert / distance_cosine / distance_l2 / reduce / scan_filter / sm2_scalar_mul / sm3_hash / sm9_scalar_mul / topk | `shaders/*.comp` | ✅ 已暴露 | 着色器编译状态 + 性能热力图 |

### 1.8 全文检索 / 流水线 / 自学习 / 分布式

| 能力 | 后端实现 | 状态 | Dashboard 可做什么 |
|------|---------|------|-------------------|
| **BM25**（Okapi / BM25L / BM25+）+ Tokenizer + TextDedup | `src/storage/bm25/` + `src/storage/tokenizer/` | ✅ 已暴露 | 倒排索引大小 + 词项分布 + 分词器切换 |
| **QueryPredictor**（LAI 论文） | `src/storage/bm25/predictor.rs` | ✅ 已暴露 | 查询负载预测曲线 |
| **Pipeline**（串行/并行编排） | `src/executor/pipeline.rs` | ✅ 已暴露 | 流水线 DAG 可视化 + 步骤状态 |
| **Saga**（补偿事务） | `src/executor/saga*.rs` | ✅ 已暴露 | Saga 状态机 + 补偿链路 |
| **CALL**（多步调用） | `src/executor/call.rs` | ✅ 已暴露 | 调用栈追踪 |
| **列存**（`ColumnarManager`） | `src/executor/columnar_ops.rs` | ✅ 已暴露 | 列存表 + 压缩率 + 聚合性能 |
| **空间索引**（R-Tree，MBR/KNN/构建） | `src/storage/rtree/` + `src/executor/spatial_ops.rs` | ✅ 已暴露 | R-Tree 可视化 + 空间查询测试场 |
| **ALT-Index**（ART + GPL 替代索引） | `src/storage/alt_index/` | ✅ 已暴露 | ALT-Index 状态 + 命中率 |
| **CAMAL Tuner**（自适应调优） | `src/storage/camal_tuner.rs` | ✅ 已暴露 | 调优进度 + 推荐配置 |
| **Unified Learner**（统一自学习） | `src/executor/learner.rs` + `learning.rs` | ✅ 已暴露 | 学习曲线 + 模型版本 |
| **Semantic Cache**（RL-RAG 语义缓存） | `src/cache/` + `src/storage/semantic_cache.rs` | ✅ 已暴露 | 命中率 + 阈值调整 + 模式缓存 |
| **物化视图**（`MaterializedViewManager`） | `src/storage/materialized_view.rs` | ✅ 已暴露 | 视图列表 + 刷新策略 + 增量状态 |
| **ZSet 视图**（DBSP 增量） | `src/storage/zset_view.rs` | ✅ 已暴露 | 增量计算 DAG |
| **观察者**（`ObserverSystem` + `ChangeBus`） | `src/storage/observer.rs` | ✅ 已暴露 | 订阅者列表 + 事件速率 |
| **Dedup**（`DedupIndex`，向量+文本） | `src/storage/text_dedup.rs` | ✅ 已暴露 | 去重统计 + 阈值 |
| **Backup / Restore** | `src/executor/backup_ops.rs` + `backup_helpers.rs` | ✅ 已暴露 | 备份列表 + 触发 + 恢复（已有 v3.0） |
| **DataFusion 集成**（只读 SQL 路由器） | `src/datafusion/` | ⚙️ 库级 | DataFusion 路由日志 + 双路径监控 |
| **Filter Plan Cache** | `src/cache/filter_plan.rs` | ⚙️ 库级 | 计划缓存命中率 |
| **分布式 Raft**（HLC + Election + Replication） | `src/distributed/`（feature `distributed`） | ⚙️ 库级 | 节点角色 + Leader + 复制延迟 + HLC 漂移 |
| **监控系统**（Prometheus + 百分位 + Health） | `src/monitoring/` | ⚙️ 库级（API 已实现，未路由） | **直接接线到 `/api/metrics`** |

### 1.9 插件系统

| 能力 | 后端实现 | 状态 | Dashboard 可做什么 |
|------|---------|------|-------------------|
| **7 类插件**（Protocol/Storage/Security/Observability/Optimizer/Index/Embedding） | `src/plugin/` | ⚙️ 库级 | 插件启用/禁用 + 优先级调整 |
| **6 个 Embedding 提供商**（OpenAI/Cohere/Ollama/通义/火山/智谱） | `src/plugin/embedding_impl/*.rs` | ⚙️ 库级 | **Embedding 提供商配置面板**（API Key/模型/批量大小） |
| **RTreeIndexPlugin** | `src/plugin/index_impl/mod.rs` | ⚙️ 库级 | 插件属性页 |

### 1.10 监控与配置

| 能力 | 后端实现 | 状态 | Dashboard 可做什么 |
|------|---------|------|-------------------|
| **性能指标**（total_queries/errors/p50/p95/p99/cache_hit_rate/QPS） | `src/monitoring/metrics.rs` + `api.rs` | ⚙️ 已实现未路由 | 实时仪表盘（折线图 + 卡片） |
| **直方图**（`LatencyHistogram`） | `src/monitoring/histogram.rs` | ⚙️ 库级 | 延迟分布直方图 |
| **结构化日志** | `src/monitoring/logger.rs` | ⚙️ 库级 | 日志流（按级别/模块过滤） |
| **查询追踪**（`QueryTracer`） | `src/monitoring/tracer.rs` | ⚙️ 库级 | 慢查询链路追踪 |
| **配置热重载**（`ConfigHolder` ArcSwap） | `src/config/config_holder.rs` | ✅ 已暴露 | 配置热重载 + 版本对比 |
| **配置层级**（表/实例/全局） | `src/config/hierarchy.rs` | ✅ 已暴露 | 配置层级树 |
| **环境变量覆盖**（`PKS_*` 50+） | `src/config/env_override.rs` | ✅ 已暴露 | 环境变量映射表 + 当前生效值 |

---

## 🔴 二、与顶级 AI 原生数据库看板的真实差距

> 原 dashboard.md 文档只对标了 MySQL/PostgreSQL/MongoDB 的传统工具，**完全漏掉了 pks-db 作为 AI 原生数据库的核心定位**。下面是基于 **Milvus Attu 3.0 / Qdrant 1.16 / Weaviate Console / Neo4j Bloom / NebulaGraph Studio / Redis Insight** 的真实差距分析：

| 顶级工具独占能力 | Attu 3.0 | Qdrant | Weaviate | Neo4j Bloom | NebulaGraph | Redis Insight | **pks-db Dashboard** |
|----------------|----------|--------|----------|-------------|-------------|---------------|-----------------|
| 向量索引可视化（HNSW/IVF/DiskANN 参数面板） | ✅ | ✅ | ⚠️ 基础 | ❌ | ❌ | ✅ | ❌ **缺失**（必须补） |
| **HNSW 图结构可视化** | ⚠️ 3.0 有 | ✅ Graph tab | ❌ | ⚠️ Cypher 派生 | ✅ 子图 | ❌ | ❌ **缺失**（杀手锏） |
| **向量空间 2D 投影** | ❌ | ✅ Visualize tab | ❌ | ❌ | ❌ | ❌ | ❌ **缺失** |
| **召回率基准测试**（vs ground truth） | ⚠️ | ✅ Search Quality tab | ❌ | ❌ | ❌ | ❌ | ❌ **缺失**（与 Qdrant 对标） |
| **相似度搜索 Playground**（实时跑向量/混合/全文） | ✅ | ✅ | ✅ | ❌ | ❌ | ✅ | ❌ **缺失**（核心模块） |
| **Embedding 提供商管理**（6 家） | ✅ BYOL | ❌ | ✅ vectorizer | ❌ | ⚠️ | ❌ | ❌ **缺失**（我们有 6 家） |
| **图谱可视化浏览器**（节点/边/属性） | ❌ | ❌ | ⚠️ | ✅ Bloom | ✅ Explorer | ❌ | ❌ **缺失**（与 Bloom 对标） |
| **自然语言图模式搜索** | ⚠️ AI Agent | ❌ | ❌ | ✅ Search phrases | ✅ | ⚠️ Copilot | ❌ **缺失**（Copilot 模式） |
| **路径发现**（K 跳/最短路径） | ❌ | ❌ | ❌ | ✅ | ✅ | ❌ | ❌ **缺失** |
| **GraphRAG 测试场**（实体抽取+涟漪+重排） | ❌ | ❌ | ⚠️ Hybrid | ⚠️ GenAI | ✅ v5.2 | ❌ | ❌ **缺失**（我们独有） |
| **知识图谱三元组浏览器** | ❌ | ❌ | ❌ | ⚠️ | ✅ | ❌ | ❌ **缺失**（我们独有） |
| **RAG 检索测试**（多路召回+融合） | ⚠️ | ⚠️ | ✅ | ⚠️ | ✅ | ⚠️ | ❌ **缺失** |
| **AI Agent 记忆查看**（短期/长期/重要性） | ❌ | ❌ | ⚠️ Engram | ❌ | ❌ | ❌ | ❌ **缺失**（我们独有） |
| **国密算法管理**（SM2/3/4/9 状态/性能） | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ **缺失**（我们独有） |
| **GPU 加速监控**（Vulkan 算子/阈值/着色器） | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ | ❌ **缺失**（我们独有） |
| **AI Copilot**（自然语言→DSQP/SQL） | ✅ 3.0 内置 | ❌ | ⚠️ | ⚠️ | ⚠️ | ✅ Copilot | ❌ **缺失**（核心亮点） |
| **Prometheus 内置面板** | ✅ 3.0 | ❌ | ❌ | ⚠️ | ⚠️ | ⚠️ | ❌ **缺失**（已实现未路由） |
| **REST API 测试台**（代替 curl/Postman） | ✅ 3.0 | ✅ Console | ⚠️ | ⚠️ | ✅ | ✅ | ❌ **缺失** |
| 集群多节点侧边栏 | ✅ 3.0 | ✅ | ⚠️ | ✅ | ✅ | ❌ | ❌ **缺失**（feature `distributed`） |
| 配置热重载 | ❌ | ⚠️ | ⚠️ | ❌ | ⚠️ | ❌ | ❌ **缺失**（已实现） |
| 表/字段 CRUD | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ❌ 已有规划 |
| 数据浏览/分页/过滤 | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ | ❌ 已有规划 |

**结论**：pks-db Dashboard 要达到"顶级"标准，**最关键的差异化能力**是：
1. **Copilot 对话窗口**（对标 Attu 3.0 AI Agent / Redis Copilot / Weaviate Generative）
2. **向量检索 Playground + HNSW 图可视化**（对标 Qdrant / Attu）
3. **图谱/KG/GraphRAG 浏览器**（对标 Neo4j Bloom / NebulaGraph）
4. **国密 + GPU 监控**（pks-db 独有）
5. **Agent Memory 检视器**（pks-db 独有）

---

## 🟢 三、对话窗口（AI Copilot）设计方案 — 核心亮点

> **这是本方案的核心差异化模块**。用户原话："还有一个对话窗口可以一聊天的形式去查数据和相关东西"。

### 3.1 设计目标

一个**右下角悬浮**的对话窗口（也可全屏展开），让用户用**自然语言**完成：
- 查询数据："过去 24 小时订单数"
- 数据探查："用户表里哪些字段是向量？"
- 配置修改："把 HNSW 的 ef_search 调到 200"
- 检索测试："用这段话找出最相似的 5 条记录"
- 图谱查询："A 和 B 之间的最短路径"
- 解释诊断："为什么这次查询这么慢？"
- 操作执行："创建一张订单表"

### 3.2 三种 Copilot 模式（自动降级）

```
┌─────────────────────────────────────────────────────┐
│  PKS Copilot                                        │
│                                                     │
│  模式检测：                                          │
│  ├─ 模式 A：LLM 在线（用户配置了 OpenAI/通义/智谱）  │
│  ├─ 模式 B：LLM 离线但启用 TransqlEngine（规则意图） │
│  └─ 模式 C：纯人工 + 智能提示（最弱兜底）            │
└─────────────────────────────────────────────────────┘
```

#### 模式 A：LLM 驱动（推荐）

**架构**：

```
┌──────────┐    NL query    ┌──────────┐    tool_call    ┌──────────┐
│ Browser  │ ─────────────► │ Copilot  │ ─────────────► │   LLM    │
│  Window  │                │ Backend  │                │ (通义等) │
└──────────┘ ◄───────────── └──────────┘ ◄───────────── └──────────┘
                              │ ▲ tool_result
                              ▼ │
                          ┌──────────┐
                          │ DSQP /   │
                          │ MCP      │
                          └──────────┘
```

**关键技术点**：
1. **LLM 复用 Embedding 插件**：直接用 `EmbeddingPluginConfig` 的 6 个 provider 配置，无需新增 LLM 抽象。
2. **Function Calling 协议**：把 DSQP 73 个操作声明为 LLM 的工具函数（OpenAI tools / Anthropic tools 格式）。
3. **三轮模板对话**：
   - 第 1 轮：用户问 NL
   - 第 2 轮：LLM 返回 `tool_call(DSQPRequest)`，后端执行
   - 第 3 轮：后端把结果喂回 LLM，让它"用人话"组织答案
4. **流式输出**：SSE 增量推送 LLM token，用户体验接近 ChatGPT。
5. **多轮上下文**：保留最近 N 轮对话到会话存储（已具备 `SessionManager`）。

**复用代码**：
- 鉴权：`src/mcp/http_security.rs`（常时比较）
- SSE：`src/mcp/http_sse.rs`
- 会话：`src/mcp/http_session.rs`（UUIDv4 + TTL）
- Provider 抽象：`src/plugin/embedding.rs`（扩展一个 `LlmPlugin` trait，复用 6 个 provider 配置）

#### 模式 B：TransqlEngine 规则模式（无 LLM 降级）

**架构**：

```
┌──────────┐    NL query    ┌──────────┐   QueryIntent  ┌──────────┐
│ Browser  │ ─────────────► │ Copilot  │ ─────────────► │ Transql  │
│  Window  │                │ Backend  │                │ Engine   │
└──────────┘ ◄───────────── └──────────┘ ◄───────────── └──────────┘
                              │     (生成的 DSQP)
                              ▼
                          ┌──────────┐
                          │ DSQP     │
                          └──────────┘
```

**复用代码**：
- `src/storage/vector/transql.rs::TransqlEngine`（已有：自然语言→查询意图）
- `src/executor/intent.rs::QueryIntent`（已有：意图模型）

**支持的有限 NL 模式**（TransqlEngine 已有）：
- "找最相似的 k 条" → VectorSearch
- "包含关键词 X 的" → TextSearch
- "在 Y 范围里" → Filter
- "按 Z 排序" → OrderBy
- "前 N 个" → TopN

**降级交互**：当 TransqlEngine 命中失败时，UI 显示"我不太懂这个问题，要不要我帮你打开 SQL/DSQP 编辑器？"

#### 模式 C：纯人工 + 智能提示

- 仍然保留对话窗口，但仅作为"操作引导"
- 用户说"备份"，前端展示备份按钮 + 操作文档
- 用户说"调高 HNSW ef_search"，前端直接弹出配置面板

### 3.3 Copilot 后端 API 设计

| 端点 | 方法 | 功能 |
|------|------|------|
| `/api/copilot/chat` | POST | 发送一条 NL 消息，返回 SSE 流式响应 |
| `/api/copilot/chat/sync` | POST | 非流式（用于批量/测试） |
| `/api/copilot/sessions` | GET | 历史会话列表 |
| `/api/copilot/sessions/:id` | GET/DELETE | 会话详情 / 删除 |
| `/api/copilot/mode` | GET | 当前 Copilot 模式（A/B/C） |
| `/api/copilot/tools` | GET | 暴露给 LLM 的工具清单（DSQP 操作的 OpenAI tools 形式） |
| `/api/copilot/llm/config` | GET/PUT | LLM Provider 配置（复用 Embedding 配置） |

**请求体示例**：
```json
{
  "session_id": "mcp-uuid-v4",
  "message": "帮我查一下订单表里金额最大的 10 条",
  "stream": true
}
```

**SSE 响应事件**：
```
event: tool_call
data: {"tool": "select", "args": {"table": "orders", "order_by": "amount", "page_size": 10}}

event: tool_result
data: {"status": "success", "data": [...], "execution_time_us": 1234}

event: message
data: 您好，已为您查到金额最大的 10 条订单：

event: done
data: {}
```

---

## 🔌 四、完整后端 API 端点设计（待新增）

> 已有的 HTTP 端点：`/health` `/mcp` `/dsqp` `/sql` `/dsqp/events/:id`。
> 下列 `/api/*` 端点全部需要新增（参考 `src/mcp/http.rs` 路由注册模式）。

### 4.1 配置与系统（覆盖已有规划 + 补全）

| 端点 | 方法 | 对应后端能力 | 状态 |
|------|------|-------------|------|
| `/api/health` | GET | `src/main.rs` + `monitoring::api::Health` | 🆕 接线 |
| `/api/info` | GET | 版本、运行时间、feature 标志 | 🆕 |
| `/api/config` | GET/PUT | `src/config/mod.rs::PksConfig` | 🆕 |
| `/api/config/reload` | POST | `ConfigHolder::swap` | 🆕 |
| `/api/config/validate` | POST | `PksConfig::validate` | 🆕 |
| `/api/env` | GET | `src/config/env_override.rs` 当前生效值 | 🆕 |

### 4.2 元数据与表管理

| 端点 | 方法 | 对应后端能力 |
|------|------|-------------|
| `/api/tables` | GET | `PksDb::list_tables` |
| `/api/tables/:name` | GET/DELETE | `StorageBackend::drop_table` |
| `/api/tables/:name/schema` | GET | `EntityDef` 完整字段 |
| `/api/tables/:name/data` | GET | 转 Select DSQL，带分页/过滤 |
| `/api/tables` | POST | `create_table` 工具（带字段定义） |
| `/api/tables/:name/stats` | GET | 行数、大小、压缩率 |

### 4.3 向量与 AI（**核心新增**）

| 端点 | 方法 | 对应后端能力 |
|------|------|-------------|
| `/api/vector/indexes` | GET | 列出所有表的向量索引 |
| `/api/vector/indexes/:table` | GET/PUT/DELETE | 索引详情/重建/删除 |
| `/api/vector/playground` | POST | 相似度检索测试（调 `vectorsearch` / `hybridsearch`） |
| `/api/vector/recall-bench` | POST | 召回率基准（vs ground truth） |
| `/api/vector/projection` | POST | 2D 投影（PCA/t-SNE 采样） |
| `/api/vector/hnsw-graph` | GET | HNSW 邻接图导出（用于可视化） |
| `/api/vector/distances` | GET | 距离分布统计 |
| `/api/embedding/providers` | GET/PUT | 6 个提供商配置管理 |
| `/api/embedding/test` | POST | 输入文本测试向量化 |

### 4.4 图谱与知识图谱（**核心新增**）

| 端点 | 方法 | 对应后端能力 |
|------|------|-------------|
| `/api/graph/:table/visualize` | GET | 子图数据（用于力导向图渲染） |
| `/api/graph/:table/shortest-path` | POST | A→B 最短路径 |
| `/api/graph/:table/khop` | POST | K 跳邻域 |
| `/api/graph/:table/pagerank` | GET | 影响力节点 Top N |
| `/api/kg/:table/triples` | GET/POST/DELETE | 三元组 CRUD |
| `/api/kg/:table/query` | POST | 模式匹配查询 |
| `/api/kg/:table/path` | POST | 谓词链路径 |
| `/api/kg/:table/reason` | POST | 前向推理 |
| `/api/kg/:table/stats` | GET | `KgStats`（节点/边/三元组数） |
| `/api/graphrag/:table/search` | POST | **GraphRAG 检索**（涟漪+重排） |
| `/api/graphrag/:table/communities` | GET | 社区发现结果 |
| `/api/graphrag/:table/insert` | POST | 文档插入（自动实体抽取） |

### 4.5 Agent Memory（**核心新增**）

| 端点 | 方法 | 对应后端能力 |
|------|------|-------------|
| `/api/memory/:table/entries` | GET | 短期/长期记忆列表 |
| `/api/memory/:table/recall` | POST | BM25 检索 |
| `/api/memory/:table/stats` | GET | 重要性分布、容量 |
| `/api/memory/:table/subscriptions` | GET | 活跃订阅列表 |
| `/api/memory/:table/subscriptions/:id` | DELETE | 取消订阅 |
| `/api/memory/:table/sse` | GET | SSE 实时事件流（复用 `/dsqp/events/:id`） |

### 4.6 监控与诊断

| 端点 | 方法 | 对应后端能力 |
|------|------|-------------|
| `/api/metrics` | GET | `monitoring::api::Metrics`（已有，直接接线） |
| `/api/metrics/prometheus` | GET | Prometheus 文本格式 |
| `/api/health/deep` | GET | `monitoring::api::Health` |
| `/api/slow-queries` | GET | `QueryTracer` 慢查询列表 |
| `/api/traces/:id` | GET | 链路追踪详情 |
| `/api/logs` | GET | 结构化日志流（带级别/模块过滤） |

### 4.7 操作与运维

| 端点 | 方法 | 对应后端能力 |
|------|------|-------------|
| `/api/backup` | GET/POST | 备份列表 / 触发备份 |
| `/api/backup/:id/restore` | POST | 恢复 |
| `/api/import` | POST | CSV/JSON/Parquet 导入 |
| `/api/export` | POST | CSV/JSON/Parquet 导出 |
| `/api/snapshot` | GET/POST | 快照列表 / 创建 |
| `/api/compact` | POST | 手动触发 Compaction |
| `/api/gc` | POST | GC 任务调度 |
| `/api/flush` | POST | 强制刷盘 |

### 4.8 国密（**pks-db 独有**）

| 端点 | 方法 | 对应后端能力 |
|------|------|-------------|
| `/api/crypto/status` | GET | SM2/3/4/9 可用性 + GPU 加速状态 |
| `/api/crypto/keys` | GET/POST/DELETE | 密钥库管理 |
| `/api/crypto/keys/:id/rotate` | POST | 密钥轮转 |
| `/api/crypto/keys/:id/export` | GET | PKCS#8/SPKI PEM 导出 |
| `/api/crypto/bench` | POST | 国密性能基准 |
| `/api/crypto/integrity` | GET | 完整性哈希链 |

### 4.9 GPU（**pks-db 独有**）

| 端点 | 方法 | 对应后端能力 |
|------|------|-------------|
| `/api/gpu/status` | GET | GPU 设备 + 可用性 |
| `/api/gpu/operators` | GET | 各算子调用统计 + 加速比 |
| `/api/gpu/thresholds` | GET/PUT | 7 个动态阈值实时调整 |
| `/api/gpu/rl` | GET | RL 调参器训练进度 |
| `/api/gpu/shaders` | GET | WGSL 着色器编译状态 |

### 4.10 分布式（feature `distributed`）

| 端点 | 方法 | 对应后端能力 |
|------|------|-------------|
| `/api/cluster/nodes` | GET | 节点列表 + 角色 |
| `/api/cluster/leader` | GET | 当前 Leader |
| `/api/cluster/hlc-drift` | GET | HLC 时钟漂移监控 |
| `/api/cluster/replication` | GET | 复制延迟 + 积压 |

### 4.11 插件

| 端点 | 方法 | 对应后端能力 |
|------|------|-------------|
| `/api/plugins` | GET | 7 类插件清单 |
| `/api/plugins/:name` | GET/PUT | 启用/禁用/配置 |
| `/api/plugins/embedding/test` | POST | 测试 Embedding provider |

### 4.12 Copilot（核心新增）

参见 §3.3。

### 4.13 审计与安全

| 端点 | 方法 | 对应后端能力 |
|------|------|-------------|
| `/api/audit` | GET | `audit_log.rs` 审计查询（带过滤/分页） |
| `/api/audit/export` | GET | CSV/JSON 导出 |
| `/api/sessions` | GET | 活跃会话列表 |
| `/api/sessions/:id` | DELETE | 强制下线 |
| `/api/security/rotate-key` | POST | 重新生成 API Key |

---

## 🖥️ 五、完整前端路由设计（侧边栏导航）

> 共 4 层：全局 + 智能 + 数据 + 运维。**Deep Space 紫蓝主题** 默认。

```
Dashboard
├─ 🏠 概览（Overview）            ── 卡片：QPS/P99/缓存命中/活跃会话/AI 记忆数/向量数
├─ 💬 Copilot（对话窗口）          ── 右下角悬浮 / 可全屏
├─ 🔍 数据探索
│  ├─ 查询编辑器（DSQP+SQL 双模式）
│  ├─ 数据浏览（表/分页/过滤）
│  └─ 慢查询分析
├─ 🤖 AI 与向量（差异化核心）
│  ├─ 向量检索 Playground
│  ├─ 召回率基准测试
│  ├─ HNSW 图谱可视化
│  ├─ 向量空间 2D 投影
│  ├─ 索引管理（HNSW/IVF/DiskANN/PAX 列存）
│  ├─ Embedding 提供商管理（6 家）
│  └─ 混合检索调优（BM25+Vector+RRF）
├─ 🕸️ 图谱与 RAG
│  ├─ GraphStore 可视化浏览器
│  ├─ 知识图谱三元组管理
│  ├─ 图算法（K 跳/最短路径/PageRank）
│  ├─ GraphRAG Playground
│  └─ Auto-Embedding 任务监控
├─ 🧠 Agent Memory
│  ├─ 短期/长期记忆列表
│  ├─ Recall 测试场
│  ├─ 重要性衰减曲线
│  └─ 事件订阅（SSE 实时）
├─ 🔐 国密与安全（独有）
│  ├─ SM2/3/4/9 状态与性能
│  ├─ 密钥库管理
│  ├─ 加密记录 / 完整性哈希链
│  └─ API Key 轮转
├─ ⚡ GPU 加速（独有）
│  ├─ 设备状态 + 算子加速比
│  ├─ 阈值实时调整
│  ├─ RL 调参器训练曲线
│  └─ WGSL 着色器编译状态
├─ ⚙️ 配置管理
│  ├─ 服务器/存储/集群/安全
│  ├─ 热重载（ArcSwap）
│  ├─ 环境变量覆盖映射
│  └─ 插件启用/配置
├─ 🗃️ 表与 Schema
│  ├─ 表 CRUD + 字段定义
│  ├─ Schema ER 图（自动生成）
│  └─ 物化视图管理
├─ 📦 导入导出与备份
│  ├─ CSV/JSON/Parquet 导入导出
│  ├─ 备份列表 + 触发 + 恢复
│  └─ 快照管理
├─ 📊 监控与诊断
│  ├─ 实时指标（QPS/P50/P95/P99/缓存命中）
│  ├─ Prometheus 面板
│  ├─ 日志流（按级别/模块）
│  └─ 链路追踪
├─ 🌐 集群（feature distributed）
│  ├─ 节点列表 + 角色
│  ├─ Leader / 复制延迟
│  └─ HLC 时钟漂移
└─ 🛡️ 审计与权限
   ├─ 操作审计日志 + 过滤 + 导出
   ├─ 会话管理（活跃/强制下线）
   └─ 用户/角色/权限（v1 不内置，预留）
```

---

## 📅 六、分阶段实施路线图

> **核心原则**：先打通 HTTP 路由层（4.1~4.13），让所有 76 个 DSQP 操作的"成果"可以被 Dashboard 看见；再做 AI 差异化模块（Copilot、向量、图、RAG）；最后做运维与诊断。

### 阶段 0：基础设施（第 1 周，必做）

| 任务 | 后端工作 | 前端工作 | 输出 |
|------|---------|---------|------|
| 0.1 搭建 Vite + React + shadcn/ui 脚手架 | — | `dashboard/` 初始化 | `npm run dev` 跑通 |
| 0.2 Admin API 路由层 | 在 `src/mcp/http.rs` 注册所有 `/api/*` 端点的路由分发（前端先空跑 404） | 通用 HTTP 客户端 + 错误处理 | API 端点全部可访问 |
| 0.3 鉴权与限流中间件 | 复用 `http_security.rs`，给 `/api/*` 加上 API Key 校验 | 登录页 + Key 存储 | 鉴权可用 |
| 0.4 健康/概览卡片 | `/api/health` `/api/info` `/api/metrics` 接线 | Overview 页 5 张卡片 | 可视化跑通 |

### 阶段 1：配置 + 表 + 数据（2 周，原 dashboard.md 计划）

| 任务 | 后端 | 前端 |
|------|------|------|
| 1.1 配置管理可视化 | `/api/config*` 接线 | 4 大分组 + 表单 + 热重载 |
| 1.2 表 CRUD + Schema 浏览器 | `/api/tables/*` 接线 | 表列表 + 字段定义器 + ER 图 |
| 1.3 数据浏览 + 过滤分页 | `/api/tables/:name/data` 接线 | 表格 + 排序 + 过滤 |
| 1.4 查询编辑器（DSQP+SQL） | 已有 `/dsqp` `/sql` | Monaco + 自动补全 + EXPLAIN 可视化 |
| 1.5 慢查询分析 | `/api/slow-queries` `/api/traces` | 列表 + 详情 + 索引建议 |

### 阶段 2：AI 与向量（2 周，**差异化核心**）

| 任务 | 后端 | 前端 |
|------|------|------|
| 2.1 向量检索 Playground | `/api/vector/playground` | 输入查询向量/文本，看 Top-K + 分数 + 解释 |
| 2.2 HNSW 图谱可视化 | `/api/vector/hnsw-graph` | 力导向图（react-force-graph）+ 节点悬停看邻居 |
| 2.3 向量空间 2D 投影 | `/api/vector/projection`（PCA/t-SNE） | 散点图（Plotly）+ 簇颜色 |
| 2.4 召回率基准测试 | `/api/vector/recall-bench` | 上传 ground truth，柱状图对比参数 |
| 2.5 索引管理 | `/api/vector/indexes/*` | HNSW/IVF/DiskANN/PAX 参数面板 |
| 2.6 Embedding 提供商管理 | `/api/embedding/providers` | 6 家配置 + 测试按钮 |
| 2.7 混合检索调优 | `/api/hybrid/tune` | 三路召回 + RRF 实时权重滑块 |

### 阶段 3：图谱 / KG / RAG / Agent Memory（2 周）

| 任务 | 后端 | 前端 |
|------|------|------|
| 3.1 GraphStore 可视化 | `/api/graph/:table/visualize` | 力导向图 + 节点属性面板 + 边类型颜色 |
| 3.2 图算法 | K 跳/最短路径/PageRank 端点 | 输入起点终点，可视化路径 |
| 3.3 知识图谱三元组管理 | `/api/kg/*` 接线 | 表格 + 三元组编辑 + 推理链路图 |
| 3.4 GraphRAG Playground | `/api/graphrag/*` 接线 | 文档输入 → 实体抽取 → 涟漪扩散 → 重排结果 |
| 3.5 Agent Memory 检视器 | `/api/memory/*` 接线 | 列表 + 重要性曲线 + Recall 测试 + SSE 事件流 |
| 3.6 事件订阅 SSE 面板 | 复用 `/dsqp/events/:id` | 实时事件流（卡片滚动） |

### 阶段 4：国密 + GPU + 监控（1.5 周，**pks-db 独有**）

| 任务 | 后端 | 前端 |
|------|------|------|
| 4.1 国密状态 + 性能基准 | `/api/crypto/*` 接线 | 卡片 + 表格 + 吞吐量折线图 |
| 4.2 密钥库管理 | `/api/crypto/keys/*` | 列表 + 导入/导出/轮转向导 |
| 4.3 完整性哈希链 | `/api/crypto/integrity` | 时间线 |
| 4.4 GPU 监控 | `/api/gpu/*` 接线 | 设备信息 + 算子加速比 + 阈值滑块 |
| 4.5 实时监控仪表盘 | `/api/metrics` `/api/metrics/prometheus` | Grafana 风格（折线 + 饼图 + 直方图） |
| 4.6 日志流 | `/api/logs` | 虚拟滚动 + 过滤 |

### 阶段 5：运维 + Copilot（2 周，**最高优先级亮点**）

> **Copilot 必须早做**——它把所有模块串起来。但建议放在运维阶段实施，因为需要前面模块的 API 全部稳定。

| 任务 | 后端 | 前端 |
|------|------|------|
| 5.1 **Copilot 模式 A：LLM 驱动** | `/api/copilot/*` + `LlmPlugin` trait 扩展 + Function Calling 适配层 | 右下角悬浮 + 全屏 + 流式 + 多轮 + 工具调用可视化 |
| 5.2 **Copilot 模式 B：TransqlEngine 降级** | 已有 `TransqlEngine`，新增规则到 DSQP 的桥接 | 当 LLM 不可用时自动切换 |
| 5.3 导入导出 | `/api/import` `/api/export` | CSV/JSON/Parquet 拖拽上传 + 进度条 |
| 5.4 备份恢复 | `/api/backup*` 接线 | 列表 + 触发 + 恢复向导 + 定时策略 |
| 5.5 快照/压缩/GC | `/api/snapshot` `/api/compact` `/api/gc` | 按钮 + 进度条 |
| 5.6 审计日志 | `/api/audit*` 接线 | 表格 + 过滤 + 导出 |
| 5.7 会话管理 | `/api/sessions` 接线 | 列表 + 强制下线 |

### 阶段 6：分布式 + 插件（1 周，feature gated）

| 任务 | 后端 | 前端 |
|------|------|------|
| 6.1 集群节点 + Leader | `/api/cluster/*`（feature `distributed`） | 节点拓扑图 + 角色色块 + 复制延迟 |
| 6.2 插件管理 | `/api/plugins/*` 接线 | 启用/禁用开关 + 优先级 |

### 总计

| 阶段 | 时长 | 模块数 | 里程碑 |
|------|------|--------|--------|
| 0 | 1 周 | 4 | 脚手架 + API 路由 + 鉴权 + 概览跑通 |
| 1 | 2 周 | 5 | 配置 + 表 + 数据 + 查询编辑器 + 慢查询 |
| 2 | 2 周 | 7 | **AI 与向量差异化全部上线** |
| 3 | 2 周 | 6 | 图 + KG + RAG + Memory |
| 4 | 1.5 周 | 6 | 国密 + GPU + 监控 |
| 5 | 2 周 | 7 | **Copilot 三大模式 + 运维** |
| 6 | 1 周 | 2 | 集群 + 插件 |
| **合计** | **11.5 周** | **37** | **达到顶级 AI 原生数据库 Dashboard 标准** |

---

## 🛠️ 七、关键实现细节

### 7.1 后端 API 路由实现模板

参考 `src/mcp/http.rs` 已有的路由注册模式：

```rust
// 在 src/mcp/http.rs 的路由分发处增加
match (method, path) {
    // 现有
    ("GET", "/health") => handle_health(),
    ("POST", "/dsqp") => handle_dsqp(),
    // 新增
    ("GET", "/api/config") => admin::get_config(&state),
    ("PUT", "/api/config") => admin::put_config(&state, body),
    ("GET", "/api/vector/playground") => admin::vector_playground(&state, query),
    ("POST", "/api/copilot/chat") => copilot::chat(&state, body),
    // ...
}
```

每个 handler 是一个独立模块（参考 `src/mcp/server/tools_*.rs` 的拆分风格）：

```
src/mcp/admin/
├── mod.rs
├── config.rs        # 配置读写
├── tables.rs        # 表 CRUD
├── vector.rs        # 向量 Playground / HNSW 可视化
├── graph.rs         # 图谱
├── kg.rs            # 知识图谱
├── memory.rs        # Agent Memory
├── crypto.rs        # 国密
├── gpu.rs           # GPU
├── monitor.rs       # 监控
├── backup.rs        # 备份
├── plugin.rs        # 插件
└── copilot.rs       # 对话
```

### 7.2 前端目录结构

```
dashboard/src/
├── main.tsx
├── App.tsx
├── routes/                  # 页面路由（按 §5 侧边栏结构）
│   ├── overview/
│   ├── copilot/
│   ├── data/
│   ├── ai-vector/
│   ├── graph-rag/
│   ├── memory/
│   ├── crypto/
│   ├── gpu/
│   ├── config/
│   ├── tables/
│   ├── backup/
│   ├── monitor/
│   ├── cluster/
│   └── audit/
├── components/
│   ├── ui/                  # shadcn/ui 基础组件
│   ├── shared/              # 业务共享组件（DSQP 表格、过滤器、ER 图等）
│   ├── charts/              # 图表（折线/柱状/散点/热力图）
│   └── copilot/             # 对话窗口组件
├── lib/
│   ├── api.ts               # 统一 API 客户端
│   ├── dsqp.ts              # DSQP 协议工具
│   ├── sql.ts               # SQL 工具
│   └── stream.ts            # SSE 客户端
├── stores/                  # Zustand stores
│   ├── auth.ts
│   ├── config.ts
│   ├── copilot.ts           # Copilot 会话/消息
│   └── metrics.ts
└── types/                   # TypeScript 类型（从后端 OpenAPI 派生）
```

### 7.3 Copilot LLM 集成示例（伪代码）

```rust
// src/mcp/admin/copilot.rs

use crate::plugin::embedding::{EmbeddingPlugin, EmbeddingPluginConfig};

#[async_trait]
pub trait LlmPlugin {
    async fn chat_stream(
        &self,
        messages: Vec<ChatMessage>,
        tools: Vec<ToolDef>,
    ) -> Result<Pin<Box<dyn Stream<Item = ChatEvent>>>, String>;
}

pub struct CopilotEngine {
    llm: Box<dyn LlmPlugin>,
    executor: Arc<DsqpExecutor>,
    session_mgr: SessionManager,
}

impl CopilotEngine {
    pub async fn handle_chat(&self, req: ChatRequest) -> impl Stream<Item = ChatEvent> {
        // 1. 加载会话历史
        let history = self.session_mgr.get(&req.session_id).await?;
        
        // 2. 拼接消息
        let messages = history + req.message;
        
        // 3. 把 73 个 DSQP 操作转成 LLM tool 格式
        let tools = build_dsqp_tools(); // OpenAI tools format
        
        // 4. 流式调用 LLM
        let mut stream = self.llm.chat_stream(messages, tools).await?;
        
        // 5. 监听 tool_call 事件，桥接 DSQP 执行
        while let Some(event) = stream.next().await {
            match event {
                ChatEvent::ToolCall(call) => {
                    let dsqp_req: DsqpRequest = serde_json::from_value(call.args)?;
                    let result = self.executor.execute(&dsqp_req).await?;
                    yield ChatEvent::ToolResult(result);
                }
                ChatEvent::Delta(text) => yield ChatEvent::Delta(text),
                // ...
            }
        }
    }
}
```

### 7.4 嵌入到 Rust 二进制

复用 dashboard.md 第一部分的 `include_bytes!` 方案：

```rust
// 在 src/mcp/http.rs
const INDEX_HTML: &[u8] = include_bytes!("../../../dashboard/dist/index.html");
const ASSETS_DIR: Dir = include_dir!("../../../dashboard/dist/assets");

async fn serve_dashboard(req: Request) -> Response {
    match req.uri().path() {
        "/" | "/dashboard" => Response::html(INDEX_HTML),
        path if path.starts_with("/assets/") => ASSETS_DIR.serve(path),
        _ => Response::not_found()
    }
}
```

### 7.5 主题切换

使用 `dashboard.md` 第三部分设计的 5 个主题方案（Deep Space 为默认）。主题通过 CSS 变量切换，存在 `localStorage`：

```ts
// themes.ts
export const themes = { deepSpace: {...}, nightfall: {...}, aurora: {...}, slate: {...}, ember: {...} }

// App.tsx
useEffect(() => {
  const theme = localStorage.getItem('pks-theme') || 'deepSpace';
  document.documentElement.setAttribute('data-theme', theme);
}, []);
```

---

## ✅ 八、总结 — 与顶级 AI 原生数据库看板对标的差异化解法

| 顶级能力 | 对标工具 | 我们的解法 | 状态 |
|----------|---------|-----------|------|
| **Copilot 对话窗口** | Attu 3.0 AI Agent / Redis Copilot | 3 模式降级 + 6 Provider 复用 + Function Calling | 🆕 阶段 5 |
| **向量检索 Playground** | Attu / Qdrant / Weaviate | `/api/vector/playground` + 实时分数 + 解释 | 🆕 阶段 2 |
| **HNSW 图结构可视化** | Qdrant Graph tab | `/api/vector/hnsw-graph` + react-force-graph | 🆕 阶段 2 |
| **向量空间 2D 投影** | Qdrant Visualize tab | PCA/t-SNE 散点图 | 🆕 阶段 2 |
| **召回率基准** | Qdrant Search Quality | `/api/vector/recall-bench` | 🆕 阶段 2 |
| **图谱浏览器** | Neo4j Bloom / NebulaGraph Explorer | GraphStore + 力导向图 | 🆕 阶段 3 |
| **知识图谱三元组管理** | NebulaGraph Studio | `/api/kg/*` | 🆕 阶段 3 |
| **GraphRAG Playground** | Weaviate Generative | `/api/graphrag/*` | 🆕 阶段 3 |
| **Agent Memory 检视器** | pks-db 独有 | `/api/memory/*` | 🆕 阶段 3 |
| **国密状态管理** | pks-db 独有 | `/api/crypto/*` | 🆕 阶段 4 |
| **GPU 加速监控** | pks-db 独有 | `/api/gpu/*` | 🆕 阶段 4 |
| **Prometheus 面板** | Attu 3.0 内置 | `/api/metrics/prometheus` + 接线 | 🆕 阶段 4 |
| **配置热重载** | 部分工具 | ArcSwap + 可视化表单 | 🆕 阶段 1 |
| **REST API 测试台** | Attu / Qdrant Console | Copilot + curl 工具按钮 | 🆕 阶段 5 |
| **多节点侧边栏** | Attu 3.0 | feature `distributed` 接线 | 🆕 阶段 6 |

**一句话**：原 dashboard.md 方案对标的是 MySQL Workbench，**不足以体现 pks-db 作为 AI 原生数据库的价值**。本方案补全了：
1. **37 个 Dashboard 模块**（原 8 个 → 37 个）
2. **76+ 个后端 API 端点**（原 9 个 → 76+ 个）
3. **Copilot 对话窗口**（核心亮点，3 模式降级）
4. **11.5 周分阶段落地**（原 1-2 周 → 11.5 周）

**下一步建议**：
1. 本周内确定 **Deep Space** 主题（已推荐）+ Copilot 模式选择（推荐先做 A，外部 LLM）
2. 启动**阶段 0**（脚手架 + API 路由层）—— 这是后续所有模块的"地基"
3. 在阶段 0 完成后，**优先推进阶段 2（AI 与向量）**，因为这是 pks-db 的核心差异化能力

---

## 第五部分：未开放功能清单与开发计划

> 基于 2026-08-01 全量代码盘点，以下功能**后端已实现但 Dashboard 尚未暴露**。
> 所有功能均可通过 `POST /dsqp` JSON-RPC 调用，**无需后端新增端点**（复用现有 MCP/HTTP）。

### 5.1 已开放功能（13 个页面）

| 页面 | 覆盖能力 |
|------|---------|
| 概览 | `/api/info` `/api/health` `/api/metrics` |
| 表管理 | `create_table` / `list_tables` / drop |
| 数据浏览 | `dsqp_execute query` 分页 |
| 查询编辑器 | DSQP JSON-RPC + SQL 双模式 |
| 向量检索 | `search_similar` |
| 图谱浏览器 | `graph query_edge` 基础边查询 |
| Agent Memory | `memory remember/recall/forget` |
| GPU 加速 | `/api/gpu` + `/api/gpu/thresholds` |
| 国密安全 | `/api/crypto` SM2/3/4/9 自检 |
| 配置管理 | `/api/config` GET/PUT/RELOAD 9 段全量 |
| 连接设置 | DB API Key + LLM 配置 |
| Copilot | AI 原生（LLM + Function Calling）+ 规则降级 |

### 5.2 未开放功能（后端已支持）

#### P0 — 高优先级（核心运维能力）

| # | 功能模块 | DSQP 路径 | 说明 |
|---|---------|-----------|------|
| 1 | **备份与恢复** | `admin` tool: `backup`/`restore` | 数据安全刚需，一键备份/恢复到指定路径 |
| 2 | **事务管理** | `dsqp_execute operation=transact` mode: `saga`/`pipeline`/`begin`/`commit`/`rollback` | 分布式事务可视化 |
| 3 | **实时订阅 (Watch)** | `dsqp_execute operation=watch` action: `start`/`poll`/`push`/`stop` + SSE `/dsqp/events/:id` | 实时数据变更推送 |
| 4 | **Embedding Playground** | `actuate auto_embed_config/status/auto_embed` | 配置 6 家 provider，在线测试向量生成 |
| 5 | **向量索引维护** | `actuate compact`/`merge`/`alt_index`/`camal_tune`/`camal_status` | 压缩/合并/重建/调参 |

#### P1 — 中优先级（高级 AI 能力）✅ 已完成

| # | 功能模块 | DSQP 路径 | Dashboard 页面 | 状态 |
|---|---------|-----------|---------------|------|
| 6 | **高级图谱** | `graph top_nodes`/`query_degree`/`path`/`kg_add`/`kg_query`/`kg_stats` | `/graph-advanced` | ✅ |
| 7 | **视图管理** | `actuate create_view`/`drop_view`/`query_view` | `/views` | ✅ |
| 8 | **DiskANN 搜索** | `actuate diskann_search` | `/vector-tools` | ✅ |
| 9 | **批量向量搜索** | `actuate batch_vector_search` | `/vector-tools` | ✅ |
| 10 | **向量范围搜索** | `actuate vector_range_search` | `/vector-tools` | ✅ |
| 11 | **向量去重** | `actuate dedup_vector` | `/vector-tools` | ✅ |
| 12 | **列式存储** | `graph columnar_scan`/`columnar_filter`/`columnar_aggregate`/`columnar_create` | `/columnar` | ✅ |
| 13 | **批量导入** | DSQP `insert`/`update` 数组模式 | `/bulk-import` | ✅ |

#### P2 — 低优先级（无对外 API，需后端补端点）

| # | 功能模块 | 状态 | 说明 |
|---|---------|------|------|
| 14 | **分布式集群管理** | 后端完整（election/replication/snapshot），**无 HTTP/MCP 端点** | 需后端先补集群运维 API（列入 `src/doc/20260805-todo.md` #12） |
| 15 | **TransQL 调试** | 内嵌推理组件，随查询自动运行 | 无法独立调用 |
| 16 | **空间检索 (R-Tree)** | `spatial_build_index` + 空间查询，DSQP 内部支持 | 可暴露 |

### 5.3 开发优先级

**第一批（P0）**：备份恢复 → 事务管理 → Embedding Playground → 向量索引维护 → Watch 实时订阅
**第二批（P1）**：高级图谱 → 视图管理 → 批量搜索系列
**第三批（P2）**：待后端补 API 后再开发