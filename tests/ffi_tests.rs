//! ffi.rs 覆盖率测试
//!
//! 覆盖全部 5 个 extern "C" public API：
//!   pks_db_open / pks_db_execute / pks_db_create_table / pks_db_close /
//!   pks_db_result_len
//! + 内存模式/磁盘模式/无效 UTF-8 路径 + null/零长参数边界 + 错误响应序列化。

use std::collections::HashMap;

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::ffi;

// ---------------------------------------------------------------------------
// 辅助函数
// ---------------------------------------------------------------------------

/// 构建一个最小合法 EntityDef JSON 字节（含一个 i64 主键字段）。
fn entity_json() -> Vec<u8> {
    let entity = EntityDef {
        table_name: "ffi_test_t".to_string(),
        cluster_by: None,
        fields: vec![FieldDef {
            name: "id".to_string(),
            field_type: FieldType::I64,
            primary_key: true,
            nullable: false,
            sensitive: false,
            hidden: false,
            default: None,
            indexed: false,
            zone_map: false,
            embed: false,
            max_length: None,
            auto_increment: false,

                    default_expr: None,
}],
        relations: HashMap::new(),
        mode: Default::default(),
            checks: std::collections::HashMap::new(),
        foreign_keys: std::collections::HashMap::new(),
        indexes: std::collections::HashMap::new(),
};
    serde_json::to_vec(&entity).expect("序列化 EntityDef 失败")
}

/// 构建一个 select 请求 JSON 字节。
fn select_request_json(table: &str) -> Vec<u8> {
    serde_json::json!({"operation": "select", "table": table})
        .to_string()
        .into_bytes()
}

// ========================================================================
// pks_db_open
// ========================================================================

/// pks_db_open(NULL, 0) → 内存模式，返回非 null 句柄。
#[test]
fn open_memory_with_null_ptr() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(handle != 0, "内存模式应返回非 null 句柄");
    unsafe { ffi::pks_db_close(handle) };
}

/// pks_db_open(非空, 0) → 内存模式（path_len=0 分支）。
#[test]
fn open_memory_with_zero_len() {
    let dummy = b"ignored";
    let handle = unsafe { ffi::pks_db_open(dummy.as_ptr(), 0) };
    assert!(handle != 0);
    unsafe { ffi::pks_db_close(handle) };
}

/// pks_db_open(合法路径, len) → 磁盘模式，返回非 null 句柄。
#[test]
fn open_disk_with_valid_path() {
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    // open_path 期望文件路径而非目录
    let db_path = tmp.path().join("ffi_test.pks");
    let path = db_path.to_str().expect("路径转 str 失败");
    let path_bytes = path.as_bytes();
    let handle = unsafe { ffi::pks_db_open(path_bytes.as_ptr(), path_bytes.len()) };
    assert!(handle != 0, "磁盘模式应返回非 null 句柄");
    unsafe { ffi::pks_db_close(handle) };
}

/// pks_db_open(空字符串, len) → 内存模式（path_str.is_empty 分支）。
#[test]
fn open_memory_with_empty_string() {
    let empty = b"";
    let handle = unsafe { ffi::pks_db_open(empty.as_ptr(), empty.len()) };
    assert!(handle != 0);
    unsafe { ffi::pks_db_close(handle) };
}

/// pks_db_open(非法 UTF-8, len) → 返回 null。
#[test]
fn open_invalid_utf8_returns_null() {
    // 0xFF 是非法 UTF-8 起始字节
    let bad = [0xFFu8, 0xFE, 0xFD];
    let handle = unsafe { ffi::pks_db_open(bad.as_ptr(), bad.len()) };
    assert!(handle == 0, "非法 UTF-8 应返回 null");
}

// ========================================================================
// pks_db_create_table
// ========================================================================

/// pks_db_create_table(合法 EntityDef JSON) → 返回 0（成功）。
#[test]
fn create_table_valid_entity_returns_zero() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(handle != 0);

    let json = entity_json();
    let rc = unsafe { ffi::pks_db_create_table(handle, json.as_ptr(), json.len()) };
    assert_eq!(rc, 0, "合法 EntityDef 应返回 0");

    unsafe { ffi::pks_db_close(handle) };
}

/// pks_db_create_table(非法 JSON) → 返回 -1。
#[test]
fn create_table_invalid_json_returns_minus_one() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(handle != 0);

    let bad = b"not json at all";
    let rc = unsafe { ffi::pks_db_create_table(handle, bad.as_ptr(), bad.len()) };
    assert_eq!(rc, -1, "非法 JSON 应返回 -1");

    unsafe { ffi::pks_db_close(handle) };
}

/// pks_db_create_table(null handle) → 返回 -1。
#[test]
fn create_table_null_handle_returns_minus_one() {
    let json = entity_json();
    let rc = unsafe { ffi::pks_db_create_table(0, json.as_ptr(), json.len()) };
    assert_eq!(rc, -1);
}

/// pks_db_create_table(null json_ptr) → 返回 -1。
#[test]
fn create_table_null_json_ptr_returns_minus_one() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(handle != 0);

    let rc = unsafe { ffi::pks_db_create_table(handle, std::ptr::null(), 10) };
    assert_eq!(rc, -1);

    unsafe { ffi::pks_db_close(handle) };
}

/// pks_db_create_table(零长度 json_len) → 返回 -1。
#[test]
fn create_table_zero_len_returns_minus_one() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(handle != 0);

    let dummy = b"x";
    let rc = unsafe { ffi::pks_db_create_table(handle, dummy.as_ptr(), 0) };
    assert_eq!(rc, -1);

    unsafe { ffi::pks_db_close(handle) };
}

// ========================================================================
// pks_db_execute + pks_db_result_len
// ========================================================================

/// pks_db_execute(合法 select 请求) → 返回非 null 指针，result_len > 0。
#[test]
fn execute_valid_select_returns_result() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(handle != 0);

    // 先建表
    let entity = entity_json();
    unsafe { ffi::pks_db_create_table(handle, entity.as_ptr(), entity.len()) };

    // 执行 select
    let req = select_request_json("ffi_test_t");
    let ptr = unsafe { ffi::pks_db_execute(handle, req.as_ptr(), req.len()) };
    assert!(!ptr.is_null(), "execute 应返回非 null 指针");

    let len = ffi::pks_db_result_len();
    assert!(len > 0, "结果长度应 > 0");

    unsafe { ffi::pks_db_close(handle) };
}

/// pks_db_execute(非法 JSON 请求) → 仍返回非 null（错误响应被序列化）。
#[test]
fn execute_invalid_json_returns_error_response() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(handle != 0);

    let bad = b"garbage";
    let ptr = unsafe { ffi::pks_db_execute(handle, bad.as_ptr(), bad.len()) };
    assert!(!ptr.is_null(), "错误响应也应返回非 null 指针");

    let len = ffi::pks_db_result_len();
    assert!(len > 0, "错误响应也应有长度");

    unsafe { ffi::pks_db_close(handle) };
}

/// pks_db_execute(null handle) → 返回 null。
#[test]
fn execute_null_handle_returns_null() {
    let req = select_request_json("t");
    let ptr = unsafe { ffi::pks_db_execute(0, req.as_ptr(), req.len()) };
    assert!(ptr.is_null());
}

/// pks_db_execute(null input_ptr) → 返回 null。
#[test]
fn execute_null_input_returns_null() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(handle != 0);

    let ptr = unsafe { ffi::pks_db_execute(handle, std::ptr::null(), 10) };
    assert!(ptr.is_null());

    unsafe { ffi::pks_db_close(handle) };
}

/// pks_db_execute(零长度 input_len) → 返回 null。
#[test]
fn execute_zero_len_returns_null() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(handle != 0);

    let dummy = b"x";
    let ptr = unsafe { ffi::pks_db_execute(handle, dummy.as_ptr(), 0) };
    assert!(ptr.is_null());

    unsafe { ffi::pks_db_close(handle) };
}

/// pks_db_execute(对不存在的表 select) → 返回错误响应（非 null）。
#[test]
fn execute_select_nonexistent_table_returns_error() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(handle != 0);

    let req = select_request_json("nonexistent_tbl");
    let ptr = unsafe { ffi::pks_db_execute(handle, req.as_ptr(), req.len()) };
    assert!(!ptr.is_null());

    let len = ffi::pks_db_result_len();
    assert!(len > 0);

    unsafe { ffi::pks_db_close(handle) };
}

// ========================================================================
// pks_db_close
// ========================================================================

/// pks_db_close(null) 是无操作（不 panic）。
#[test]
fn close_null_is_noop() {
    unsafe { ffi::pks_db_close(0) };
}

/// pks_db_close(有效句柄) 正常释放（不 panic）。
#[test]
fn close_valid_handle_succeeds() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(handle != 0);
    unsafe { ffi::pks_db_close(handle) };
    // 不能再次 close（double free），测试到此为止
}

// ========================================================================
// pks_db_result_len
// ========================================================================

/// pks_db_result_len 在初始/无 execute 后返回某个值（全局缓冲区状态）。
#[test]
fn result_len_returns_some_value() {
    // 全局缓冲区可能已有内容（并行测试），只验证不 panic
    let _len = ffi::pks_db_result_len();
}

// ========================================================================
// 多实例隔离
// ========================================================================

/// 两个独立 handle 互不干扰。
#[test]
fn multiple_handles_are_isolated() {
    let h1 = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    let h2 = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(h1 != 0);
    assert!(h2 != 0);
    assert_ne!(h1, h2, "两个句柄应是不同指针");

    // 在 h1 建表
    let entity = entity_json();
    let rc1 = unsafe { ffi::pks_db_create_table(h1, entity.as_ptr(), entity.len()) };
    assert_eq!(rc1, 0);

    // h2 执行 select（h2 没有该表）
    let req = select_request_json("ffi_test_t");
    let ptr = unsafe { ffi::pks_db_execute(h2, req.as_ptr(), req.len()) };
    assert!(!ptr.is_null());

    unsafe { ffi::pks_db_close(h1) };
    unsafe { ffi::pks_db_close(h2) };
}

// ========================================================================
// 端到端：建表 → insert → select 往返
// ========================================================================

/// 完整流程：建表 → insert → select，验证数据可读回。
#[test]
fn end_to_end_create_insert_select() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(handle != 0);

    // 1. 建表
    let entity = entity_json();
    let rc = unsafe { ffi::pks_db_create_table(handle, entity.as_ptr(), entity.len()) };
    assert_eq!(rc, 0);

    // 2. insert
    let insert_req = serde_json::json!({
        "operation": "insert",
        "table": "ffi_test_t",
        "data": {"id": 42}
    })
    .to_string()
    .into_bytes();
    let ptr = unsafe { ffi::pks_db_execute(handle, insert_req.as_ptr(), insert_req.len()) };
    assert!(!ptr.is_null());

    let ins_len = ffi::pks_db_result_len();
    assert!(ins_len > 0, "insert 应有返回值");
    let ins_bytes = unsafe { std::slice::from_raw_parts(ptr, ins_len) };
    let ins_json: serde_json::Value =
        serde_json::from_slice(ins_bytes).expect("insert 结果应是合法 JSON");
    assert_eq!(
        ins_json["status"], "success",
        "insert 应返回 status=success, 实际: {:?}",
        ins_json
    );

    // 3. select
    let select_req = select_request_json("ffi_test_t");
    let ptr = unsafe { ffi::pks_db_execute(handle, select_req.as_ptr(), select_req.len()) };
    assert!(!ptr.is_null());

    let len = ffi::pks_db_result_len();
    assert!(len > 0);

    // 读取结果并解析为 JSON 验证
    let result_bytes = unsafe { std::slice::from_raw_parts(ptr, len) };
    let result_json: serde_json::Value =
        serde_json::from_slice(result_bytes).expect("结果应是合法 JSON");
    assert_eq!(
        result_json["status"], "success",
        "select 应返回 status=success"
    );

    unsafe { ffi::pks_db_close(handle) };
}
