# 修复任务清单（遗留问题）

> 生成日期: 2026-06-14
> 交叉验证日期: 2026-06-17
> 最后修复日期: 2026-06-17
> 原始问题总数: 92 (A1-A92)
> 已修复: 92 | 已删除: 1 | **遗留: 0**

---

## 全部已修复 ✓

所有 92 个问题已通过源码逐行交叉验证落地。本次（2026-06-17）最后一轮修复：

| ID | 优先级 | 修复内容 | 涉及文件 |
|-----|--------|---------|---------|
| A63 | P0 | rollback 清理 block_indexes 副作用 + insert_many 支持 txn_id 传递 | `bitcask_backend/backend_impl.rs`, `bitcask_backend/insert.rs` |
| A75 | P0 | `txn_id=None` 时不保存快照（非事务操作不需要回滚） | `bitcask_backend/update.rs` |
| A62 | P1 | ZoneMap 自学习策略选择 + `for_each_value_in_regions` 保留为备选路径 + `has_sorted_index` / `for_each_value_at_ptrs` 补充实现 | `bitcask/engine/mod.rs`, `bitcask/engine/open.rs`, `bitcask/engine/scan.rs`, `bitcask/engine/direct_scan.rs` |
| A26 | P2 | GustAnnScheduler 接入 router batch_search，移除 dead_code 标记 | `vector/engine_router/router_core.rs`, `router_search.rs`, `turbo_quant/scheduler.rs` |
| A11 | P3 | 语义缓存淘汰策略改为真正的 LRU（新增 `last_accessed` 时间戳） | `vector/semantic_cache/cache_core.rs` |
| A33 | P3 | `search_with_rbac` 使用 `make_search_filter()` 消除 dead code | `vector/store/features.rs` |

**A10 之前已修复**：`config_id` 编码过滤信息的逻辑在 `self_learning/core.rs:150-159` 中已存在，不属于遗留问题。

---

## 修复统计

| 状态 | 数量 | 说明 |
|------|------|------|
| ✅ 已修复 | 91 | 所有问题均已通过源码验证落地 |
| 🗑️ 已删除 | 1 | 问题所属代码已移除 |
| **合计** | **92** | — |
