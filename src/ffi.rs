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

use crate::entity::EntityDef;
use crate::protocol::{DsqpRequest, DsqpResponse};
use crate::PksDb;
use once_cell::sync::Lazy;
use parking_lot::Mutex;

/// 数据库句柄类型（C 侧视为不透明指针）
pub type PksDbHandle = *mut PksDb;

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

/// 打开数据库，返回句柄
///
/// `path_ptr` 为 `NULL` / 长度 0 → 内存模式
/// `path_ptr` 非空 → 磁盘持久化模式
///
/// 返回值：成功返回有效指针，失败返回 null
///
/// # Safety
/// `path_ptr` 必须为 `NULL` 或指向长度为 `path_len` 的有效 UTF-8 字节序列
#[no_mangle]
pub unsafe extern "C" fn pks_db_open(path_ptr: *const u8, path_len: usize) -> PksDbHandle {
    let result = if path_ptr.is_null() || path_len == 0 {
        PksDb::open_memory()
    } else {
        let path_bytes = unsafe { std::slice::from_raw_parts(path_ptr, path_len) };
        let path_str = match std::str::from_utf8(path_bytes) {
            Ok(s) => s,
            Err(_) => return std::ptr::null_mut(),
        };
        if path_str.is_empty() {
            PksDb::open_memory()
        } else {
            PksDb::open_path(std::path::Path::new(path_str))
        }
    };
    match result {
        Ok(db) => Box::into_raw(Box::new(db)),
        Err(_) => std::ptr::null_mut(),
    }
}

/// 通过句柄执行 DSQP 请求
///
/// 返回值：指向结果的指针（线程局部缓冲区），null 表示错误
///
/// # Safety
/// `handle` 必须是 `pks_db_open` 返回的有效指针；
/// `input_ptr` 必须指向长度为 `input_len` 的有效内存
#[no_mangle]
pub unsafe extern "C" fn pks_db_execute(
    handle: PksDbHandle,
    input_ptr: *const u8,
    input_len: usize,
) -> *const u8 {
    if handle.is_null() || input_ptr.is_null() || input_len == 0 {
        return std::ptr::null();
    }
    let db = unsafe { &*handle };
    let input = unsafe { std::slice::from_raw_parts(input_ptr, input_len) };
    let response = execute_on_db(db, input);
    store_result(response)
}

/// 通过句柄创建表
///
/// # Safety
/// `handle` 必须是 `pks_db_open` 返回的有效指针；
/// `json_ptr` 必须指向长度为 `json_len` 的有效内存
#[no_mangle]
pub unsafe extern "C" fn pks_db_create_table(
    handle: PksDbHandle,
    json_ptr: *const u8,
    json_len: usize,
) -> i32 {
    if handle.is_null() || json_ptr.is_null() || json_len == 0 {
        return -1;
    }
    let db = unsafe { &*handle };
    let json_bytes = unsafe { std::slice::from_raw_parts(json_ptr, json_len) };
    let entity = match serde_json::from_slice::<EntityDef>(json_bytes) {
        Ok(e) => e,
        Err(_) => return -1,
    };
    match db.create_table(entity) {
        Ok(_) => 0,
        Err(_) => -1,
    }
}

/// 关闭数据库句柄（释放资源）
///
/// 调用后 handle 不再有效，禁止再次使用
///
/// # Safety
/// `handle` 必须是 `pks_db_open` 返回且尚未关闭的指针
#[no_mangle]
pub unsafe extern "C" fn pks_db_close(handle: PksDbHandle) {
    if !handle.is_null() {
        unsafe {
            drop(Box::from_raw(handle));
        }
    }
}

/// 获取上次执行结果的字节长度
///
/// # Safety（结果一致性）
///
/// 返回的长度对应**当前**全局缓冲区内容。与 [`pks_db_execute`] 返回的指针一样，
/// 必须在同一线程内、未发起下一次 `pks_db_*` / `dsqp_*` 调用前读取，否则可能
/// 反映新结果而非旧结果的长度。
#[no_mangle]
pub extern "C" fn pks_db_result_len() -> usize {
    RESULT_BUFFER.lock().len()
}

/// 在指定数据库上执行请求并返回序列化字节数组
fn execute_on_db(db: &PksDb, input: &[u8]) -> Vec<u8> {
    let req = match serde_json::from_slice::<DsqpRequest>(input) {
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

/// #35 FIX: 原子返回 (指针, 长度)，减少 C 侧竞态窗口
///
/// 与 `store_result` + `pks_db_result_len` 分两步调用相比，
/// 此函数在同一个 Mutex 锁内返回长度，避免两步之间的缓冲区被覆盖。
#[allow(dead_code)]
pub(crate) fn store_result_with_len(response: Vec<u8>) -> (*const u8, usize) {
    let mut guard = RESULT_BUFFER.lock();
    let len = response.len();
    *guard = response;
    let ptr = guard.as_ptr();
    debug_assert!(!ptr.is_null() || guard.is_empty());
    (ptr, len)
}
