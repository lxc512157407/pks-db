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
use std::cell::RefCell;

/// 数据库句柄类型（C 侧视为不透明指针）
pub type PksDbHandle = *mut PksDb;

// 线程局部结果缓冲区（C ABI 返回数据用）
thread_local! {
    pub(crate) static RESULT_BUFFER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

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
#[no_mangle]
pub extern "C" fn pks_db_result_len() -> usize {
    RESULT_BUFFER.with(|buf| buf.borrow().len())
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

/// 将结果存入线程局部缓冲区并返回指针
pub(crate) fn store_result(response: Vec<u8>) -> *const u8 {
    RESULT_BUFFER.with(|buf| {
        let mut b = buf.borrow_mut();
        *b = response;
        b.as_ptr()
    })
}
