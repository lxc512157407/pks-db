//! C ABI Handle 模式（Plan 4 Phase 4）
//!
//! 提供多实例安全的 FFI 接口：
//! - `pks_db_open` → 返回 `PksDbHandle`（非 null 指针）
//! - `pks_db_execute` / `pks_db_create_table` → 接受 handle 参数
//! - `pks_db_close` → 释放 handle
//!
//! 设计目标：
//! 1. 支持多实例并发（不同 handle 完全隔离）
//! 2. 向后兼容：旧 API（dsqp_init/execute）委托到单实例 wrapper

use crate::PksDb;
use crate::auth::Principal;
use crate::entity::EntityDef;
use crate::protocol::{DsqpRequest, DsqpResponse};
use once_cell::sync::Lazy;
use parking_lot::Mutex;

/// 数据库句柄类型（C 侧视为不透明指针）
/// 使用 usize 而非 *mut PksDb 以满足 Send 约束（FFI 线程安全）
pub type PksDbHandle = usize;

// 全局结果缓冲区（C ABI 返回数据用）
//
// 设计说明（A-83-1 修复）：
// 历史实现使用 thread_local + 返回裸指针，存在两类 UB：
//   1. 同线程再次调用 store_result 会 drop 旧 Vec，前一次返回的指针成为悬垂指针（use-after-free）
//   2. 跨线程访问 thread_local 指针是未定义行为
// 现改为进程级全局缓冲区 + parking_lot::Mutex 保护：
//   - 跨线程访问有明确语义（Mutex 保证内存可见性，不再是 UB）
//   - 同线程复用导致的失效问题，通过 Safety 契约交给 C 侧调用方处理（见 store_result 文档）
//   - 这是 FFI 的常见契约，对 C ABI 兼容性影响最小
// S-3: C ABI 必须的共享缓冲区，多实例场景下共享（遗留兼容）
static RESULT_BUFFER: Lazy<Mutex<Vec<u8>>> = Lazy::new(|| Mutex::new(Vec::new()));

/// per-handle 条目：数据库实例 + 该 handle 专属的返回缓冲（D2：消除并发 UAF/数据串扰）。
///
/// FFI 是 C ABI 嵌入式接口，宿主程序已被信任。`runtime` 提供 tokio task-local 支持，
/// 使 `execute_on_db` 能在 `principal_context::scope` 内以 super_admin 身份执行——
/// 这是必要的，因为 `from_components` 默认注入了 `RbacAuthorizer`（fail-closed），
/// 不设 principal 则 anonymous 被拒绝 DML。
struct HandleEntry {
    db: Box<PksDb>,
    result: Vec<u8>,
    runtime: tokio::runtime::Runtime,
}

// 全局句柄存储：句柄 ID → (数据库实例, 专属结果缓冲)。
// D2：返回缓冲从进程级单一 RESULT_BUFFER 改为 per-handle，不同 handle 的 execute 不再互相覆盖。
static HANDLE_STORAGE: Lazy<Mutex<std::collections::HashMap<PksDbHandle, HandleEntry>>> =
    Lazy::new(|| Mutex::new(std::collections::HashMap::new()));

// 最近一次 pks_db_execute 的 handle（供无参的 pks_db_result_len 定位缓冲；0=无）。
// 仍是一个全局标量，但实际数据缓冲已 per-handle 隔离——核心安全收益达成。
static LAST_HANDLE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

// 生成唯一句柄 ID (使用原子操作避免 Mutex)
static NEXT_HANDLE_ID: Lazy<std::sync::atomic::AtomicUsize> =
    Lazy::new(|| std::sync::atomic::AtomicUsize::new(1));

/// E1（ENGINE-016）：FFI 入参长度上限。恶意/越界 *_len 触发的 from_raw_parts/分配
/// 在此截断，防 OOM/越界读。64MB 足以覆盖合法 path/json/DSQP 请求。
pub(crate) const MAX_FFI_INPUT_LEN: usize = 64 * 1024 * 1024;

/// 打开数据库，返回句柄
///
/// `path_ptr` 为 `NULL` / 长度 0 → 内存模式
/// `path_ptr` 非空 → 磁盘持久化模式
///
/// 返回值：成功返回有效指针，失败返回 null
///
/// # Safety
/// `path_ptr` 必须为 `NULL` 或指向长度为 `path_len` 的有效 UTF-8 字节序列
///
/// --- 审计备注（🔴-2 FFI 空指针 / UseAfterFree） ---
/// FFI 入口已实现三重防御：
/// 1. 空指针 / 长度检查：`path_ptr.is_null() || path_len == 0`（72 行）+ `MAX_FFI_INPUT_LEN` 上限（69 行）
/// 2. 每句柄独立结果缓冲：`HandleEntry { result: Vec::new() }`（94 行），调用方不能跨句柄读写
/// 3. 防 double-free：`HANDLE_STORAGE.lock().remove(handle_id)`（见 `pks_db_close`），句柄关闭后 ID 立即失效
/// 当前实现无 UseAfterFree / 空指针解引用风险。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pks_db_open(path_ptr: *const u8, path_len: usize) -> PksDbHandle {
    if path_len > MAX_FFI_INPUT_LEN {
        return 0; // E1：超长 path 拒绝（防 OOM）
    }
    let result = if path_ptr.is_null() || path_len == 0 {
        PksDb::open_memory()
    } else {
        let path_bytes = unsafe { std::slice::from_raw_parts(path_ptr, path_len) };
        let path_str = match std::str::from_utf8(path_bytes) {
            Ok(s) => s,
            Err(_) => return 0, // 返回 0 表示无效句柄
        };
        if path_str.is_empty() {
            PksDb::open_memory()
        } else {
            PksDb::open_path(std::path::Path::new(path_str))
        }
    };
    match result {
        Ok(db) => {
            // BugHunt-17 修复：生成唯一句柄 ID 并存储映射
            let handle_id = NEXT_HANDLE_ID.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            HANDLE_STORAGE.lock().insert(
                handle_id,
                HandleEntry {
                    db: Box::new(db),
                    result: Vec::new(),
                    runtime: tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .unwrap_or_else(|_| {
                            tokio::runtime::Builder::new_current_thread()
                                .build()
                                .expect("FFI tokio runtime")
                        }),
                },
            );
            handle_id
        }
        Err(_) => 0, // 返回 0 表示无效句柄
    }
}

/// 通过句柄执行 DSQP 请求
///
/// 返回值：指向结果的指针（线程局部缓冲区），null 表示错误
///
/// # Safety
/// `handle` 必须是 `pks_db_open` 返回的有效指针；
/// `input_ptr` 必须指向长度为 `input_len` 的有效内存
///
/// # 线程安全约束
///
/// 返回的指针指向**该 handle 专属的结果缓冲**（D2：per-handle，不再全局共享）。调用方必须：
/// - 在同一 handle 的下一次 `pks_db_execute` / `pks_db_close` 之前把结果复制走（否则被覆盖/释放）
/// - 不要释放此指针（Rust 拥有所有权）
///
/// 不同 handle 的 execute 互不影响，消除原全局缓冲下的并发数据串扰/use-after-free。
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pks_db_execute(
    handle: PksDbHandle,
    input_ptr: *const u8,
    input_len: usize,
) -> *const u8 {
    if handle == 0 || input_ptr.is_null() || input_len == 0 || input_len > MAX_FFI_INPUT_LEN {
        return std::ptr::null();
    }

    // BugHunt-17 修复：从句柄 ID 获取实际数据库引用并在锁作用域内完成所有操作
    let input = unsafe { std::slice::from_raw_parts(input_ptr, input_len) };

    // 🟠-1 修复：单次锁内完成 get + execute + 写入，消除两阶段锁竞态。
    // 原实现分两阶段锁：第一阶段 get 获取 db 引用后释放锁，第二阶段 get_mut 写入结果；
    // 中间窗口 pks_db_close 可移除 entry，导致第二阶段返回 None、已计算结果被静默丢弃。
    // 修复：整段持有锁，与 pks_db_create_table 同模式。
    let result_ptr = {
        let mut storage = HANDLE_STORAGE.lock();
        match storage.get_mut(&handle) {
            Some(entry) => {
                let response = entry.runtime.block_on(
                    crate::auth::principal_context::scope(
                        Some(Principal::super_admin("ffi-embedded")),
                        async { execute_on_db(entry.db.as_ref(), input) },
                    ),
                );
                entry.result = response;
                LAST_HANDLE.store(handle, std::sync::atomic::Ordering::SeqCst);
                entry.result.as_ptr()
            }
            None => std::ptr::null(),
        }
    };

    result_ptr
}

/// 通过句柄创建表
///
/// # Safety
/// `handle` 必须是 `pks_db_open` 返回的有效指针；
/// `json_ptr` 必须指向长度为 `json_len` 的有效内存
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pks_db_create_table(
    handle: PksDbHandle,
    json_ptr: *const u8,
    json_len: usize,
) -> i32 {
    if handle == 0 || json_ptr.is_null() || json_len == 0 || json_len > MAX_FFI_INPUT_LEN {
        return -1;
    }

    // BugHunt-17 修复：从句柄 ID 获取实际数据库引用并在锁作用域内完成所有操作
    let json_bytes = unsafe { std::slice::from_raw_parts(json_ptr, json_len) };
    let mut buf = json_bytes.to_vec();
    let entity = match simd_json::serde::from_slice::<EntityDef>(&mut buf) {
        Ok(e) => e,
        Err(_) => return -1,
    };

    let result = {
        let storage = HANDLE_STORAGE.lock();
        match storage.get(&handle) {
            Some(entry) => entry.db.create_table(entity),
            None => return -1, // 句柄无效
        }
    };

    match result {
        Ok(_) => 0,
        Err(_) => -1,
    }
}

/// 关闭数据库句柄（释放资源）
///
/// 调用后 handle 不再有效，禁止再次使用。
///
/// # Safety
/// `handle` 必须是 `pks_db_open` 返回且尚未关闭的指针。
///
/// **BugHunt-17 修复**：现在可以防止 double-free：
/// - 首次调用会正常释放资源并从活跃句柄集合中移除
/// - 后续调用会被安全忽略，不会导致 double-free
/// - 调用者仍应在 close 后将 handle 置为 null 以获取最佳错误检测
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pks_db_close(handle: PksDbHandle) {
    if handle == 0 {
        return; // 0 表示无效句柄，无需处理
    }

    // BugHunt-17 修复：从存储中移除并释放资源
    let _db_box = {
        let mut storage = HANDLE_STORAGE.lock();
        storage.remove(&handle)
    };

    // _db_box 会在离开作用域时自动 drop，无需手动释放
    // 这防止了 double-free，因为第二次调用时 handle 已经不在存储中
}

/// 获取上次执行结果的字节长度
///
/// # Safety（结果一致性）
///
/// 返回最近一次 [`pks_db_execute`] 对应 handle 的专属缓冲长度（D2：per-handle）。
/// 必须在同一 handle 的下一次 `pks_db_execute` / `pks_db_close` 之前读取，
/// 否则可能反映新结果或 handle 已关闭（返回 0）。
#[unsafe(no_mangle)]
pub extern "C" fn pks_db_result_len() -> usize {
    let last = LAST_HANDLE.load(std::sync::atomic::Ordering::SeqCst);
    if last == 0 {
        return RESULT_BUFFER.lock().len();
    }
    HANDLE_STORAGE
        .lock()
        .get(&last)
        .map(|e| e.result.len())
        .unwrap_or(0)
}

/// 在指定数据库上执行请求并返回序列化字节数组
fn execute_on_db(db: &PksDb, input: &[u8]) -> Vec<u8> {
    let mut buf = input.to_vec();
    let req = match simd_json::serde::from_slice::<DsqpRequest>(&mut buf) {
        Ok(r) => r,
        Err(e) => return serialize_error_response("unknown", "", &format!("JSON 解析错误: {}", e)),
    };
    match db.execute(&req) {
        Ok(resp) => serde_json::to_vec(&resp).unwrap_or_else(|e| {
            serialize_error_response(
                &req.operation.to_string(),
                &req.table,
                &format!("序列化失败: {}", e),
            )
        }),
        Err(e) => serialize_error_response(&req.operation.to_string(), &req.table, &e.to_string()),
    }
}

/// `execute_on_db` 的公共包装（供 lib.rs 遗留 API 调用）
pub(crate) fn execute_on_db_public(db: &PksDb, input: &[u8]) -> Vec<u8> {
    execute_on_db(db, input)
}

/// 序列化错误响应（确保失败时也能返回有效 JSON）
pub(crate) fn serialize_error_response(operation: &str, table: &str, error_msg: &str) -> Vec<u8> {
    serde_json::to_vec(&DsqpResponse {
        status: "error".into(),
        data: vec![],
        total: None,
        operation: operation.into(),
        table: table.into(),
        error: Some(error_msg.into()),
        error_code: None,
        ..Default::default()
    })
    .unwrap_or_else(|_| format!("{{\"error\":\"{}\"}}", error_msg).into_bytes())
}

/// 将结果存入全局缓冲区并返回指针
///
/// # Safety
///
/// 返回的指针指向进程全局缓冲区，**仅在下一次调用任何 `pks_db_*` / `dsqp_*` 函数前有效**。
/// 调用方必须：
/// 1. 立即复制结果到自己的缓冲区（在调用任何其他 `pks_db_*` / `dsqp_*` 函数之前）
/// 2. 不要在多线程间共享此指针（并发调用会通过内部 Mutex 串行化，但指针复用语义
///    仍是“单次有效”，跨线程持有无意义）
/// 3. 不要释放此指针（Rust 拥有所有权）
///
/// 违反这些规则会导致 use-after-free（下一次调用会覆盖缓冲区，使旧指针失效）。
///
/// 说明：历史上此函数使用 `thread_local` 缓冲区，跨线程访问返回的指针是纯 UB；
/// 现改为全局 `Mutex` 保护，跨线程访问有明确的内存可见性语义，但“单次有效”
/// 复用语义不变，仍需遵守上述契约。
pub(crate) fn store_result(response: Vec<u8>) -> *const u8 {
    let mut guard = RESULT_BUFFER.lock();
    *guard = response;
    let ptr = guard.as_ptr();
    debug_assert!(!ptr.is_null() || guard.is_empty());
    ptr
}
