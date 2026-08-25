/// storage/sandbox.rs + sandbox_helpers.rs 覆盖率驱动测试
///
/// 测试目标：
/// - SandboxPolicy / SandboxCheckResult 类型 derive
/// - SandboxRegistry::new / Default / register / check / get_policy / unregister / list / query_count_of
/// - check 的 5 个退出分支：未注册 / 操作不在白名单 / 表未授权 / QPS 超限 / 通过
/// - 滑动窗口 QPS 过期清理 (H70)
use pks_db::storage::sandbox::{SandboxCheckResult, SandboxPolicy, SandboxRegistry};
use serde_json::json;
use std::thread;
use std::time::Duration;

// ---------------------------------------------------------------------------
// Fixture
// ---------------------------------------------------------------------------

fn make_policy(agent_id: &str, max_qps: u64) -> SandboxPolicy {
    SandboxPolicy {
        agent_id: agent_id.to_string(),
        allowed_operations: vec!["select".to_string(), "insert".to_string()],
        allowed_tables: vec!["users".to_string(), "posts".to_string()],
        max_qps,
        row_filter: None,
    }
}

fn policy_with_row_filter(agent_id: &str) -> SandboxPolicy {
    SandboxPolicy {
        agent_id: agent_id.to_string(),
        allowed_operations: vec!["select".to_string()],
        allowed_tables: vec!["users".to_string()],
        max_qps: 0,
        row_filter: Some(json!({"tenant_id": "t-001"})),
    }
}

// ---------------------------------------------------------------------------
// SandboxPolicy types
// ---------------------------------------------------------------------------

#[test]
fn sandbox_policy_clone_preserves_all_fields() {
    let p = make_policy("agent-1", 100);
    let c = p.clone();

    assert_eq!(c.agent_id, "agent-1", "clone 后 agent_id 应一致");
    assert_eq!(
        c.allowed_operations.len(),
        2,
        "clone 后 allowed_operations 应一致"
    );
    assert_eq!(c.max_qps, 100, "clone 后 max_qps 应一致");
}

#[test]
fn sandbox_policy_with_row_filter_roundtrips_via_json() {
    let p = policy_with_row_filter("agent-rf");
    let json_str = serde_json::to_string(&p).expect("序列化应成功");
    let restored: SandboxPolicy = serde_json::from_str(&json_str).expect("反序列化应成功");

    assert_eq!(restored.agent_id, "agent-rf", "agent_id 应一致");
    assert!(restored.row_filter.is_some(), "row_filter 应保留");
    assert_eq!(
        restored.row_filter.unwrap()["tenant_id"],
        json!("t-001"),
        "row_filter 内容应一致"
    );
}

#[test]
fn sandbox_check_result_debug_contains_reason() {
    let r = SandboxCheckResult {
        allowed: false,
        reason: "test rejection".to_string(),
    };

    let debug = format!("{:?}", r);
    assert!(debug.contains("test rejection"), "Debug 应包含 reason");
}

// ---------------------------------------------------------------------------
// SandboxRegistry::new / Default
// ---------------------------------------------------------------------------

#[test]
fn registry_new_is_empty() {
    let reg = SandboxRegistry::new();

    assert!(reg.list().is_empty(), "新 Registry 应为空");
}

#[test]
fn registry_default_is_empty() {
    let reg = SandboxRegistry::default();

    assert!(reg.list().is_empty(), "Default Registry 应为空");
}

// ---------------------------------------------------------------------------
// register
// ---------------------------------------------------------------------------

#[test]
fn register_adds_policy_to_list() {
    let mut reg = SandboxRegistry::new();

    reg.register(make_policy("a1", 0));

    assert_eq!(reg.list().len(), 1, "注册后 list 应有 1 条");
    assert_eq!(reg.list()[0].agent_id, "a1", "策略 agent_id 应匹配");
}

#[test]
fn register_overwrites_existing_agent() {
    let mut reg = SandboxRegistry::new();
    let p1 = make_policy("dup", 10);
    let p2 = SandboxPolicy {
        max_qps: 999,
        ..make_policy("dup", 999)
    };

    reg.register(p1);
    reg.register(p2);

    let policy = reg.get_policy("dup").expect("应存在");
    assert_eq!(policy.max_qps, 999, "后注册的应覆盖先注册的");
    assert_eq!(reg.list().len(), 1, "list 应只有 1 条");
}

// ---------------------------------------------------------------------------
// get_policy
// ---------------------------------------------------------------------------

#[test]
fn get_policy_returns_some_for_registered() {
    let mut reg = SandboxRegistry::new();
    reg.register(make_policy("get-me", 50));

    let policy = reg.get_policy("get-me");

    assert!(policy.is_some(), "已注册应返回 Some");
    assert_eq!(policy.unwrap().agent_id, "get-me", "agent_id 应匹配");
}

#[test]
fn get_policy_returns_none_for_unknown() {
    let reg = SandboxRegistry::new();

    let policy = reg.get_policy("nobody");

    assert!(policy.is_none(), "未注册应返回 None");
}

// ---------------------------------------------------------------------------
// check — 未注册 Agent
// ---------------------------------------------------------------------------

#[test]
fn check_rejects_unregistered_agent() {
    let mut reg = SandboxRegistry::new();

    let result = reg.check("unknown", "select", "users");

    assert!(!result.allowed, "未注册 Agent 应拒绝");
    assert!(
        result.reason.contains("未注册"),
        "reason 应提示未注册，实际: {}",
        result.reason
    );
}

// ---------------------------------------------------------------------------
// check — 操作不在白名单
// ---------------------------------------------------------------------------

#[test]
fn check_rejects_disallowed_operation() {
    let mut reg = SandboxRegistry::new();
    reg.register(make_policy("a1", 0));

    let result = reg.check("a1", "delete", "users");

    assert!(!result.allowed, "白名单外操作应拒绝");
    assert!(
        result.reason.contains("白名单"),
        "reason 应提示白名单，实际: {}",
        result.reason
    );
    assert!(
        result.reason.contains("delete"),
        "reason 应包含被拒绝的操作名，实际: {}",
        result.reason
    );
}

#[test]
fn check_allows_empty_whitelist_operations() {
    let mut reg = SandboxRegistry::new();
    reg.register(SandboxPolicy {
        agent_id: "open".to_string(),
        allowed_operations: vec![], // 空 = 允许所有操作
        allowed_tables: vec![],
        max_qps: 0,
        row_filter: None,
    });

    let result = reg.check("open", "any_op", "any_table");

    assert!(result.allowed, "空白名单应允许任意操作");
}

// ---------------------------------------------------------------------------
// check — 表未授权
// ---------------------------------------------------------------------------

#[test]
fn check_rejects_unauthorized_table() {
    let mut reg = SandboxRegistry::new();
    reg.register(make_policy("a1", 0));

    let result = reg.check("a1", "select", "admin_logs");

    assert!(!result.allowed, "未授权表应拒绝");
    assert!(
        result.reason.contains("未授权"),
        "reason 应提示未授权表，实际: {}",
        result.reason
    );
    assert!(
        result.reason.contains("admin_logs"),
        "reason 应包含被拒绝的表名，实际: {}",
        result.reason
    );
}

#[test]
fn check_allows_empty_table_whitelist() {
    let mut reg = SandboxRegistry::new();
    reg.register(SandboxPolicy {
        agent_id: "full-access".to_string(),
        allowed_operations: vec!["select".to_string()],
        allowed_tables: vec![], // 空 = 允许所有表
        max_qps: 0,
        row_filter: None,
    });

    let result = reg.check("full-access", "select", "secret_table");

    assert!(result.allowed, "空表白名单应允许任意表");
}

// ---------------------------------------------------------------------------
// check — 通过
// ---------------------------------------------------------------------------

#[test]
fn check_allows_valid_request() {
    let mut reg = SandboxRegistry::new();
    reg.register(make_policy("a1", 0));

    let result = reg.check("a1", "select", "users");

    assert!(result.allowed, "合法请求应通过");
    assert_eq!(result.reason, "OK", "通过时 reason 应为 OK");
}

#[test]
fn check_increments_query_count() {
    let mut reg = SandboxRegistry::new();
    reg.register(make_policy("a1", 0));

    reg.check("a1", "select", "users");
    reg.check("a1", "insert", "posts");

    assert_eq!(reg.query_count_of("a1"), Some(2), "query_count 应为 2");
}

#[test]
fn query_count_of_returns_none_for_unknown() {
    let reg = SandboxRegistry::new();

    assert_eq!(reg.query_count_of("ghost"), None, "未知 Agent 应返回 None");
}

// ---------------------------------------------------------------------------
// check — QPS 限制 (H70 滑动窗口)
// ---------------------------------------------------------------------------

#[test]
fn check_rejects_when_qps_exceeded() {
    let mut reg = SandboxRegistry::new();
    reg.register(SandboxPolicy {
        agent_id: "rate-limited".to_string(),
        allowed_operations: vec!["select".to_string()],
        allowed_tables: vec!["users".to_string()],
        max_qps: 3,
        row_filter: None,
    });

    // 消耗 3 次配额
    for _ in 0..3 {
        let r = reg.check("rate-limited", "select", "users");
        assert!(r.allowed, "前 3 次应通过");
    }
    // 第 4 次应超限
    let result = reg.check("rate-limited", "select", "users");

    assert!(!result.allowed, "第 4 次应超限");
    assert!(
        result.reason.contains("QPS"),
        "reason 应提示 QPS 限制，实际: {}",
        result.reason
    );
}

#[test]
fn check_qps_sliding_window_expires() {
    let mut reg = SandboxRegistry::new();
    reg.register(SandboxPolicy {
        agent_id: "window-test".to_string(),
        allowed_operations: vec!["select".to_string()],
        allowed_tables: vec!["users".to_string()],
        max_qps: 1,
        row_filter: None,
    });

    // 第一次通过
    let r1 = reg.check("window-test", "select", "users");
    assert!(r1.allowed, "第一次应通过");

    // 第二次超限
    let r2 = reg.check("window-test", "select", "users");
    assert!(!r2.allowed, "窗口内第二次应超限");

    // 等待滑动窗口过期
    thread::sleep(Duration::from_millis(1100));

    // 窗口过期后应通过
    let r3 = reg.check("window-test", "select", "users");
    assert!(r3.allowed, "窗口过期后应通过");
}

// ---------------------------------------------------------------------------
// unregister
// ---------------------------------------------------------------------------

#[test]
fn unregister_returns_true_for_existing() {
    let mut reg = SandboxRegistry::new();
    reg.register(make_policy("bye", 0));

    let removed = reg.unregister("bye");

    assert!(removed, "已注册 Agent 移除应返回 true");
    assert!(reg.get_policy("bye").is_none(), "移除后不应存在");
    assert!(reg.list().is_empty(), "移除后 list 应为空");
}

#[test]
fn unregister_returns_false_for_unknown() {
    let mut reg = SandboxRegistry::new();

    let removed = reg.unregister("nobody");

    assert!(!removed, "未注册 Agent 移除应返回 false");
}

// ---------------------------------------------------------------------------
// list
// ---------------------------------------------------------------------------

#[test]
fn list_returns_all_policies() {
    let mut reg = SandboxRegistry::new();
    reg.register(make_policy("a", 0));
    reg.register(make_policy("b", 0));
    reg.register(make_policy("c", 0));

    let list = reg.list();

    assert_eq!(list.len(), 3, "list 应包含 3 条");
    let ids: Vec<&str> = list.iter().map(|p| p.agent_id.as_str()).collect();
    assert!(ids.contains(&"a"), "应包含 a");
    assert!(ids.contains(&"b"), "应包含 b");
    assert!(ids.contains(&"c"), "应包含 c");
}

// ---------------------------------------------------------------------------
// max_qps = 0 (无限制)
// ---------------------------------------------------------------------------

#[test]
fn check_max_qps_zero_allows_unlimited_requests() {
    let mut reg = SandboxRegistry::new();
    reg.register(make_policy("unlimited", 0));

    for _ in 0..1000 {
        let r = reg.check("unlimited", "select", "users");
        assert!(r.allowed, "max_qps=0 应无限制");
    }
    assert_eq!(
        reg.query_count_of("unlimited"),
        Some(1000),
        "query_count 应为 1000"
    );
}
