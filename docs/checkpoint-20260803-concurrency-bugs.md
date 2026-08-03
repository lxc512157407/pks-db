# 并发 Bug 修复断点更新 — 2026-08-03

## 状态：✅ 全部修复 + 回归通过

### 测试验证结果

| 测试组 | 测试数 | 结果 |
|--------|--------|------|
| Phase 1: PK TOCTOU (`concurrency_pk_toctou_tests`) | 3 | ✅ 3/3 |
| Phase 2: 缓存中毒 (`cache_bug_verification_tests`) | 17 | ✅ 17/17 |
| Phase 2: 缓存模块 (`cache_module_bug_hunt`) | 3 | ✅ 3/3 |
| Phase 3: 脏读隔离 (`concurrency_dirty_read_tests`) | 4 | ✅ 4/4 |
| Phase 4: 崩溃恢复 (`crash_recovery_test`) | 7 | ✅ 7/7 |
| Phase 4: 重启安全 (`crash_recovery_tests`) | 9 | ✅ 9/9 |
| Bug 2/6 补充 (`bug2_bug6_tests`) | 1 | ✅ 1/1 |
| **合计** | **44** | **✅ 全部通过** |

---

## Bug 6 根因与修复（最终结论）

### 问题
`bug6_recover_from_disk_preserves_data_and_auto_id` 第二个断言失败：
reopen 后 insert key=51，scan 只返回 1 行（key=50 values 为空）。

### 根因（非代码 Bug，是测试 API 误用）
测试通过 `db.storage().create_table(&entity)` 调用**底层 storage API**，
该路径只写内存 entity_graph，**不持久化 `entity_graph.json`**。

只有 `PksDb::create_table()`（公开 API，`src/engine/mod.rs:292`）才调用
`entity_persist::save_entity_graph()` 将 schema 落盘。

结果链：
1. reopen 时 `load_entity_graph()` 读不到 schema 文件 → entity_graph 为空
2. `scan_impl` → `deserialize_row_with_graph` → `get_field_names` 返回空
3. V3 格式解码时 `shared_fn` 为空 → `fast_scan_values_v3` 返回 0 个 field values
4. scan 返回行但 values 为空 → 第二次 scan 去重后只剩 1 行

### 修复
将测试中的 `db.storage().create_table(&entity)` 改为 `db.create_table(entity)`，
走公开 API 持久化 schema，reopen 后 `load_entity_graph()` 正确恢复。

### 验证
- `count=2` ✓
- `get(50)=true` ✓，`get(51)=true` ✓
- `scan` 返回 2 行，values 非空 ✓

---

## 代码改动清单

### 存储层修复（上一轮已完成，本轮验证）
- `src/storage/bitcask_backend/scan/basic_scan.rs`: `scan_impl` 移除
  record_cache 短路返回，改用 `deserialize_row_with_graph` 统一解码 V2/V3/自描述格式。
- `src/storage/bitcask_backend/open.rs`: `ensure_namespace` 对
  `NamespaceExists` 做容错（恢复场景 namespace 已存在时跳过）。

### 编译修复（上一轮已完成）
- `src/entity/field.rs`: 移除重复 `max_length: None`
- `src/storage/bitcask/engine/mod.rs`: 移除重复 `pub use EngineError`

### 本轮改动
- `tests/bug2_bug6_tests.rs`: Bug 6 测试改用 `PksDb::create_table()`（公开 API），
  确保 schema 正确持久化与恢复；增加 values 非空断言验证 V3 解码正确性。
- 删除 `tests/debug_bug6_direct.rs`（调试用临时文件）。

---

## 关键设计决策

### 为什么用 `deserialize_row_with_graph` 替代 `fast_scan_row`
- `fast_scan_row` 只支持 V2/自描述格式，不支持 V3（schema-aware 无 tag）
- `insert_binary` 在 schema 注册时写 V3 格式 → `fast_scan_row` 读不出
- `deserialize_row_with_graph` 统一处理所有格式，依赖 entity_graph 提供字段类型

### 为什么移除 record_cache 短路
- record_cache 仅由 get/insert/update 维护，scan 本身不写 cache
- scan 短路读取不完整的 cache → 丢失行（特别是 reopen 后 cache 为空但有磁盘数据）
- 正确性优先：每次 scan 从 engine 顺序扫描 live value 视图

---

生成时间: 2026-08-03
