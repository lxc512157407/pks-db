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
// 文档注释中的 Markdown 列表缩进（doc_lazy_continuation / doc_overindented_list_items）—
// 纯装饰性，不影响代码正确性也不影响 rustdoc 渲染输出。50+ 处存量，逐步修正中。
#![allow(clippy::doc_lazy_continuation)]
#![allow(clippy::doc_overindented_list_items)]
// 以下为设计债 lint——存量代码的结构性特征，需专项重构（非 bug）：
#![allow(clippy::type_complexity)] // 15 处复杂函数签名（如多层嵌套 Option<Arc<dyn Fn...>>）
#![allow(clippy::too_many_arguments)] // 11 处函数参数 >7（存储/分布式构造器）
#![allow(clippy::large_enum_variant)]
// 3 处 enum 变体大小差异（ColumnValue/CompactValue）
// dead_code：部分 pub 方法/字段为 API 预留（如 write_buffer/workspace/2PC handler），
// 当前未被内部调用但保留为公共接口。逐一审查并标注 #[allow(dead_code)] 优于全局 allow。
#![allow(dead_code)]
// 存量代码风格 lint——非 bug，逐模块消减中
#![allow(clippy::needless_range_loop)] // 5 处 for i in 0..len { arr[i] } 模式（SIMD/列存热路径，改写有性能风险）
#![allow(clippy::result_large_err)]
// 1 处 Err 变体过大（PksError 含 String，改需重构 error 类型）

// 测试代码放宽认知复杂度——测试函数本身可能有大量 arrange/act/assert 分支，
// 不强制重构到 ≤10（lib 生产代码仍受 Cargo.toml [lints.clippy] cognitive_complexity = "deny" 约束）
#![cfg_attr(test, allow(clippy::cognitive_complexity))]
// 测试代码放宽以下风格 lint——非 bug，测试中常见且不影响正确性：
#![cfg_attr(test, allow(clippy::field_reassign_with_default))] // let mut x = X::default(); x.f = v; 模式
#![cfg_attr(test, allow(clippy::bool_assert_comparison))] // assert_eq!(result, true)
#![cfg_attr(test, allow(clippy::assertions_on_constants))] // assert!(MAX > 0)
#![cfg_attr(test, allow(clippy::vec_init_then_push))] // let mut v = vec![]; v.push(x)
#![cfg_attr(test, allow(clippy::unused_self))] // 测试辅助方法
#![cfg_attr(test, allow(clippy::module_inception))] // mod tests { } 在 tests.rs 中
#![cfg_attr(test, allow(clippy::unwrap_used))] // 测试中 unwrap 是预期行为
#![cfg_attr(test, allow(clippy::float_cmp))] // 测试中浮点直接比较
#![cfg_attr(test, allow(clippy::single_match))] // 测试中单分支 match
#![cfg_attr(test, allow(clippy::let_unit_value))] // let _ = guard; 模式
#![cfg_attr(test, allow(clippy::useless_vec))] // 测试中 vec![] 冗余
#![cfg_attr(test, allow(clippy::redundant_closure))] // 测试中 |x| f(x) 冗余
#![cfg_attr(test, allow(clippy::manual_range_contains))] // 测试中手动 RangeInclusive::contains
#![cfg_attr(test, allow(clippy::map_identity))] // 测试中 .map(|x| x)
#![cfg_attr(test, allow(clippy::len_zero))] // 测试中 len() == 0
#![cfg_attr(test, allow(clippy::unnecessary_cast))] // 测试中不必要类型转换
#![cfg_attr(test, allow(clippy::needless_borrow))] // 测试中不必要的引用
#![cfg_attr(test, allow(clippy::if_same_then_else))] // 测试中 if/else 相同分支
#![cfg_attr(test, allow(clippy::needless_return))] // 测试中不必要的 return
#![cfg_attr(test, allow(unused_must_use))] // 测试中忽略 must_use Result
#![cfg_attr(test, allow(clippy::unnecessary_unwrap))] // 测试中对 Ok unwrap
#![cfg_attr(test, allow(clippy::unwrap_or_default))] // 测试中 unwrap_or_default
#![cfg_attr(test, allow(clippy::empty_line_after_doc_comments))] // 测试中文档注释后空行
#![cfg_attr(test, allow(clippy::uninlined_format_args))] // 测试中格式化参数

// 全局分配器：mimalloc — 多核高吞吐，减少 malloc 锁竞争
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

pub mod auth;
/// 查询缓存域（Plan34 S4-2 折叠 executor；S4-批C 后 executor 已 crate 化）。
pub use pks_executor::cache;
pub mod cli;
pub mod config;
pub mod crypto;
pub mod engine;
/// 实体模型（Plan34：迁至 `pks-common` crate；此处别名保持全库零改动）。
pub use pks_common::entity;
/// 分层错误类型（Plan34 S1-3 迁至 `pks-common` crate；此处别名保持
/// 全库 `crate::error::` 引用零改动）。
pub use pks_common::error;
/// FFX 执行引擎（Plan34 S4-2：折叠进 executor；别名保持全库 `crate::execution::` 零改动）。
pub use executor::execution;
pub mod executor;
pub mod ffi;
/// 统一钩子体系（PksHook）—— 写数据流 ③~节点 的横切面入口。
pub mod hooks;
/// i18n 消息目录（方案 A：英文源码串 = msgid，zh_CN 显示走目录回填）。
/// 设计见 docs/i18n-design.md §4.3。
pub mod i18n;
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
/// RESP 协议面（plan43：Redis 生态接入）。本体在 [`pks_resp`] crate，
/// 此处转发保持 `pks_db::resp::` 引用路径（与 pgwire 同构）。
pub mod resp {
    pub use pks_resp::*;
}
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

// PostgreSQL wire 协议前端（可选，pg-wire feature）：psql/psycopg/BI 工具直连的
// 生态接入面。协议引擎用 pgwire crate（不重复造轮子），只写 PKS 编排层。
#[cfg(feature = "pg-wire")]
pub mod pgwire {
    //! Plan34 S5-批C 薄转发层：本体已迁 [`pks_pgwire`]（crates/pks-pgwire）。
    pub use pks_pgwire::*;
}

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

// ── 断链测试接回（CR-2026-09-06-OrphanResurrection）──
// 这三个测试体用 crate::PksDb（根 crate 符号），plan34/46 抽 crate 后留在
// executor 目录失联。挂回根 crate 测试树（#[path] 指回原文件，不搬文件）。

#[cfg(test)]
#[path = "../crates/pks-executor/src/executor_bug_hunt_boundary_tests.rs"]
mod executor_bug_hunt_boundary_tests;

#[cfg(test)]
#[path = "../crates/pks-executor/src/executor_core_coverage_supplement_tests.rs"]
mod executor_core_coverage_supplement_tests;

#[cfg(test)]
#[path = "../crates/pks-executor/src/multi_instance_tests.rs"]
mod multi_instance_tests;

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
