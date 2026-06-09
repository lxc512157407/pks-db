/// PKS-DB: AI Agent 原生数据库，DSQP 协议直译执行引擎
pub mod cache;
pub mod crypto;
pub mod engine;
pub mod entity;
pub mod error;
pub mod executor;
pub mod mcp;
#[cfg(test)]
mod pax_scan_bench;
pub mod protocol;
pub mod storage;

pub use engine::PksDb;
pub use error::{PksError, PksResult};
pub use protocol::{DsqpOperation, DsqpRequest, DsqpResponse};

pub const PKS_DB_VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn memory_db() -> error::PksResult<PksDb> {
    PksDb::open_memory()
}

use crate::entity::EntityDef;

/// C ABI 导出 - Python/Go/C#/Node.js 通过 FFI 调用
use once_cell::sync::Lazy;
use parking_lot::Mutex;

static GLOBAL_DB: Lazy<Mutex<Option<PksDb>>> = Lazy::new(|| Mutex::new(None));
static RESULT_BUFFER: Lazy<Mutex<Vec<u8>>> = Lazy::new(|| Mutex::new(Vec::new()));

/// 初始化全局数据库（C ABI）- 内存模式
#[no_mangle]
pub extern "C" fn dsqp_init(_path_ptr: *const u8, _path_len: usize) -> i32 {
    match PksDb::open_memory() {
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

    let response = match serde_json::from_slice::<DsqpRequest>(input) {
        Ok(req) => match GLOBAL_DB.lock().as_ref() {
            Some(db) => match db.execute(&req) {
                Ok(resp) => serde_json::to_vec(&resp).unwrap_or_default(),
                Err(e) => serde_json::to_vec(&DsqpResponse {
                    data: vec![],
                    total: None,
                    operation: req.operation.to_string(),
                    table: req.table.clone(),
                    error: Some(e.to_string()),
                    error_code: None,
                })
                .unwrap_or_default(),
            },
            None => b"{\"error\":\"database not initialized\"}".to_vec(),
        },
        Err(e) => serde_json::to_vec(&DsqpResponse {
            data: vec![],
            total: None,
            operation: "unknown".into(),
            table: String::new(),
            error: Some(format!("JSON parse error: {}", e)),
            error_code: None,
        })
        .unwrap_or_default(),
    };

    let mut buf = RESULT_BUFFER.lock();
    *buf = response;
    buf.as_ptr()
}

#[no_mangle]
pub extern "C" fn dsqp_result_len() -> usize {
    RESULT_BUFFER.lock().len()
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
    match serde_json::from_slice::<EntityDef>(json_bytes) {
        Ok(entity) => {
            let guard = GLOBAL_DB.lock();
            if let Some(db) = guard.as_ref() {
                match db.create_table(entity) {
                    Ok(_) => 0,
                    Err(_) => -1,
                }
            } else {
                -1
            }
        }
        Err(_) => -1,
    }
}
