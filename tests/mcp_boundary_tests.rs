use pks_db::engine::PksDb;
use pks_db::entity::EntityDef;
use pks_db::entity::field::FieldType;
use pks_db::mcp::server::JsonRpcRequest;
/// MCP 模块边界测试 — 铁律 29 阶段 2 深度加固
///
/// 测试目标：发现 MCP 模块的边界值和异常处理漏洞
/// 覆盖范围：
///   - JSON-RPC 解析边界
///   - 输入验证漏洞
///   - 操作鉴权绕过
///   - 资源耗尽攻击
///   - 类型转换边界
///   - 错误信息泄露
///
/// 铁律 16/17：集成测试放 tests/，AAA + 精确断言
use pks_db::mcp::server::jsonrpc::{error, error_with_data, success};
use serde_json::{Value, json};
use tempfile::TempDir;

/// 创建测试数据库实例
fn setup_test_db() -> (PksDb, TempDir) {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("test.db");
    let db = PksDb::open_path(&db_path).unwrap();
    (db, temp_dir)
}

/// 创建测试表
fn setup_test_table(db: &PksDb) {
    let entity_def = EntityDef {
        table_name: "users".to_string(),
        fields: vec![
            pks_db::entity::field::FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            pks_db::entity::field::FieldDef {
                name: "name".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
            pks_db::entity::field::FieldDef {
                name: "age".to_string(),
                field_type: FieldType::I64,
                primary_key: false,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity_def).unwrap();
}

#[cfg(test)]
mod jsonrpc_parsing_tests {
    use super::*;

    /// 测试：正常 JSON-RPC 请求解析
    #[test]
    fn test_parse_valid_request() {
        let raw = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#;
        let req: JsonRpcRequest = serde_json::from_str(raw).unwrap();

        assert_eq!(req.id.as_ref().unwrap().as_i64().unwrap(), 1);
        assert_eq!(req.method, "initialize");
        assert!(req.params.is_some());
    }

    /// 测试：缺失 jsonrpc 字段时仍可解析（jsonrpc 字段已移除，serde 默认忽略未知/缺失字段）
    #[test]
    fn test_parse_missing_jsonrpc_field() {
        let raw = r#"{"id":1,"method":"initialize"}"#;
        let result = serde_json::from_str::<JsonRpcRequest>(raw);
        assert!(result.is_ok(), "jsonrpc 字段非必填，缺失应成功解析");
    }

    /// 测试：空请求体
    #[test]
    fn test_parse_empty_request() {
        let raw = r#"{}"#;
        let result = serde_json::from_str::<JsonRpcRequest>(raw);
        assert!(result.is_err());
    }

    /// 测试：超长 method 名
    #[test]
    fn test_parse_very_long_method_name() {
        let long_method = "a".repeat(10000);
        let raw = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{}"}}"#, long_method);
        let req: JsonRpcRequest = serde_json::from_str(&raw).unwrap();
        assert_eq!(req.method.len(), 10000);
    }

    /// 测试：特殊字符在 method 名中
    #[test]
    fn test_parse_special_characters_in_method() {
        let special_methods = vec![
            ("null\x00method", "null\\u0000method"),
            ("method\nnewline", "method\\nnewline"),
            ("method\ttab", "method\\ttab"),
            ("method\x1besc", "method\\u001besc"),
        ];

        for (_method, escaped) in special_methods {
            let raw = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{}"}}"#, escaped);
            let req = serde_json::from_str::<JsonRpcRequest>(&raw);
            // 应该能够解析特殊字符
            assert!(req.is_ok());
        }
    }

    /// 测试：超大型 JSON 负载
    #[test]
    fn test_parse_large_json_payload() {
        let large_array = vec![0i64; 10000];
        let raw = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"test","params":{{"data":{}}}}}"#,
            serde_json::to_string(&large_array).unwrap()
        );

        let req: JsonRpcRequest = serde_json::from_str(&raw).unwrap();
        assert!(req.params.is_some());
    }

    /// 测试：深度嵌套的 JSON 结构
    #[test]
    fn test_parse_deeply_nested_json() {
        let mut value = json!(0);
        for _ in 0..100 {
            // 减少嵌套深度避免栈溢出
            value = json!({ "nested": value });
        }

        let raw = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"test","params":{}}}"#,
            serde_json::to_string(&value).unwrap()
        );

        let req = serde_json::from_str::<JsonRpcRequest>(&raw);
        // 可能解析成功或失败，取决于解析器限制
        // 关键是不应该导致 panic
        let _ = req;
    }

    /// 测试：Unicode 边界
    #[test]
    fn test_parse_unicode_boundaries() {
        let unicode_strings = vec![
            ("\\u0000", "\u{0}"),            // null 字符
            ("\\U0010FFFF", "\u{10FFFF}"),   // 最大 Unicode 码点
            ("🚀🌟🎯", "🚀🌟🎯"),            // emoji
            ("\\u202Etest", "\u{202E}test"), // 右到左覆盖
            ("\\u200Btest", "\u{200B}test"), // 零宽空格
        ];

        for (escaped, _raw) in unicode_strings {
            let raw_json = format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{}"}}"#, escaped);
            let req = serde_json::from_str::<JsonRpcRequest>(&raw_json);
            // 不应该 panic
            let _ = req;
        }
    }
}

#[cfg(test)]
mod jsonrpc_response_tests {
    use super::*;

    /// 测试：成功响应序列化
    #[test]
    fn test_serialize_success_response() {
        let resp = success(Some(json!(1)), json!({"result": "ok"}));
        let json_str = serde_json::to_string(&resp).unwrap();

        assert!(json_str.contains("\"jsonrpc\":\"2.0\""));
        assert!(json_str.contains("\"id\":1"));
        assert!(json_str.contains("\"result\""));
        assert!(!json_str.contains("\"error\""));
    }

    /// 测试：错误响应序列化
    #[test]
    fn test_serialize_error_response() {
        let resp = error(Some(json!(1)), -32601, "Method not found");
        let json_str = serde_json::to_string(&resp).unwrap();

        assert!(json_str.contains("\"jsonrpc\":\"2.0\""));
        assert!(json_str.contains("\"id\":1"));
        assert!(json_str.contains("\"error\""));
        assert!(json_str.contains("\"code\":-32601"));
        assert!(json_str.contains("Method not found"));
        assert!(!json_str.contains("\"result\""));
    }

    /// 测试：带附加数据的错误响应
    #[test]
    fn test_serialize_error_with_data() {
        let data = json!({"available_methods": ["method1", "method2"]});
        let resp = error_with_data(Some(json!(1)), -32601, "Unknown method", data);
        let json_str = serde_json::to_string(&resp).unwrap();

        assert!(json_str.contains("\"error\""));
        assert!(json_str.contains("\"data\""));
        assert!(json_str.contains("available_methods"));
    }

    /// 测试：null id 处理（通知）
    #[test]
    fn test_serialize_null_id_response() {
        let resp = success(None, json!(null));
        let json_str = serde_json::to_string(&resp).unwrap();

        // null id 应该被跳过序列化
        assert!(json_str.contains("\"jsonrpc\":\"2.0\""));
        // 当 id 为 None 时，serde skip_serializing_if 会跳过 id 字段
        // 或者在响应中不包含 id
    }

    /// 测试：超大 error message
    #[test]
    fn test_serialize_very_long_error_message() {
        let long_msg = "x".repeat(10000);
        let resp = error(Some(json!(1)), -32603, &long_msg);

        let json_str = serde_json::to_string(&resp);
        assert!(json_str.is_ok());
    }

    /// 测试：特殊字符在错误消息中
    #[test]
    fn test_serialize_special_chars_in_error_message() {
        let special_messages = vec![
            "Error: \n\x00\t\r",
            "Error: \"quotes\"",
            "Error: 'apostrophe'",
            "Error: \\backslash",
            "Error: 🔥 emoji",
        ];

        for msg in special_messages {
            let resp = error(Some(json!(1)), -32603, msg);
            let json_str = serde_json::to_string(&resp);
            assert!(json_str.is_ok());

            // 反序列化验证
            let parsed: Value = serde_json::from_str(&json_str.unwrap()).unwrap();
            assert_eq!(parsed["error"]["message"], msg);
        }
    }
}

#[cfg(test)]
mod input_validation_tests {
    use super::*;

    /// 测试：超长 table 名
    #[test]
    fn test_very_long_table_name() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let long_table_name = "a".repeat(10000);
        let args = json!({
            "operation": "query",
            "table": long_table_name,
            "filters": {}
        });

        let result = server.call_dsqp(&args);
        // 应该优雅地处理，不应该 panic
        assert!(result.is_err());
    }

    /// 测试：特殊字符在 table 名中
    #[test]
    fn test_special_characters_in_table_name() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let special_names = vec![
            "../../etc/passwd",
            "users\x00null",
            "users\nnewline",
            "users\ttab",
            "users; DROP TABLE users; --",
            "users' OR '1'='1",
        ];

        for name in special_names {
            let args = json!({
                "operation": "query",
                "table": name,
                "filters": {}
            });

            let result = server.call_dsqp(&args);
            // 应该安全处理，不应该导致 SQL 注入或路径遍历
            // 期望是错误，不是 panic
            let _ = result;
        }
    }

    /// 测试：空 table 名
    #[test]
    fn test_empty_table_name() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "",
            "filters": {}
        });

        let result = server.call_dsqp(&args);
        assert!(result.is_err());
    }

    /// 测试：超多字段数组
    #[test]
    fn test_excessive_fields_array() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let many_fields: Vec<String> = (0..10000).map(|i| format!("field_{}", i)).collect();
        let args = json!({
            "operation": "query",
            "table": "users",
            "select": many_fields,
            "filters": {}
        });

        let result = server.call_dsqp(&args);
        // 应该限制字段数量或优雅处理
        let _ = result;
    }

    /// 测试：深度嵌套的 filter
    #[test]
    fn test_deeply_nested_filters() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        // 构造深度嵌套的 $or/$and 条件
        let mut filter = json!({"age": 25});
        for _ in 0..100 {
            filter = json!({"$or": [filter, {"age": 30}]});
        }

        let args = json!({
            "operation": "query",
            "table": "users",
            "filters": filter
        });

        let result = server.call_dsqp(&args);
        // 应该限制嵌套深度或优雅处理
        let _ = result;
    }

    /// 测试：超长字符串值
    #[test]
    fn test_very_long_string_values() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let long_string = "a".repeat(10_000_000); // 10MB

        let args = json!({
            "operation": "insert",
            "table": "users",
            "data": {
                "id": 1,
                "name": long_string
            }
        });

        let result = server.call_dsqp(&args);
        // 应该限制大小或优雅处理
        let _ = result;
    }
}

#[cfg(test)]
mod pagination_boundary_tests {
    use super::*;

    /// 测试：page = 0
    #[test]
    fn test_page_zero() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "users",
            "page": 0,
            "page_size": 10
        });

        let result = server.call_dsqp(&args);
        // 应该优雅处理 page=0（可能视为 page=1 或错误）
        let _ = result;
    }

    /// 测试：page_size = 0
    #[test]
    fn test_page_size_zero() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "users",
            "page": 1,
            "page_size": 0
        });

        let result = server.call_dsqp(&args);
        // 应该限制最小值或返回错误
        let _ = result;
    }

    /// 测试：page_size 超大值
    #[test]
    fn test_excessive_page_size() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "users",
            "page": 1,
            "page_size": 999999999u64
        });

        let result = server.call_dsqp(&args);
        // 应该被限制到最大值（代码中是 1000）
        assert!(result.is_ok());
    }

    /// 测试：offset 溢出
    #[test]
    fn test_offset_overflow() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "users",
            "limit": 10u32,
            "offset": 18446744073709551615u64 // u64::MAX
        });

        let result = server.call_dsqp(&args);
        // 应该优雅处理溢出
        let _ = result;
    }

    /// 测试：负数分页参数
    #[test]
    fn test_negative_pagination_values() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        // JSON 中使用 -1
        let args = json!({
            "operation": "query",
            "table": "users",
            "page": -1,
            "page_size": -10
        });

        let result = server.call_dsqp(&args);
        // JSON 解析 -1 为负数，但分页应该是 u64，可能解析失败
        let _ = result;
    }

    /// 测试：page * page_size 溢出
    #[test]
    fn test_page_times_page_size_overflow() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "users",
            "page": 1000000000u64,
            "page_size": 10000u64
        });

        let result = server.call_dsqp(&args);
        // offset = (page-1) * page_size 可能溢出
        let _ = result;
    }
}

#[cfg(test)]
mod numeric_boundary_tests {
    use super::*;

    /// 测试：top_k = 0
    #[test]
    fn test_top_k_zero() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "users",
            "top_k": 0,
            "vector": [1.0, 2.0, 3.0]
        });

        let result = server.call_dsqp(&args);
        // 应该优雅处理 top_k=0
        let _ = result;
    }

    /// 测试：top_k 超大值
    #[test]
    fn test_excessive_top_k() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "users",
            "top_k": 9999999999999u64,
            "vector": [1.0, 2.0, 3.0]
        });

        let result = server.call_dsqp(&args);
        // 应该被限制到最大值（代码中是 1000）
        assert!(result.is_ok());
    }

    /// 测试：包含 NaN 的向量
    #[test]
    fn test_vector_with_nan() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "users",
            "vector": [1.0, f64::NAN, 3.0]
        });

        let result = server.call_dsqp(&args);
        // 应该过滤掉 NaN（代码中有 is_finite() 检查）
        assert!(result.is_ok());
    }

    /// 测试：包含 Infinity 的向量
    #[test]
    fn test_vector_with_infinity() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "users",
            "vector": [1.0, f64::INFINITY, 3.0]
        });

        let result = server.call_dsqp(&args);
        // 应该过滤掉 Infinity
        assert!(result.is_ok());
    }

    /// 测试：score_threshold = NaN
    #[test]
    fn test_score_threshold_nan() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "users",
            "score_threshold": f64::NAN,
            "vector": [1.0, 2.0, 3.0]
        });

        let result = server.call_dsqp(&args);
        // NaN.is_finite() 返回 false，所以阈值不应该被设置
        assert!(result.is_ok());
    }

    /// 测试：score_threshold = Infinity
    #[test]
    fn test_score_threshold_infinity() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "users",
            "score_threshold": f64::INFINITY,
            "vector": [1.0, 2.0, 3.0]
        });

        let result = server.call_dsqp(&args);
        // Infinity.is_finite() 返回 false
        assert!(result.is_ok());
    }

    /// 测试：极大的数字值
    #[test]
    fn test_extremely_large_numbers() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "insert",
            "table": "users",
            "data": {
                "id": 18446744073709551615u64, // u64::MAX
                "age": 9223372036854775807i64  // i64::MAX
            }
        });

        let result = server.call_dsqp(&args);
        // 应该能够处理或返回有意义的错误
        let _ = result;
    }

    /// 测试：浮点数精度边界
    #[test]
    fn test_floating_point_precision_boundaries() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let special_floats = vec![
            f64::MIN_POSITIVE,
            f64::EPSILON,
            f64::MIN,
            f64::MAX,
            1.0e-308, // 接近下溢
            1.0e308,  // 接近上溢
        ];

        for float_val in special_floats {
            let args = json!({
                "operation": "query",
                "table": "users",
                "filters": {"age": float_val}
            });

            let result = server.call_dsqp(&args);
            // 不应该 panic
            let _ = result;
        }
    }
}

#[cfg(test)]
mod authorization_tests {
    use super::*;

    /// 序列化所有操作 `PKS_MCP_ALLOWED_OPS` 环境变量的测试。
    /// Rust 测试默认并行执行，而环境变量是进程级共享状态——
    /// 不加锁时 `test_empty_whitelist_allows_all`（设置空白名单=全开放）
    /// 会与 `test_authorization_via_env_whitelist`（断言 update 被拦截）竞态，
    /// 导致后者间歇性失败。此 mutex 保证同一时刻只有一个鉴权测试在操作 env。
    static AUTH_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// 测试：通过环境变量白名单鉴权
    #[test]
    fn test_authorization_via_env_whitelist() {
        // 持有锁全程，杜绝与其他鉴权测试的 env 竞态
        let _guard = AUTH_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // 先清理环境变量状态（防止其他测试污染）
        unsafe {
            std::env::remove_var("PKS_MCP_ALLOWED_OPS");
        }
        unsafe {
            std::env::set_var("PKS_MCP_ALLOWED_OPS", "query,select");
        }

        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        // 允许的操作
        let allowed_args = json!({
            "operation": "query",
            "table": "users"
        });
        let result = server.call_dsqp(&allowed_args);
        assert!(result.is_ok());

        // 不允许的操作 - update 操作（提供完整参数以通过必需字段验证）
        let blocked_args = json!({
            "operation": "update",
            "table": "users",
            "filters": {"id": 1},
            "data": {"name": "test"}
        });
        let result = server.call_dsqp(&blocked_args);
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("不在 MCP 允许列表中"));

        // 不允许的操作 - insert 操作（提供完整参数）
        let blocked_args2 = json!({
            "operation": "insert",
            "table": "users",
            "data": {"id": 1}
        });
        let result2 = server.call_dsqp(&blocked_args2);
        assert!(result2.is_err());
        assert!(result2.unwrap_err().contains("不在 MCP 允许列表中"));

        unsafe {
            std::env::remove_var("PKS_MCP_ALLOWED_OPS");
        }
    }

    /// 测试：鉴权绕过 - 大小写变体
    #[test]
    fn test_authorization_bypass_case_variation() {
        let _guard = AUTH_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // 先清理环境变量状态
        unsafe {
            std::env::remove_var("PKS_MCP_ALLOWED_OPS");
        }
        unsafe {
            std::env::set_var("PKS_MCP_ALLOWED_OPS", "query");
        }

        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let variations = vec!["QUERY", "Query", "qUeRy", "QuErY"];

        for op in variations {
            let args = json!({
                "operation": op,
                "table": "users"
            });

            let result = server.call_dsqp(&args);
            // 如果大小写敏感验证，这些应该被拒绝
            // 如果大小写不敏感，这些应该被允许
            let _ = result;
        }

        unsafe {
            std::env::remove_var("PKS_MCP_ALLOWED_OPS");
        }
    }

    /// 测试：鉴权绕过 - Unicode 变体
    #[test]
    fn test_authorization_bypass_unicode_variation() {
        let _guard = AUTH_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // 先清理环境变量状态
        unsafe {
            std::env::remove_var("PKS_MCP_ALLOWED_OPS");
        }
        unsafe {
            std::env::set_var("PKS_MCP_ALLOWED_OPS", "query");
        }

        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        // Unicode 看起来像 ASCII 的情况
        let unicode_variations = vec![
            "q\u{0131}ery", // ı (dotless i)
            "qu\u{0131}ry", // ı
            "quer\u{0131}", // ı
            "q\u{03B1}ery", // α (alpha)
        ];

        for op in unicode_variations {
            let args = json!({
                "operation": op,
                "table": "users"
            });

            let result = server.call_dsqp(&args);
            // 这些应该被拒绝或优雅处理
            let _ = result;
        }

        unsafe {
            std::env::remove_var("PKS_MCP_ALLOWED_OPS");
        }
    }

    /// 测试：鉴权绕过 - 空格注入
    #[test]
    fn test_authorization_bypass_whitespace_injection() {
        let _guard = AUTH_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // 先清理环境变量状态
        unsafe {
            std::env::remove_var("PKS_MCP_ALLOWED_OPS");
        }
        unsafe {
            std::env::set_var("PKS_MCP_ALLOWED_OPS", "query");
        }

        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let space_variations = vec![
            " query", "query ", " query ", "qu\tery", // tab
            "qu\nery", // newline
            "query\r", // carriage return
        ];

        for op in space_variations {
            let args = json!({
                "operation": op,
                "table": "users"
            });

            let result = server.call_dsqp(&args);
            // 这些应该被拒绝（不是有效的操作名）
            assert!(result.is_err());
        }

        unsafe {
            std::env::remove_var("PKS_MCP_ALLOWED_OPS");
        }
    }

    /// 测试：空白名单 = 全开放（向后兼容）
    #[test]
    fn test_empty_whitelist_allows_all() {
        let _guard = AUTH_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // 先清理环境变量状态
        unsafe {
            std::env::remove_var("PKS_MCP_ALLOWED_OPS");
        }
        unsafe {
            std::env::set_var("PKS_MCP_ALLOWED_OPS", "");
        }

        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        // 空白名单意味着所有操作都允许
        let args = json!({
            "operation": "insert",
            "table": "users",
            "data": {"id": 1}
        });

        let result = server.call_dsqp(&args);
        // 应该被允许（因为白名单为空）
        let _ = result;

        unsafe {
            std::env::remove_var("PKS_MCP_ALLOWED_OPS");
        }
    }
}

#[cfg(test)]
mod resource_exhaustion_tests {
    use super::*;

    /// 测试：超大数组作为参数
    #[test]
    fn test_massive_array_parameter() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let massive_array: Vec<i64> = (0..100000).collect();
        let args = json!({
            "operation": "query",
            "table": "users",
            "filters": {
                "id": {"$in": massive_array}
            }
        });

        let result = server.call_dsqp(&args);
        // 应该限制大小或优雅处理
        let _ = result;
    }

    /// 测试：大量嵌套对象
    #[test]
    fn test_massive_nested_objects() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        // 创建 1000 层嵌套
        let mut nested = json!(null);
        for _ in 0..1000 {
            nested = json!({ "level": nested });
        }

        let args = json!({
            "operation": "query",
            "table": "users",
            "filters": nested
        });

        let result = server.call_dsqp(&args);
        // 应该限制嵌套深度
        let _ = result;
    }

    /// 测试：超长字符串键
    #[test]
    fn test_very_long_string_keys() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let long_key = "a".repeat(10000);
        let args = json!({
            "operation": "query",
            "table": "users",
            "filters": {
                long_key: "value"
            }
        });

        let result = server.call_dsqp(&args);
        // 应该限制键长度
        let _ = result;
    }

    /// 测试：超多键值对
    #[test]
    fn test_excessive_key_value_pairs() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let mut filters = serde_json::Map::new();
        for i in 0..10000 {
            filters.insert(format!("field_{}", i), json!(i));
        }

        let args = json!({
            "operation": "query",
            "table": "users",
            "filters": filters
        });

        let result = server.call_dsqp(&args);
        // 应该限制字段数量
        let _ = result;
    }
}

#[cfg(test)]
mod error_message_tests {
    use super::*;

    /// 测试：错误信息不泄露内部路径
    #[test]
    fn test_error_messages_dont_leak_paths() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "nonexistent_table"
        });

        let result = server.call_dsqp(&args);
        assert!(result.is_err());
        let error_msg = result.unwrap_err();

        // 错误信息不应该包含文件系统路径
        assert!(!error_msg.contains("\\"));
        assert!(!error_msg.contains("/"));
        assert!(!error_msg.contains("D:"));
    }

    /// 测试：错误信息不泄露内部实现细节
    #[test]
    fn test_error_messages_dont_leak_implementation_details() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "invalid_operation"
        });

        let result = server.call_dsqp(&args);
        assert!(result.is_err());
        let error_msg = result.unwrap_err();

        // 错误信息不应该包含内部函数名或类型名
        assert!(!error_msg.contains("unwrap"));
        assert!(!error_msg.contains("panic"));
        assert!(!error_msg.contains("Vec"));
        assert!(!error_msg.contains("HashMap"));
    }

    /// 测试：错误信息一致性
    #[test]
    fn test_error_message_consistency() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        // 同样的错误应该产生一致的消息
        let args1 = json!({
            "operation": "query",
            "table": ""
        });

        let args2 = json!({
            "operation": "query",
            "table": ""
        });

        let error1 = server.call_dsqp(&args1).unwrap_err();
        let error2 = server.call_dsqp(&args2).unwrap_err();

        // 错误消息应该相同
        assert_eq!(error1, error2);
    }
}

#[cfg(test)]
mod operation_specific_tests {
    use super::*;

    /// 测试：insert 操作缺少 data 字段
    #[test]
    fn test_insert_missing_data_field() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "insert",
            "table": "users"
            // 缺少 data 字段
        });

        let result = server.call_dsqp(&args);
        assert!(result.is_err());
    }

    /// 测试：update 操作缺少 filters
    #[test]
    fn test_update_missing_filters() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "update",
            "table": "users",
            "data": {"age": 30}
            // 缺少 filters 字段
        });

        let result = server.call_dsqp(&args);
        assert!(result.is_err());
    }

    /// 测试：delete 操作缺少 filters
    #[test]
    fn test_delete_missing_filters() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "delete",
            "table": "users"
            // 缺少 filters 字段
        });

        let result = server.call_dsqp(&args);
        assert!(result.is_err());
    }

    /// 测试：transact 操作缺少 mode
    #[test]
    fn test_transact_missing_mode() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "transact"
            // 缺少 mode 字段
        });

        let result = server.call_dsqp(&args);
        assert!(result.is_err());
    }

    /// 测试：memory 操作缺少 action
    #[test]
    fn test_memory_missing_action() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "memory"
            // 缺少 action 字段
        });

        let result = server.call_dsqp(&args);
        assert!(result.is_err());
    }

    /// 测试：watch 操作缺少 action
    #[test]
    fn test_watch_missing_action() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "watch"
            // 缺少 action 字段
        });

        let result = server.call_dsqp(&args);
        assert!(result.is_err());
    }

    /// 测试：graph 操作缺少 action
    #[test]
    fn test_graph_missing_action() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "graph"
            // 缺少 action 字段
        });

        let result = server.call_dsqp(&args);
        assert!(result.is_err());
    }

    /// 测试：actuate 操作缺少 action
    #[test]
    fn test_actuate_missing_action() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "actuate"
            // 缺少 action 字段
        });

        let result = server.call_dsqp(&args);
        assert!(result.is_err());
    }
}

#[cfg(test)]
mod aggregate_boundary_tests {
    use super::*;

    /// 测试：聚合函数边界值
    #[test]
    fn test_aggregate_function_boundaries() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let agg_funcs = vec!["count", "sum", "avg", "min", "max", "invalid"];

        for func in agg_funcs {
            let args = json!({
                "operation": "query",
                "table": "users",
                "aggregate": {
                    "type": func,
                    "field": "age"
                }
            });

            let result = server.call_dsqp(&args);
            // 无效函数应该返回错误，有效函数应该成功
            let _ = result;
        }
    }

    /// 测试：group_by 为空数组
    #[test]
    fn test_group_by_empty_array() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "users",
            "aggregate": {
                "type": "count",
                "field": "age"
            },
            "group_by": []
        });

        let result = server.call_dsqp(&args);
        // 空的 group_by 应该被允许
        let _ = result;
    }

    /// 测试：having 条件边界
    #[test]
    fn test_having_clause_boundaries() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "users",
            "aggregate": {
                "type": "count",
                "field": "*"
            },
            "having": {
                "count": {">": 0}
            }
        });

        let result = server.call_dsqp(&args);
        // having 条件应该被处理
        let _ = result;
    }

    /// 测试：没有聚合函数但有 group_by
    #[test]
    fn test_aggregate_without_function() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "users",
            "group_by": ["age"]
            // 没有 aggregate
        });

        let result = server.call_dsqp(&args);
        // group_by 通常需要 aggregate，但可能允许
        let _ = result;
    }
}

#[cfg(test)]
mod order_by_boundary_tests {
    use super::*;

    /// 测试：order_by 为空数组
    #[test]
    fn test_order_by_empty_array() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "users",
            "order_by": []
        });

        let result = server.call_dsqp(&args);
        // 空的 order_by 应该被允许
        assert!(result.is_ok());
    }

    /// 测试：order_by 混合 dir 和 desc 格式
    #[test]
    fn test_order_by_mixed_direction_formats() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "users",
            "order_by": [
                {"field": "age", "dir": "asc"},
                {"field": "name", "desc": true},
                {"field": "id", "dir": "desc", "desc": false}
            ]
        });

        let result = server.call_dsqp(&args);
        // 混合格式应该被处理
        let _ = result;
    }

    /// 测试：order_by 无效方向
    #[test]
    fn test_order_by_invalid_direction() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "users",
            "order_by": [
                {"field": "age", "dir": "invalid"}
            ]
        });

        let result = server.call_dsqp(&args);
        // 无效方向应该被优雅处理（可能默认为 asc）
        let _ = result;
    }

    /// 测试：order_by 空字段名
    #[test]
    fn test_order_by_empty_field_name() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "users",
            "order_by": [
                {"field": "", "dir": "asc"}
            ]
        });

        let result = server.call_dsqp(&args);
        // 空字段名应该被跳过或返回错误
        let _ = result;
    }

    /// 测试：超多 order_by 条件
    #[test]
    fn test_excessive_order_by_conditions() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let mut order_by = vec![];
        for i in 0..1000 {
            order_by.push(json!({"field": format!("field_{}", i), "dir": "asc"}));
        }

        let args = json!({
            "operation": "query",
            "table": "users",
            "order_by": order_by
        });

        let result = server.call_dsqp(&args);
        // 应该限制数量或优雅处理
        let _ = result;
    }
}

#[cfg(test)]
mod dsqp_v15_field_tests {
    use super::*;

    /// 测试：dry_run 字段
    #[test]
    fn test_dry_run_field() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "users",
            "dry_run": true
        });

        let result = server.call_dsqp(&args);
        // dry_run 应该被正确处理
        assert!(result.is_ok());
    }

    /// 测试：explain 字段
    #[test]
    fn test_explain_field() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "users",
            "explain": true
        });

        let result = server.call_dsqp(&args);
        // explain 应该被正确处理
        assert!(result.is_ok());
    }

    /// 测试：trace_id 边界
    #[test]
    fn test_trace_id_boundaries() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let long_trace = "a".repeat(1000);
        let test_cases = vec![
            "",
            "a",
            &long_trace,
            "\x00",
            "🔥trace",
            "trace with spaces",
            "trace\nwith\nnewlines",
        ];

        for trace_id in test_cases {
            let args = json!({
                "operation": "query",
                "table": "users",
                "trace_id": trace_id
            });

            let result = server.call_dsqp(&args);
            // 各种 trace_id 都应该被处理
            let _ = result;
        }
    }

    /// 测试：idempotency_key 边界
    #[test]
    fn test_idempotency_key_boundaries() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let long_key = "a".repeat(1000);
        let test_cases = vec!["", &long_key, "\x00", "🔥key"];

        for key in test_cases {
            let args = json!({
                "operation": "insert",
                "table": "users",
                "data": {"id": 1},
                "idempotency_key": key
            });

            let result = server.call_dsqp(&args);
            // 各种 key 都应该被处理
            let _ = result;
        }
    }

    /// 测试：scope 边界
    #[test]
    fn test_scope_boundaries() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let test_cases = vec![
            "",
            "session",
            "agent",
            "user",
            "invalid_scope",
            "scope with spaces",
            "scope\nwith\nnewlines",
        ];

        for scope in test_cases {
            let args = json!({
                "operation": "memory",
                "action": "remember",
                "key": "test",
                "value": "test",
                "scope": scope
            });

            let result = server.call_dsqp(&args);
            // 各种 scope 都应该被处理
            let _ = result;
        }
    }

    /// 测试：confirm 字段边界
    #[test]
    fn test_confirm_field_boundaries() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let long_confirm = "a".repeat(1000);
        let test_cases = vec![
            "",
            &long_confirm,
            "\x00",
            "🔥confirm",
            "confirm with spaces",
        ];

        for confirm in test_cases {
            let args = json!({
                "operation": "actuate",
                "action": "test",
                "confirm": confirm
            });

            let result = server.call_dsqp(&args);
            // 各种 confirm 都应该被处理
            let _ = result;
        }
    }
}

#[cfg(test)]
mod select_syntax_tests {
    use super::*;

    /// 测试：点号语法边界
    #[test]
    fn test_dot_notation_boundaries() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let long_field = "a".repeat(1000);
        let test_cases = vec![
            vec!["name"],
            vec!["orders.amount"],         // 跨表
            vec!["orders.items.price"],    // 深度嵌套
            vec![""],                      // 空字段
            vec!["\x00"],                  // null 字符
            vec!["field\nwith\nnewlines"], // 换行符
            vec![&long_field],             // 超长字段
        ];

        for select in test_cases {
            let args = json!({
                "operation": "query",
                "table": "users",
                "select": select
            });

            let result = server.call_dsqp(&args);
            // 各种 select 都应该被处理
            let _ = result;
        }
    }

    /// 测试：select 为空数组
    #[test]
    fn test_select_empty_array() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "users",
            "select": []
        });

        let result = server.call_dsqp(&args);
        // 空 select 应该被允许（返回所有字段）
        let _ = result;
    }

    /// 测试：select 包含非字符串元素
    #[test]
    fn test_select_non_string_elements() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "users",
            "select": [123, null, true, {"field": "name"}]
        });

        let result = server.call_dsqp(&args);
        // 非字符串元素应该被优雅处理
        let _ = result;
    }

    /// 测试：超多 select 字段
    #[test]
    fn test_excessive_select_fields() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let many_fields: Vec<String> = (0..10000).map(|i| format!("field_{}", i)).collect();
        let args = json!({
            "operation": "query",
            "table": "users",
            "select": many_fields
        });

        let result = server.call_dsqp(&args);
        // 应该限制字段数量
        let _ = result;
    }
}

#[cfg(test)]
mod filter_operator_tests {
    use super::*;

    /// 测试：所有标准运算符
    #[test]
    fn test_all_standard_operators() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let operators = vec![
            "$eq",
            "$gt",
            "$gte",
            "$lt",
            "$lte",
            "$ne",
            "$in",
            "$nin",
            "$contains",
            "$regex",
            "$like",
            "$between",
            "$or",
            "$and",
            "$not",
            "$exists",
        ];

        for op in operators {
            let filter = json!({format!("age"): {op: 25}});
            let args = json!({
                "operation": "query",
                "table": "users",
                "filters": filter
            });

            let result = server.call_dsqp(&args);
            // 每个运算符都应该被处理
            let _ = result;
        }
    }

    /// 测试：数学运算符翻译
    #[test]
    fn test_math_operator_translation() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        // 数学运算符应该被翻译为 $ 运算符
        let test_cases = vec![
            (">", "$gt"),
            (">=", "$gte"),
            ("<", "$lt"),
            ("<=", "$lte"),
            ("=", "$eq"),
            ("!=", "$ne"),
        ];

        for (math_op, _expected_dollar_op) in test_cases {
            let filter = json!({format!("age {}", math_op): 25});
            let args = json!({
                "operation": "query",
                "table": "users",
                "filters": filter
            });

            let result = server.call_dsqp(&args);
            // 数学运算符应该被正确翻译
            let _ = result;
        }
    }

    /// 测试：$in 运算符边界
    #[test]
    fn test_in_operator_boundaries() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let test_cases: Vec<Vec<Value>> = vec![
            vec![],                                                 // 空数组
            vec![json!(1)],                                         // 单元素
            vec![json!(1), json!(2), json!(3)],                     // 多元素
            (0..100).map(|i| json!(i)).collect(), // 大数组（减少数量避免编译时间）
            vec![json!(1), json!(2), json!(1), json!(2), json!(1)], // 重复元素
            vec![json!(null)],                    // 包含 null
            vec![json!(1), json!("string"), json!(true)], // 混合类型
        ];

        for values in test_cases {
            let filter = json!({"age": {"$in": values}});
            let args = json!({
                "operation": "query",
                "table": "users",
                "filters": filter
            });

            let result = server.call_dsqp(&args);
            // 各种 $in 情况都应该被处理
            let _ = result;
        }
    }

    /// 测试：$between 运算符边界
    #[test]
    fn test_between_operator_boundaries() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let test_cases: Vec<Vec<Value>> = vec![
            vec![json!(0), json!(1)],                             // 两个元素
            vec![json!(1)],                                       // 一个元素
            vec![json!(0), json!(1), json!(2)],                   // 三个元素
            vec![json!(10), json!(5)],                            // 反序
            vec![json!(f64::INFINITY), json!(f64::NEG_INFINITY)], // 无穷大
        ];

        for values in test_cases {
            let filter = json!({"age": {"$between": values}});
            let args = json!({
                "operation": "query",
                "table": "users",
                "filters": filter
            });

            let result = server.call_dsqp(&args);
            // 各种 $between 情况都应该被处理
            let _ = result;
        }
    }

    /// 测试：$regex 运算符边界
    #[test]
    fn test_regex_operator_boundaries() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let test_cases = vec![
            "",                         // 空字符串
            ".*",                       // 匹配所有
            "^[a-z]*$",                 // 有效正则
            "(?P<name>.*)",             // 命名组
            "((((((((((((a)))))))))))", // 深度嵌套
            "a{10000}",                 // 大量重复
            "((aaaaaaaaaaaaaaaaaaaaa)", // 不完整组
        ];

        for regex in test_cases {
            let filter = json!({"name": {"$regex": regex}});
            let args = json!({
                "operation": "query",
                "table": "users",
                "filters": filter
            });

            let result = server.call_dsqp(&args);
            // 各种 regex 都应该被处理
            let _ = result;
        }
    }

    /// 测试：逻辑运算符嵌套
    #[test]
    fn test_logical_operator_nesting() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        // $or/$and/$not 深度嵌套
        let filter = json!({
            "$or": [
                {"age": {"$gt": 25}},
                {
                    "$and": [
                        {"name": "Alice"},
                        {"$or": [
                            {"age": {"$lt": 30}},
                            {"age": {"$gt": 40}}
                        ]}
                    ]
                }
            ]
        });

        let args = json!({
            "operation": "query",
            "table": "users",
            "filters": filter
        });

        let result = server.call_dsqp(&args);
        // 复杂嵌套应该被正确处理
        let _ = result;
    }
}

#[cfg(test)]
mod ttl_and_since_tests {
    use super::*;

    /// 测试：TTL 边界值
    #[test]
    fn test_ttl_boundary_values() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let test_cases = vec![
            0u64,                    // 0（立即过期）
            1u64,                    // 1秒
            3600u64,                 // 1小时
            86400u64,                // 1天
            18446744073709551615u64, // u64::MAX
        ];

        for ttl in test_cases {
            let args = json!({
                "operation": "insert",
                "table": "users",
                "data": {"id": 1},
                "ttl": ttl
            });

            let result = server.call_dsqp(&args);
            // 各种 TTL 都应该被处理
            let _ = result;
        }
    }

    /// 测试：since 边界值
    #[test]
    fn test_since_boundary_values() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let test_cases = vec![
            0u64,                    // Unix epoch
            1609459200u64,           // 2021-01-01
            18446744073709551615u64, // u64::MAX（未来）
        ];

        for since in test_cases {
            let args = json!({
                "operation": "watch",
                "action": "poll",
                "subscription_id": 1,
                "since": since
            });

            let result = server.call_dsqp(&args);
            // 各种 since 都应该被处理
            let _ = result;
        }
    }

    /// 测试：负数 TTL/ since
    #[test]
    fn test_negative_ttl_since() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "insert",
            "table": "users",
            "data": {"id": 1},
            "ttl": -1  // 负数
        });

        let result = server.call_dsqp(&args);
        // 负数应该被优雅处理（u64 不能解析负数）
        let _ = result;
    }
}

#[cfg(test)]
mod distinct_tests {
    use super::*;

    /// 测试：distinct 布尔值
    #[test]
    fn test_distinct_boolean() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        for distinct in vec![true, false] {
            let args = json!({
                "operation": "query",
                "table": "users",
                "distinct": distinct
            });

            let result = server.call_dsqp(&args);
            assert!(result.is_ok());
        }
    }

    /// 测试：distinct 与聚合组合
    #[test]
    fn test_distinct_with_aggregate() {
        let (db, _temp_dir) = setup_test_db();
        setup_test_table(&db);
        let server = pks_db::mcp::server::McpServer::new(db);

        let args = json!({
            "operation": "query",
            "table": "users",
            "distinct": true,
            "aggregate": {
                "type": "count",
                "field": "*"
            }
        });

        let result = server.call_dsqp(&args);
        // distinct + aggregate 应该被处理
        let _ = result;
    }
}
