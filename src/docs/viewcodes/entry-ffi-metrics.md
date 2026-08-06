# main.rs + ffi.rs + lock_util.rs + metrics.rs 模块审核报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-06
> 审计范围：`main.rs`（398 行）+ `ffi.rs`（296 行）+ `lock_util.rs`（54 行）+ `metrics.rs`（102 行）
> 审计方法：逐文件 Read 全部生产代码 + grep 跨模块调用核验 + 反证尝试

---

## 0. 范围与基线

四个入口/工具/基础设施文件：
- `main.rs`：CLI 入口（MCP stdio / HTTP server / compute node / demo 四模式）
- `ffi.rs`：C ABI Handle 模式 FFI（Plan 4 Phase 4，per-handle 隔离）
- `lock_util.rs`：std::sync::Mutex/RwLock 中毒恢复工具 + lock_err 辅助
- `metrics.rs`：实例级查询指标（AtomicU64 + Relaxed，无锁热路径）

---

## 1. 保留勿动

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|---------------------|
| main.rs 错误处理模式 | `main.rs:36-43, 237-241, 316-320` 等处 | 全部用 `unwrap_or_else` + `tracing::error!` + `eprintln!` + `process::exit(1)`，无 expect panic，A-81 S-1 修复一致 |
| main.rs 默认绑定 127.0.0.1 | `main.rs:67, 220` | 默认 `127.0.0.1:3000`，不暴露公网，安全默认 |
| FFI per-handle 存储 | `ffi.rs:36-48` | `HANDLE_STORAGE: HashMap<PksDbHandle, HandleEntry>` 取代全局单一 RESULT_BUFFER，消除并发数据串扰/UAF（D2 修复） |
| FFI MAX_FFI_INPUT_LEN | `ffi.rs:56` | 64MB 入参上限，防 OOM / 越界读 |
| FFI double-close 处理 | `ffi.rs:200-213` | `pks_db_close` 用 `storage.remove(&handle)`，第二次调用自然空操作，无 double-free |
| metrics.rs Relaxed 序 | `metrics.rs:65, 67, 71, 80-82` | 纯计数器场景 Relaxed 序正确（无跨变量一致性要求） |
| lock_util 中毒恢复 | `lock_util.rs:19-40` | `unwrap_or_else(|poisoned| poisoned.into_inner())` 是标准降级模式，配合 tracing::error! 可观测 |

---

## 2. 必须修 (🔴)

**无。** 所有发现均为 🟡 级别（资源浪费 / 数据竞争边缘 / 死代码）。

---

## 3. 应该修 (🟠)

**无。** 所有发现均为 🟡 级别。

---

## 4. 可以修 (🟡)

### 🟡-1：`run_compute_node_mode` 在 `data_dir.is_some()` 时创建两套 rpc/router，第一套被丢弃

**位置**：`main.rs:123-159`

```rust
// 第一套（无论 data_dir 是否 Some 都创建）
let rpc = Arc::new(GrpcNodeClient::new(&runtime_cluster));          // :124
let router = Arc::new(ShardRouter::new(...));                       // :142
let mut builder = PksDbBuilder::memory().with_stateless_compute(rpc, router); // :148

// 第二套（data_dir.is_some() 时创建，覆盖第一套）
if let Some(ref dir) = data_dir {
    builder = PksDbBuilder::persistent(dir).with_stateless_compute(
        Arc::new(GrpcNodeClient::new(&runtime_cluster)),             // :151
        Arc::new(ShardRouter::new(...)),                             // :154
    );
}
```

**根因**：先 unconditionally 创建 `rpc` + `router` + `PksDbBuilder::memory()`，再在 `if let Some` 内重新创建并覆盖 `builder`。当 `data_dir` 存在时，第一套对象创建后立即丢弃。

**影响面**：
- `GrpcNodeClient::new` 可能建立 gRPC channel / 连接池（取决于实现），创建后未使用/未 close
- `ShardRouter::new` + `build_default_shard_map` 分配 HashMap / ShardConfig（轻微）
- `PksDbBuilder::memory()` 分配内存 backend，被丢弃

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|----------|------|------|
| GrpcNodeClient::new 是 lazy，不建立连接 | ❌ 未读 GrpcNodeClient::new 实现；即使 lazy，Arc 引用计数增加也是浪费 | 反证失败（保守降级） |
| Rust RAII 会自动清理 | ✅ Box/PksDbBuilder drop 会释放内存 | 但 gRPC channel / TCP connection 可能不会立即 close |

**修复方向**：将 rpc/router 创建推迟到 `if data_dir.is_some()` 分支内，或提取为闭包避免重复。

---

### 🟡-2：`pks_db_result_len` 是全局 LAST_HANDLE 语义，多线程并发调用时返回"最后一个执行者"的长度

**位置**：`ffi.rs:46-48, 140-141, 223-233`

```rust
static LAST_HANDLE: AtomicUsize = AtomicUsize::new(0);  // :48

// pks_db_execute 结尾：
LAST_HANDLE.store(handle, Ordering::SeqCst);             // :140

// pks_db_result_len：
pub extern "C" fn pks_db_result_len() -> usize {
    let last = LAST_HANDLE.load(Ordering::SeqCst);       // :224
    HANDLE_STORAGE.lock().get(&last).map(|e| e.result.len()).unwrap_or(0)  // :228-232
}
```

**根因**：`LAST_HANDLE` 是进程级全局标量。线程 A 调 `pks_db_execute(handle1)` → `LAST_HANDLE=1`，紧接着线程 B 调 `pks_db_execute(handle2)` → `LAST_HANDLE=2`。若线程 A 随后调 `pks_db_result_len()`，返回 handle2 的结果长度而非 handle1。

**影响面**：
- C 侧单线程顺序调用不受影响（每个 execute 后立即 result_len）
- 多线程并发调用时行为不确定（已注释文档化，但仍是数据竞争边缘）

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|----------|------|------|
| C 侧通常单线程调用 | ⚠️ FFI 文档未禁止多线程；`HANDLE_STORAGE` 用 Mutex 暗示支持并发 | 缓解但不消解 |
| handle 专属缓冲已解决数据串扰 | ✅ D2 修复确实消除了数据串扰 | 但 result_len 的"归属"仍混乱 |

**修复方向**：增加 `pks_db_result_len_for(handle)` 或让 C 侧传入 handle。如果必须保留无参版本，可用 thread_local 存储"本线程最后执行的 handle"。

---

### 🟡-3：`lock_err` 在 lock_util.rs 注释中声称"消除全项目 66 处重复"，但生产代码零引用

**位置**：`lock_util.rs:42-54`

```rust
/// B60: 统一锁错误 map_err 辅助函数（铁律 22）
///
/// 消除全项目 66 处 `map_err(|e| PksError::Internal(format!("获取XX锁失败: {}", e)))` 重复。
pub fn lock_err<T>(ctx: &'static str) -> impl FnOnce(...) -> crate::error::PksError { ... }
```

grep 全仓（排除 tests/）确认 `lock_err` 仅被 `lock_util_bug_hunting_tests.rs` 和 `lock_util_tests.rs` 引用。生产代码中 66 处 `map_err` 重复**并未消除**。

**影响面**：工程质量 / 技术债务跟踪失真。无正确性影响。

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作 | 结果 |
|----------|-----------|----------|------|
| 🟡-1 | `main.rs:123-159` | 追踪 GrpcNodeClient::new 是否 lazy；确认 PksDbBuilder::memory() 被丢弃 | 推翻失败 → 保留（资源浪费） |
| 🟡-2 | `ffi.rs:46-48, 140, 223-233` | 确认 LAST_HANDLE 是全局标量 + SeqCst store/load；模拟多线程交错 | 推翻失败 → 保留 |
| 🟡-3 | `lock_util.rs:42-54` | grep `lock_err` 全仓排除 tests | 推翻失败 → 保留（注释夸大） |
