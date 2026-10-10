# ffi 模块审核报告  2026-08-06  审核者: agent  基线 commit: master

## 0. 范围与基线

- **审了**: `src/ffi.rs`（296 行，完整）+ `src/lib.rs`（183 行，完整）— 所有 C ABI 入口函数、库公共 API、遗留单实例 wrapper、内部辅助函数（`execute_on_db` / `store_result` / `serialize_error_response`）
- **没审**: `PksDb::open_path` / `PksDb::open_memory` / `PksDb::execute` / `PksDb::create_table` 等内部引擎实现（属 storage/engine 审核范围）
- **基线**: master（当前 HEAD）
- **核验方式**: 逐行精读 + grep 交叉引用所有 FFI 入口点 + 逐条写反证尝试

## 1. 保留勿动（经典组件）

| 组件 | file:line | 为什么是对的,不要动 |
|------|-----------|---------------------|
| `MAX_FFI_INPUT_LEN` | `ffi.rs:56` | 64MB 入参上限，handle 模式四个入口统一使用，防 OOM |
| `HandleEntry` per-handle 缓冲 | `ffi.rs:36-39` | 消除并发 UAF / 数据串扰（A-83-1 修复），D2 设计正确 |
| `HANDLE_STORAGE` Mutex<HashMap> | `ffi.rs:43-44` | 进程级全局句柄映射，per-handle 隔离正确 |
| `NEXT_HANDLE_ID fetch_add` | `ffi.rs:89` | SeqCst 原子操作，句柄 ID 唯一且跨线程可见 |
| `pks_db_close` double-free 防护 | `ffi.rs:200-213` | HashMap::remove 语义：首次释放 Box<PksDb>，二次调用 remove 返回 None 安全空转 |
| `pks_db_create_table` 单次锁 | `ffi.rs:174-179` | 读 entry.db 创建表仅一次锁，无两阶段锁问题 |
| `GLOBAL_DB` 遗留单实例 | `lib.rs:89` | parking_lot const_mutex 静态初始化正确，遗留 API 向后兼容 |

## 2. 必须修（🔴）

（无）

经完整逐行审核，`src/ffi.rs` + `src/lib.rs` 范围内未发现高影响且当前可达的 🔴 级 bug。以下潜在问题经反证后均降级或作废：

- **`pks_db_open` null + non-zero length**：初看认为 `from_raw_parts` 可能被 null 指针触发（ffi.rs:75），反证确认 `path_ptr.is_null() || path_len == 0`（ffi.rs:72）短路求值优先，`else` 分支永远只对非 null 指针执行 `from_raw_parts`。该路径安全，结论作废。
- **`dsqp_init` null + non-zero length**：同理，`lib.rs:103` 短路求值保护 `lib.rs:106`。安全，结论作废。

## 3. 应该修（🟠）

### 🟠-1 — `pks_db_execute` 两阶段锁导致竞态丢弃结果

【现象】`ffi.rs:131-148`：`pks_db_execute` 分两阶段持有 `HANDLE_STORAGE` 锁：
```rust
// 第一阶段：只读，获取 db 引用后释放锁
let response = {
    let storage = HANDLE_STORAGE.lock();
    match storage.get(&handle) {
        Some(entry) => execute_on_db(entry.db.as_ref(), input),
        None => return std::ptr::null(),
    }
}; // 锁在此释放

// 第二阶段：写 handle 专属缓冲
LAST_HANDLE.store(handle, Ordering::SeqCst);
let mut storage = HANDLE_STORAGE.lock(); // 重新加锁
match storage.get_mut(&handle) {
    Some(entry) => { entry.result = response; ... }
    None => std::ptr::null(), // 两次锁之间 handle 被 close
};
```

两锁之间（ffi.rs:131-141），另一线程可调用 `pks_db_close(handle)`（ffi.rs:200-213）将 handle 从 `HANDLE_STORAGE` 移除。第二阶段 `get_mut` 返回 `None`，已计算完成的 `response` 被静默丢弃，C 侧收到 `null`（错误），但 execute 本身逻辑已成功执行。

【根因】两阶段锁模式将"读 db 引用"与"写结果缓冲"拆开，期间 handle 生命周期不受保护。

【验证门】
- 反证尝试 1：假设单线程调用。结果：确实不会触发竞态，但 C ABI 不禁止多线程调用同一 handle，`pks_db_execute` 文档未声明 `Send`/线程安全性。
- 反证尝试 2：假设两阶段是"刻意设计"（注释"极端：两次锁之间 handle 被 close（C 侧契约禁止）"）。结果：注释承认该竞态存在，但归咎于 C 侧契约。C 侧契约无法强制，且 Rust FFI 函数应对非法并发 graceful degrade 而非静默丢弃用户数据。
- 反证尝试 3：检查 `pks_db_create_table` 是否同样模式。结果：`ffi.rs:174-179` 单次锁完成读+写，无此问题。

【影响面】
- 触发条件：多线程 C 程序并发调用同一 handle 的 `pks_db_execute` + `pks_db_close`。
- 当前可达：是，C ABI 不限制单 handle 单线程；Python ctypes / C# P/Invoke 均可能在多线程环境共用 handle。
- 后果：execute 结果静默丢失，C 侧收到 null，无错误信息可区分"SQL 错误"与"竞态丢弃"。

【修复方向】将 `response` 写入与 `execute_on_db` 放在同一锁作用域内，或采用 handle 引用计数（如 `Arc<HandleEntry>`）使 execute 持有期间 handle 不被 close。

【工作量】中（需重构锁结构或引入引用计数）。

【副作用】改锁结构需确保不引入死锁；引用计数需考虑循环引用（`HandleEntry` 含 `Box<PksDb>`，无自引用，安全）。

## 4. 可以修（🟡）/ 暂不动（⚪）

### 🟡-1 — 遗留 API 缺少 `MAX_FFI_INPUT_LEN` 保护

| 位置 | 说明 |
|------|------|
| `lib.rs:134` | `dsqp_execute` 仅检查 `input_ptr.is_null() || input_len == 0`，无 `input_len > MAX_FFI_INPUT_LEN` |
| `lib.rs:169` | `dsqp_create_table` 仅检查 `json_ptr.is_null() || json_len == 0`，无 `json_len > MAX_FFI_INPUT_LEN` |
| `lib.rs:167` | `dsqp_init` 仅检查 `path_len > MAX_FFI_INPUT_LEN`（ffi.rs:69 的模式），但 lib.rs:103-104 缺少该检查 |

handle 模式（`pks_db_execute` / `pks_db_create_table` / `pks_db_open`）均有 64MB 上限，遗留 API 未统一。恶意 C 侧传入 `usize::MAX` 触发 `execute_on_db`（ffi.rs:237）内 `input.to_vec()`，进程 OOM。

反证：grep `MAX_FFI_INPUT_LEN` 确认仅 `ffi.rs` 三处引用，`lib.rs` 零引用。推翻失败，保留。

影响面：遗留 API 仍导出（`#[no_mangle]`），C 侧可直接调用。中影响，易修复（每函数加一行）。

### 🟡-2 — `LAST_HANDLE` TOCTOU

`ffi.rs:140` 在第二阶段锁前 `LAST_HANDLE.store(handle)`；`ffi.rs:223-233` `pks_db_result_len` 先 `load` 再 `lock().get(&last)`。两操作之间 handle 可被 close，`get` 返回 `None` → `unwrap_or(0)` 返回 0。

反证：假设线程 A execute 后 close，线程 B result_len。load 拿到旧 handle，get 返回 None → 0。行为一致（返回 0），无内存安全风险。推翻失败，保留为 🟡。

影响面：多线程 C 程序。当前返回 0 是安全降级，但 C 侧无法区分"无结果"与"handle 已关闭"。

### 🟡-3 — `store_result` / `RESULT_BUFFER` 契约脆弱性

`ffi.rs:290-296` `store_result` 将 `response` 写入全局 `RESULT_BUFFER`，返回 `guard.as_ptr()`。指针有效期仅至下一次 `pks_db_*` / `dsqp_*` 调用（会重新锁定并覆盖 Vec）。文档明确要求 C 侧"立即复制走"。

反证：仅 `dsqp_execute`（lib.rs:142, 150）调用 `store_result`；handle 模式 `pks_db_execute` 使用 per-handle `entry.result`（ffi.rs:145）。`RESULT_BUFFER` 本身仍在被使用，非死代码。推翻失败，保留。

影响面：仅 legacy API 路径。handle 模式不受影响。

### ⚪-1 — `pks_db_open` 错误码 0 过载

`ffi.rs:70,78,99` 均返回 0，C 侧无法区分"路径超长 / 非法 UTF-8 / 磁盘打开失败"。不影响安全性，但降低可诊断性。暂不动。

### ⚪-2 — `dsqp_init` / `dsqp_execute` 等遗留 API 仍导出

`lib.rs:102,133,157,166` 导出 `dsqp_*`，文档建议新代码用 `pks_db_*`。属于向后兼容设计，非 bug。暂不动。

## 5. 系统性观察（上帝视角）

1. **Handle 模式设计总体健康**：per-handle 缓冲 + 全局句柄映射 + 原子 ID 生成是 Rust FFI 多实例安全的经典正确模式。`pks_db_close` 的 `remove` 语义天然防 double-free，无需额外引用计数。

2. **遗留 API 是安全洼地**：`dsqp_execute` / `dsqp_create_table` / `dsqp_init` 缺少 `MAX_FFI_INPUT_LEN` 统一防护，且 `dsqp_execute` 走全局 `RESULT_BUFFER`（单次有效指针），比 handle 模式更容易误用。建议在新文档中弱化遗留 API 可见性，或在编译期打 feature gate 警告。

3. **两阶段锁是唯一架构级瑕疵**：`pks_db_execute` 将"计算"与"写缓冲"拆到两次锁之间，是唯一一处显式允许"合法持有期间被 close 竞态"的路径。其余 FFI 函数（`pks_db_create_table` / `pks_db_close` / `pks_db_result_len`）均在单次锁内完成读写。

4. **ABI 稳定性良好**：`PksDbHandle = usize`（ffi.rs:20）跨平台等宽，无指针类型 ABI 风险；所有 `extern "C"` 函数签名简单（标量 + 指针 + 长度），无结构体 ABI  crossing 风险。

## 6. 优先级矩阵

| # | 严重度 | 问题 | 影响面 | 工作量 | ROI | 依赖 |
|---|--------|------|--------|--------|-----|------|
| 🟠-1 | 🟠 | `pks_db_execute` 两阶段锁竞态丢弃 | 多线程 C 程序共用 handle | 中 | 中 | 无 |
| 🟡-1 | 🟡 | 遗留 API 缺 MAX_FFI_INPUT_LEN | OOM（usize::MAX 入参） | 低（每函数一行） | 高 | 无 |
| 🟡-2 | 🟡 | `LAST_HANDLE` TOCTOU | 多线程 result_len 返回 0 | 低 | 中 | 无 |
| 🟡-3 | 🟡 | `store_result` 契约脆弱 | legacy API 误用 | 低 | 低 | 无 |

## 8. lib.rs 补审结论（2026-08-07）

> 承接本报告 🟠-1 "lib.rs 仅部分审核"，后续独立完成 `lib.md` 完整审核。
> 重要发现：`dsqp_result_len()` 在遗留 C ABI 路径下永久返回 0（`lib.md` 🔴-1），
> 推翻本报告"未发现 🔴 级 bug"的结论。具体分析见 `lib.md`。

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作（具体） | 结果 |
|----------|-----------|-----------------|------|
| 🔴-1 | `ffi.rs:72-75` | 代入 `pks_db_open(ptr::null(), 100)`：`path_ptr.is_null()` 短路求值 → 进 `PksDb::open_memory()` → `from_raw_parts` 永不执行 | 推翻成功 → 作废 |
| 🔴-2 | `lib.rs:103-106` | 同理 `dsqp_init(ptr::null(), 100)`：`path_ptr.is_null()` 短路 → `PksDb::open_memory()` → `from_raw_parts` 永不执行 | 推翻成功 → 作废 |
| 🟠-1 | `ffi.rs:131-148` vs `ffi.rs:174-179` | 对比 `pks_db_execute` 两阶段锁与 `pks_db_create_table` 单阶段锁；模拟两线程并发 execute+close，确认第二阶段 `get_mut` 可返回 None | 推翻失败 → 保留 |
| 🟡-1 | `ffi.rs:56,124,162` vs `lib.rs:134,169` | grep `MAX_FFI_INPUT_LEN`：确认仅 `ffi.rs` 三处引用，`lib.rs` 四个 `dsqp_*` 函数均无此检查；追踪 `dsqp_execute` → `execute_on_db`（ffi.rs:237）→ `input.to_vec()` | 推翻失败 → 保留 |
| 🟡-2 | `ffi.rs:140` vs `ffi.rs:224-232` | 模拟线程 A execute→close，线程 B result_len：`LAST_HANDLE.load` 在 `lock().get` 前，close 后 get 返回 None → `unwrap_or(0)` | 推翻失败 → 保留 |
| 🟡-3 | `ffi.rs:290-296` | grep `store_result`：确认仅 `lib.rs:142,150`（`dsqp_execute`）调用；handle 模式用 `entry.result.as_ptr()`（ffi.rs:145） | 推翻失败 → 保留 |
| ⚪-1 | `ffi.rs:68-101` | 统计所有 `return 0` 分支：路径超长（:70）、非法 UTF-8（:78）、open 失败（:99），无错误码区分 | 确认，降级 ⚪ |
| 保留-1 | `ffi.rs:89` | grep `NEXT_HANDLE_ID`：唯一写入点 `fetch_add`，读取点无；SeqCst 保证跨线程可见 | 推翻失败 → 保留勿动 |
| 保留-2 | `ffi.rs:200-213` | grep `pks_db_close`：唯一修改 `HANDLE_STORAGE` 点是 `remove`；`Box<PksDb>` 在 remove 后 drop，二次调用 remove 返回 None | 推翻失败 → 保留勿动 |
