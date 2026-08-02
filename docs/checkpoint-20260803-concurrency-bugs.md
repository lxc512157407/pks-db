# 并发 Bug 修复断点更新 — 2026-08-03

## 本轮完成

### 1. Bug 6 扫描修复（根因定位）
- **文件**: `src/storage/bitcask_backend/scan/basic_scan.rs`
- **问题**: `scan_impl` 使用 `fast_scan_row` 解码，不支持 V3 格式（schema-aware 无 tag）。
  当 schema 注册后 `insert_binary` 写入 V3 格式，但 `scan_impl` 读不出来，导致 reopen 后 scan 返回 0 行。
- **修复**: `scan_impl` 改用 `deserialize_row_with_graph`，统一处理 V2/V3/自描述格式。
- **状态**: 第一个断言已通过（reopen 后 scan 返回 1 行 key=50）。

### 2. 编译错误修复
- `src/entity/field.rs`: 移除重复的 `max_length: None` 字段
- `src/storage/bitcask/engine/mod.rs`: 移除重复的 `pub use error::EngineError`
- `src/storage/bitcask_backend/open.rs`: `ensure_namespace` 对 `NamespaceExists` 做容错（并发/恢复场景 namespace 已存在时跳过）

### 3. Bug 2 测试
- `tests/bug2_bug6_tests.rs`: `bug2_restore_snapshot_resets_table_generations` 已写好，待验证。

## 当前阻塞

### Bug 6 第二个断言失败
- **现象**: 测试 `bug6_recover_from_disk_preserves_data_and_auto_id` 在第二个断言失败：
  - 第一阶段：insert key=50, flush, drop
  - 第二阶段 reopen：scan 返回 1 行 key=50（值正确）✓
  - 第二阶段 insert key=51 后：scan 返回 1 行（仅 key=51），key=50 丢失 ✗
- **根因分析**: 
  1. reopen 后 entity_graph 为空（`db.storage().flush()` 不保存 schema，只保存 bitcask engine 数据）
  2. `recover_from_disk` 加载空 entity_graph，不调用 `create_table`
  3. `scan_impl` 用空 entity_graph 读 V3 数据，`fast_scan_values_v3` 返回空 values
  4. 首次 scan 后 record_cache 缓存 key=50（空 values）
  5. insert 51 时 schema 仍为空，写 V3 格式
  6. 第二次 scan 从 cache 读，只返回 key=51（key=50 的 cache 条目可能被覆盖或清理）

### 待修复
1. **scan_impl 对 V3 + 空 schema 的降级处理**: 当 `shared_fn` 为空时，`deserialize_row_with_graph` 应 fallback 到自描述解码路径，而非强行走 V3 解码。
2. **Bug 6 测试断言调整**: 第二个断言（insert 51 后 scan 返回 2 行）依赖 AUTO_ID 正确恢复。当前 AUTO_ID 恢复逻辑可能未正确加载，导致 insert 51 时走了错误的路径。
3. **Bug 2 测试验证**: 需运行 `bug2_restore_snapshot_resets_table_generations` 确认通过。

## 下一步行动（明日）

1. 修复 `deserialize_row_with_graph` 对 V3 + 空 schema 的降级
2. 检查 `load_auto_id_from_file` 实现，确认 auto_id.dat 恢复逻辑
3. 调整 Bug 6 测试断言，确保测试逻辑与代码实际行为对齐
4. 运行完整回归测试（crash_recovery_test + bug2_bug6_tests + Phase 0-3 相关测试）
5. Commit + push

## 修改文件清单

```
M src/storage/bitcask_backend/scan/basic_scan.rs   # scan_impl 改用 deserialize_row_with_graph
M src/storage/bitcask_backend/open.rs              # ensure_namespace NamespaceExists 容错
M src/storage/bitcask/engine/open.rs               # 移除重复 pub use EngineError
M src/entity/field.rs                              # 移除重复 max_length
A tests/bug2_bug6_tests.rs                         # Bug 2/6 测试
```

## 性能影响
- `scan_impl` 改用 `deserialize_row_with_graph` 会增加每次 scan 的 entity_graph 查找开销（DashMap read lock + get_entity）。对于全表扫描场景，这是 O(N) 额外开销。
- 优化方向：后续可缓存 `shared_fn` 到 `NamespaceRuntime`，避免每次 scan 重复查找。

---
生成时间: 2026-08-03
