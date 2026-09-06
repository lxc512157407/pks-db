//! MCP tools_admin 覆盖率测试
//!
//! 测试 McpServer 的管理工具方法：
//! call_create_table, call_list_tables, call_get_stats, call_admin

use crate::engine::{PksDb, PksDbBuilder};

use crate::mcp::McpServer;
use serde_json::json;

fn make_server() -> McpServer {
    // v1.6 S3：admin 双通道需显式开启
    let db = PksDbBuilder::memory()
        .with_admin_enabled(true)
        .build()
        .expect("open_memory 失败");
    McpServer::new(db)
}

// ═══════════════════════════════════════════════════════════════════════
//  call_create_table
// ═══════════════════════════════════════════════════════════════════════

/// create_table 缺少 table_name 返回错误
#[test]
fn mcp_admin_create_table_missing_table_name() {
    let srv = make_server();
    let result = srv.call_create_table(&json!({"fields": []}));
    assert!(crate::dsqp_test_support::is_dsqp_error(&result)); // "缺少 table_name 应返回 Err"
    assert!(crate::dsqp_test_support::dsqp_error_text(&result).contains("missing table_name"));
}

/// create_table 缺少 fields 返回错误
#[test]
fn mcp_admin_create_table_missing_fields() {
    let srv = make_server();
    let result = srv.call_create_table(&json!({"table_name": "test"}));
    assert!(crate::dsqp_test_support::is_dsqp_error(&result)); // "缺少 fields 应返回 Err"
    assert!(crate::dsqp_test_support::dsqp_error_text(&result).contains("missing fields array"));
}

/// create_table field 缺少 name
#[test]
fn mcp_admin_create_table_field_missing_name() {
    let srv = make_server();
    let result = srv.call_create_table(&json!({
        "table_name": "test",
        "fields": [{"field_type": "i64"}]
    }));
    assert!(crate::dsqp_test_support::is_dsqp_error(&result)); // "field 缺少 name 应返回 Err"
}

/// create_table field 缺少 field_type
#[test]
fn mcp_admin_create_table_field_missing_type() {
    let srv = make_server();
    let result = srv.call_create_table(&json!({
        "table_name": "test",
        "fields": [{"name": "id"}]
    }));
    assert!(crate::dsqp_test_support::is_dsqp_error(&result)); // "field 缺少 field_type 应返回 Err"
}

/// create_table 未知 field_type 返回错误
#[test]
fn mcp_admin_create_table_unknown_field_type() {
    let srv = make_server();
    let result = srv.call_create_table(&json!({
        "table_name": "test",
        "fields": [{"name": "data", "field_type": "unknown"}]
    }));
    assert!(crate::dsqp_test_support::is_dsqp_error(&result)); // "未知 field_type 应返回 Err"
}

/// create_table 支持 i64 别名 (int64, int)
#[test]
fn mcp_admin_create_table_i64_aliases() {
    let srv = make_server();

    for alias in &["i64", "int64", "int"] {
        let result = srv.call_create_table(&json!({
            "table_name": format!("test_{alias}"),
            "fields": [{"name": "id", "field_type": alias, "primary_key": true}]
        }));
        assert!(
            result.is_ok(),
            "field_type={alias} 应成功: {:?}",
            result.err()
        );
    }
}

/// create_table 支持 f64 别名 (float64, float)
#[test]
fn mcp_admin_create_table_f64_aliases() {
    let srv = make_server();

    for alias in &["f64", "float64", "float"] {
        let result = srv.call_create_table(&json!({
            "table_name": format!("test_{alias}"),
            "fields": [{"name": "score", "field_type": alias}]
        }));
        assert!(
            result.is_ok(),
            "field_type={alias} 应成功: {:?}",
            result.err()
        );
    }
}

/// create_table 支持 string 别名 (str)
#[test]
fn mcp_admin_create_table_string_aliases() {
    let srv = make_server();

    for alias in &["string", "str"] {
        let result = srv.call_create_table(&json!({
            "table_name": format!("test_{alias}"),
            "fields": [{"name": "name", "field_type": alias}]
        }));
        assert!(
            result.is_ok(),
            "field_type={alias} 应成功: {:?}",
            result.err()
        );
    }
}

/// create_table 支持 bool 别名 (boolean)
#[test]
fn mcp_admin_create_table_bool_aliases() {
    let srv = make_server();

    let result = srv.call_create_table(&json!({
        "table_name": "test_bool",
        "fields": [{"name": "active", "field_type": "bool"}]
    }));
    assert!(result.is_ok(), "field_type=bool 应成功: {:?}", result.err());

    let result = srv.call_create_table(&json!({
        "table_name": "test_boolean",
        "fields": [{"name": "active", "field_type": "boolean"}]
    }));
    assert!(
        result.is_ok(),
        "field_type=boolean 应成功: {:?}",
        result.err()
    );
}

/// create_table 支持 bytes 别名 (binary)
#[test]
fn mcp_admin_create_table_bytes_aliases() {
    let srv = make_server();

    for alias in &["bytes", "binary"] {
        let result = srv.call_create_table(&json!({
            "table_name": format!("test_{alias}"),
            "fields": [{"name": "raw", "field_type": alias}]
        }));
        assert!(
            result.is_ok(),
            "field_type={alias} 应成功: {:?}",
            result.err()
        );
    }
}

/// create_table 完整字段属性 (primary_key, nullable, sensitive, hidden, indexed, embed, zone_map)
#[test]
fn mcp_admin_create_table_full_field_attributes() {
    let srv = make_server();

    let result = srv.call_create_table(&json!({
        "table_name": "full_attrs",
        "fields": [{
            "name": "id",
            "field_type": "i64",
            "primary_key": true,
            "nullable": false,
            "sensitive": false,
            "hidden": false,
            "indexed": true,
            "embed": false,
            "zone_map": true
        }]
    }));
    assert!(result.is_ok(), "全字段属性应成功: {:?}", result.err());
}

/// create_table 重复创建同名表
#[test]
fn mcp_admin_create_table_duplicate_name() {
    let srv = make_server();

    let _ = srv.call_create_table(&json!({
        "table_name": "dup_table",
        "fields": [{"name": "id", "field_type": "i64", "primary_key": true}]
    }));
    // 第二次创建同名表
    let result = srv.call_create_table(&json!({
        "table_name": "dup_table",
        "fields": [{"name": "id", "field_type": "i64", "primary_key": true}]
    }));
    // v1.6 行为收紧：重复创建同名表明确拒绝（fail-closed），不再静默覆盖
    let err = crate::dsqp_test_support::dsqp_error_text(&result);
    assert!(err.to_lowercase().contains("already exists"), "应拒绝重复创建: {}", err);
}

/// create_table 多字段
#[test]
fn mcp_admin_create_table_multiple_fields() {
    let srv = make_server();

    let result = srv.call_create_table(&json!({
        "table_name": "multi_fields",
        "fields": [
            {"name": "id", "field_type": "i64", "primary_key": true},
            {"name": "name", "field_type": "string", "indexed": true},
            {"name": "score", "field_type": "f64"},
            {"name": "active", "field_type": "bool"},
            {"name": "data", "field_type": "bytes", "nullable": true}
        ]
    }));
    assert!(result.is_ok(), "多字段应成功: {:?}", result.err());
    let text = result.unwrap();
    assert!(text.contains("multi_fields"), "结果应包含表名");
}

// ═══════════════════════════════════════════════════════════════════════
//  call_list_tables
// ═══════════════════════════════════════════════════════════════════════

/// list_tables 空数据库返回空数组
#[test]
fn mcp_admin_list_tables_empty_database() {
    let srv = make_server();
    let result = srv.call_list_tables();
    assert!(result.is_ok(), "空数据库 list_tables 应成功");
    let text = result.unwrap();
    assert!(text.contains("tables"));
}

/// list_tables 创建后可见
#[test]
fn mcp_admin_list_tables_after_create() {
    let srv = make_server();

    srv.call_create_table(&json!({
        "table_name": "visible_table",
        "fields": [{"name": "id", "field_type": "i64", "primary_key": true}]
    }))
    .expect("创建表失败");

    let result = srv.call_list_tables();
    assert!(result.is_ok(), "list_tables 应成功");
    let text = result.unwrap();
    assert!(
        text.contains("visible_table"),
        "list_tables 应包含刚创建的表"
    );
}

/// list_tables 多次调用一致
#[test]
fn mcp_admin_list_tables_idempotent() {
    let srv = make_server();

    srv.call_create_table(&json!({
        "table_name": "idem_table",
        "fields": [{"name": "id", "field_type": "i64", "primary_key": true}]
    }))
    .expect("创建表失败");

    let a = srv.call_list_tables().unwrap();
    let b = srv.call_list_tables().unwrap();
    assert_eq!(a, b, "list_tables 多次调用应一致");
}

// ═══════════════════════════════════════════════════════════════════════
//  call_get_stats
// ═══════════════════════════════════════════════════════════════════════

/// get_stats 空数据库返回基本统计
#[test]
fn mcp_admin_get_stats_empty_database() {
    let srv = make_server();
    let result = srv.call_get_stats();
    assert!(result.is_ok(), "get_stats 应成功");
    let text = result.unwrap();
    assert!(text.contains("tables"));
    assert!(text.contains("table_count"));
    assert!(text.contains("cache"));
}

/// get_stats 创建表后 table_count 增长
#[test]
fn mcp_admin_get_stats_after_create() {
    let srv = make_server();

    let before = serde_json::from_str::<serde_json::Value>(&srv.call_get_stats().unwrap()).unwrap();
    let before_count = before["table_count"].as_u64().unwrap();

    srv.call_create_table(&json!({
        "table_name": "stats_table",
        "fields": [{"name": "id", "field_type": "i64", "primary_key": true}]
    }))
    .expect("创建表失败");

    let after = serde_json::from_str::<serde_json::Value>(&srv.call_get_stats().unwrap()).unwrap();
    let after_count = after["table_count"].as_u64().unwrap();

    assert!(
        after_count > before_count,
        "创建表后 table_count 应增长 (before={before_count}, after={after_count})"
    );
}

/// get_stats 多次调用一致
#[test]
fn mcp_admin_get_stats_idempotent() {
    let srv = make_server();
    let a = srv.call_get_stats().unwrap();
    let b = srv.call_get_stats().unwrap();
    assert_eq!(a, b, "get_stats 多次调用应一致");
}

// ═══════════════════════════════════════════════════════════════════════
//  call_admin
// ═══════════════════════════════════════════════════════════════════════

/// admin 缺少 action 返回错误
#[test]
fn mcp_admin_missing_action() {
    let srv = make_server();
    let result = srv.call_admin(&json!({}));
    assert!(crate::dsqp_test_support::is_dsqp_error(&result)); // "缺少 action 应返回 Err"
    let txt = crate::dsqp_test_support::dsqp_error_text(&result);
    eprintln!("[diag-admin] {}", txt);
    assert!(txt.contains("missing 'action'"));
}

/// admin 未知 action 返回错误
#[test]
fn mcp_admin_unknown_action() {
    let srv = make_server();
    let result = srv.call_admin(&json!({"action": "unknown_action"}));
    assert!(crate::dsqp_test_support::is_dsqp_error(&result)); // "未知 action 应返回 Err"
}

/// admin backup 操作
#[test]
fn mcp_admin_backup() {
    let srv = make_server();

    srv.call_create_table(&json!({
        "table_name": "backup_table",
        "fields": [{"name": "id", "field_type": "i64", "primary_key": true}]
    }))
    .expect("创建表失败");

    let result = srv.call_admin(&json!({"action": "backup"}));
    // backup 在内存模式下可能返回 Err（需要路径），但不 panic
    let _ = result;
}

/// admin restore 操作
#[test]
fn mcp_admin_restore() {
    let srv = make_server();

    let result = srv.call_admin(&json!({"action": "restore"}));
    // restore 在内存模式下可能返回 Err，但不 panic
    let _ = result;
}

/// admin 带 path 参数
#[test]
fn mcp_admin_with_path() {
    let srv = make_server();

    let result = srv.call_admin(&json!({
        "action": "backup",
        "path": "/tmp/pks_backup.json"
    }));
    let _ = result;
}

// ═══════════════════════════════════════════════════════════════════════
//  集成测试：create → list → stats
// ═══════════════════════════════════════════════════════════════════════

/// 完整生命周期：创建表 → 列出 → 统计
#[test]
fn mcp_admin_create_list_stats_roundtrip() {
    let srv = make_server();

    // 1. 创建表
    let create_result = srv.call_create_table(&json!({
        "table_name": "roundtrip",
        "fields": [
            {"name": "pk", "field_type": "i64", "primary_key": true},
            {"name": "value", "field_type": "string", "indexed": true}
        ]
    }));
    assert!(create_result.is_ok(), "创建失败: {:?}", create_result.err());

    // 2. 列出表
    let list_result = srv.call_list_tables();
    assert!(list_result.is_ok());
    let list_text = list_result.unwrap();
    assert!(list_text.contains("roundtrip"));
    // 验证 JSON 结构
    let list_json: serde_json::Value = serde_json::from_str(&list_text).unwrap();
    assert!(list_json["tables"].is_array());

    // 3. 统计
    let stats_result = srv.call_get_stats();
    assert!(stats_result.is_ok());
    let stats_text = stats_result.unwrap();
    assert!(stats_text.contains("table_count"));
}
