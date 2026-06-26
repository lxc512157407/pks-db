# Plan 0 / S0.7 多实例隔离功能点清单

## 原始文件基准

- 基准来源：`baseline/original/deleted/src/executor/multi_instance_tests.rs`（133 行，4 个原始测试）
- 当前代码位置：
  - `tests/multi_instance_tests.rs`（199 行，5 个测试）
  - `src/ffi.rs`（C ABI Handle 模式，Plan 4 Phase 4）
- 声明：本清单基于 `baseline/original/` 原始文件盘点，非基于当前改造后代码。
- 迁移路径：原始测试位于 `src/executor/multi_instance_tests.rs`（src/ 内嵌），Plan 4 S4.27 迁移到独立集成测试 `tests/multi_instance_tests.rs`（符合铁律 16）。

## 功能点盘点

| # | 功能点 | 类型 | 原始文件位置 | 当前代码状态 | 测试覆盖 | 处置 |
|---|---|---|---|---|---|---|
| MI-01 | `two_instances_are_isolated` — PksDb 实例数据隔离（实例 A 写入，实例 B 查不到；反向验证 A 能查到自己的数据） | public API/行为 | original: `multi_instance_tests.rs:13-36` | ✅ 保留（迁移至 tests/） | ✅ `tests/multi_instance_tests.rs:15-50` | 保留 |
| MI-02 | `vector_index_isolation` — 向量索引隔离（A 建索引，B 搜不到；A 能搜到） | public API/行为 | original: `multi_instance_tests.rs:40-64` | ✅ 保留（迁移至 tests/） | ✅ `tests/multi_instance_tests.rs:54-81` | 保留 |
| MI-03 | `learning_state_does_not_leak_between_instances` — TransQL 学习状态隔离（RL 反馈不串实例） | public API/行为 | original: `multi_instance_tests.rs:68-99` | ✅ 保留（迁移至 tests/） | ✅ `tests/multi_instance_tests.rs:87-121` | 保留 |
| MI-04 | `concurrent_instances_no_data_race` — 并发安全（8 线程并行各自持有独立实例，不 data race） | 并发/隔离 | original: `multi_instance_tests.rs:103-133` | ✅ 保留并增强（新增跨线程表查询对照） | ✅ `tests/multi_instance_tests.rs:125-179` | 保留 |
| MI-05 | `c_abi_handles_are_isolated` — FFI Handle 隔离（两个 `PksDbHandle` 完全独立，非 null，互不相同） | public API（新增） | ❌ 原始无此功能 | ✅ 新增（Plan 4 Phase 4 FFI） | ✅ `tests/multi_instance_tests.rs:183-199` | 新增功能 |

## 功能保全状态

- 原始功能点总数：4
- 当前保留：4 / 4（**100% 保留**）
- 明确丢失：0
- 新增功能：1（MI-05，FFI Handle 隔离，由 Plan 4 Phase 4 引入）
- 测试覆盖：5/5 全部覆盖

## 覆盖率门禁状态

- 原始功能点总数：4
- 当前明确保留：4
- 当前新增：1
- 明确丢失：0
- 测试覆盖：5/5 测试全部通过（行为级覆盖）
- 当前门禁：⚠️ 行为覆盖已达标，但未提供基于原始源码的代码覆盖率报告（`cargo tarpaulin` / `cargo llvm-cov`）。Plan 0 / 功能保全 / 核心模块 ≥99% 须补覆盖率报告。

## 审核者补充场景（待补测）

> 审核者基于并发/存储/崩溃恢复等行业经验补充，执行者须返补。

1. **持久化多实例隔离**：当前只测 `open_memory()`，须补 `open_path()` 两个不同路径的实例隔离。
2. **FFI Handle use-after-free**：`pks_db_close(handle)` 后再调用 `pks_db_execute(handle, ...)` 应安全返回 null，不引发 UB（当前 MI-05 只测创建未测释放后访问）。
3. **FFI Handle 重复 close**：对同一 handle 调用两次 `pks_db_close` 应不 crash（double-free 防御）。
4. **并发实例数压力**：8 线程过少，须补 64+ 线程 / 100+ 实例的 stress 测试，验证无死锁/无内存暴涨。
5. **跨实例事务隔离**：实例 A 开启事务后，实例 B 的事务可见性（应有各自独立的事务表）。
6. **实例关闭后内存释放**：`PksDb::open_memory()` 创建的实例 drop 后，内部 Arc 计数归零，无内存泄漏（须 valgrind 或 drop 计数断言）。
7. **RL 反馈数值精确对比**：MI-03 只断言 `total == 0`，未对比实例 A 多次搜索后索引/学习率的具体数值变化；须补学习率/ef_search 等参数是否真正累积。
8. **相同表名跨实例**：两个实例都建 `test_table`，写入不同 key，互不可见（当前 MI-01 只测单边写入）。
9. **panic 不污染其他实例**：实例 A 的线程 panic 后，实例 B 的数据应仍完整（panic 隔离性）。
10. **FFI Handle 跨线程使用**：handle 是否能跨线程传递（当前测试在同一线程 open+close，未跨线程）。
