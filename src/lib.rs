/// PKS-DB: AI Agent 原生数据库，DSQP 协议直译执行引擎
pub mod cache;
pub mod entity;
pub mod error;
pub mod executor;
pub mod protocol;
pub mod storage;
pub mod engine;

pub use engine::PksDb;
pub use error::{PksError, PksResult};
pub use protocol::{DsqpOperation, DsqpRequest, DsqpResponse};

pub const PKS_DB_VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn memory_db() -> error::PksResult<PksDb> { PksDb::open_memory() }

use crate::entity::EntityDef;
pub use crate::entity::EntityDef as _EntityDef;  // re-export for C ABI

/// C ABI 导出 - Python ctypes 可直接调用
/// 注意：返回的指针指向静态内存，下次调用会覆盖
static mut RESULT_BUFFER: Vec<u8> = Vec::new();

#[no_mangle]
pub extern "C" fn dsqp_execute(input_ptr: *const u8, input_len: usize) -> *const u8 {
    if input_ptr.is_null() || input_len == 0 {
        return std::ptr::null();
    }

    let input = unsafe { std::slice::from_raw_parts(input_ptr, input_len) };

    let response = match serde_json::from_slice::<DsqpRequest>(input) {
        Ok(req) => {
            // 使用全局数据库实例
            match GLOBAL_DB.lock().as_ref() {
                Some(db) => match db.execute(&req) {
                    Ok(resp) => serde_json::to_vec(&resp).unwrap_or_default(),
                    Err(e) => serde_json::to_vec(&DsqpResponse {
                        data: vec![], total: None,
                        operation: req.operation.to_string(), table: req.table.clone(),
                        error: Some(e.to_string()),
                    }).unwrap_or_default(),
                },
                None => b"{\"error\":\"database not initialized\"}".to_vec(),
            }
        }
        Err(e) => serde_json::to_vec(&DsqpResponse {
            data: vec![], total: None,
            operation: "unknown".into(), table: String::new(),
            error: Some(format!("JSON 解析错误: {}", e)),
        }).unwrap_or_default(),
    };

    unsafe {
        RESULT_BUFFER = response;
        RESULT_BUFFER.as_ptr()
    }
}

#[no_mangle]
pub extern "C" fn dsqp_result_len() -> usize {
    unsafe { RESULT_BUFFER.len() }
}

use once_cell::sync::Lazy;
use parking_lot::Mutex;

static GLOBAL_DB: Lazy<Mutex<Option<PksDb>>> = Lazy::new(|| Mutex::new(None));

/// 初始化全局数据库（C ABI）
#[no_mangle]
pub extern "C" fn dsqp_init(path_ptr: *const u8, path_len: usize) -> i32 {
    let path = if path_ptr.is_null() || path_len == 0 {
        match tempfile::tempdir() {
            Ok(dir) => dir.path().to_path_buf(),
            Err(_) => return -1,
        }
    } else {
        let bytes = unsafe { std::slice::from_raw_parts(path_ptr, path_len) };
        match std::str::from_utf8(bytes) {
            Ok(s) => std::path::PathBuf::from(s),
            Err(_) => return -1,
        }
    };

    match PksDb::open(&path) {
        Ok(db) => {
            *GLOBAL_DB.lock() = Some(db);
            0
        }
        Err(_) => -1,
    }
}

#[no_mangle]
pub extern "C" fn dsqp_create_table(json_ptr: *const u8, json_len: usize) -> i32 {
    let json_bytes = unsafe { std::slice::from_raw_parts(json_ptr, json_len) };
    match serde_json::from_slice::<EntityDef>(json_bytes) {
        Ok(entity) => {
            let mut guard = GLOBAL_DB.lock();
            if let Some(db) = guard.as_mut() {
                match db.create_table(entity) {
                    Ok(_) => 0,
                    Err(_) => -1,
                }
            } else { -1 }
        }
        Err(_) => -1,
    }
}
