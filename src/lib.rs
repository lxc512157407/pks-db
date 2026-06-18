//! PKS-DB: AI Agent 原生数据库，DSQP 协议直译执行引擎
//!
//! 库入口 + C ABI 导出，供 Python/Go/C#/Node.js 通过 FFI 调用。
pub mod cache;
pub mod crypto;
pub mod engine;
pub mod entity;
pub mod error;
pub mod execution;
pub mod executor;
pub mod mcp;
pub mod protocol;
pub mod storage;

pub use engine::PksDb;
pub use error::{PksError, PksResult};
pub use protocol::{DsqpOperation, DsqpRequest, DsqpResponse};

/// PKS-DB 版本号（来自 Cargo.toml）
pub const PKS_DB_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 创建内存数据库的便捷方法
pub fn memory_db() -> error::PksResult<PksDb> {
    PksDb::open_memory()
}

use crate::entity::EntityDef;
use once_cell::sync::Lazy;
use parking_lot::Mutex;

#[cfg(test)]
mod engine_tests;
use std::cell::RefCell;

/// 全局数据库实例（C ABI 共享）
static GLOBAL_DB: Lazy<Mutex<Option<PksDb>>> = Lazy::new(|| Mutex::new(None));

// 线程局部结果缓冲区（C ABI 返回数据用）
//
// 使用 thread_local 替代全局 Mutex，避免多线程并发调用
// dsqp_execute 时出现 use-after-free 竞态条件。
// 每个线程拥有独立的缓冲区，返回的指针在线程内有效，
// 直到同一线程再次调用 dsqp_execute。
thread_local! {
    static RESULT_BUFFER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// 初始化全局数据库（C ABI）
///
/// `path_ptr` 为 `""` / `NULL` → 内存模式
/// `path_ptr` 非空 → 磁盘持久化模式，路径指向目录
///
/// # Safety
/// `path_ptr` 必须为 `NULL` 或指向长度为 `path_len` 的有效 UTF-8 字节序列；
/// 当 `path_ptr` 非 `NULL` 时，该内存在函数返回前必须保持有效。
#[no_mangle]
pub unsafe extern "C" fn dsqp_init(path_ptr: *const u8, path_len: usize) -> i32 {
    let result = if path_ptr.is_null() || path_len == 0 {
        PksDb::open_memory()
    } else {
        let path_bytes = std::slice::from_raw_parts(path_ptr, path_len);
        let path_str = match std::str::from_utf8(path_bytes) {
        Ok(s) => s,
        Err(_) => return -2, // C1 修复：UTF-8 解析失败返回错误码，不再静默回退
    };
        if path_str.is_empty() {
            PksDb::open_memory()
        } else {
            PksDb::open_path(std::path::Path::new(path_str))
        }
    };
    match result {
        Ok(db) => {
            *GLOBAL_DB.lock() = Some(db);
            0
        }
        Err(_) => -1,
    }
}

/// 执行 DSQP 请求（C ABI）
///
/// # Safety
/// `input_ptr` 必须指向长度为 `input_len` 的有效内存，且在函数调用期间保持有效。
#[no_mangle]
pub unsafe extern "C" fn dsqp_execute(input_ptr: *const u8, input_len: usize) -> *const u8 {
    if input_ptr.is_null() || input_len == 0 {
        return std::ptr::null();
    }
    let input = unsafe { std::slice::from_raw_parts(input_ptr, input_len) };
    let response = ffi_execute_request(input);
    store_result(response)
}

/// FFI 请求执行核心逻辑
fn ffi_execute_request(input: &[u8]) -> Vec<u8> {
    let req = match serde_json::from_slice::<DsqpRequest>(input) {
        Ok(r) => r,
        Err(e) => return serialize_error_response("unknown", "", &format!("JSON 解析错误: {}", e)),
    };

    let guard = GLOBAL_DB.lock();
    match guard.as_ref() {
        Some(db) => match db.execute(&req) {
            Ok(resp) => serde_json::to_vec(&resp).unwrap_or_else(|e| {
                serialize_error_response(
                    &req.operation.to_string(),
                    &req.table,
                    &format!("序列化失败: {}", e),
                )
            }),
            Err(e) => {
                serialize_error_response(&req.operation.to_string(), &req.table, &e.to_string())
            }
        },
        None => "{\"error\":\"database not initialized, call dsqp_init first\"}"
            .as_bytes()
            .to_vec(),
    }
}

/// 序列化错误响应（确保失败时也能返回有效 JSON）
fn serialize_error_response(operation: &str, table: &str, error_msg: &str) -> Vec<u8> {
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

/// 将结果存入线程局部缓冲区并返回指针
///
/// 返回的指针在**同一线程**内有效，直到该线程再次调用 `dsqp_execute`。
/// 不同线程调用 `dsqp_execute` 互不影响（各自拥有独立缓冲区）。
///
/// B45: C 调用方必须在调用 `dsqp_execute` 的同一线程上读取返回的指针。
/// 跨线程使用指针会导致未定义行为（读到旧缓冲区或已释放内存）。
/// 正确用法：`dsqp_execute` → 同线程 `dsqp_result_len` → 同线程拷贝。
fn store_result(response: Vec<u8>) -> *const u8 {
    RESULT_BUFFER.with(|buf| {
        let mut b = buf.borrow_mut();
        *b = response;
        b.as_ptr()
    })
}

/// 获取上次执行结果的字节长度（C ABI）
#[no_mangle]
pub extern "C" fn dsqp_result_len() -> usize {
    RESULT_BUFFER.with(|buf| buf.borrow().len())
}

/// 创建表（C ABI）
///
/// # Safety
/// `json_ptr` 必须指向长度为 `json_len` 的有效内存，且在函数调用期间保持有效。
#[no_mangle]
pub unsafe extern "C" fn dsqp_create_table(json_ptr: *const u8, json_len: usize) -> i32 {
    if json_ptr.is_null() || json_len == 0 {
        return -1;
    }
    let json_bytes = unsafe { std::slice::from_raw_parts(json_ptr, json_len) };
    let entity = match serde_json::from_slice::<EntityDef>(json_bytes) {
        Ok(e) => e,
        Err(_) => return -1,
    };
    let guard = GLOBAL_DB.lock();
    match guard.as_ref() {
        Some(db) => match db.create_table(entity) {
            Ok(_) => 0,
            Err(_) => -1,
        },
        None => -1,
    }
}
