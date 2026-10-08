# 01 — 集群配置与管理（Dashboard 缺口）

> ✅ **已实现（2026-08-21 复核关闭）**：`Cluster.tsx` 三 Tab（拓扑总览/集群配置/运维操作）已落地，`replication_factor`/`auto_split`/`cdc_enabled` 等配置项与 scale/drain/backup/restore 运维操作均已接通。本文转为历史规格参考。遗留增强见 [plan26](../plans/plan26-dashboard-config-completion.md)（集群 nodes 拓扑编辑 = 阶段 3.3）。
>
> **优先级**：🔴 P0　|　**对应后端**：`crates/pks-config/src/cluster.rs` + `src/distributed` + `crates/pks-mcp/src/admin/cluster.rs`
> **前端现状（2026-08-09 初版）**：**完全无页面**。`App.tsx` 31 条路由，0 条集群相关入口。

---

## 1. 后端能力

### 1.1 集群配置段 `[cluster]`（`crates/pks-config/src/cluster.rs`）

| 配置项 | file:line | 类型 | 默认值 | 简述 |
|:---|:---|:---|:---|:---|
| `local_id` | `cluster.rs:31` | `NodeId`（u32，1 起）| `1` | 本节点 ID |
| `nodes` | `cluster.rs:33` | `Vec<NodeSpec>` | `[]`（空=单节点）| 节点列表 |
| `replication_factor` | `cluster.rs:35` | `u32` | `1` | 复制因子（多数派 = rf/2+1）|
| `enabled` | `cluster.rs:37` | `bool` | `false` | 启用分布式（false=纯单机引擎）|
| `mode` | `cluster.rs:39` | `Coupled`/`Disaggregated` | `coupled` | 耦合（存算一体）/ 存算分离 |
| `auto_split` | `cluster.rs:42` | `bool` | `false` | 自动分片分裂开关 |
| `auto_split_threshold` | `cluster.rs:44` | `u64` | `100000` | 自动分裂写入阈值 |
| `auto_scale` | `cluster.rs:46` | `bool` | `false` | 自动扩缩容开关 |
| `cdc_enabled` | `cluster.rs:49` | `bool` | `false` | CDC 变更捕获开关 |
| `compute_local_cache` | `cluster.rs:52` | `bool` | `false` | 计算节点本地缓存 |

> ⚠️ **`[cluster]` 段无 ENV 覆盖**（`env_override.rs` 未覆盖），只能改 TOML 或 `PUT /api/config`。

### 1.2 节点项 `[[cluster.nodes]]`（`cluster.rs:74-86`）

| 字段 | file:line | 简述 |
|:---|:---|:---|
| `id` | `cluster.rs:75` | 节点 ID |
| `rpc_addr` | `cluster.rs:80` | `host:port`（MCP/DSQP 端口，Raft 内部端口自动 +1）|
| `rack_id` | `cluster.rs:85` | 机架 ID（可选，启用 rack-aware 放置）|

### 1.3 运行时集群管理 API（已实现，前端未接）

| 端点 | file:line | 方法 | 功能 |
|:---|:---|:---|:---|
| `/api/cluster` | `http.rs:707` | GET | 集群整体状态（shard 拓扑/leader/term）|
| `/api/cluster/nodes` | `http.rs:713` | GET | 节点列表（id/addr/role/状态）|
| `/api/cluster/scale` | `http.rs:719` | POST | 扩缩容（target_count）|
| `/api/cluster/drain` | `http.rs:725` | POST | 节点排水（迁移数据后下线）|
| `/api/cluster/backup` | `http.rs:731` | POST | 集群级备份 |
| `/api/cluster/restore` | `http.rs:737` | POST | 集群级恢复 |

### 1.4 运行时可调（`set_` 方法）

| 方法 | file:line | 功能 |
|:---|:---|:---|
| `set_auto_split` | `distributed/runtime.rs:225` | 运行时开关自动分裂 |
| `set_auto_scale` | `distributed/runtime.rs:259` | 运行时开关自动扩缩容 |
| `set_target_count` | `distributed/scaler.rs:229` | 扩缩容目标节点数 |

---

## 2. 前端现状

- **零集群页面**。`App.tsx` 31 条路由无任何集群/节点/shard/scale 相关入口。
- `BackupRestore.tsx` 只做**表级/库级**备份恢复（DSQP `admin` action=backup/restore），**不是集群级**管理。
- `Config.tsx` 通用编辑器能 fallback 渲染 `[cluster]` section，但 `nodes` 数组在 JSON 编辑器里极难操作，且无拓扑可视化。

---

## 3. 缺口描述

分布式是 PKS-DB 五大部署形态之一，dashboard 完全没有：
1. **集群拓扑可视化** — 节点列表、角色（Leader/Follower）、shard 分布、健康状态
2. **集群配置** — `enabled`/`mode`/`replication_factor`/`auto_split`/`auto_scale`/`cdc_enabled` 等开关与参数
3. **节点管理** — 查看节点详情、扩缩容、排水下线
4. **集群备份/恢复** — 调 `/api/cluster/backup`·`restore`（区别于表级备份）

---

## 4. 建议 UI 设计

新建 `dashboard/src/pages/Cluster.tsx`，路由 `/cluster`，Sidebar 新增「集群管理」入口。

### 页面布局（Tab 式）

**Tab 1 — 拓扑总览**
- 顶部状态卡：`enabled` / `mode`（coupled/disaggregated）/ `replication_factor` / 节点数 / shard 数
- 节点表格：`id` / `rpc_addr` / `rack_id` / 角色（Leader/Follower）/ 状态（serving/Joining/Draining）/ 最后心跳
- 简易拓扑图（可选）：节点 → shard 映射

**Tab 2 — 集群配置**
- 表单字段：`enabled`（开关）、`mode`（下拉）、`replication_factor`（数字）、`auto_split`（开关）+ `auto_split_threshold`（数字）、`auto_scale`（开关）、`cdc_enabled`（开关）、`compute_local_cache`（开关）
- 保存 → `PUT /api/config`（body: `{config: {cluster: {...}}, persist: true}`）
- ⚠️ 标注：`local_id`/`nodes` 属于启动期拓扑，修改需重启（标灰只读 + 提示「在 pks.toml 中配置」）

**Tab 3 — 运维操作**
- 扩缩容：输入 target_count → `POST /api/cluster/scale`
- 节点排水：选节点 → `POST /api/cluster/drain`
- 集群备份：输入路径 → `POST /api/cluster/backup`
- 集群恢复：输入路径 → `POST /api/cluster/restore`（带二次确认）

---

## 5. API 对接

```
// 读取
GET /api/cluster            → { shards: [...], leader, term, ... }
GET /api/cluster/nodes      → { nodes: [{ id, rpc_addr, role, state }] }
GET /api/config             → { config: { cluster: {...} } }

// 配置修改
PUT /api/config             ← { config: { cluster: { auto_split: true, ... } }, persist: true }

// 运维
POST /api/cluster/scale     ← { target_count: 3 }
POST /api/cluster/drain     ← { node_id: 2 }
POST /api/cluster/backup    ← { path: "..." }
POST /api/cluster/restore   ← { path: "..." }
```

`dashboard/src/lib/api.ts` 需新增 `getCluster()` / `getClusterNodes()` / `clusterScale()` / `clusterDrain()` / `clusterBackup()` / `clusterRestore()`。

---

## 6. 注意事项

- **`[cluster]` 无 ENV 覆盖**：所有集群配置只能走 TOML 或 `PUT /api/config`。
- **`local_id`/`nodes` 是启动期拓扑**：运行时改不了（节点列表在启动时建 Raft 组），UI 应标只读 + 提示改 `pks.toml` 后重启。
- **`auto_split`/`auto_scale` 可运行时热切换**：经 `PUT /api/config` 或后端 `set_auto_split`/`set_auto_scale`（已有）。
- **集群备份 vs 表级备份**：`POST /api/cluster/backup`（多 shard manifest）vs DSQP `admin` backup（单表/库），两者不同，UI 要区分入口。
- **存算分离模式**：`mode = disaggregated` 时拓扑含无状态计算节点，Tab 1 拓扑需区分存储节点与计算节点。
