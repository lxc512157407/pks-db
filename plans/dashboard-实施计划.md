# Dashboard 实施计划（按优先级，可落地执行）

## 核心原则：不重复造轮子

pks-db 已有 **4 种传输层**，全部 76 个 DSQP 操作都已暴露：

| 传输层 | 端点 | 用途 |
|--------|------|------|
| **HTTP DSQP** | `POST /dsqp` | 机器/微服务直通（所有操作） |
| **MCP** | `POST /mcp` | AI Agent（JSON-RPC 2.0） |
| **SQL** | `POST /sql` | 人类/BI 工具 |
| **stdio** | `pks-db --dsqp` | CLI / 子进程 |
| **DLL** | 动态链接库 | 嵌入式调用 |

**前端 Dashboard 的数据通道**：

```
┌─────────────────────────────────────────────────────┐
│  Dashboard 前端                                      │
│                                                     │
│  ┌──────────────┐  ┌────────────┐  ┌─────────────┐ │
│  │ /dsqp 通道    │  │ /api 通道   │  │ /sql 通道   │ │
│  │ (CRUD/向量/   │  │ (聚合只读)  │  │ (SQL编辑器) │ │
│  │  图谱/记忆...) │  │            │  │             │ │
│  └──────┬───────┘  └─────┬──────┘  └──────┬──────┘ │
└─────────┼─────────────────┼────────────────┼────────┘
          │                 │                │
          ▼                 ▼                ▼
    POST /dsqp        GET /api/*        POST /sql
    (已有，复用)       (仅 6 个聚合端点)   (已有，复用)
```

### 后端只需要 6 个聚合端点（已实现）

| 端点 | 方法 | 为什么不能用 DSQP？ |
|------|------|-------------------|
| `/api/info` | GET | 聚合版本+表列表+缓存统计，一次调用 |
| `/api/health` | GET | 计算健康度（error_rate → healthy/warning/critical） |
| `/api/metrics` | GET | 聚合 PksMetrics + CacheStats，Dashboard 概览页一次拉取 |
| `/api/config` | GET | 序列化 PksConfig（DSQP 没有配置读取操作） |
| `/api/config` | PUT | 校验+接受新配置 |
| `/api/config/reload` | POST | 触发热重载 |

### 前端所有其他功能直接调 /dsqp

| 功能 | DSQP 操作 | 示例请求 |
|------|----------|---------|
| 建表 | `create_table` | `{"operation":"create_table","table":"users","fields":[...]}` |
| 删表 | `drop_table` | `{"operation":"drop_table","table":"users"}` |
| 列表 | `select` | `{"operation":"select","table":"users","pagination":{"limit":20,"offset":0}}` |
| 插入 | `insert` | `{"operation":"insert","table":"users","data":{...}}` |
| 向量搜索 | `vectorsearch` | `{"operation":"vectorsearch","table":"items","vector":[...],"top_k":10}` |
| 混合搜索 | `hybridsearch` | `{"operation":"hybridsearch","table":"docs","query_text":"关键词","vector":[...]}` |
| 全文搜索 | `textsearch` | `{"operation":"textsearch","table":"docs","query_text":"关键词"}` |
| 图谱查询 | `graphqueryedge` | `{"operation":"graphqueryedge","table":"graph","src":"A"}` |
| KG 查询 | `kg_query` | `{"operation":"kg_query","table":"kg","subject":"X"}` |
| GraphRAG | `graph_rag_search` | `{"operation":"graph_rag_search","table":"rag","query_text":"..."}` |
| 记住 | `remember` | `{"operation":"remember","table":"mem","data":{"content":"..."}}` |
| 回忆 | `recall` | `{"operation":"recall","table":"mem","query_text":"...","top_k":5}` |
| 备份 | `backup` | `{"operation":"backup","backup_path":"/tmp/bak"}` |
| 恢复 | `restore` | `{"operation":"restore","backup_path":"/tmp/bak"}` |

---

## 实施阶段

### 阶段 1：前端脚手架 + API 客户端 ✅ 已完成

| 任务 | 输出 | 状态 |
|------|------|------|
| Vite + React + TypeScript + Tailwind | `dashboard/` 目录 | ✅ Vite 8 / React 19 / TS 6 / Tailwind 3 |
| UI 组件库 | 基础 UI 组件 | ✅ 改用 lucide-react + 自定义 Tailwind 组件（未引入 shadcn/ui） |
| API 客户端封装 | `lib/api.ts`（/dsqp + /api + /sql 三通道） | ✅ |
| LLM 集成层 | `lib/llm.ts`（Function Calling + MCP 工具自动发现） | ✅ 计划外补充 |
| 工具函数 | `lib/utils.ts`（cn / formatNumber / formatLatency / formatPercent） | ✅ |
| 路由 + 侧边栏 | Deep Space 主题布局 | ✅ 4 分组 22 个导航项 |
| 构建产物 | `dashboard/dist/` | ✅ 已生成 |

### 阶段 2：核心页面 ✅ 已完成

| 页面 | 数据通道 | 说明 | 状态 |
|------|---------|------|------|
| Overview 概览 | `GET /api/metrics` + `/api/info` | QPS/延迟/缓存/表数卡片 + 5 秒自动刷新 | ✅ |
| 表管理 | `POST /dsqp` create_table/list_tables | 表列表 + 建表 | ✅ |
| 数据浏览 | `POST /dsqp` select | 表格 + 分页 + 过滤 | ✅ |
| 查询编辑器 | `POST /dsqp` 或 `POST /sql` | 编辑器 | ✅ |
| 配置管理 | `GET/PUT /api/config` | 配置表单 | ✅ |
| 批量导入 | `POST /dsqp` insert | 计划外补充 | ✅ |

### 阶段 3：AI 差异化页面 ✅ 已完成

| 页面 | 数据通道 | 说明 | 状态 |
|------|---------|------|------|
| 向量检索 Playground | `POST /dsqp` vectorsearch | 输入向量/文本，看 Top-K | ✅ |
| 图谱浏览器 | `POST /dsqp` graphqueryedge | 图可视化 | ✅ |
| GraphRAG 测试 | `POST /dsqp` graph_rag_search | 整合进 GraphAdvanced / Copilot | ✅ |
| Agent Memory | `POST /dsqp` remember/recall | 记忆列表 + 召回测试 | ✅ |
| Embedding Playground | `POST /dsqp` auto_embed | 计划外补充 | ✅ |
| 向量工具集 | `POST /dsqp` 多操作 | 计划外补充 | ✅ |
| 索引维护 | `POST /dsqp` 索引操作 | 计划外补充 | ✅ |
| 高级图谱 | `POST /dsqp` kg_query / graph_rag_search | 计划外补充 | ✅ |
| 视图管理 | `POST /dsqp` view 操作 | 计划外补充 | ✅ |
| 列式存储 | `POST /dsqp` columnar 操作 | 计划外补充 | ✅ |
| GPU 加速 | `POST /api` gpu 端点 | 计划外补充 | ✅ |
| 国密安全 | `POST /api` crypto 端点 | 计划外补充 | ✅ |

### 阶段 4：Copilot 对话窗口 ✅ 已完成

| 任务 | 说明 | 状态 |
|------|------|------|
| 对话 UI | 全页对话 + 工具调用中间步骤可视化 | ✅ |
| 模式 A：LLM | `lib/llm.ts` chatWithTools → Function Calling → DSQP 执行 | ✅ |
| 模式 B：规则降级 | `parseIntent` + `summarize`（无 LLM 时） | ✅ |
| 模式切换 | auto / llm / rule 三态切换 | ✅ |
| MCP 工具发现 | `discoverTools()` 启动时拉取 | ✅ |

### 阶段 4.5：运维页面（计划外补充）✅ 已完成

| 页面 | 说明 | 状态 |
|------|------|------|
| BackupRestore | 备份/恢复 | ✅ |
| Transact | 事务管理 | ✅ |
| Watch | 实时订阅 | ✅ |
| Settings | 连接设置（LLM 配置入口） | ✅ |
| Spatial | 空间数据 | ✅ |

---

## 已完成

### 后端

- [x] 后端 admin 模块（`src/mcp/admin/`）：6 个聚合端点
- [x] 路由注册（`src/mcp/http.rs`）：`/api/*` 分发
- [x] 编译验证通过（`cargo build --features http-server` exit 0）

### 前端

- [x] 阶段 1：脚手架 + API 客户端（`dashboard/` 目录、Vite 8 + React 19 + TS 6 + Tailwind 3）
- [x] 三通道 API 客户端（`lib/api.ts`：/dsqp + /api + /sql）
- [x] LLM 集成层（`lib/llm.ts`：Function Calling + MCP 工具发现）
- [x] Deep Space 主题布局 + 侧边栏（`components/Sidebar.tsx`，4 分组 22 项）
- [x] 阶段 2：5 个核心页面（Overview / Tables / Browser / QueryEditor / Config）
- [x] 阶段 3：4 个 AI 页面（VectorSearch / GraphBrowser / Memory / GraphRAG 整合）+ 8 个补充页面
- [x] 阶段 4：Copilot 对话窗口（LLM + 规则双模式）
- [x] 阶段 4.5：5 个运维页面（BackupRestore / Transact / Watch / Settings / Spatial）
- [x] 路由注册 22 条（`App.tsx`）
- [x] 构建产物生成（`dashboard/dist/`）

### 数据统计

- 计划页面数：9（阶段 2 五个 + 阶段 3 四个）
- 实际页面数：22（含阶段 4 Copilot + 阶段 4.5 运维 5 个）
- 完成率：4 个阶段全部交付，超额 13 个页面

---

## 后续待办（可选）

- [x] ~~计划文件曾提到的 `lib/dsqp.ts`（76 个操作类型化封装）未独立成文件，逻辑分散在 `lib/api.ts` 与各页面中~~ → ✅ 已完成（`dashboard/src/lib/dsqp.ts`）
- [x] ~~Monaco 编辑器未接入 QueryEditor（当前为简化实现）~~ → ✅ 已完成（`QueryEditor.tsx:4 import Editor from '@monaco-editor/react'`）
- [x] ~~力导向图可视化未确认是否完整接入 GraphBrowser~~ → ✅ 已完成（`GraphBrowser.tsx:4 react-force-graph-2d` + graphData 渲染）
- [x] ~~文档同步：本文件原"已完成"清单长期未更新~~ → 本次已更新

## 2026-08-05 审计复核更新（基于 `docs/AUDIT-SOP.md`）

> 以下为独立审计复核结论，已逐条 grep 源码验证。

| # | 核查项 | AUDIT-SOP 原结论 | 源码验证结论 |
|---|--------|-----------------|-------------|
| 1 | `apply_mapping` / `transform_array` 死代码 | 类别 1 C2：整条转换路径无调用点 | **已修复**：`src/datafusion/copy_engine.rs:398` 已调用 `apply_mapping_with_defaults` |
| 2 | B2 `localized=true` 不 `swap_to_local` | 类别 6：meta/provider 背离 | **已修复**：`src/datafusion/router.rs:221-250` 有完整 B2 修复（落盘 + swap_to_local） |
| 3 | `tokio::spawn` 无去重 | 类别 6：后台本地化 spawn 无去重 | **已修复**：`src/engine/mod.rs:459` 有 `try_start_localizing` DashSet 去重 |
| 4 | `update_task_progress` TOCTOU | 类别 7：读 task → 改 progress → 重序列化全部字段覆盖并发修改 | **已修复**：`src/datafusion/migration_tasks.rs:893` 有 `task_lock` per-task Mutex 串行化 |
| 5 | bitcask journal 无 fsync | 类别 2：undo-log 全量 JSON 重写 + 从不 fsync | **已修复**：`src/storage/bitcask/journal/core.rs:46,51,59` 有 `sync_data`/`sync_all` |
| 6 | Monaco 编辑器 | 待接入 | ✅ **已完成**（`QueryEditor.tsx` 已接入 `@monaco-editor/react`） |
| 7 | 力导向图可视化 | 未确认完整接入 | ✅ **已完成**（`GraphBrowser.tsx` 已接入 `react-force-graph-2d`） |
| 8 | `lib/dsqp.ts` 独立封装 | 未独立成文件 | ✅ **已完成**（`dashboard/src/lib/dsqp.ts`） |

**新增未完成项（审计首次披露）**：

| # | 未完成项 | 优先级 | 说明 |
|---|---------|--------|------|
| 1 | `/api/foreign/progress/:source/:table` SSE 进度端点 | 🔴 | `import.rs` 无 SSE handler，用户只能轮询任务详情 |
| 2 | `migration_checkpoints` 独立系统表 | 🔴 | 当前复用 `__migration_tasks`，断点数据与任务元数据耦合 |
| 3 | CopyEngine 绕过 executor 层表锁 | 🔴 | ✅ **已修复**：`copy_engine.rs:678` 已加 `acquire_write_lock` |
| 4 | 外部表 catalog 重启不持久化 | 🔴 | `__foreign_tables` 持久化 meta 但不恢复 catalog 条目 |
| 5 | CopyEngine SQL 拼接理论注入面 | 🟠 | `validate_condition` + DataFusion 双重防护，残余理论面 |
| 6 | 文件导入 `collect()` 全量物化 | 🟠 | `file_reader.rs` 多处 `.collect()` 全量加载，大文件可能 OOM |
| 7 | resume 用位置而非内容做幂等键 | 🟠 | `last_offset` 无 ORDER BY 保证，源数据行序变化时数据遗漏/重复 |
| 8 | CDC 数据库 binlog 订阅 | 🟠 | `src/distributed/cdc.rs` 仅有 Raft/WAL CDC，无数据库 binlog |
| 9 | 分布式集群管理无 HTTP/MCP 端点 | 🟡 | `src/distributed/` 库级实现完整，无 HTTP 端点 |
| 10 | SQL DDL `ALTER TABLE` / `DROP TABLE` 缺口 | ⚪ | 按业务排期 |
| 11 | 类型系统 Date/Decimal/Enum DDL 完整支持 | ⚪ | 按业务排期 |

完整清单见：`docs/todo.md`（已合并原 `src/doc/20260805-todo.md` 等全部历史 todo 文件）
