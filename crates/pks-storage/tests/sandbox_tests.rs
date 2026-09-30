//! Plan 9 测试迁移：storage::sandbox 集成测试（迁移自 src/storage/sandbox.rs）。
//!
//! 覆盖 SandboxRegistry 的注册/检查/限流/查询计数行为。

use pks_storage::sandbox::{SandboxCheckResult, SandboxPolicy, SandboxRegistry};

fn test_policy() -> SandboxPolicy {
    SandboxPolicy {
        agent_id: "agent-1".into(),
        allowed_operations: vec!["select".into(), "insert".into(), "recall".into()],
        allowed_tables: vec!["agent_mem".into(), "sessions".into()],
        max_qps: 0,
        row_filter: None,
    }
}

#[test]
fn sandbox_register_and_check_allowed() {
    let mut reg = SandboxRegistry::new();
    reg.register(test_policy());
    let result: SandboxCheckResult = reg.check("agent-1", "select", "agent_mem");
    assert!(result.allowed);
}

#[test]
fn sandbox_check_unregistered_agent_denied() {
    let mut reg = SandboxRegistry::new();
    let result = reg.check("unknown", "select", "agent_mem");
    assert!(!result.allowed);
    assert!(result.reason.contains("not registered") || result.reason.contains("未注册"));
}

#[test]
fn sandbox_check_disallowed_operation_denied() {
    let mut reg = SandboxRegistry::new();
    reg.register(test_policy());
    let result = reg.check("agent-1", "delete", "agent_mem");
    assert!(!result.allowed);
    assert!(result.reason.contains("delete"));
}

#[test]
fn sandbox_check_disallowed_table_denied() {
    let mut reg = SandboxRegistry::new();
    reg.register(test_policy());
    let result = reg.check("agent-1", "select", "secret_table");
    assert!(!result.allowed);
    assert!(result.reason.contains("secret_table"));
}

#[test]
fn sandbox_unregister_removes_policy() {
    let mut reg = SandboxRegistry::new();
    reg.register(test_policy());
    assert!(reg.unregister("agent-1"));
    assert!(!reg.unregister("agent-1"));
}

#[test]
fn sandbox_list_policies_returns_all() {
    let mut reg = SandboxRegistry::new();
    reg.register(test_policy());
    reg.register(SandboxPolicy {
        agent_id: "agent-2".into(),
        allowed_operations: vec!["select".into()],
        allowed_tables: vec![],
        max_qps: 0,
        row_filter: None,
    });
    assert_eq!(reg.list().len(), 2);
}

#[test]
fn sandbox_empty_tables_allows_all() {
    let mut reg = SandboxRegistry::new();
    reg.register(SandboxPolicy {
        agent_id: "open".into(),
        allowed_operations: vec!["select".into()],
        allowed_tables: vec![], // empty = all allowed
        max_qps: 0,
        row_filter: None,
    });
    let result = reg.check("open", "select", "any_table");
    assert!(result.allowed);
}

#[test]
fn sandbox_empty_operations_allows_all() {
    let mut reg = SandboxRegistry::new();
    reg.register(SandboxPolicy {
        agent_id: "open".into(),
        allowed_operations: vec![], // empty = all allowed
        allowed_tables: vec![],
        max_qps: 0,
        row_filter: None,
    });
    let result = reg.check("open", "any_op", "any_table");
    assert!(result.allowed);
}

#[test]
fn sandbox_qps_limit_throttles_after_max() {
    let mut reg = SandboxRegistry::new();
    reg.register(SandboxPolicy {
        agent_id: "limited".into(),
        allowed_operations: vec![],
        allowed_tables: vec![],
        max_qps: 3,
        row_filter: None,
    });

    // 前3次应该通过
    for _ in 0..3 {
        let result = reg.check("limited", "select", "t");
        assert!(result.allowed);
    }

    // 第4次应该被限流
    let result = reg.check("limited", "select", "t");
    assert!(!result.allowed);
    assert!(result.reason.contains("QPS"));
}

#[test]
fn sandbox_query_count_tracking() {
    let mut reg = SandboxRegistry::new();
    reg.register(test_policy());
    reg.check("agent-1", "select", "agent_mem");
    reg.check("agent-1", "select", "agent_mem");
    assert_eq!(reg.query_count_of("agent-1"), Some(2));
}

#[test]
fn sandbox_policy_serialize_to_json() {
    let policy = test_policy();
    let json_str = serde_json::to_string(&policy).unwrap();
    assert!(json_str.contains("agent-1"));
    assert!(json_str.contains("select"));
}
