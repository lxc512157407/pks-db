//! PKS-DB: AI Agent 原生数据库，DSQP 协议直译执行引擎
//!
//! 库入口 + C ABI 导出，供 Python/Go/C#/Node.js 通过 FFI 调用。
//!
//! ## C ABI 双模式（Plan 4 Phase 4）
//!
//! **Handle 模式（推荐）**：多实例安全
//! ```c
//! PksDbHandle db = pks_db_open(NULL, 0);
//! const uint8_t* result = pks_db_execute(db, input, len);
//! pks_db_close(db);
//! ```
//!
//! **遗留单实例模式**：向后兼容
//! ```c
//! dsqp_init(NULL, 0);
//! const uint8_t* result = dsqp_execute(input, len);
//! ```

// S11.12: 抑制 rustdoc 对"实现成熟度: [Full]/[Partial]"标记的误报
// （[Full] 等被 rustdoc 误当 intra-doc link，但它们只是纯文本标记）
#![allow(rustdoc::broken_intra_doc_links)]
// S11.12: 抑制 rustdoc 对泛型 <u8>/<id> 等的 HTML tag 误报
#![allow(rustdoc::invalid_html_tags)]

// 全局分配器：mimalloc — 多核高吞吐，减少 malloc 锁竞争
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

pub mod auth;
pub mod cache;
pub mod cli;
pub mod config;
pub mod crypto;
pub mod engine;
pub mod entity;
pub mod error;
pub mod execution;
pub mod executor;
pub mod ffi;
/// 统一钩子体系（PksHook）—— 写数据流 ③~节点 的横切面入口。
pub mod hooks;
/// B109: 锁中毒统一恢复工具
pub mod lock_util;
pub mod mcp;
pub mod metrics;
// 🎯 新增：监控系统（Task #12）
pub mod monitoring;
// SSRF 防护：出站 URL 安全校验（A-72/A-76/A-84-1 公共收敛点）
pub mod net_guard;
pub mod net_guard_core;
pub mod plugin;
pub mod protocol;
pub mod storage;

// SQL 兼容插件（feature gate 控制）
#[cfg(feature = "sql-compat")]
pub mod sql_compat;

// DataFusion 集成插件（docs/plan-datafusion-integration.md）：
// 与 sql_compat 平行的可选模块，只读复用 PksDb 公开访问器（storage()/entity_graph()），不改底层存储/执行核心。
#[cfg(feature = "datafusion-integration")]
pub mod datafusion;

// 分布式复制层（plans/分布式.md Phase 1）：Raft 主从复制 + 自动故障切换。
// 统一日志流（WalEntry 即 Raft Log Entry），复用 GroupCommitWal 攒批窗口。
// 单节点模式为 passthrough，零开销。
#[cfg(feature = "distributed")]
pub mod distributed;

// K8s Operator CRD spec + reconcile plan（纯 Rust，无 kube 依赖）
pub mod k8s;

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
use parking_lot::Mutex;

#[cfg(test)]
mod engine_tests;

// STATIC_OK: C ABI 向后兼容，新代码禁用
// S-3: 遗留单实例模式，新代码应通过 pks_db_open 使用 handle 模式
static GLOBAL_DB: Mutex<Option<PksDb>> = parking_lot::const_mutex(None);

// ---------------------------------------------------------------------------
// 遗留 C ABI（向后兼容，委托到 handle 模式）
// ---------------------------------------------------------------------------

/// 初始化全局数据库（遗留 C ABI）
///
/// 新代码应使用 `pks_db_open`。
///
/// # Safety
/// `path_ptr` 必须为 `NULL` 或指向长度为 `path_len` 的有效 UTF-8 字节序列
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsqp_init(path_ptr: *const u8, path_len: usize) -> i32 {
    let result = if path_ptr.is_null() || path_len == 0 {
        PksDb::open_memory()
    } else {
        let path_bytes = unsafe { std::slice::from_raw_parts(path_ptr, path_len) };
        let path_str = match std::str::from_utf8(path_bytes) {
            Ok(s) => s,
            Err(_) => return -2,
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

/// 执行 DSQP 请求（遗留 C ABI）
///
/// 新代码应使用 `pks_db_execute`。
///
/// # Safety
/// `input_ptr` 必须指向长度为 `input_len` 的有效内存
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dsqp_execute(input_ptr: *const u8, input_len: usize) -> *const u8 {
    if input_ptr.is_null() || input_len == 0 {
        return std::ptr::null();
    }
    let guard = GLOBAL_DB.lock();
    let input = unsafe { std::slice::from_raw_parts(input_ptr, input_len) };
    match guard.as_ref() {
        Some(db) => {
            let response = ffi::execute_on_db_public(db, input);
            ffi::store_result(response)
        }
        None => {
            let resp = ffi::serialize_error_response(
                "unknown",
                "",
                "database not initialized, call dsqp_init first",
            );
            ffi::store_result(resp)
        }
    }
}

/// 获取上次执行结果的字节长度（遗留 C ABI）
#[unsafe(no_mangle)]
pub extern "C" fn dsqp_result_len() -> usize {
    ffi::pks_db_result_len()
}

/// 创建表（遗留 C ABI）
///
/// # Safety
/// `json_ptr` 必须指向长度为 `json_len` 的有效内存
#[unsafe(no_mangle)]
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
