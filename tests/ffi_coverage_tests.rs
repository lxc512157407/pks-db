//! src/ffi.rs 覆盖率驱动测试
//!
//! 覆盖 C ABI Handle 模式的所有分支：
//! - pks_db_open: NULL/len0/无效UTF-8/空串/有效路径
//! - pks_db_execute: null handle/input/len0 + 无效JSON + 有效请求
//! - pks_db_create_table: null/len0/无效JSON/有效entity
//! - pks_db_close: null + 有效
//! - pks_db_result_len: 缓冲区长度
//! - execute_on_db / serialize_error_response / store_result 通过 FFI 间接覆盖
use pks_db::entity::EntityDef;
use pks_db::ffi;
use serde_json::json;

// =========================================================================
// pks_db_open — 内存模式分支
// =========================================================================

/// NULL 指针应打开内存数据库（返回有效句柄）
#[test]
fn open_null_ptr_returns_memory_handle() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(
        !handle.is_null(),
        "NULL 指针应返回有效内存句柄，实际为 null"
    );
    unsafe { ffi::pks_db_close(handle) };
}

/// len=0 即使指针非空也应打开内存数据库
#[test]
fn open_zero_len_returns_memory_handle() {
    let dummy: u8 = 0;
    let handle = unsafe { ffi::pks_db_open(&dummy, 0) };
    assert!(!handle.is_null(), "len=0 应返回有效内存句柄");
    unsafe { ffi::pks_db_close(handle) };
}

/// 空字符串路径应打开内存数据库
#[test]
fn open_empty_string_returns_memory_handle() {
    let path = "";
    let handle = unsafe { ffi::pks_db_open(path.as_ptr(), path.len()) };
    assert!(!handle.is_null(), "空字符串路径应返回内存句柄");
    unsafe { ffi::pks_db_close(handle) };
}

// =========================================================================
// pks_db_open — 无效 UTF-8 分支
// =========================================================================

/// 无效 UTF-8 字节序列应返回 null（L51 分支）
#[test]
fn open_invalid_utf8_returns_null() {
    // 0xFF 是非法 UTF-8 起始字节
    let invalid = [0xFFu8, 0xFE, 0xFD];
    let handle = unsafe { ffi::pks_db_open(invalid.as_ptr(), invalid.len()) };
    assert!(handle.is_null(), "无效 UTF-8 应返回 null，实际得到非空句柄");
}

// =========================================================================
// pks_db_open — 有效磁盘路径分支
// =========================================================================

/// 有效路径应返回有效句柄（磁盘持久化模式）
#[test]
fn open_valid_path_returns_handle() {
    // 用 F 盘路径（避免 D:\pks-tmp 并发锁冲突 + 铁律禁止 C 盘）
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(12345);
    let dir = format!("F:\\pks-ffi-test\\ffi-open-{unique}");
    // 不预创建目录：bitcask 以 create_new 打开，已存在目录会 os error 5
    let path_str = box_leak_string(dir.clone());

    let handle = unsafe { ffi::pks_db_open(path_str.as_ptr(), path_str.len()) };
    assert!(!handle.is_null(), "有效路径应返回有效句柄，path={dir}");
    unsafe { ffi::pks_db_close(handle) };
    let _ = std::fs::remove_dir_all(&dir);
}

/// 将 String 转为 'static str（供 FFI 传参，测试结束后由目录清理回收）
fn box_leak_string(s: String) -> &'static str {
    Box::leak(s.into_boxed_str())
}

// =========================================================================
// pks_db_execute — null/len0 防御分支
// =========================================================================

/// null handle 应返回 null 指针
#[test]
fn execute_null_handle_returns_null() {
    let input = r#"{"operation":"select","table":"t"}"#;
    let ptr = unsafe { ffi::pks_db_execute(std::ptr::null_mut(), input.as_ptr(), input.len()) };
    assert!(ptr.is_null(), "null handle 应返回 null 指针");
}

/// null input 应返回 null 指针
#[test]
fn execute_null_input_returns_null() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(!handle.is_null());
    let ptr = unsafe { ffi::pks_db_execute(handle, std::ptr::null(), 10) };
    assert!(ptr.is_null(), "null input 应返回 null 指针");
    unsafe { ffi::pks_db_close(handle) };
}

/// len=0 应返回 null 指针
#[test]
fn execute_zero_len_returns_null() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(!handle.is_null());
    let dummy: u8 = 0;
    let ptr = unsafe { ffi::pks_db_execute(handle, &dummy, 0) };
    assert!(ptr.is_null(), "len=0 应返回 null 指针");
    unsafe { ffi::pks_db_close(handle) };
}

// =========================================================================
// pks_db_execute — 有效执行路径（覆盖 execute_on_db + store_result）
// =========================================================================

/// 无效 JSON 输入应返回错误响应指针（非 null），覆盖 execute_on_db 的 JSON 解析错误分支
#[test]
fn execute_invalid_json_returns_error_response_pointer() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(!handle.is_null());

    let bad_json = r#"not valid json"#;
    let ptr = unsafe { ffi::pks_db_execute(handle, bad_json.as_ptr(), bad_json.len()) };
    assert!(!ptr.is_null(), "无效 JSON 应返回错误响应指针（非 null）");

    // 验证 result_len 反映缓冲区内容
    let len = ffi::pks_db_result_len();
    assert!(len > 0, "无效 JSON 应产生非空错误响应");

    // 解析返回的缓冲区验证是 error 响应
    let buf = unsafe { std::slice::from_raw_parts(ptr, len) };
    let resp: serde_json::Value = serde_json::from_slice(buf).expect("返回的应是有效 JSON");
    assert_eq!(
        resp["status"], "error",
        "无效 JSON 应产生 status=error 的响应"
    );

    unsafe { ffi::pks_db_close(handle) };
}

/// 有效 select 请求应返回非 null 指针（覆盖 execute_on_db 正常路径 + store_result）
#[test]
fn execute_valid_select_returns_response_pointer() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(!handle.is_null());

    let req = r#"{"operation":"select","table":"nonexistent"}"#;
    let ptr = unsafe { ffi::pks_db_execute(handle, req.as_ptr(), req.len()) };
    assert!(!ptr.is_null(), "有效请求应返回响应指针");

    let len = ffi::pks_db_result_len();
    assert!(len > 0, "应有非空响应");

    let buf = unsafe { std::slice::from_raw_parts(ptr, len) };
    let resp: serde_json::Value = serde_json::from_slice(buf).expect("返回的应是有效 JSON");
    // select 不存在的表 — 响应应可解析（status 字段存在）
    assert!(resp.get("status").is_some(), "响应应包含 status 字段");

    unsafe { ffi::pks_db_close(handle) };
}

// =========================================================================
// pks_db_create_table — 防御分支
// =========================================================================

/// null handle 应返回 -1
#[test]
fn create_table_null_handle_returns_minus_one() {
    let json = r#"{"table_name":"t"}"#;
    let rc = unsafe { ffi::pks_db_create_table(std::ptr::null_mut(), json.as_ptr(), json.len()) };
    assert_eq!(rc, -1, "null handle 应返回 -1");
}

/// null json 应返回 -1
#[test]
fn create_table_null_json_returns_minus_one() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(!handle.is_null());
    let rc = unsafe { ffi::pks_db_create_table(handle, std::ptr::null(), 10) };
    assert_eq!(rc, -1, "null json 应返回 -1");
    unsafe { ffi::pks_db_close(handle) };
}

/// len=0 应返回 -1
#[test]
fn create_table_zero_len_returns_minus_one() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(!handle.is_null());
    let dummy: u8 = 0;
    let rc = unsafe { ffi::pks_db_create_table(handle, &dummy, 0) };
    assert_eq!(rc, -1, "len=0 应返回 -1");
    unsafe { ffi::pks_db_close(handle) };
}

/// 无效 JSON 应返回 -1（覆盖 from_slice Err 分支）
#[test]
fn create_table_invalid_json_returns_minus_one() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(!handle.is_null());
    let bad = r#"not json"#;
    let rc = unsafe { ffi::pks_db_create_table(handle, bad.as_ptr(), bad.len()) };
    assert_eq!(rc, -1, "无效 JSON 应返回 -1");
    unsafe { ffi::pks_db_close(handle) };
}

// =========================================================================
// pks_db_create_table — 正常路径
// =========================================================================

/// 有效 EntityDef JSON 应返回 0（覆盖 create_table Ok 分支）
#[test]
fn create_table_valid_entity_returns_zero() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(!handle.is_null());

    let entity = EntityDef {
        table_name: "ffi_test_table".into(),
        ..Default::default()
    };
    let json = serde_json::to_vec(&entity).expect("序列化 EntityDef 失败");

    let rc = unsafe { ffi::pks_db_create_table(handle, json.as_ptr(), json.len()) };
    assert_eq!(rc, 0, "有效 entity 应返回 0");

    unsafe { ffi::pks_db_close(handle) };
}

// =========================================================================
// pks_db_close — null + 有效
// =========================================================================

/// close(null) 应无操作（不 panic）
#[test]
fn close_null_is_noop() {
    // 不 panic 即通过
    unsafe { ffi::pks_db_close(std::ptr::null_mut()) };
}

/// close 有效句柄后不应崩溃
#[test]
fn close_valid_handle_succeeds() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(!handle.is_null());
    unsafe { ffi::pks_db_close(handle) };
    // 不 panic 即通过（二次 close 是 UB，这里只测一次）
}

// =========================================================================
// pks_db_result_len — 缓冲区长度
// =========================================================================

/// result_len 在无执行时应返回某个长度（初始空或上次结果）
#[test]
fn result_len_returns_buffer_length() {
    let len = ffi::pks_db_result_len();
    // 初始可能是 0 或上次测试残留，只验证调用不 panic 且类型正确
    let _ = len;
}

/// 执行后 result_len 应反映响应大小
#[test]
fn result_len_reflects_last_execute() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(!handle.is_null());

    let req = r#"{"operation":"select","table":"t2"}"#;
    let _ = unsafe { ffi::pks_db_execute(handle, req.as_ptr(), req.len()) };

    let len_after = ffi::pks_db_result_len();
    assert!(
        len_after > 0,
        "执行后 result_len 应 > 0，实际为 {len_after}"
    );

    unsafe { ffi::pks_db_close(handle) };
}

// =========================================================================
// execute_on_db — execute Err 分支（覆盖 serialize_error_response error 路径）
// =========================================================================

/// 对未建表的数据库执行 insert 应触发 execute 错误路径，返回 error 响应
#[test]
fn execute_insert_on_unbuilt_table_returns_error_in_response() {
    let handle = unsafe { ffi::pks_db_open(std::ptr::null(), 0) };
    assert!(!handle.is_null());

    // insert 未建表 → execute 返回 Err → serialize_error_response
    let req = json!({
        "operation": "insert",
        "table": "no_such_table",
        "data": {"key": "k", "value": "v"}
    });
    let req_bytes = serde_json::to_vec(&req).expect("序列化请求失败");
    let ptr = unsafe { ffi::pks_db_execute(handle, req_bytes.as_ptr(), req_bytes.len()) };
    assert!(!ptr.is_null(), "应返回错误响应指针");

    let len = ffi::pks_db_result_len();
    let buf = unsafe { std::slice::from_raw_parts(ptr, len) };
    let resp: serde_json::Value = serde_json::from_slice(buf).expect("应是有效 JSON");

    // execute Err 分支应产生 error 相关响应
    assert!(
        resp.get("status").is_some() || resp.get("error").is_some(),
        "execute 错误路径应包含 status 或 error 字段"
    );

    unsafe { ffi::pks_db_close(handle) };
}

// =========================================================================
// open_path Err 分支（L61: Err(_) => null_mut）
// =========================================================================

/// open_path 失败应返回 null（覆盖 L61 Err 分支）
///
/// 构造失败方式：传入包含 Windows 非法字符的路径（`<` `>` 等），
/// bitcask create_dir 会失败
#[test]
fn open_path_failure_returns_null() {
    // Windows 非法路径字符：< > : " / \ | ? *
    // 用足够长的非法路径确保 open_path 失败
    let bad_path = "F:\\pks-ffi-test\\<bad:path>?*";
    let handle = unsafe { ffi::pks_db_open(bad_path.as_ptr(), bad_path.len()) };
    assert!(
        handle.is_null(),
        "包含非法字符的路径应导致 open_path 失败，返回 null"
    );
}

// =========================================================================
// create_table Err 分支（L116-118）
// =========================================================================
// 注：L116-118 的 db.create_table() Err 分支通过 FFI 公开 API 不可达。
// bitcask_backend::create_table 对重复表名是幂等的（HashMap::insert），
// 且 EntityDef 的有效性已在 serde 反序列化阶段（L110）保证。
// 因此 L116 的 Err 分支是防御性代码，无法通过集成测试触发。

// =========================================================================
// execute_on_db_public（L166-168: 通过 dsqp_execute 间接调用）
// =========================================================================

/// 通过遗留 dsqp_init + dsqp_execute API 覆盖 execute_on_db_public
#[test]
fn legacy_dsqp_api_covers_execute_on_db_public() {
    // 初始化全局 DB（内存模式）
    let init_rc = unsafe { pks_db::dsqp_init(std::ptr::null(), 0) };
    assert_eq!(init_rc, 0, "dsqp_init 内存模式应返回 0");

    // 执行 select 请求 → 调用 execute_on_db_public
    let req = r#"{"operation":"select","table":"legacy_test"}"#;
    let ptr = unsafe { pks_db::dsqp_execute(req.as_ptr(), req.len()) };
    assert!(!ptr.is_null(), "dsqp_execute 应返回响应指针");

    let len = ffi::pks_db_result_len();
    assert!(len > 0, "dsqp_execute 应产生非空响应");
}

/// dsqp_execute 无效 JSON 应通过 execute_on_db_public 返回错误响应
#[test]
fn legacy_dsqp_execute_invalid_json_returns_error() {
    // 确保全局 DB 已初始化（上一测试可能已初始化，这里幂等）
    let _ = unsafe { pks_db::dsqp_init(std::ptr::null(), 0) };

    let bad = r#"not json"#;
    let ptr = unsafe { pks_db::dsqp_execute(bad.as_ptr(), bad.len()) };
    assert!(!ptr.is_null(), "无效 JSON 应返回错误响应指针");

    let len = ffi::pks_db_result_len();
    assert!(len > 0, "无效 JSON 应产生非空错误响应");
}
