//! src/dsqp/server/jsonrpc.rs 覆盖率驱动测试
//!
//! 对标源文件：src/dsqp/server/jsonrpc.rs（78 行）。
//! 覆盖 3 个结构体（JsonRpcRequest/JsonRpcResponse/JsonRpcError）+ 3 个 pub fn（success/error/error_with_data）。
//!
//! 分支覆盖：
//! - **success**：result=Some / error=None / id 透传 / jsonrpc="2.0"
//! - **error**：result=None / error=Some(code,message,data=None) / id 透传
//! - **error_with_data**：error.data=Some(value) / 其余同 error
//! - **JsonRpcResponse 序列化**：skip_serializing_if 对 None 字段（id/result/error）的省略
//! - **JsonRpcRequest 反序列化**：完整字段 / 缺 params / 缺 id / params 为 Object/Array/Null
//! - **边界值**：code = i64::MIN/MAX/0、message 空串

use pks_db::mcp::server::jsonrpc::{
    JsonRpcError, JsonRpcRequest, JsonRpcResponse, error, error_with_data, success,
};
use serde_json::{Value, json};

// ============================================================================
// success() 构造函数
// ============================================================================

/// success 应设置 result=Some 且 error=None，jsonrpc 版本恒为 "2.0"
#[test]
fn success_sets_result_some_error_none() {
    let resp = success(Some(json!(42)), json!({"ok": true}));

    assert_eq!(resp.jsonrpc, "2.0", "jsonrpc 版本应为 2.0");
    assert_eq!(resp.result, Some(json!({"ok": true})), "result 应为传入值");
    assert!(resp.error.is_none(), "success 不应设置 error");
}

/// success 应透传 id（None 情况）
#[test]
fn success_preserves_none_id() {
    let resp = success(None, json!(null));

    assert_eq!(resp.id, None, "id=None 应透传");
}

/// success 应透传 id（数值、字符串、Null 各种类型）
#[test]
fn success_preserves_various_id_types() {
    let resp_num = success(Some(json!(1)), json!(null));
    assert_eq!(resp_num.id, Some(json!(1)), "数值 id 应透传");

    let resp_str = success(Some(json!("abc")), json!(null));
    assert_eq!(resp_str.id, Some(json!("abc")), "字符串 id 应透传");

    let resp_null = success(Some(Value::Null), json!(null));
    assert_eq!(resp_null.id, Some(Value::Null), "Null id 应透传");
}

// ============================================================================
// error() 构造函数
// ============================================================================

/// error 应设置 error=Some 且 result=None
#[test]
fn error_sets_error_some_result_none() {
    let resp = error(Some(json!(1)), -32600, "Invalid Request");

    assert_eq!(resp.jsonrpc, "2.0");
    assert!(resp.result.is_none(), "error 不应设置 result");
    let err = resp.error.as_ref().expect("error 应设置 error 字段为 Some");
    assert_eq!(err.code, -32600, "code 应精确匹配");
    assert_eq!(err.message, "Invalid Request", "message 应精确匹配");
    assert!(err.data.is_none(), "error() 的 data 应为 None");
}

/// error 应透传 id
#[test]
fn error_preserves_id() {
    let resp = error(Some(json!("req-1")), -32700, "Parse error");
    assert_eq!(resp.id, Some(json!("req-1")));

    let resp_no_id = error(None, -32603, "internal error");
    assert_eq!(resp_no_id.id, None);
}

// ============================================================================
// error_with_data() 构造函数
// ============================================================================

/// error_with_data 应设置 error.data=Some
#[test]
fn error_with_data_sets_data_some() {
    let extra = json!({"line": 42, "col": 7});
    let resp = error_with_data(Some(json!(2)), -32602, "Invalid params", extra.clone());

    assert!(resp.result.is_none());
    let err = resp.error.as_ref().expect("error_with_data 应设置 error");
    assert_eq!(err.code, -32602);
    assert_eq!(err.message, "Invalid params");
    assert_eq!(err.data, Some(extra), "data 应为传入的 JSON 值");
}

/// error_with_data 与 error 的唯一区别是 data 字段（Some vs None）
#[test]
fn error_with_data_differs_from_error_only_in_data() {
    let id = Some(json!(5));
    let with_data = error_with_data(id.clone(), -1, "msg", json!("extra"));
    let without_data = error(id.clone(), -1, "msg");

    let e1 = with_data.error.as_ref().expect("应有 error");
    let e2 = without_data.error.as_ref().expect("应有 error");

    assert_eq!(e1.code, e2.code);
    assert_eq!(e1.message, e2.message);
    assert_ne!(
        e1.data, e2.data,
        "error_with_data 的 data 应不同于 error 的 None"
    );
}

/// error_with_data 应支持 Null 作为 data 值
#[test]
fn error_with_data_accepts_null_data() {
    let resp = error_with_data(None, 0, "", Value::Null);
    let err = resp.error.as_ref().expect("应有 error");
    assert_eq!(err.data, Some(Value::Null), "Null data 应保留为 Some(Null)");
}

// ============================================================================
// JsonRpcResponse 序列化（skip_serializing_if 验证）
// ============================================================================

/// success 响应序列化后应包含 result，省略 error
#[test]
fn response_success_serializes_includes_result_omits_error() {
    let resp = success(Some(json!(1)), json!("ok"));
    let s = serde_json::to_string(&resp).expect("序列化应成功");

    assert!(s.contains("\"result\""), "应包含 result 字段");
    assert!(!s.contains("\"error\""), "error=None 时应省略 error 字段");
}

/// error 响应序列化后应包含 error，省略 result
#[test]
fn response_error_serializes_includes_error_omits_result() {
    let resp = error(Some(json!(1)), -1, "fail");
    let s = serde_json::to_string(&resp).expect("序列化应成功");

    assert!(s.contains("\"error\""), "应包含 error 字段");
    assert!(
        !s.contains("\"result\""),
        "result=None 时应省略 result 字段"
    );
}

/// id=None 时序列化应省略 id 字段
#[test]
fn response_omits_id_when_none() {
    let resp = success(None, json!(null));
    let s = serde_json::to_string(&resp).expect("序列化应成功");

    assert!(
        !s.contains("\"id\""),
        "id=None 时应省略 id 字段，实际: {}",
        s
    );
}

/// error.data=None 时序列化应省略 data 字段
#[test]
fn response_error_omits_data_when_none() {
    let resp = error(None, -1, "msg");
    let s = serde_json::to_string(&resp).expect("序列化应成功");

    // error 对象内不应出现 "data" 键
    assert!(
        !s.contains("\"data\""),
        "error.data=None 时应省略 data 字段，实际: {}",
        s
    );
}

/// error_with_data 响应序列化后 error 对象应包含 data
#[test]
fn response_error_with_data_serializes_data() {
    let resp = error_with_data(Some(json!(3)), -2, "err", json!({"k": "v"}));
    let s = serde_json::to_string(&resp).expect("序列化应成功");

    assert!(s.contains("\"data\""), "error_with_data 应包含 data 字段");
    assert!(s.contains("\"k\""), "data 内容应被序列化");
}

/// jsonrpc 字段恒为静态 "2.0"
#[test]
fn response_jsonrpc_field_is_static_2_0() {
    let resp = success(None, json!(null));
    // 验证 &'static str
    let jsonrpc: &'static str = resp.jsonrpc;
    assert_eq!(jsonrpc, "2.0");
}

// ============================================================================
// JsonRpcRequest 反序列化
// ============================================================================

/// 完整请求应正确反序列化（所有字段）
#[test]
fn request_deserialize_full_fields() {
    let raw = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"k":"v"}}"#;
    let req: JsonRpcRequest = serde_json::from_str(raw).expect("完整请求应反序列化成功");

    assert_eq!(req.id, Some(json!(1)));
    assert_eq!(req.method, "initialize");
    assert_eq!(req.params, Some(json!({"k": "v"})));
}

/// 缺少 params 的请求应反序列化为 params=None
#[test]
fn request_deserialize_without_params() {
    let raw = r#"{"jsonrpc":"2.0","id":1,"method":"initialized"}"#;
    let req: JsonRpcRequest = serde_json::from_str(raw).expect("缺 params 应反序列化成功");

    assert_eq!(req.method, "initialized");
    assert!(req.params.is_none(), "缺 params 应为 None");
}

/// 缺少 id 的请求应反序列化为 id=None（通知）
#[test]
fn request_deserialize_without_id_is_notification() {
    let raw = r#"{"jsonrpc":"2.0","method":"notifications/canceled"}"#;
    let req: JsonRpcRequest = serde_json::from_str(raw).expect("缺 id 应反序列化成功");

    assert!(req.id.is_none(), "缺 id 的通知应为 None");
    assert_eq!(req.method, "notifications/canceled");
}

/// params 为 Object 类型应正确解析
#[test]
fn request_deserialize_object_params() {
    let raw = r#"{"jsonrpc":"2.0","id":"s1","method":"tools/call","params":{"name":"tool1"}}"#;
    let req: JsonRpcRequest = serde_json::from_str(raw).expect("Object params 应解析");

    assert_eq!(req.params, Some(json!({"name": "tool1"})));
}

/// params 为 Array 类型应正确解析
#[test]
fn request_deserialize_array_params() {
    let raw = r#"{"jsonrpc":"2.0","id":2,"method":"batch","params":[1,2,3]}"#;
    let req: JsonRpcRequest = serde_json::from_str(raw).expect("Array params 应解析");

    assert_eq!(req.params, Some(json!([1, 2, 3])));
}

/// params显式为null时serde Option<Value>默认反序列化为None(null->visit_none->None)
/// 这是 serde 对 Option<T> 的标准行为：null → visit_none → None。
#[test]
fn request_deserialize_null_params() {
    let raw = r#"{"jsonrpc":"2.0","id":3,"method":"ping","params":null}"#;
    let req: JsonRpcRequest = serde_json::from_str(raw).expect("null params 应解析");

    assert!(
        req.params.is_none(),
        "serde Option<Value> 对显式 null 返回 None（标准行为），实际: {:?}",
        req.params
    );
}

/// 缺少 method 的请求应反序列化失败（method 是必填）
#[test]
fn request_deserialize_missing_method_fails() {
    let raw = r#"{"jsonrpc":"2.0","id":1}"#;
    let result: Result<JsonRpcRequest, _> = serde_json::from_str(raw);
    assert!(result.is_err(), "缺 method 应反序列化失败");
}

// ============================================================================
// 边界值
// ============================================================================

/// code = 0 应被接受（虽然 JSON-RPC 规范不建议，但类型允许）
#[test]
fn error_accepts_zero_code() {
    let resp = error(None, 0, "zero code");
    let err = resp.error.as_ref().expect("应有 error");
    assert_eq!(err.code, 0);
}

/// code = i64::MAX 应被接受
#[test]
fn error_accepts_max_i64_code() {
    let resp = error(None, i64::MAX, "max");
    let err = resp.error.as_ref().expect("应有 error");
    assert_eq!(err.code, i64::MAX);
}

/// code = i64::MIN 应被接受
#[test]
fn error_accepts_min_i64_code() {
    let resp = error(None, i64::MIN, "min");
    let err = resp.error.as_ref().expect("应有 error");
    assert_eq!(err.code, i64::MIN);
}

/// message 为空串应被接受
#[test]
fn error_accepts_empty_message() {
    let resp = error(None, -1, "");
    let err = resp.error.as_ref().expect("应有 error");
    assert_eq!(err.message, "", "空 message 应保留");
}

/// message 含特殊字符（Unicode/换行/引号）应被接受
#[test]
fn error_accepts_special_message() {
    let resp = error(None, -1, "错误：参数 \"x\" 无效\n请检查");
    let err = resp.error.as_ref().expect("应有 error");
    assert!(err.message.contains('错'), "应保留 Unicode");
    assert!(err.message.contains('"'), "应保留引号");
}

/// 标准 JSON-RPC 错误码应精确传递（-32700 Parse error）
#[test]
fn error_standard_parse_error_code() {
    let resp = error(None, -32700, "Parse error");
    let err = resp.error.as_ref().expect("应有 error");
    assert_eq!(err.code, -32700, "标准 Parse error 码应为 -32700");
}

/// id 为浮点数应被接受（JSON-RPC id 可为任意类型）
#[test]
fn success_preserves_float_id() {
    let resp = success(Some(json!(1.5)), json!(null));
    assert_eq!(resp.id, Some(json!(1.5)));
}

// ============================================================================
// JsonRpcError 结构验证
// ============================================================================

/// JsonRpcError 的 data 字段应为 Option，error() 产生 None
#[test]
fn jsonrpc_error_data_option_via_error() {
    let resp = error(None, -1, "test");
    let err: &JsonRpcError = resp.error.as_ref().expect("应有 error");
    assert!(err.data.is_none());
}

/// JsonRpcError 序列化省略 data=None
#[test]
fn jsonrpc_error_serializes_omits_none_data() {
    let resp = error(None, -1, "test");
    let s = serde_json::to_string(&resp).expect("序列化应成功");
    assert!(!s.contains("\"data\""), "data=None 应省略");
}

/// JsonRpcResponse 直接构造应工作（不通过构造函数）
#[test]
fn jsonrpc_response_direct_construction() {
    let resp = JsonRpcResponse {
        jsonrpc: "2.0",
        id: Some(json!(1)),
        result: None,
        error: Some(JsonRpcError {
            code: -1,
            message: "direct".into(),
            data: None,
        }),
    };
    assert_eq!(resp.jsonrpc, "2.0");
    assert!(resp.error.is_some());
    assert!(resp.result.is_none());
}
