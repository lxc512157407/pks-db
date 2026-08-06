# src/cache/ 审核报告

2026-08-06 　审核者: ZCode 　基线 commit: `1f6030f7ea33c88a4c17ec0f2627fe49411a7b7f`

## 0. 范围与基线

| 项 | 内容 |
|----|------|
| **审了什么** | `src/cache/mod.rs`、`filter_plan.rs`、`fingerprint.rs`、`plan_cache.rs`、`result_cache.rs`、`ttl_bridge.rs` |
| **没审什么** | 同目录下全部 `*_tests.rs`、`*_tests.rs`、`bughunt*.rs`、`cov_r9_cache.rs` 等测试文件 |
| **基线** | 当前 HEAD (`1f6030f`)；行号以该 commit 为准 |
| **核验方式** | 逐文件精读 + `rg` 全仓引用点追踪；结论均经反证尝试 |

## 1. 保留勿动（经典组件）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|----------------------|
| `hash_field` 长度前缀指纹 | `fingerprint.rs:25-28` | 先写 `len(u64 LE)` 再写内容，是抗拼接碰撞的标准做法；`fingerprint` / `pattern_fingerprint` 两条热路径均依赖此不变量。 |
| `ResultCache::invalidate_table` 原子移除 | `result_cache.rs:77-88` | `write()` lock 内 `remove(table)` 拿到 Vec 后再逐条 `invalidate`，消除了“映射还在但缓存已删”的竞态窗口。 |
| `PlanCache::clear` 失效 + 同步 | `plan_cache.rs:58-61` | `invalidate_all()` 后紧跟 `run_pending_tasks()`，确保 moka 后台失效任务在返回前落账。 |

## 2. 必须修（🔴）

_无。_

## 3. 应该修（🟠）

### 🟠-1 `compile_single_filter` 对多运算符对象静默丢弃次要条件

| 项 | 内容 |
|----|------|
| **现象** | `compile_single_filter` 只检查 `$gte` / `$lte` 和 `$in`；当对象同时包含这两类与其他运算符（`$ne`、`$regex`、`$gt`、`$lt`、`$nin`、`$exists` 等）时，命中 `$gte/$lte` 分支即 `return`，其余运算符被整体丢弃。 |
| **file:line** | `filter_plan.rs:114-121`（`$gte/$lte` 优先匹配并 return）; `filter_plan.rs:122-125`（`$in` 仅在 `$gte/$lte` 均为 None 时才检查） |
| **根因** | 设计时假设过滤对象是单一运算符。但 `protocol::FilterOp`（`protocol/filter.rs:14-52`）明确支持 `Ne`、`Regex`、`Like`、`Exists`、`Nin`、`Size` 等 20+ 种运算符；`filter_plan::FilterOp`（`filter_plan.rs:19-30`）只实现了 `Eq / Range / Gt / Lt / In` 5 种，且 `compile_single_filter` 的 match 逻辑未做“多运算符 AND”合并。 |
| **验证门** | 反证：构造 `{"age": {"$gte": 25, "$ne": "unknown"}}` → 走 `gte = Some(25)` 分支 → `return FilterOp::Gt(25)`，`$ne` 未进入 `FilterOp`。`to_filters_map` 还原为 `{"age": {"$gte": 25}}`（`filter_plan.rs:54`），`$ne` 永久丢失。反证成功，结论保留。 |
| **影响面** | 生产路径可达：`CacheManager::prepare_filter` → `prepare_filter_with_cache` → `compile_single_filter`；`executor/select.rs:116` 和 `select.rs:124` 在无 `filter_id` 时都会调用 `prepare_filter`。命中缓存后，还原出的 HashMap 缺少次要运算符，`filter_rows` / `scan_filtered` 会返回多于/少于预期的行。 |
| **修复方向** | 方案 A（推荐）：对含未知运算符的对象直接不走缓存（`return fp` 但不 insert），保留原始 HashMap 路径；方案 B：扩展 `FilterOp` 为可携带原始 `Value` 的复合结构，`to_filters_map` 做完整还原。 |
| **工作量** | 中（需覆盖所有 `FilterOp` variant 的 round-trip 单测）。 |
| **副作用** | 方案 A 只影响缓存命中率，不影响正确性；方案 B 会放大 `FilterPlan` 内存占用，需评估。 |

## 4. 可以修（🟡）/ 暂不动（⚪）

### 🟡-1 `hex_encode` 多副本重复

| 项 | 内容 |
|----|------|
| **现象** | `fingerprint.rs:10` 以 `#[doc(hidden)] pub` 暴露 `hex_encode`，但仓库内现有**四份**等价实现：`src/auth/sm9_auth.rs:235`、`src/cache/fingerprint.rs:10`、`src/mcp/admin/crypto.rs:273`、`src/storage/pax_backend/pax_blocks.rs:132`。`src/auth/session.rs:39` 仅 re-export `sm9_auth::hex_encode`，并非独立实现。 |
| **根因** | 历史独立演化，无共享 hex util。 |
| **影响面** | 维护风险：修复其中一个副本的边界行为（如空输入、大输入）时，其他副本不会自动跟进。 |
| **修复方向** | 抽到 `src/crypto/hex.rs` 或 `src/storage/io_util.rs`，五处统一 `pub use`。 |

### 🟡-2 `compute_filter_fingerprint` 对 `$in` 数组顺序敏感导致缓存浪费

| 项 | 内容 |
|----|------|
| **现象** | `filter_plan.rs:70-76` 用 `format!("{}={}", k, filters[k])` 拼接指纹；`serde_json::Value` 的 `Display` 保留数组元素顺序，`$in: [1,2,3]` 与 `$in: [3,2,1]` 产生不同指纹。 |
| **file:line** | `filter_plan.rs:68-77` |
| **根因** | 未对数组型值做顺序无关化处理。 |
| **影响面** | 语义等价的过滤条件占用多份缓存槽，降低命中率；不产生错误结果。 |
| **修复方向** | 对 `Value::Array` 做排序后再序列化；或文档声明“数组顺序属于 cache key 的一部分”。 |

### 🟡-3 `table_fp_mapping` 单表条目上限仍是“空间换时间”粗粒度兜底

| 项 | 内容 |
|----|------|
| **现象** | `result_cache.rs:28` 将单表指纹 Vec 上限设为 50 000；`result_cache.rs:100-102` 超限时从头部 `drain`。该映射只在 DDL 时清空（`result_cache.rs:69-72`），否则依赖 TTL 过期后的“自然淘汰”缺失 + 截断兜底。 |
| **file:line** | `result_cache.rs:28`、`result_cache.rs:94-106` |
| **根因** | moka cache 条目过期后，`table_fp_mapping` 不会同步清理；只追加、只在 DDL 清空、只在上限时截断。 |
| **影响面** | 长期运行 + 极高查询多样性的热表，最多累积 ~3.2 MiB（50 000 × 64 字节）过期指纹。有界但不够细。 |
| **修复方向** | 引入基于 moka TTL 的惰性清理：`record_table_fp` 时顺便剔除超时指纹；或改用 `LinkedHashMap` 做 LRU。 |

## 5. 系统性观察（上帝视角）

1. **FilterPlan 缓存正确性边界未文档化**  
   `CacheManager::prepare_filter` / `get_filter_plan` 的公开注释（`mod.rs:114-123`）只说明“预编译过滤条件，返回 filter_id”，未声明“仅对单运算符对象保证 round-trip 正确”。这属于类别 9（注释欺骗）的轻微形式：接口文档暗示“任意过滤器均可缓存”，实际有隐藏限制。建议在 `mod.rs:114-117` 或 `filter_plan.rs:83-86` 补一条 `///` 注释说明不支持的组合会降级为不缓存。

2. **缓存模块无“fail-loud”日志**  
   `filter_plan.rs:87-91` 在缓存未命中时静默返回新 `filter_id`；`compile_single_filter` 丢弃次要运算符时也无日志。对调试“为何这条查询结果看起来不对”非常不友好。建议在丢弃运算符时加 `tracing::warn!`。

3. **ttl_bridge 静态全局仅测试使用，但仍是公共 API**  
   `mod.rs:165` 将 `register_ttl` / `has_ttl` / `is_expired` 重新导出；全仓 `rg` 显示生产代码零调用（仅 `src/cache/cache_ttl_bridge_tests.rs` 使用）。属于“活着但只被测试喂饭”的 shim，符合类别 1 边缘情况。当前注释（`ttl_bridge.rs:1-6`）已清楚说明意图，暂不动，但未来若测试全部迁移到实例级 TTL，应整体删除该模块。

## 6. 优先级矩阵

| 编号 | 严重度 | ROI（必要性 × 1 / 工作量） | 依赖 | 建议动作 |
|------|--------|---------------------------|------|----------|
| 🟠-1 | 高 | 中（影响数据正确性，但触发需特定过滤器形状） | 无 | 下个 sprint 修复：对多运算符对象回退到不缓存，或扩展 FilterOp |
| 🟡-1 | 低 | 高（工作量小，风险低） | 无 | 随下一个公共 util 整理 PR 一并抽离 |
| 🟡-2 | 低 | 中 | 无 | 可在 🟠-1 修复时顺手排序数组 |
| 🟡-3 | 低 | 低（有界内存，当前 50k 上限已足够） | 无 | 列入“下次碰 result_cache 时顺手优化” backlog |

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作（具体） | 结果 |
|----------|-----------|------------------|------|
| 🟠-1 | `filter_plan.rs:114-121` | 用 `{"$gte": 25, "$ne": "x"}` 代入 `compile_single_filter`；确认走 `(Some(lo), None) => return FilterOp::Gt(lo)` 分支，`$ne` 未进入 enum。 | 推翻失败 → 保留 |
| 🟡-1 | `fingerprint.rs:10` vs `auth/sm9_auth.rs:235` / `mcp/admin/crypto.rs:273` / `storage/pax_backend/pax_blocks.rs:132` | `rg -n "fn hex_encode" src/` 列出 4 处实现；`session.rs:39` 仅为 `use super::...hex_encode` re-export，无独立定义。4 处实现功能等价（查表法），边界行为一致。 | 推翻失败 → 保留（4 副本，非 3） |
| 🟡-2 | `filter_plan.rs:70-76` | 构造 `$in: [1,2,3]` 与 `$in: [3,2,1]` 两次调用 `compute_filter_fingerprint`，字符串比对不同。 | 推翻失败 → 保留 |
| 🟡-3 | `result_cache.rs:94-106` | 检查 `invalidate_table`（`:77-88`）和 `clear`（`:66-72`）是唯二清理 mapping 的入口；`put` 只进不出。 | 推翻失败 → 保留 |
