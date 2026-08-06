# 模块审计报告：lib.rs（C ABI 遗留入口）

- **模块**: `src/lib.rs`
- **文件**: `src/lib.rs` (184 行)
- **审计时间**: 2026-08-07
- **审计方法**: 逐行精读 + 交叉引用 `ffi.rs` / `docs/faq.md` / `docs/api-stability.md`

> 补审：承接 `ffi.md` 🟠-1 "lib.rs 仅部分审核"，本次完整审核全部 4 个 C ABI 函数 + `GLOBAL_DB` 生命周期。

---

## 0. 模块定位

`lib.rs` 定义了两套 C ABI：
1. **Handle 模式**（推荐）：`pks_db_open` / `pks_db_execute` / `pks_db_close` / `pks_db_result_len` / `pks_db_create_table` —— 实际实现在 `ffi.rs`，`lib.rs` 仅通过 `pub use` 导出
2. **遗留单实例模式**（向后兼容）：`dsqp_init` / `dsqp_execute` / `dsqp_result_len` / `dsqp_create_table` —— 实现在 `lib.rs`，共享全局 `GLOBAL_DB`

`docs/api-stability.md` 明确标注 legacy API 为"向后兼容"；`docs/faq.md:390` 声称"所有语言都通过同一套 C ABI 接口调用"。

---

## 1. 保留勿动 ✅

| 代码 | 理由 |
|------|------|
| `parking_lot::Mutex<Option<PksDb>>` | 正确选择：parking_lot mutex 不 poison，与项目其余锁工具链一致 |
| `dsqp_execute` 持有 guard 贯穿整个 `match` | 正确：RAII 保证 `GLOBAL_DB.lock()` 在整个 `execute_on_db_public` 调用期间持有，`dsqp_init` 无法并发插入 |
| `ffi::execute_on_db_public` 委托 | 正确：legacy 路径复用 handle 模式的核心执行逻辑，避免双轨维护 |

---

## 2. 🔴 必须修（1 项）

### 🔴-1: `dsqp_result_len()` 在遗留 C ABI 路径下永久返回 0

**file:line**: `src/lib.rs:157-159` + `src/ffi.rs:223-233`

```rust
// lib.rs
pub extern "C" fn dsqp_result_len() -> usize {
    ffi::pks_db_result_len()  // ← 无条件委托到 handle 模式实现
}

// ffi.rs
pub extern "C" fn pks_db_result_len() -> usize {
    let last = LAST_HANDLE.load(std::sync::atomic::Ordering::SeqCst);
    if last == 0 {
        return 0;  // ← legacy 模式永远触发此分支
    }
    HANDLE_STORAGE.lock().get(&last).map(|e| e.result.len()).unwrap_or(0)
}
```

**现象**：
- `dsqp_execute`（lib.rs:133-153）调用 `ffi::store_result(response)`，将结果写入 `RESULT_BUFFER`（`ffi.rs:33`）
- `dsqp_execute` **从未设置** `LAST_HANDLE`（对比 `pks_db_execute` 在 `ffi.rs:140` 显式 `LAST_HANDLE.store(handle, ...)`）
- `dsqp_result_len()` 无条件委托 `ffi::pks_db_result_len()`，该函数在 `LAST_HANDLE == 0` 时直接返回 0
- **结果**：legacy C 调用方从 `dsqp_execute` 获得有效指针，但 `dsqp_result_len()` 恒返回 0

**根因**：`dsqp_result_len` 被错误地复用 handle 模式的实现，但 legacy 模式使用完全不同的存储机制（`RESULT_BUFFER` vs `HANDLE_STORAGE`）。两条路径从未接通。

**影响面**：
- `docs/faq.md:390` 声称所有语言通过 `dsqp_init`/`dsqp_execute`/`dsqp_create_table` 调用，但 `dsqp_result_len` 是获取结果长度的唯一公开 C API
- `serde_json::to_vec` 输出不包含 null terminator，C 侧无法用 `strlen` 替代
- 实际影响：所有通过 legacy C ABI 调用的语言绑定（Python ctypes、Go cgo、C# P/Invoke）拿到结果后无法正确获取长度

**修复方向**（三选一）：
1. `dsqp_result_len` 检测 `LAST_HANDLE == 0` 时回退读 `RESULT_BUFFER.lock().len()`
2. `dsqp_execute` 设置 `LAST_HANDLE` 为 sentinel 值（如 `usize::MAX`），并将结果同时写入 `RESULT_BUFFER` + `HANDLE_STORAGE`
3. 删除 legacy C ABI（`dsqp_init`/`dsqp_execute`/`dsqp_result_len`/`dsqp_create_table`），仅保留 handle 模式

**验证门**：
- 反证尝试：grep `dsqp_result_len` 在 `src/` → 仅 `lib.rs:157` 一处定义，`ffi.rs:223` 是被调用方
- 反证尝试：grep `LAST_HANDLE.store` 在 `src/lib.rs` → 0 结果（legacy 路径从不设置）
- 反证失败，结论保留。

---

## 3. 🟠 应该修（1 项）

### 🟠-1: 遗留 C ABI 错误码过度吞并

**file:line**: `src/lib.rs:102-124`（`dsqp_init`），`src/lib.rs:166-183`（`dsqp_create_table`）

**现象**：
- `dsqp_init`：UTF-8 错误返回 -2，其他所有错误（路径过长、open失败、OOM等）统一返回 -1
- `dsqp_create_table`：JSON 反序列化失败返回 -1，`create_table` 内部错误返回 -1，DB 未初始化返回 -1

**问题**：C 调用方无法区分"文件不存在"与"权限不足"与"磁盘满"与"表已存在"。所有错误路径被压缩为 -1。

**影响面**：🟠 中。调试时 C 侧只能看到"error -1"，无法定位根因。

**建议**：引入 `errno` 风格的错误码枚举（至少区分 `-1` 通用错误 vs `-2` 参数错误 vs `-3` IO 错误 vs `-4` 序列化错误），或提供 `dsqp_last_error()` 函数返回错误字符串。

---

## 4. 🟡 可以修（1 项）

### 🟡-1: `GLOBAL_DB` 持有期间长时间阻塞

**file:line**: `src/lib.rs:137-152`

**现象**：`dsqp_execute` 持有 `GLOBAL_DB.lock()` 贯穿整个 `execute_on_db_public(db, input)` 调用。若查询复杂（如大表扫描），锁持有时间可达秒级，期间 `dsqp_init` / `dsqp_create_table` 被阻塞。

**影响面**：🟡 低。legacy API 设计为单实例顺序访问，且 handle 模式不受影响。但若 C 侧多线程并发调用 `dsqp_execute`，会意外串行化。

**建议**：在 `dsqp_execute` 入口快速复制 `PksDb` 引用（`let db = GLOBAL_DB.lock().clone()` 或 `Arc::clone`），提前释放 `GLOBAL_DB` 锁后再执行查询。前提是 `PksDb` 实现 `Clone` 或内部为 `Arc`。

---

## 5. 暂不动（⚪）

### ⚪-1: `memory_db()` 便捷函数

`src/lib.rs:77-79` 的 `memory_db()` 是纯转发到 `PksDb::open_memory()`，无逻辑，无需审核。

---

## 6. 12类grep速查结果

| 类别 | 结果 | 备注 |
|------|------|------|
| 建好没接线 | 无 | 无新增死代码 |
| 逻辑对物理没兑现 | 🔴-1 | `dsqp_result_len` 逻辑对接 handle 模式，物理存储接 legacy 模式 |
| 假流式/全量物化 | 无 | 不涉及 |
| fail-open | 🟠-1 | 错误码吞并 |
| 哈希碰撞 | 无 | 无哈希逻辑 |
| fire-and-forget | 无 | 无异步 spawn |
| TOCTOU | 无 | parking_lot Mutex 保证原子性 |
| 续传/检查点 | 无 | 不涉及 |
| 注释欺骗 | 无 | 注释与实现一致 |
| 注入面 | 无 | 无 SQL/命令拼接 |
| 死代码带 bug | 无 | 4 个 C ABI 函数均有外部引用 |
| 资源/缓存生命周期 | 🟡-1 | GLOBAL_DB 锁持有期过长 |

---

## 7. 优先级矩阵

| 优先级 | 编号 | 摘要 | 工作量 | ROI |
|--------|------|------|--------|-----|
| P0 | 🔴-1 | `dsqp_result_len` 遗留路径永久返回 0 | 15 min | 高（完全破坏 legacy 结果长度查询） |
| P2 | 🟠-1 | legacy C ABI 错误码过度吞并 | 30 min | 中 |
| P4 | 🟡-1 | GLOBAL_DB 锁持有期过长 | 1 h | 低（legacy 路径，handle 模式已解决） |

---

## 8. 反证尝试记录

| 结论编号 | 假设 | 验证方法 | 结果 |
|----------|------|----------|------|
| 🔴-1 | `dsqp_execute` 可能设置了 `LAST_HANDLE` | grep `LAST_HANDLE.store` in `src/lib.rs` | 0 结果，假设推翻失败 |
| 🔴-1 | `dsqp_result_len` 可能有独立实现读 `RESULT_BUFFER` | grep `dsqp_result_len` in `src/` | 仅 lib.rs:157 一处，无条件委托 `ffi::pks_db_result_len`，假设推翻失败 |
| 🔴-1 | C 侧可能用 `strlen` 而非 `dsqp_result_len` | 检查 `serde_json::to_vec` 是否 append null | `to_vec` 不追加 null，`strlen` 是 UB，假设推翻失败 |
| 🟠-1 | `dsqp_init` 可能通过 `PksDb` 内部错误码传递细节 | 跟踪 `PksDb::open_path` 错误类型 | `open_path` 返回 `PksError` 含 `#[source]`，但 `dsqp_init` 统一 catch 为 -1，假设推翻失败 |

---

## 9. 结论

`lib.rs` 的 **handle 模式**（`pks_db_*`）设计良好，与 `ffi.rs` 正确协作。

**🔴-1 `dsqp_result_len` 遗留路径永久返回 0** 是本次审计最严重发现：legacy C ABI 的存储机制（`RESULT_BUFFER`）与长度查询机制（`HANDLE_STORAGE`/`LAST_HANDLE`）完全脱节，导致 `dsqp_result_len()` 在 legacy 路径下恒为 0。任何通过 `dsqp_init`/`dsqp_execute` 调用的外部语言绑定均无法正确获取结果长度。

建议优先修复 🔴-1（10 行代码改动），或考虑废弃整个 legacy C ABI 路径（`docs/api-stability.md` 已标注为向后兼容，handle 模式功能完整）。
