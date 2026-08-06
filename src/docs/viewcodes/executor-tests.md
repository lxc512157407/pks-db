# viewcodes: executor 测试文件批量审核

审核时间: 2026-08-07
审核范围: `src/executor/` 下 17 个测试文件（共 ~5716L）
审核方法: 100% 源码精读 + AUDIT-SOP 12 类 + grep 调用点核验

---

## 文件清单与覆盖状态

| 文件 | 行数 | 覆盖状态 | 备注 |
|------|------|----------|------|
| `concurrency_pk_toctou_tests.rs` | 164 | 已审核 | Phase 1 TOCTOU 修复验证 |
| `concurrency_cache_poisoning_tests.rs` | 191 | 已审核 | Phase 2 缓存中毒修复验证 |
| `concurrency_dirty_read_tests.rs` | 272 | 已审核 | Phase 3 脏读修复验证 |
| `executor_boundary_tests.rs` | 152 | 已审核 | 边界值/空值/超长键值 |
| `executor_concurrent_tests.rs` | 120 | 已审核 | 多线程并发读写 |
| `executor_core_coverage_supplement_tests.rs` | 883 | 已审核 | insert/update/delete/select 补充 |
| `executor_e2e_tests.rs` | 537 | 已审核 | 端到端 CRUD（**死代码**） |
| `executor_exception_tests.rs` | 109 | 已审核 | 异常场景测试 |
| `executor_field_security_tests.rs` | 381 | 已审核 | mask_value + 字段安全集成 |
| `executor_integration_tests.rs` | 139 | 已审核 | CRUD 全流程集成 |
| `executor_kg_reasoning_tests.rs` | 740 | 已审核 | KG 推理测试 |
| `executor_learning_tests.rs` | 100 | 已审核 | TableLearningState 隔离 |
| `executor_module_tests.rs` | 186 | 已审核 | 覆盖率驱动自动生成 |
| `gpu_executor_tests.rs` | 419 | 已审核 | GpuExecutorRouter CPU 路径 |
| `multi_instance_tests.rs` | 137 | 已审核 | 多实例数据/向量/学习隔离 |
| `round79_saga_executor_boundary_tests.rs` | 375 | 已审核 | Saga 边界条件 |
| `saga_executor_tests.rs` | 438 | 已审核 | WAL 集成（storage-saga.md 已覆盖） |

---

## 审计发现

### 🔴-1 executor_e2e_tests.rs — 死代码 +  broken `#[path]`

**文件**: `src/executor/executor_e2e_tests.rs:10`

```rust
#[path = "common/mod.rs"]
mod common;
```

**问题**:
1. `#[path = "common/mod.rs"]` 指向 `src/executor/common/mod.rs`，但该目录/文件**不存在**（实际在 `tests/common/mod.rs`）
2. `src/executor/mod.rs` 中**无 `mod executor_e2e_tests;` 声明** → 该文件从未被编译，是**完全死代码**

**影响**: 零（不编译）。但文件占用磁盘空间且误导审计者认为有 e2e 测试覆盖。

**建议**: 删除或移至 `tests/executor_e2e_tests.rs` 并修复 path。

---

### 🟡-1 concurrency_pk_toctou_tests.rs — 静态 TEST_LOCK 破坏并发语义

**文件**: `src/executor/concurrency_pk_toctou_tests.rs:45,119,152`

```rust
static TEST_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
let _guard = TEST_LOCK.lock();
```

**问题**: 三个测试函数（`test_pk_toctou_concurrent_same_pk_only_one_wins` / `test_pk_toctou_distinct_pks_all_succeed` / `test_pk_toctou_sequential_duplicate_rejected`）顶部都有全局静态 `TEST_LOCK`。这意味着：
- "并发"测试实际上被序列化，同一时刻只有一个测试线程在运行
- `test_pk_toctou_concurrent_same_pk_only_one_wins` 内部 spawn 的 16 个线程确实并发，但与其他测试函数的并发被锁禁止
- 测试名中的"concurrent"有误导性

**影响**: 低。测试仍能验证 per-table 写锁的正确性（单测试内的并发），但不能验证跨测试并发场景。

**建议**: 若需真正跨测试并发，移除 `TEST_LOCK` 或改用 `tests/common/mod.rs` 的 `TEST_LOCK`（已有命名隔离机制）。

---

### 🟡-2 executor_module_tests.rs — 真空断言

**文件**: `src/executor/executor_module_tests.rs:163`

```rust
assert!(result.is_some() || result.unwrap().is_empty());
```

**问题**: `||` 的短路求值使得：
- 若 `result.is_some()` 为 true → 断言通过（不执行 `.unwrap()`）
- 若 `result.is_some()` 为 false → 执行 `.unwrap()` → **panic**

这不是有效的测试逻辑，而是"要么有值要么 panic"的真空断言。

**影响**: 低。该测试仅验证 `PksEngine::get()` 不返回空值，但断言逻辑错误。

**建议**: 改为 `assert!(result.is_some(), "get 应返回 Some，实际: {:?}", result);` 或 `assert_eq!(result, Some(b"".to_vec()));`。

---

### 🟡-3 executor_exception_tests.rs — 真空断言

**文件**: `src/executor/executor_exception_tests.rs:31`

```rust
assert!(result.is_ok() || result.is_err());
```

**问题**: 对于 `Result<T, E>` 类型，`is_ok() || is_err()` **永远为 true**（排中律）。这不是测试，是真空语句。

**影响**: 零。测试不验证任何东西。

**建议**: 删除或改为实际断言（如 `assert!(result.is_ok(), "重复创建 namespace 应幂等");`）。

---

### 🟡-4 executor_concurrent_tests.rs — 线程安全但断言薄弱

**文件**: `src/executor/executor_concurrent_tests.rs:36,62,118`

```rust
assert_eq!(count, 100);  // 线程安全但未验证无数据竞争
assert!(result.is_some());  // 只验证非空，不验证正确性
```

**问题**: 三个并发测试只验证最终数量和返回值非空，不验证：
- 是否有 data race（Rust 的 Send/Sync 保证不会 UB，但逻辑正确性未验证）
- 读到的值是否是自己写入的（可能读到其他线程写入的 key）

**影响**: 低。Rust 所有权模型防止 data race，但测试作为回归保护不够强。

---

### 🟡-5 4 个自动生成测试文件 misplaced

**文件**: `executor_module_tests.rs` / `executor_exception_tests.rs` / `executor_boundary_tests.rs` / `executor_concurrent_tests.rs`

**问题**: 这 4 个文件直接测试 `PksEngine`（`storage::bitcask::engine`），而非 `DsqpExecutor` 调度层。它们本质上是**存储引擎测试 misplaced 到 executor 目录**。

**影响**: 低。不影响功能，但模块归属混乱。

---

### 🟡-6 gpu_executor_tests.rs — GpuExecutorRouter CPU 路径覆盖

**文件**: `src/executor/gpu_executor_tests.rs`（419L）

**覆盖情况**: 覆盖 `GpuExecutorRouter::new/default/executor/batch_distance_with_threshold/scan_filter_with_threshold/batch_insert_with_threshold` 的 CPU 回退路径。

**无新增发现**: 测试逻辑正确，断言合理。GPU feature 未启用时自动回退 CPU，覆盖充分。

---

### 🟡-7 executor_field_security_tests.rs — mask_value 集成测试

**文件**: `src/executor/executor_field_security_tests.rs`（381L）

**覆盖情况**: 覆盖 `mask_value` 的 6 种场景（手机号/身份证/邮箱/短字符串/通用/非字符串）+ 字段安全集成测试。

**无新增发现**: 测试逻辑正确，与 `field_security.rs` 的实现一致。

---

### 🟡-8 multi_instance_tests.rs — 多实例隔离测试

**文件**: `src/executor/multi_instance_tests.rs`（137L）

**覆盖情况**: 验证 `PksDb::open_memory()` 创建的独立实例在数据/向量索引/学习状态上的隔离性 + 8 线程并发安全。

**无新增发现**: 测试设计合理，使用 `Arc<PksDb>` + `thread::spawn` 验证无数据竞争。

---

## 调用点核验

| 文件 | 生产调用点 | 状态 |
|------|-----------|------|
| `concurrency_*_tests.rs` | `PksDb::execute()` → table_lock.rs | 活代码 |
| `executor_e2e_tests.rs` | **无**（未声明在 mod.rs） | **死代码** |
| `executor_field_security_tests.rs` | `mask_value()` pub API | 活代码 |
| `gpu_executor_tests.rs` | `GpuExecutorRouter` pub API | 活代码 |
| `saga_executor_tests.rs` | `storage-saga.md` 已覆盖 | 活代码 |

---

## 结论

1. **🔴-1**: `executor_e2e_tests.rs` 是死代码（broken `#[path]` + 未声明），建议删除或移至 `tests/`
2. **🟡-1~3**: 3 个测试质量问题（TEST_LOCK 破坏并发语义 / 真空断言 / 真空断言）
3. **其余 13 个文件**: 测试逻辑正确，覆盖充分，无新增审计发现

---

## 统计

- 总文件数: 17
- 死代码文件: 1 (`executor_e2e_tests.rs`)
- 测试质量问题: 3 (`executor_module_tests.rs` / `executor_exception_tests.rs` / `concurrency_pk_toctou_tests.rs`)
- 新增 🔴: 1
- 新增 🟡: 5
- 新增 🟠: 0
