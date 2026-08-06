# region_prune + zone_map_pruner + region_bridge + plugin_adapter + local_file + object_store 模块审核报告

**日期**: 2026-08-07  
**审核者**: ZCode  
**基线 commit**: `master`（2a0f4de6）  
**范围**:
- `src/storage/bitcask_backend/region_prune.rs`（162 行）— Region 级裁剪扫描实现
- `src/storage/bitcask/region/zone_map_pruner.rs`（50 行）— ZoneMap/Bloom 裁剪 trait
- `src/storage/filter_optimizer/region_bridge.rs`（154 行）— RegionMeta → TableFilterContext 桥接
- `src/storage/auto_embed/plugin_adapter.rs`（41 行）— EmbeddingPlugin → EmbeddingProvider 适配器
- `src/storage/tiered_store/backends/local_file.rs`（243 行）— 本地盘块级冷层后端
- `src/storage/tiered_store/backends/object_store.rs`（278 行）— 对象存储冷层后端

**核验方式**: 逐文件 Read + grep 全仓引用点确认生产接线 + 反证尝试

---

## 0. 范围与基线

六个文件分属不同子模块，但共同构成"冷层存储 + Region 裁剪"基础设施：

| 文件 | 职责 | 关键类型 |
|------|------|----------|
| `region_prune.rs` | Region 级扫描 + 过滤 | `sealed_region_metas_impl` / `scan_filtered_in_regions_impl` |
| `zone_map_pruner.rs` | ZoneMap/Bloom 裁剪 trait | `ZoneMapPruner` trait |
| `region_bridge.rs` | RegionMeta → filter context | `build_filter_context` |
| `plugin_adapter.rs` | EmbeddingPlugin 适配 | `PluginEmbeddingProvider` |
| `local_file.rs` | 本地盘冷存 | `LocalFileBlockPersistence` |
| `object_store.rs` | 对象存储冷存 | `ObjectStoreBlockPersistence` |

---

## 1. 保留勿动（经典组件）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|---------------------|
| `local_file.rs` 原子写 | `local_file.rs:97-103` | `.blk.tmp` → `write_all` → `sync_all` → `rename`，崩溃安全 |
| `local_file.rs` table 隔离 | `local_file.rs:124-136` | handle 前缀必须匹配 `sanitize_table(table)`，跨表读隔离 |
| `local_file.rs` sanitize_table | `local_file.rs:33-44` | 非 alphanumeric/underscore → `_`，defense-in-depth 防路径遍历 |
| `object_store.rs` 专用 runtime | `object_store.rs:49-50` | `Runtime::new()` 独立 tokio runtime 桥接 async→sync，避免与上层 runtime 嵌套 |
| `object_store.rs` 配置驱动后端选择 | `object_store.rs:78-119` | memory/local/s3 三元组，feature gate `#[cfg(feature = "object-store")]` 正确 |
| `region_bridge.rs` 空 range → Null 保守策略 | `region_bridge.rs:40-43` | `min: None` → `ColumnValue::Null`，FilterOptimizer 保守放行 |
| `region_prune.rs` scan_in_regions 排序 | `region_prune.rs:102` | `rows.sort_unstable_by_key(|r| r.key)` 保证结果顺序确定性 |

---

## 2. 必须修（🔴）

**无。** 本批模块未发现当前可达的数据安全/正确性 🔴 漏洞。

---

## 3. 应该修（🟠）

### 🟠-1：`region_prune.rs` `scan_in_regions` 全量物化，无 batch_size 下推

**位置**：`region_prune.rs:79-104`

```rust
fn scan_in_regions(&self, table: &str, candidate_region_ids: &[u16]) -> PksResult<Vec<Row>> {
    ...
    self.engine
        .for_each_value_in_regions(table, &candidates, |value_bytes| {
            if let Some(row) = ... { rows.push(row); }
        })
        .map_err(...)?;
    rows.sort_unstable_by_key(|r| r.key);
    Ok(rows)
}
```

`for_each_value_in_regions` 把所有候选 region 的行一次性推入 `Vec<Row>`，然后内存排序。无 `batch_size` 限制，无流式返回。

**影响面**：🟡 低。Region 裁剪本意就是缩小扫描范围，候选 region 数量通常有限（表被分成的 region 数）。但如果一张表有上千个 region 且大部分被裁剪掉，剩余候选仍可能很大。

**反证尝试**：grep `for_each_value_in_regions` 调用方，确认只有 `scan_filtered_in_regions_impl` 和 `region_prune_tests`。推翻失败。

**修复方向**：改为流式迭代器（`impl Iterator<Item=Row>`），或至少加 `batch_size` 分批处理。

---

## 4. 可以修（🟡）

### 🟡-1：`local_file.rs` / `object_store.rs` `sanitize_table` 同名不同实现

两个文件各有一份完全相同的 `sanitize_table` 函数（`local_file.rs:33-44` / `object_store.rs:33-44`）。可提取到 `tiered_store::utils`。

### 🟡-2：`object_store.rs` `block_on` 在 tokio 上下文中可能 panic

`object_store.rs:138-139`:
```rust
self.rt.block_on(async move { store.put(&path, payload).await })
```

如果 `ObjectStoreBlockPersistence` 的方法被在 tokio runtime 内的任务调用（例如 evict 后台线程用 `tokio::spawn`），`block_on` 会 panic（"cannot start runtime from within a runtime"）。

**当前可达性**：🟡 低。`BlockPersistence` trait 是 sync，evict 路径通常用 `spawn_blocking` 或独立线程，不在 tokio 上下文中。但未来若改为 async evict，此问题会触发。

### 🟡-3：`plugin_adapter.rs` 透传 panic

`plugin_adapter.rs:25-31` 直接透传 `plugin.embed()` / `plugin.embed_batch()` 返回值。底层插件 panic 会直接上抛，无恢复。作为 thin adapter 这是可接受的，但值得记录。

---

## 5. 系统性观察

### 观察 1：冷层后端是"好架构、小瑕疵"的典型

`BlockPersistence` trait 支持多后端（当前已实现 `LocalFile` / `ObjectStore` / `SharedWal` / `Remote` 四个），本报告 scope 仅覆盖前两个。atomic write、table isolation、sanitize 都正确。主要瑕疵是 `sanitize_table` 重复实现和 `block_on` 潜在 panic——都是小问题，不影响当前正确性。

### 观察 2：Region 裁剪链路完整但依赖 BitcaskBackend 专属 API

`region_bridge.rs` 调用 `RegionMeta::sealed_regions()`，`region_prune.rs` 调用 `self.engine.for_each_value_in_regions`。这些方法定义在 `BitcaskBackend` 上，意味着 filter_optimizer 的 Region 裁剪能力**仅 BitcaskBackend 可用**，PaxBackend 未实现对应 trait。

如果未来 PaxBackend 也要接 Region 裁剪，需补充 `for_each_value_in_regions` 的 Pax 实现。

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作 | 结果 |
|----------|-----------|---------|------|
| 🟠-1 | `region_prune.rs:89-100` | grep `for_each_value_in_regions` 调用方仅 `scan_in_regions`，确认无 batch/stream 分页 | 推翻失败 → 保留 |
| 🟡-1 | `local_file.rs:33` / `object_store.rs:33` | 逐行对比两文件 sanitize_table，确认完全一致（同构替换） | 推翻失败 → 保留 |
| 🟡-2 | `object_store.rs:138` | 确认 `BlockPersistence` trait 是 sync，但未限制调用方必须在非 tokio 线程；未来 async evict 可能触发 panic | 推翻失败 → 保留 |
| 🟡-3 | `plugin_adapter.rs:25-31` | 确认 embed/embed_batch 无 panic 防护（无 std::panic::catch_unwind） | 推翻失败 → 保留 |
| 观察 2 | `region_prune.rs:15` / `region_bridge.rs:21` | grep `for_each_value_in_regions` / `sealed_regions` 在 pax_backend/ → 零命中 | 推翻失败 → 保留 |
