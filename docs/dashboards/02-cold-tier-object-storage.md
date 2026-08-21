# 02 — 冷层/对象存储配置（Dashboard 缺口）

> ✅ **已实现（2026-08-21 复核关闭）**：`StorageTier.tsx` 已落地（冷层选择/object_store 8 字段/rpc target/保存/重载）。本文转为历史规格参考。**遗留一个断点**：页面调用的 `GET /api/storage/stats`·`POST /api/storage/test` 后端 handler 已写未路由（404），修复见 [plan26](../plans/plan26-dashboard-config-completion.md) 阶段 0.2。
>
> **优先级**：🔴 P0　|　**对应后端**：`src/config/subconfigs.rs` (`StorageConfig`/`ObjectStoreConfig`/`RpcStorageConfig`) + `src/storage/tiered_store/`
> **前端现状（2026-08-09 初版）**：无专门 UI。`Config.tsx` fallback 能渲染 `[storage]` 但嵌套结构难编辑。

---

## 1. 后端能力

### 1.1 存储段 `[storage]`（`subconfigs.rs:364-381`）

| 配置项 | file:line | 类型 | 默认值 | 简述 |
|:---|:---|:---|:---|:---|
| `cold_tier` | `subconfigs.rs:366` | `local_file`/`object_store`/`shared_wal`/`rpc` | `local_file` | 冷层后端类型 |

> ⚠️ **`[storage]` 段无 ENV 覆盖**，只能改 TOML 或 `PUT /api/config`。

### 1.2 对象存储 `[storage.object_store]`（`subconfigs.rs:312-326`）

| 配置项 | file:line | 类型 | 默认值 | 简述 |
|:---|:---|:---|:---|:---|
| `backend` | `subconfigs.rs:312` | `s3`/`azure`/`gcs`/`local`/`memory` | `"memory"` | 协议后端 |
| `endpoint` | `subconfigs.rs:314` | `String` | `""` | endpoint URL |
| `bucket` | `subconfigs.rs:316` | `String` | `"pks-db"` | bucket/container 名 |
| `prefix` | `subconfigs.rs:318` | `String` | `"cold"` | 对象 key 前缀 |
| `region` | `subconfigs.rs:320` | `String` | `""` | S3 region |
| `access_key_id` | `subconfigs.rs:322` | `String` | `""` | AK（建议走 ENV/IAM）|
| `secret_access_key` | `subconfigs.rs:324` | `String` | `""` | SK |
| `allow_http` | `subconfigs.rs:326` | `bool` | `false` | 允许非 HTTPS（MinIO 测试）|

### 1.3 RPC 存算分离 `[storage.rpc]`（`subconfigs.rs:349`）

| 配置项 | file:line | 类型 | 默认值 | 简述 |
|:---|:---|:---|:---|:---|
| `target_node` | `subconfigs.rs:349` | `u32` | `0` | RPC 存储节点 ID |

### 1.4 相关冷层能力（已实现，无配置 UI）

| 能力 | file:line | 简述 |
|:---|:---|:---|
| 冷块 GC | `tiered_store/`（`start_cold_gc`）| 后台清理无引用冷块 |
| 三后端可插拔 | `tiered_store/backends/` | `local_file`(默认) / `object_store`(feature) / RPC |
| `BlockPersistence` | `distributed/block_persistence.rs` | trait 补 table 维度 + 3 后端 |

---

## 2. 前端现状

- 无冷层/存储后端专门配置页面。
- `Config.tsx` 能 fallback 渲染 `[storage]`，但 `object_store` 是嵌套对象、`cold_tier` 是枚举，通用表单不友好（无下拉选后端类型、无凭据脱敏、无连接测试）。

---

## 3. 缺口描述

云原生（存算分离 + 对象存储冷层下沉 S3）是项目第五种部署形态，dashboard 没有：
1. **冷层后端选择** — `local_file` / `object_store` / `shared_wal` / `rpc` 切换
2. **对象存储凭据配置** — S3/OSS/MinIO 的 endpoint/bucket/AK/SK/region
3. **连接测试** — 配置后验证对象存储可达性
4. **冷块状态/统计** — 冷块数量、占用空间、GC 状态

---

## 4. 建议 UI 设计

新建 `dashboard/src/pages/StorageTier.tsx`，路由 `/storage-tier`，Sidebar 新增「存储分层」入口。

### 页面布局

**区域 1 — 冷层后端选择**
- 单选卡片：本地文件（`local_file`）/ 对象存储（`object_store`）/ 共享 WAL（`shared_wal`）/ RPC 存算分离（`rpc`）
- 选中 `object_store` → 展开凭据表单（区域 2）
- 选中 `rpc` → 展开 `target_node` 输入

**区域 2 — 对象存储配置（cold_tier=object_store 时显示）**
- 后端类型下拉：`s3` / `azure` / `gcs` / `local` / `memory`
- 表单字段：`endpoint` / `bucket` / `prefix` / `region`
- 凭据：`access_key_id` / `secret_access_key`（密码框 + 脱敏显示）
- `allow_http` 开关（标注「仅 MinIO 测试用」）
- **「测试连接」按钮** — 尝试 list 对象验证可达性（需后端新增测试端点，见 §6）

**区域 3 — 冷层统计（只读）**
- 冷块总数、总占用空间、GC 运行状态/最后执行时间

---

## 5. API 对接

```
// 读取
GET /api/config  → { config: { storage: { cold_tier: "local_file", object_store: {...}, rpc: {...} } } }

// 配置修改
PUT /api/config  ← { config: { storage: { cold_tier: "object_store", object_store: { backend: "s3", endpoint: "...", ... } } }, persist: true }
```

> 冷层统计需确认是否已有端点（当前 `GET /api/info` 可能含部分存储统计），若无则需后端补一个 `GET /api/storage/stats`。

---

## 6. 注意事项

- **`[storage]` 无 ENV 覆盖**：配置只走 TOML 或 `PUT /api/config`。
- **`object_store` feature 门控**：后端 `object_store` 后端依赖 Cargo feature `object-store`（`Cargo.toml`），关 feature 时不可用——UI 需探测 feature 状态（可经 `GET /api/info` 或单独标记）。
- **凭据安全**：`access_key_id`/`secret_access_key` 不应明文回显，`Serialize` 应脱敏（后端 `EmbedServiceConfig.api_key` 已有 `skip_serializing` 先例，`ObjectStoreConfig` 需确认是否同样脱敏）。建议后端返回时 SK 显示为 `***`。
- **连接测试需后端支持**：当前无「测试对象存储连接」API，建议新增 `POST /api/storage/test`（后端尝试 list bucket 根 prefix 返回 ok/error）。
- **`cold_tier` 切换需重启或谨慎**：冷层后端切换涉及冷块迁移，不应随意热切换——UI 需二次确认 + 提示风险。
