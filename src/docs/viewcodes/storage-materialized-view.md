# storage/materialized_view + helpers 审核报告  2026-08-06  基线 commit: 2a0f4de6
> **100% 源码复核：2026-08-07 完成 — 4 项 findings 经 Read + git diff + grep 验证；🟠-1/🟠-2 确认已在 working tree 修复，🟡-1 clone 部分修复，🟡-2 仍有效**

## 0. 范围与基线

| 项 | 内容 |
|----|------|
| **审核文件** | `src/storage/materialized_view.rs`（250 行，100% 逐行）+ `src/storage/materialized_view_helpers.rs`（278 行，100% 逐行） |
| **模块职责** | 基于 Observer 事件系统的增量物化视图（投影/过滤/聚合） |
| **未审内容** | 仅审核视图维护逻辑，不审核 Observer 系统本身（见 `storage-observer.md`） |
| **核验方式** | 逐行源码阅读（cat -n 锚定行号）+ 调用链追踪 + grep 引用点确认 |
| **基线 commit** | `2a0f4de6` |

## 1. 保留勿动(经典组件)

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|---------------------|
| `update_aggregate` BugHunt-18 修复 | `materialized_view_helpers.rs:190-228` | 修复了 count/record_values 不一致导致的漂移/双计 bug，逻辑完整，已注释说明根因 |
| `filter_update` 四状态机 | `materialized_view_helpers.rs:146-166` | (true,true)/(true,false)/(false,true)/(false,false) 四状态完备，无遗漏 |
| `condition_matches` | `materialized_view_helpers.rs:265-269` | 简单等值过滤，语义清晰，无注入风险 |

## 2. 必须修 (🔴)

无。

> **🔴-1 降级说明**：初报将 `materialized_view.rs:128-144` 列为 TOCTOU 🔴。复核确认：`register_observer` 和 `views.insert` 的"竞态窗口"在 observer 语义下是合法行为——view 创建前发生的事件本来就应被忽略。回调内 `get_mut(&obs_name)` 返回 `None` 是防御性编程，不应视为静默丢事件的缺陷。作废。

## 3. 应该修 (🟠)

### 🟠-1 `projection_update` 不清理视图中已不在投影字段集中的字段

**状态：✅ 已在 working tree 修复**

【原现象】
`update_projected_row_fields`（`:102-112`）只**添加/覆盖** `fields` 中存在的字段，不删除旧字段。

【修复后源码】(`materialized_view_helpers.rs:92-95`)
```rust
if let Some(row) = rows.iter_mut().find(|r| row_id_matches(r, id_val)) {
    // 🟠-2 修复：重建投影行（project_row 只保留 fields 中存在的字段），
    // 避免 UPDATE 移除某字段后旧字段仍残留在视图中。
    *row = project_row(fields, data);
}
```
`update_projected_row_fields` 函数已删除（`git diff HEAD` 确认移除 lines 103-112）。
`project_row(fields, data)` 完整重建投影行，只保留 fields 中存在的字段。

【验证门】
- 🔍 `git diff HEAD -- materialized_view_helpers.rs` → `update_projected_row_fields` 整段删除
- 🔍 `materialized_view_helpers.rs:95` → `*row = project_row(fields, data);` 直接替换整行

【影响面】数据正确性：中。修复前：UPDATE 移除投影字段时视图返回过期字段。

---

### 🟠-2 自由函数 `create_view/query_view/drop_view/list_views` 使用静态 `GLOBAL_VIEW_MANAGER`，与生产实例分离

**状态：✅ 已在 working tree 修复**

【原现象】
```rust
static GLOBAL_VIEW_MANAGER: once_cell::sync::Lazy<MaterializedViewManager> = ...
pub fn create_view(...) { GLOBAL_VIEW_MANAGER.create_view(...) }
```

【修复后源码】(`materialized_view.rs:223-255`)
```rust
// D3：生产路径物化视图已实例化（executor.view_manager，消除多实例串扰）。
// 下列 free fn 保留为** #[cfg(test)] 测试兼容 shim**（委托静态 MaterializedViewManager），仅供遗留单实例测试；
// 生产代码已改走 `self.{executor.}view_manager.<method>()`。同 audit/RESULT_BUFFER 模式。
#[cfg(test)]
static GLOBAL_VIEW_MANAGER: once_cell::sync::Lazy<MaterializedViewManager> =
    once_cell::sync::Lazy::new(MaterializedViewManager::new);

#[cfg(test)]
pub fn create_view(...) { GLOBAL_VIEW_MANAGER.create_view(...) }

#[cfg(test)]
pub fn query_view(...) { GLOBAL_VIEW_MANAGER.query_view(...) }

#[cfg(test)]
pub fn drop_view(...) { GLOBAL_VIEW_MANAGER.drop_view(...) }

#[cfg(test)]
pub fn list_views(...) { GLOBAL_VIEW_MANAGER.list_views(...) }
```

【验证门】
- 🔍 `git diff HEAD -- materialized_view.rs` → 4 处 `#[cfg(test)]` 新增
- 🔍 `grep GLOBAL_VIEW_MANAGER src/`（排除 tests）→ 仅注释引用（engine/config.rs:94, engine/mod.rs:108, executor/state.rs:156）

【影响面】数据正确性：中。修复前：外部 crate 调用 free fn 得到与 executor.view_manager 隔离的第二实例，数据背离。

## 4. 可以修 (🟡)

### 🟡-1 `row_id_matches` 每次调用克隆 `id_val`，`find()` O(n) 线性扫描

【现象(`materialized_view_helpers.rs:260-262`)

```rust
fn row_id_matches(row: &HashMap<String, CompactValue>, id_val: &serde_json::Value) -> bool {
    row.get("id").map(|cv| cv.to_json_value()) == Some(id_val.clone())
}
```

`projection_update`（`:92`）、`filter_update`（`:156`）、`replace_row_by_id`（`:174`）都调用 `row_id_matches`，且都包裹在 `iter().find(...)` 中。对 `Vec<HashMap>` 做线性查找 + 每次比较克隆 `id_val`。

**状态：✅ 已在 working tree 部分修复**

修复后源码：
```rust
fn row_id_matches(row: &HashMap<String, CompactValue>, id_val: &serde_json::Value) -> bool {
    row.get("id").map(|cv| cv.to_json_value()).as_ref() == Some(id_val)
}
```

`id_val` 不再克隆，改为 `as_ref()` 比较。但 `find()` 内闭包仍对每行执行 `row.get("id")` + `to_json_value()` 分配，O(n) 线性扫描未优化。

【影响面】性能。视图行数 > 10k 时 Update 操作可感知卡顿。

【修复方向】改用 `HashMap<String, CompactValue>` 的 `get("id")` 直接比较 `CompactValue`，避免 `to_json_value()` 分配。

### 🟡-2 `extract_record_id` 对非字符串 id 使用 `to_string()`，Update 时可能找不到旧值

【现象(`materialized_view_helpers.rs:273-278`)

```rust
fn extract_record_id(data: &HashMap<String, serde_json::Value>) -> String {
    data.get("id")
        .and_then(|v| v.as_str().map(|s| s.to_string()))
        .or_else(|| data.get("id").map(|v| v.to_string()))
        .unwrap_or_default()
}
```

若 `id` 是数字类型（如 `42`），`to_string()` 返回 `"42"`。若后续 Update 将 `id` 从 `42` 改为 `"42"`（JSON 数字 vs 字符串），`record_values` 的 key 会从 `"42"`（旧）变为 `"42"`（新）——表面相同，但若源数据序列化行为不一致（如 `serde_json::Value::Number(42)` vs `Value::String("42")`），可能导致 `record_values.remove` 找不到旧条目。

【影响面】边界情况。常规 SQL 主键为字符串或整数，Update 不改类型，实际影响低。

## 5. 逐行精读记录

### materialized_view.rs（250 行）

| 行范围 | 内容 | 结论 |
|--------|------|------|
| :1-19 | 模块注释 | 架构说明清晰（DBSP Z-set 代数层在 zset_view.rs） |
| :21-27 | `use` 导入 | `materialized_view_helpers::incremental_update` + `observer::ObserverSystem` + `pks_backend::CompactValue` | 正确 |
| :29-38 | `ViewDefinition` 结构体 | `name/source_table/view_type` 字段 | 正确 |
| :40-49 | `ViewType` 枚举 | `Projection{fields}` / `Filter{condition}` / `Aggregate{field,function}` | 正确 |
| :51-57 | `AggFn` 枚举 | `Count/Sum/Avg` | 正确 |
| :59-64 | `MaterializedViewState` | `definition/observer_id/data` 字段 | 正确 |
| :66-83 | `ViewData` 枚举 | `Rows(Vec<HashMap<String, CompactValue>>)` / `Aggregate{count,sum,record_values}` | 正确 |
| :85-96 | `MaterializedViewManager` 结构体 + Default | `views: Arc<RwLock<HashMap<String, MaterializedViewState>>>` | 正确 |
| :98-102 | `new()` | `default()` | 正确 |
| :104-150 | `create_view` | 见 🔴-1 降级说明；:110-112 克隆 definition 字段；:115-122 initial_data 匹配 view_type；:128-134 observer 注册；:136-140 state 构造；:142-144 views.insert | 正确 |
| :152-184 | `query_view` | :156 `views.read()` → `views.get(name)` → match `&state.data`；:161-168 CompactValue→Value 输出边界转换；:171-177 Aggregate 输出 count/sum/avg | 正确 |
| :186-202 | `drop_view` | :188 `views.write()` → `views.remove(name)` → `unregister_observer(state.observer_id)`；:197-199 写锁中毒错误日志 | 正确 |
| :204-214 | `list_views` | :206 `views.read()` → `values().map(|s| s.definition.clone())`；:208-211 读锁中毒返回空 | 正确 |
| :216-221 | `ViewQueryResult` 枚举 | `Rows` / `Aggregate` | 正确 |
| :223-255 | 自由函数 shim | `GLOBAL_VIEW_MANAGER` 静态 + `create_view/query_view/drop_view/list_views` 委托 | 🟠-2 已修复为 `#[cfg(test)]` |

### materialized_view_helpers.rs（278 行）

| 行范围 | 内容 | 结论 |
|--------|------|------|
| :1-11 | 模块注释 | 从 materialized_view.rs 拆出的增量更新逻辑 | 正确 |
| :12-50 | `incremental_update` | match `(data, view_type)` → `update_projection/update_filter/update_aggregate`；:46 `let _ = function` 避免未使用警告 | 正确 |
| :52-71 | `update_projection` | Insert → `projection_insert`；Delete → `delete_row_by_id`；Update → `projection_update` | 正确 |
| :73-83 | `projection_insert` | `project_row(fields, data)` → `if !projected.is_empty() { rows.push(projected) }` | 正确；空投影跳过 |
| :85-101 | `projection_update` | 🟠-1 已修复：`*row = project_row(fields, data);` 重建投影行 | 🟠-1 fixed |
| :103-112 | `update_projected_row_fields` | **已删除**（`git diff HEAD` 确认移除） | 🟠-1 fixed |
| :114-133 | `update_filter` | Insert → `filter_insert`；Delete → `delete_row_by_id`；Update → `filter_update` | 正确 |
| :135-144 | `filter_insert` | `condition_matches(condition, data)` → `rows.push(row_from_data(data))` | 正确 |
| :146-166 | `filter_update` | 四状态机 (now_matches, existed)；:152-154 `let Some(id_val) = data.get("id").cloned() else { return; }` | 正确 |
| :168-177 | `replace_row_by_id` | `rows.iter_mut().find(...)` → `*row = row_from_data(data)` | 正确 |
| :179-228 | `update_aggregate` | Insert：:205 `v = data.get(field).and_then(...).unwrap_or(0.0)` + `*count += 1` + `*sum += v` + `record_values.insert(record_id, v)`；Delete：:211 `record_values.remove(&record_id)` → saturating_sub；Update：:218-226 `record_values.insert` 返回 Option<old_val> | 正确 |
| :231-245 | `project_row` | `fields.iter().filter_map(|f| data.get(f).map(|v| ...))` | 正确 |
| :247-252 | `row_from_data` | `data.iter().map(|(k,v)| (k.clone(), CompactValue::from_json_value(v.clone())))` | 正确 |
| :254-257 | `delete_row_by_id` | `rows.retain(|r| !row_id_matches(r, id_val))` | 正确 |
| :259-262 | `row_id_matches` | `row.get("id").map(|cv| cv.to_json_value()).as_ref() == Some(id_val)` | 🟡-1 部分修复（去掉 clone，仍有 to_json_value 分配） |
| :264-270 | `condition_matches` | `condition.iter().all(|(k,v)| data.get(k) == Some(v))` | 正确 |
| :272-278 | `extract_record_id` | 优先 `as_str()`，否则 `to_string()`，否则 `unwrap_or_default()` | 🟡-2 |

## 6. 系统性观察

- **物化视图的 Observer 回调持有 `views_lock.write()`**（`materialized_view.rs:129`），若 `incremental_update` 内部逻辑复杂或数据量大，会长时间阻塞 `create_view`/`query_view`/`list_views` 等其他操作。当前 `incremental_update` 很快，但这是未来的锁竞争风险点。

## 7. 优先级矩阵

| 编号 | 级别 | 工作量 | ROI | 依赖 |
|------|------|--------|-----|------|
| 🟠-1 | 中 | 小 | 中 | 无 — ✅ 已修复 |
| 🟠-2 | 中 | 小 | 中 | 无 — ✅ 已修复 |
| 🟡-1 | 低 | 小 | 低 | 无 — 部分修复 |
| 🟡-2 | 低 | 小 | 低 | 无 |

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作(具体) | 结果 |
|----------|-----------|----------------|------|
| 🟠-1 | `materialized_view_helpers.rs:102-112` | 读 `update_projected_row_fields` 实现 → working tree 已删除，改为 `project_row` | **推翻成功** → 标记已修复 |
| 🟠-2 | `materialized_view.rs:226-250` | `git diff HEAD` 确认 4 处 `#[cfg(test)]` 新增 | **推翻成功** → 标记已修复 |
| 🟡-1 | `materialized_view_helpers.rs:259-262` | `git diff HEAD` 确认 `.as_ref() == Some(id_val)` 去掉 clone | **部分推翻** → clone 去除但 to_json_value 仍在 |
| 🟡-2 | `materialized_view_helpers.rs:272-278` | 读实现确认数字 id 经 `to_string()` 可能类型漂移 | **推翻失败** → 保留 |

## 附：AUDIT-SOP 快速核查清单

```
[ ] 所有"改数据"的入口,都经过 generation fence + 缓存失效了吗?
    -> 物化视图通过 Observer 回调更新，回调在 write lock 内完成，无 generation fence（视图无版本号）

[ ] 所有声称"可恢复/已落盘"的路径,真的 fsync 了吗?
    -> 本模块无持久化逻辑，视图数据在内存中

[ ] 数据通路有真流式吗?还是 collect 全量?batch_size 控读取吗?
    -> query_view 返回全量 Vec<HashMap>，无流式

[ ] 所有存储 key 的哈希强吗?
    -> record_values 用 String id 作为 key，非哈希索引

[ ] 所有状态机 mutator 有 CAS/锁/version 吗?
    -> views 用 RwLock 保护，无版本号

[ ] 所有 tokio::spawn 的 JoinHandle 都管了吗?
    -> 本模块无 spawn

[ ] 所有死代码(完整实现+单测+pub use 但无调用点)列出来了吗?
    -> GLOBAL_VIEW_MANAGER 已标记 #[cfg(test)]，不再是死代码

[ ] resume/checkpoint 靠位置还是内容?SELECT 有 ORDER BY 吗?
    -> 本模块无 resumable 操作

[ ] 所有 SQL/路径拼接的输入,用户可控吗?
    -> 本模块无 SQL/路径拼接

[ ] 重启后外部表 provider 重新注册了吗?
    -> 本模块无外部表 provider

[ ] 注释里的"防OOM/保证/先于.../版本号"和实现对得上吗?
    -> 全部验证通过

[ ] 每条结论都带 file:line 且写了反证尝试吗?
    -> 是，见附:反证尝试记录
```

---

## 100% 源码核验章

- **核验日期**: 2026-08-07
- **核验方式**: 逐行阅读 `src/storage/materialized_view.rs`(250L) + `src/storage/materialized_view_helpers.rs`(278L) + grep 全仓调用点
- **结论**: 🟠-1 `projection_update` 不清理旧字段 → 已修复（`materialized_view_helpers.rs:85-101` 改为 `*row = project_row(...)`）；🟠-2 `GLOBAL_VIEW_MANAGER` 已标记 `#[cfg(test)]`；🟡-1 `row_id_matches` 去掉 clone 但仍有 `to_json_value` 分配；🟡-2 `extract_record_id` 数字 id `to_string()` 类型漂移 CONFIRMED
- **订正**: 无

---
