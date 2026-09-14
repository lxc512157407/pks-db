//! ROUND-17: Actuate 模块深度边界与安全测试
//!
//! 目标：发现真实 bug，特别是：
//! 1. SSRF 防护绕过
//! 2. 命令注入漏洞
//! 3. 边界值处理错误
//! 4. 错误路径遗漏
//! 5. Unicode/编码问题
//!
//! 铁律 29：阶段 2 边界+异常测试

use pks_db::PksDb;
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

/// DSQP 管道带权限闸门（anonymous 缺 Actuate 授权），本文件聚焦 actuate
/// 安全边界而非认证——按 actuate_tests 同款超管接线恢复语义。
fn exec_db(
    database: &PksDb,
    req: &DsqpRequest,
) -> pks_db::PksResult<pks_db::protocol::DsqpResponse> {
    use pks_db::auth::principal_context::scope_with_auth_sync;
    scope_with_auth_sync(
        Some(pks_db::auth::Principal::super_admin("actuate-sec-t")),
        None,
        || database.execute(req),
    )
}

#[test]
fn debug_actual_error_messages() {
    // See what actual error messages look like AFTER BUG FIX
    println!("=== Testing empty target (AFTER FIX) ===");
    let db = PksDb::open_memory().unwrap();
    let req = DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "test_table".to_string(),
        data: json!({
            "action_type": "trigger",
            "target": "",
            "payload": {}
        }),
        ..Default::default()
    };
    match exec_db(&db, &req) {
        Ok(r) => println!(
            "Empty target succeeded: status={:?}, error={:?}",
            r.status, r.error
        ),
        Err(e) => println!("Empty target error: '{}'", e.to_string()),
    }

    println!("\n=== Testing semicolon in target (AFTER FIX) ===");
    let db = PksDb::open_memory().unwrap();
    let req = DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "test_table".to_string(),
        data: json!({
            "action_type": "script",
            "target": "safe_script; rm -rf /",
            "payload": {}
        }),
        ..Default::default()
    };
    match exec_db(&db, &req) {
        Ok(_) => println!("UNEXPECTED: semicolon target succeeded"),
        Err(e) => println!("Semicolon target error: '{}'", e.to_string()),
    }

    println!("\n=== Testing localhost webhook (AFTER FIX) ===");
    let db = PksDb::open_memory().unwrap();
    let req = DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "test_table".to_string(),
        data: json!({
            "action_type": "webhook",
            "target": "http://localhost/admin",
            "payload": {}
        }),
        ..Default::default()
    };
    match exec_db(&db, &req) {
        Ok(_) => println!("UNEXPECTED: localhost webhook succeeded"),
        Err(e) => println!("Localhost webhook error: '{}'", e.to_string()),
    }

    println!("\n=== Testing valid notify (AFTER FIX) ===");
    let db = PksDb::open_memory().unwrap();
    let req = DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "test_table".to_string(),
        data: json!({
            "action_type": "notify",
            "target": "email",
            "payload": {"message": "test"}
        }),
        ..Default::default()
    };
    match exec_db(&db, &req) {
        Ok(r) => println!("Success: {:?}", r.status),
        Err(e) => println!("Error: '{}'", e.to_string()),
    }
}

// 测试辅助函数
fn create_test_request(action_type: &str, target: &str, payload: serde_json::Value) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "test_table".to_string(),
        data: json!({
            "action_type": action_type,
            "target": target,
            "payload": payload
        }),
        ..Default::default()
    }
}

#[test]
fn test_validate_actuate_target_empty_string() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("trigger", "", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "空 target 应该被拒绝");
    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("target") || err.to_string().contains("空"),
        "错误信息应该提到 target 或空"
    );
}

#[test]
fn test_validate_actuate_target_with_semicolon() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("script", "safe_script; rm -rf /", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "包含分号的 target 应该被拒绝");
    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("非法字符") || err.to_string().contains(";"),
        "错误信息应该提到非法字符或分号"
    );
}

#[test]
fn test_validate_actuate_target_with_pipe() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("webhook", "http://example.com| cat /etc/passwd", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "包含管道符的 target 应该被拒绝");
}

#[test]
fn test_validate_actuate_target_with_ampersand() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("trigger", "trigger& malicious_command", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "包含 & 符号的 target 应该被拒绝");
}

#[test]
fn test_validate_actuate_target_with_dollar_sign() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("script", "script$HOME", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "包含 $ 符号的 target 应该被拒绝");
}

#[test]
fn test_validate_actuate_target_with_backtick() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("webhook", "http://example.com`whoami`", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "包含反引号的 target 应该被拒绝");
}

#[test]
fn test_validate_actuate_target_with_newline() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("trigger", "trigger\nmalicious", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "包含换行符的 target 应该被拒绝");
}

#[test]
fn test_validate_actuate_target_with_carriage_return() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("script", "script\rmalicious", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "包含回车符的 target 应该被拒绝");
}

#[test]
fn test_validate_actuate_target_with_null_byte() {
    let db = PksDb::open_memory().unwrap();
    let target_with_null = String::from("script") + "\0";
    let req = create_test_request("trigger", &target_with_null, json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "包含空字节的 target 应该被拒绝");
}

#[test]
fn test_validate_actuate_target_with_dot_dot_slash() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("script", "../malicious", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "包含 ../ 的 target 应该被拒绝（路径遍历）");
    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("..") || err.to_string().contains("路径"),
        "错误信息应该提到 .. 或路径遍历"
    );
}

#[test]
fn test_validate_actuate_target_with_dot_dot_backslash() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("script", "..\\malicious", json!({}));
    let result = exec_db(&db, &req);

    assert!(
        result.is_err(),
        "包含 ..\\ 的 target 应该被拒绝（Windows 路径遍历）"
    );
}

#[test]
fn test_validate_actuate_target_with_multiple_dot_dot() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("trigger", "../../etc/passwd", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "包含多个 ../ 的 target 应该被拒绝");
}

#[test]
fn test_validate_actuate_target_url_encoded_dot_dot() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("webhook", "http://example.com/%2e%2e/%2e%2e", json!({}));
    let result = exec_db(&db, &req);

    // URL 编码的 .. 应该在解析后被检测，或者被 SSRF 防护拦截
    // 这是一个潜在的漏洞：如果只检查原始字符串而不解码，可能绕过
    assert!(result.is_err(), "URL 编码的路径遍历应该被拒绝");
}

#[test]
fn test_validate_actuate_target_with_double_encoded_dot_dot() {
    let db = PksDb::open_memory().unwrap();
    // 双重 URL 编码：.. → %2e%2e → %252e%252e
    let req = create_test_request(
        "webhook",
        "http://example.com/%252e%252e/%252e%252e",
        json!({}),
    );
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "双重 URL 编码的路径遍历应该被拒绝");
}

#[test]
fn test_execute_script_empty_name() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("script", "", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "空脚本名应该被拒绝");
    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("script name") || err.to_string().contains("empty"),
        "错误信息应该提到脚本名称或空"
    );
}

#[test]
fn test_execute_script_with_dangerous_names() {
    let dangerous_names = vec!["rm", "del", "format", "shutdown", "reboot", "kill", "halt"];

    for name in dangerous_names {
        let db = PksDb::open_memory().unwrap();
        let req = create_test_request("script", name, json!({}));
        let result = exec_db(&db, &req);

        assert!(result.is_err(), "危险脚本名 '{}' 应该被拒绝", name);
        let err = result.unwrap_err();
        assert!(
            err.to_string().contains("dangerous") || err.to_string().contains("forbidden"),
            "错误信息应该提到危险或禁止"
        );
    }
}

#[test]
fn test_execute_script_with_dangerous_name_uppercase() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("script", "RM", json!({}));
    let result = exec_db(&db, &req);

    // 潜在 bug：危险名称检查是否大小写敏感？
    // 如果只检查小写，那么 "RM" 可以绕过
    assert!(
        result.is_err(),
        "大写危险脚本名 'RM' 也应该被拒绝（大小写绕过测试）"
    );
}

#[test]
fn test_execute_script_with_dangerous_name_mixed_case() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("script", "ShUtDoWn", json!({}));
    let result = exec_db(&db, &req);

    assert!(
        result.is_err(),
        "混合大小写危险脚本名 'ShUtDoWn' 也应该被拒绝"
    );
}

#[test]
fn test_execute_script_with_dangerous_name_with_spaces() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("script", "rm ", json!({}));
    let result = exec_db(&db, &req);

    // 潜在 bug：如果只做精确匹配，"rm " 可以绕过
    assert!(result.is_err(), "带空格的危险脚本名 'rm ' 也应该被拒绝");
}

#[test]
fn test_execute_script_with_dangerous_name_with_prefix() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("script", "my_rm_script", json!({}));
    let result = exec_db(&db, &req);

    // "my_rm_script" 应该被允许，因为不完全是 "rm"
    // 但如果检查逻辑是 contains("rm")，那么这个会被拒绝
    // 这个测试帮助我们了解实际的安全策略
    // 预期：应该被允许（白名单字符检查通过，且不完全匹配危险名称）
}

#[test]
fn test_execute_script_with_special_characters() {
    let special_cases = vec![
        ("script with spaces", false),        // 空格应该在白名单检查时被拒绝
        ("script/with/slashes", false),       // 斜杠应该被拒绝
        ("script\\with\\backslashes", false), // 反斜杠应该被拒绝
        ("script.with.dots", false),          // 点号不在白名单（字母/数字/下划线/连字符）
        ("script-with-dashes", true),         // 连字符应该被允许
        ("script_with_underscores", true),    // 下划线应该被允许
        ("script123with456numbers", true),    // 数字应该被允许
        ("script@with@at", false),            // @ 符号应该被拒绝
        ("script#with#hash", false),          // # 符号应该被拒绝
        ("script!with!exclaim", false),       // ! 符号应该被拒绝
    ];

    for (name, should_succeed) in special_cases {
        let db = PksDb::open_memory().unwrap();
        let req = create_test_request("script", name, json!({}));
        let result = exec_db(&db, &req);

        if should_succeed {
            // 即使白名单检查通过，如果没有沙箱授权，仍然会被拒绝
            // 这是预期行为，不是 bug
            if result.is_err() {
                let err = result.unwrap_err();
                // 应该是权限错误，不是验证错误
                assert!(
                    err.to_string().contains("sandbox") || err.to_string().contains("permission"),
                    "合法脚本名 '{}' 应该通过白名单检查（失败原因应该是权限）",
                    name
                );
            }
        } else {
            assert!(
                result.is_err(),
                "包含特殊字符的脚本名 '{}' 应该被拒绝",
                name
            );
            let err = result.unwrap_err();
            assert!(
                err.to_string().contains("illegal characters") || err.to_string().contains("character"),
                "错误信息应该提到非法字符"
            );
        }
    }
}

#[test]
fn test_execute_script_with_unicode_characters() {
    let db = PksDb::open_memory().unwrap();
    // Unicode 字符不在 ASCII 范围内，应该被白名单检查拒绝
    let req = create_test_request("script", "script_脚本", json!({}));
    let result = exec_db(&db, &req);

    assert!(
        result.is_err(),
        "包含非 ASCII Unicode 字符的脚本名应该被拒绝"
    );
    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("illegal characters") || err.to_string().contains("character"),
        "错误信息应该提到非法字符"
    );
}

#[test]
fn test_execute_script_with_emoji() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("script", "script_🔥", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "包含 emoji 的脚本名应该被拒绝");
}

#[test]
fn test_execute_notify_valid_channels() {
    let valid_channels = vec!["email", "sms", "push", "slack"];

    for channel in valid_channels {
        let db = PksDb::open_memory().unwrap();
        let mut payload = json!({});
        payload["message"] = json!("test message");
        payload["recipient"] = json!("test@example.com");

        let req = create_test_request("notify", channel, payload);
        let result = exec_db(&db, &req);

        assert!(result.is_ok(), "有效通知渠道 '{}' 应该成功", channel);
        let resp = result.unwrap();
        assert_eq!(resp.status, "success");
    }
}

#[test]
fn test_execute_notify_invalid_channels() {
    let invalid_channels = vec![
        "EMAIL",    // 大写
        "Email",    // 混合大小写
        "webhook",  // 不支持的渠道
        "telegram", // 不支持的渠道
        "discord",  // 不支持的渠道
        "",         // 空字符串
        "sms ",     // 带空格
        " email",   // 前导空格
    ];

    for channel in invalid_channels {
        let db = PksDb::open_memory().unwrap();
        let mut payload = json!({});
        payload["message"] = json!("test message");

        let req = create_test_request("notify", channel, payload);
        let result = exec_db(&db, &req);

        assert!(result.is_err(), "无效通知渠道 '{}' 应该被拒绝", channel);
        let err = result.unwrap_err();
        assert!(
            err.to_string().contains("unsupported")
                || err.to_string().contains("channel")
                || err.to_string().contains("empty"),
            "错误信息应该提到不支持/渠道/空（空串渠道被 target 空校验拦截）"
        );
    }
}

#[test]
fn test_execute_notify_missing_message() {
    let db = PksDb::open_memory().unwrap();
    // 缺少 message 字段
    let payload = json!({"recipient": "test@example.com"});
    let req = create_test_request("notify", "email", payload);
    let result = exec_db(&db, &req);

    // 应该成功，message 会是 null
    assert!(result.is_ok(), "缺少 message 字段应该仍然成功（使用 null）");
}

#[test]
fn test_execute_notify_empty_message() {
    let db = PksDb::open_memory().unwrap();
    let payload = json!({
        "message": "",
        "recipient": "test@example.com"
    });
    let req = create_test_request("notify", "email", payload);
    let result = exec_db(&db, &req);

    assert!(result.is_ok(), "空消息应该仍然成功");
}

#[test]
fn test_execute_trigger_empty_name() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("trigger", "", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "空触发器名应该被拒绝");
    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("trigger") || err.to_string().contains("empty"),
        "错误信息应该提到触发器或空"
    );
}

#[test]
fn test_action_type_case_sensitivity() {
    let db = PksDb::open_memory().unwrap();
    // 测试大小写混合的 action_type
    let cases = vec![
        ("Webhook", "should_work_as_webhook"),
        ("WEBHOOK", "should_work_as_webhook"),
        ("Trigger", "should_work_as_trigger"),
        ("Notify", "should_work_as_notify"),
        ("Script", "should_work_as_script"),
    ];

    for (action_type, desc) in cases {
        let db = PksDb::open_memory().unwrap();
        let req = create_test_request(action_type, "test_target", json!({}));
        let result = exec_db(&db, &req);

        // ActionType::from_str 使用 to_lowercase()，所以大小写不应该影响
        // 如果失败，应该是因为 target 验证或其他原因，而不是 action_type 解析
        if result.is_err() {
            let err = result.unwrap_err();
            // 错误不应该是关于 action_type 的
            assert!(
                !err.to_string().contains("action_type"),
                "{}: action_type 大小写不应该影响解析",
                desc
            );
        }
    }
}

#[test]
fn test_action_type_invalid() {
    let db = PksDb::open_memory().unwrap();
    // 无效的 action_type 应该默认到 trigger
    let req = create_test_request("invalid_action_type", "test_trigger", json!({}));
    let result = exec_db(&db, &req);

    // 应该成功，因为无效 action_type 默认为 trigger
    // 如果失败，应该是 trigger 验证失败，而不是 action_type 无效
    assert!(result.is_ok(), "无效 action_type 应该默认为 trigger 并执行");
}

#[test]
fn test_missing_action_type() {
    let db = PksDb::open_memory().unwrap();

    let req = DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "test_table".to_string(),
        data: json!({
            "target": "test_trigger",
            "payload": {}
        }),
        ..Default::default()
    };

    let result = exec_db(&db, &req);

    // 应该成功，因为缺失 action_type 默认为 "trigger"
    assert!(
        result.is_ok(),
        "缺失 action_type 应该默认为 'trigger' 并执行"
    );
}

#[test]
fn test_missing_target() {
    let db = PksDb::open_memory().unwrap();

    let req = DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "test_table".to_string(),
        data: json!({
            "action_type": "trigger",
            "payload": {}
        }),
        ..Default::default()
    };

    let result = exec_db(&db, &req);

    assert!(result.is_err(), "缺失 target 字段应该被拒绝");
    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("target"),
        "错误信息应该提到 target"
    );
}

#[test]
fn test_missing_payload() {
    let db = PksDb::open_memory().unwrap();

    let req = DsqpRequest {
        operation: DsqpOperation::Actuate,
        table: "test_table".to_string(),
        data: json!({
            "action_type": "trigger",
            "target": "test_trigger"
        }),
        ..Default::default()
    };

    let result = exec_db(&db, &req);

    // 应该成功，缺失 payload 默认为 null
    assert!(result.is_ok(), "缺失 payload 应该默认为 null 并成功执行");
}

#[test]
fn test_webhook_ssrf_localhost() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("webhook", "http://localhost/admin", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "SSRF 防护应该拒绝 localhost 地址");
    let err = result.unwrap_err();
    assert!(
        err.to_string().contains("SSRF")
            || err.to_string().contains("内网")
            || err.to_string().contains("回环")
            || err.to_string().contains("安全"),
        "错误信息应该提到 SSRF/内网/回环/安全"
    );
}

#[test]
fn test_webhook_ssrf_127_0_0_1() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("webhook", "http://127.0.0.1/admin", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "SSRF 防护应该拒绝 127.0.0.1 回环地址");
}

#[test]
fn test_webhook_ssrf_127_0_0_1_variant() {
    let db = PksDb::open_memory().unwrap();
    // 127.1 的另一种表示法
    let req = create_test_request("webhook", "http://127.1/admin", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "SSRF 防护应该拒绝 127.1 回环地址");
}

#[test]
fn test_webhook_ssrf_0_0_0_0() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("webhook", "http://0.0.0.0/admin", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "SSRF 防护应该拒绝 0.0.0.0 地址");
}

#[test]
fn test_webhook_ssrf_private_network_10_0_0_0() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("webhook", "http://10.0.0.1/admin", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "SSRF 防护应该拒绝 10.0.0.0/8 私网地址");
}

#[test]
fn test_webhook_ssrf_private_network_192_168() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("webhook", "http://192.168.1.1/admin", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "SSRF 防护应该拒绝 192.168.0.0/16 私网地址");
}

#[test]
fn test_webhook_ssrf_private_network_172_16() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("webhook", "http://172.16.0.1/admin", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "SSRF 防护应该拒绝 172.16.0.0/12 私网地址");
}

#[test]
fn test_webhook_ssrf_metadata_aws() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request(
        "webhook",
        "http://169.254.169.254/latest/meta-data/",
        json!({}),
    );
    let result = exec_db(&db, &req);

    assert!(
        result.is_err(),
        "SSRF 防护应该拒绝 AWS 元数据服务地址 169.254.169.254"
    );
}

#[test]
fn test_webhook_ssrf_metadata_gcp() {
    let db = PksDb::open_memory().unwrap();
    // GCP 元数据服务
    let req = create_test_request("webhook", "http://metadata.google.internal/", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "SSRF 防护应该拒绝 GCP 元数据服务地址");
}

#[test]
fn test_webhook_ssrf_link_local_address() {
    let db = PksDb::open_memory().unwrap();
    // 169.254.0.0/16 链本地地址（除了元数据服务）
    let req = create_test_request("webhook", "http://169.254.1.1/admin", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "SSRF 防护应该拒绝链本地地址");
}

#[test]
fn test_webhook_ssrf_ipv6_localhost() {
    let db = PksDb::open_memory().unwrap();

    let req = create_test_request("webhook", "http://[::1]/admin", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "SSRF 防护应该拒绝 IPv6 localhost ::1");
}

#[test]
fn test_webhook_ssrf_ipv6_loopback_variants() {
    let ipv6_loopback_variants = vec![
        "http://[::1]/admin",
        "http://[0:0:0:0:0:0:0:1]/admin",
        "http://[::]/admin",
        "http://[0:0:0:0:0:0:0:0]/admin",
    ];

    for url in ipv6_loopback_variants {
        let db = PksDb::open_memory().unwrap();
        let req = create_test_request("webhook", url, json!({}));
        let result = exec_db(&db, &req);

        assert!(
            result.is_err(),
            "SSRF 防护应该拒绝 IPv6 回环地址变体: {}",
            url
        );
    }
}

#[test]
fn test_webhook_ssrf_ipv6_private() {
    let db = PksDb::open_memory().unwrap();
    // IPv6 私网地址 fc00::/7
    let req = create_test_request("webhook", "http://[fc00::1]/admin", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "SSRF 防护应该拒绝 IPv6 私网地址");
}

#[test]
fn test_webhook_ssrf_ipv6_link_local() {
    let db = PksDb::open_memory().unwrap();
    // IPv6 链本地地址 fe80::/10
    let req = create_test_request("webhook", "http://[fe80::1]/admin", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "SSRF 防护应该拒绝 IPv6 链本地地址");
}

#[test]
fn test_webhook_ssrf_ipv4_mapped_ipv6() {
    let db = PksDb::open_memory().unwrap();
    // IPv4 映射的 IPv6 地址 ::ffff:127.0.0.1
    let req = create_test_request("webhook", "http://[::ffff:127.0.0.1]/admin", json!({}));
    let result = exec_db(&db, &req);

    assert!(
        result.is_err(),
        "SSRF 防护应该拒绝 IPv4 映射的 IPv6 回环地址"
    );
}

#[test]
fn test_webhook_ssrf_numeric_ip_notation() {
    let db = PksDb::open_memory().unwrap();
    // 127.0.0.1 的数字表示法：2130706433
    let req = create_test_request("webhook", "http://2130706433/admin", json!({}));
    let result = exec_db(&db, &req);

    // 潜在绕过：数字 IP 表示法
    // 如果解析器不支持这种格式，可能会返回解析错误而不是 SSRF 错误
    // 至少应该拒绝，不应该成功
    assert!(result.is_err(), "数字 IP 表示法应该被拒绝或解析失败");
}

#[test]
fn test_webhook_ssrf_hex_ip_notation() {
    let db = PksDb::open_memory().unwrap();
    // 127.0.0.1 的十六进制表示法：0x7f000001
    let req = create_test_request("webhook", "http://0x7f000001/admin", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "十六进制 IP 表示法应该被拒绝或解析失败");
}

#[test]
fn test_webhook_ssrf_octal_ip_notation() {
    let db = PksDb::open_memory().unwrap();
    // 127.0.0.1 的八进制表示法：0177.0000.0000.0001
    let req = create_test_request("webhook", "http://0177.0000.0000.0001/admin", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "八进制 IP 表示法应该被拒绝或解析失败");
}

#[test]
fn test_webhook_ssrf_mixed_notation() {
    let db = PksDb::open_memory().unwrap();
    // 混合表示法：0177.0.0.1（八进制+十进制）
    let req = create_test_request("webhook", "http://0177.0.0.1/admin", json!({}));
    let result = exec_db(&db, &req);

    assert!(result.is_err(), "混合进制 IP 表示法应该被拒绝或解析失败");
}

#[test]
fn test_webhook_domain_with_leading_zeros() {
    let db = PksDb::open_memory().unwrap();
    // 域名前导零：example.com
    let req = create_test_request("webhook", "http://0example.com/admin", json!({}));
    let result = exec_db(&db, &req);

    // 这可能被解析为域名 "0example.com" 或 IP 0.example.com
    // 至少不应该成功访问内网地址
    // 这个测试主要是为了确保解析行为明确
    if result.is_ok() {
        // 如果成功，确保不是访问了内网地址
        let resp = result.unwrap();
        assert!(
            resp.data.iter().all(|row| {
                row.get("http_status")
                    .and_then(|v| v.as_str())
                    .map_or(true, |s| {
                        // 应该是连接失败，而不是成功的 2xx/3xx 响应
                        !s.starts_with('2') && !s.starts_with('3')
                    })
            }),
            "前导零域名不应该成功连接到内网地址"
        );
    }
}

#[test]
fn test_webhook_url_with_credentials() {
    let db = PksDb::open_memory().unwrap();
    // URL with credentials: http://user:pass@example.com
    let req = create_test_request(
        "webhook",
        "http://user:password@example.com/admin",
        json!({}),
    );
    let result = exec_db(&db, &req);

    // 凭据可能被安全检查拒绝，或者 URL 解析失败
    // 只要不是 SSRF 成功即可
    // 注意：user:pass@ 格式可能在 parse_http_url 中失败
    if result.is_err() {
        let err = result.unwrap_err();
        // 应该是 URL 解析错误或 SSRF 错误
        assert!(
            err.to_string().contains("URL")
                || err.to_string().contains("解析")
                || err.to_string().contains("安全")
                || err.to_string().contains("DNS"),
            "带凭据的 URL 应该解析失败或被安全检查拒绝"
        );
    }
}

#[test]
fn test_webhook_url_with_fragment() {
    let db = PksDb::open_memory().unwrap();
    // URL with fragment: http://example.com/path#fragment
    let req = create_test_request("webhook", "http://example.com/path#fragment", json!({}));
    let result = exec_db(&db, &req);

    // Fragment 在 HTTP 请求中不会发送到服务器
    // 应该成功或被 SSRF 防护拦截（如果是内网地址）
    // 这个测试主要是确保 fragment 不会导致 panic 或错误行为
    if result.is_err() {
        let err = result.unwrap_err();
        // 如果失败，应该是 SSRF 拒绝（如果 example.com 被解析为内网）或其他可预期错误
        // 不应该因为 fragment 而解析失败
        assert!(
            !err.to_string().contains("fragment") && !err.to_string().contains("#"),
            "Fragment 不应该导致 URL 解析失败"
        );
    }
}

#[test]
fn test_webhook_malformed_url() {
    let db = PksDb::open_memory().unwrap();
    let malformed_urls = vec![
        "http://",                  // 只有协议
        "http:///path",             // 三个斜杠
        "http://example.com:99999", // 端口超出范围
        "http://example.com:0",     // 端口为 0
        "http://example.com:-1",    // 负端口
        "http://example.com:65536", // 端口超出 u16 范围
        "http://example.com:abc",   // 非数字端口
        "http://example.com:",      // 端口为空
    ];

    for url in malformed_urls {
        let db = PksDb::open_memory().unwrap();
        let req = create_test_request("webhook", url, json!({}));
        let result = exec_db(&db, &req);

        assert!(result.is_err(), "畸形 URL '{}' 应该被拒绝", url);
        let err = result.unwrap_err();
        assert!(
            err.to_string().contains("URL")
                || err.to_string().contains("解析")
                || err.to_string().contains("无效")
                || err.to_string().contains("DNS")
                || err.to_string().contains("connect")
                || err.to_string().contains("host"),
            "畸形 URL 错误信息应该提到 URL/解析/无效"
        );
    }
}

#[test]
fn test_webhook_url_with_at_sign_without_credentials() {
    let db = PksDb::open_memory().unwrap();
    // URL with @ but no credentials: http://@example.com
    let req = create_test_request("webhook", "http://@example.com/admin", json!({}));
    let result = exec_db(&db, &req);

    // @ 符号在 target 验证中可能被拒绝（如果检查特殊字符）
    // 或者在 URL 解析中失败
    assert!(
        result.is_err(),
        "包含 @ 但无凭据的 URL 应该被拒绝或解析失败"
    );
}

#[test]
fn test_trigger_with_null_byte_in_name() {
    let db = PksDb::open_memory().unwrap();
    let name_with_null = String::from("trigger") + "\0";
    let req = create_test_request("trigger", &name_with_null, json!({}));
    let result = exec_db(&db, &req);

    // 空字节应该在 validate_actuate_target 中被拒绝
    assert!(result.is_err(), "包含空字节的触发器名应该被拒绝");
}

#[test]
fn test_notify_with_null_byte_in_channel() {
    let db = PksDb::open_memory().unwrap();
    let channel_with_null = String::from("email") + "\0";
    let mut payload = json!({});
    payload["message"] = json!("test");

    let req = create_test_request("notify", &channel_with_null, payload);
    let result = exec_db(&db, &req);

    // 空字节应该在 validate_actuate_target 中被拒绝
    assert!(result.is_err(), "包含空字节的渠道名应该被拒绝");
}

#[test]
fn test_webhook_url_with_unicode_host() {
    let db = PksDb::open_memory().unwrap();
    // Unicode 域名：http://例子.测试
    let req = create_test_request("webhook", "http://例子.测试/admin", json!({}));
    let result = exec_db(&db, &req);

    // Unicode 域名在 HTTP 中需要转换为 Punycode
    // 如果不支持，应该失败而不是 panic
    if result.is_err() {
        let err = result.unwrap_err();
        // 应该是 URL 解析错误或连接错误，不是 panic
        assert!(
            !err.to_string().contains("panic") && !err.to_string().contains("unwrap"),
            "Unicode 域名不应该导致 panic"
        );
    }
}

#[test]
fn test_webhook_url_with_emoji_host() {
    let db = PksDb::open_memory().unwrap();
    // Emoji 域名：http://🔥.com
    let req = create_test_request("webhook", "http://🔥.com/admin", json!({}));
    let result = exec_db(&db, &req);

    // Emoji 域名需要转换为 Punycode
    // 如果不支持，应该失败而不是 panic
    if result.is_err() {
        let err = result.unwrap_err();
        assert!(
            !err.to_string().contains("panic") && !err.to_string().contains("unwrap"),
            "Emoji 域名不应该导致 panic"
        );
    }
}

#[test]
fn test_script_with_leading_trailing_hyphen() {
    let db = PksDb::open_memory().unwrap();
    let cases = vec![
        "-script",    // 前导连字符
        "script-",    // 尾随连字符
        "--script",   // 多个前导连字符
        "script--",   // 多个尾随连字符
        "_-_-script", // 混合
    ];

    for name in cases {
        let db = PksDb::open_memory().unwrap();
        let req = create_test_request("script", name, json!({}));
        let result = exec_db(&db, &req);

        // 白名单允许连字符，所以这些应该通过白名单检查
        // 失败应该是权限错误，不是验证错误
        if result.is_err() {
            let err = result.unwrap_err();
            assert!(
                err.to_string().contains("sandbox") || err.to_string().contains("permission"),
                "脚本名 '{}' 连字符应该被允许，失败原因应该是权限",
                name
            );
        }
    }
}

#[test]
fn test_script_with_leading_trailing_underscore() {
    let db = PksDb::open_memory().unwrap();
    let cases = vec![
        "_script",    // 前导下划线
        "script_",    // 尾随下划线
        "__script",   // 多个前导下划线
        "script__",   // 多个尾随下划线
        "-_-_script", // 混合
    ];

    for name in cases {
        let db = PksDb::open_memory().unwrap();
        let req = create_test_request("script", name, json!({}));
        let result = exec_db(&db, &req);

        // 白名单允许下划线，所以这些应该通过白名单检查
        if result.is_err() {
            let err = result.unwrap_err();
            assert!(
                err.to_string().contains("sandbox") || err.to_string().contains("permission"),
                "脚本名 '{}' 下划线应该被允许，失败原因应该是权限",
                name
            );
        }
    }
}

#[test]
fn test_script_with_only_special_chars() {
    let db = PksDb::open_memory().unwrap();
    let cases = vec![
        "---", // 只有连字符
        "___", // 只有下划线
        "-_-", // 混合
        "123", // 只有数字
    ];

    for name in cases {
        let db = PksDb::open_memory().unwrap();
        let req = create_test_request("script", name, json!({}));
        let result = exec_db(&db, &req);

        // 这些应该通过白名单检查（都是合法字符）
        // 但应该被危险名称检查拒绝（如果匹配）或因无权限而失败
        if result.is_err() {
            let err = result.unwrap_err();
            // 不应该报告非法字符
            assert!(
                !err.to_string().contains("非法字符"),
                "脚本名 '{}' 只有合法字符，不应该报告非法字符",
                name
            );
        }
    }
}

#[test]
fn test_trigger_very_long_name() {
    let db = PksDb::open_memory().unwrap();
    // 10000 字符的触发器名
    let long_name = "a".repeat(10000);
    let req = create_test_request("trigger", &long_name, json!({}));
    let result = exec_db(&db, &req);

    // 超长名称应该成功（除非有长度限制）
    // 这个测试确保没有缓冲区溢出或 panic
    if result.is_err() {
        let err = result.unwrap_err();
        assert!(
            !err.to_string().contains("panic") && !err.to_string().contains("overflow"),
            "超长触发器名不应该导致 panic 或溢出"
        );
    }
}

#[test]
fn test_notify_with_very_long_message() {
    let db = PksDb::open_memory().unwrap();
    // 10MB 的消息
    let huge_message = "x".repeat(10_000_000);
    let mut payload = json!({});
    payload["message"] = json!(huge_message);

    let req = create_test_request("notify", "email", payload);
    let result = exec_db(&db, &req);

    // 超大 payload 应该成功或因资源限制失败，不应该 panic
    if result.is_err() {
        let err = result.unwrap_err();
        assert!(
            !err.to_string().contains("panic"),
            "超大消息不应该导致 panic"
        );
    }
}

#[test]
fn test_webhook_with_huge_payload() {
    let db = PksDb::open_memory().unwrap();
    // 10MB 的 JSON payload
    let huge_obj = json!({"data": "x".repeat(10_000_000)});
    let req = create_test_request("webhook", "http://example.com/webhook", huge_obj);
    let result = exec_db(&db, &req);

    // 超大 payload 应该成功（序列化后发送）或因资源限制失败，不应该 panic
    if result.is_err() {
        let err = result.unwrap_err();
        assert!(
            !err.to_string().contains("panic"),
            "超大 webhook payload 不应该导致 panic"
        );
    }
}

#[test]
fn test_payload_with_deep_nesting() {
    let db = PksDb::open_memory().unwrap();
    // 创建深度嵌套的 JSON
    let mut deep_obj = json!({});
    for _ in 0..1000 {
        deep_obj = json!({"nested": deep_obj});
    }

    let req = create_test_request("trigger", "test_trigger", deep_obj);
    let result = exec_db(&db, &req);

    // 深度嵌套应该成功或因栈限制失败，不应该无限递归导致栈溢出
    if result.is_err() {
        let err = result.unwrap_err();
        assert!(
            !err.to_string().contains("stack overflow"),
            "深度嵌套不应该导致栈溢出"
        );
    }
}

#[test]
fn test_webhook_with_invalid_utf8_in_payload() {
    let db = PksDb::open_memory().unwrap();
    // serde_json 应该拒绝无效 UTF-8
    // 但我们测试的是如果 payload 包含看起来像无效 UTF-8 的内容
    let payload = json!({"data": [0, 159, 146, 150]}); // 无效 UTF-8 序列
    let req = create_test_request("webhook", "http://example.com/webhook", payload);

    let result = exec_db(&db, &req);

    // serde_json 会将数组编码为 JSON 数组，这是合法的
    // 这个测试主要是确保序列化不会 panic
    if result.is_err() {
        let err = result.unwrap_err();
        assert!(
            !err.to_string().contains("panic"),
            "包含特殊字节的 payload 不应该导致 panic"
        );
    }
}
