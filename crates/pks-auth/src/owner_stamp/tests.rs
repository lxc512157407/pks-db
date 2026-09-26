use super::*;
use crate::{PrincipalKind, principal_context};

fn user(id: &str, tenant: Option<&str>) -> Principal {
    Principal {
        id: id.into(),
        kind: PrincipalKind::User,
        tenant_id: tenant.map(Into::into),
        roles: vec![],
        enabled: true,
    }
}

/// 归属值必须带租户前缀（D3：跨租户同 id 不得碰撞）。
#[test]
fn owner_value_is_tenant_qualified() {
    let a = user("alice", Some("t1"));
    let b = user("alice", Some("t2"));
    assert_ne!(owner_value(&a), owner_value(&b));
    assert_eq!(owner_value(&a), "t1:alice");
    assert_eq!(owner_value(&Principal::super_admin("root")), "_:root");
}

/// B4：嵌套 $or/$in 里的归属引用也要被剥离（strip-then-inject）。
#[test]
fn strips_nested_owner_references() {
    let mut filters: HashMap<String, Value> = HashMap::new();
    filters.insert("status".into(), Value::String("open".into()));
    filters.insert(
        "$or".into(),
        serde_json::json!([
            {"_pks_owner": "t1:victim"},
            {"orders": {"_pks_owner": {"$eq": "t1:victim"}, "amount": 5}}
        ]),
    );
    strip_owner_references(&mut filters);
    assert!(!filters.contains_key(OWNER_FIELD));
    let or = filters.get("$or").unwrap();
    let arr = or.as_array().unwrap();
    assert!(arr[0].as_object().unwrap().is_empty());
    let inner = arr[1].as_object().unwrap();
    assert!(
        inner
            .get("orders")
            .unwrap()
            .as_object()
            .unwrap()
            .get(OWNER_FIELD)
            .is_none()
    );
    assert!(
        inner
            .get("orders")
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("amount")
    );
}

/// 盖章：普通用户的伪造值被覆盖；超管显式值保留（代写）；超管垃圾值拒绝。
#[test]
fn stamp_overrides_forgeries() {
    let mut row: HashMap<String, Value> = HashMap::new();
    row.insert(OWNER_FIELD.into(), Value::String("t1:victim".into()));
    stamp_insert_row(&mut row, &user("mallory", Some("t1"))).unwrap();
    assert_eq!(row.get(OWNER_FIELD).unwrap(), "t1:mallory");

    let mut row: HashMap<String, Value> = HashMap::new();
    row.insert(OWNER_FIELD.into(), Value::String("t1:bob".into()));
    stamp_insert_row(&mut row, &Principal::super_admin("ops")).unwrap();
    assert_eq!(
        row.get(OWNER_FIELD).unwrap(),
        "t1:bob",
        "超管代写保留显式归属"
    );

    let mut row: HashMap<String, Value> = HashMap::new();
    row.insert(OWNER_FIELD.into(), Value::Number(123.into()));
    let err = stamp_insert_row(&mut row, &Principal::super_admin("ops")).unwrap_err();
    assert!(matches!(err, pks_common::error::PksError::ValidationError(_)));
}

/// 三档决策矩阵（模式全局态：每用例独立设置）。
#[tokio::test]
async fn read_decision_matrix() {
    let u = user("u1", Some("t1"));

    set_rls_mode(RlsMode::Off);
    assert_eq!(
        owner_read_decision("orders", true, Some(&u)),
        OwnerReadDecision::Skip
    );

    set_rls_mode(RlsMode::Owner);
    // 无身份组映射 → 单元素组（v1 语义不变）。
    assert_eq!(
        owner_read_decision("orders", true, Some(&u)),
        OwnerReadDecision::Inject(vec!["t1:u1".into()])
    );
    assert_eq!(
        owner_read_decision("legacy", false, Some(&u)),
        OwnerReadDecision::Skip
    );
    assert_eq!(
        owner_read_decision("orders", true, None),
        OwnerReadDecision::DenyAll
    );

    set_rls_mode(RlsMode::Strict);
    assert_eq!(
        owner_read_decision("legacy", false, Some(&u)),
        OwnerReadDecision::DenyAll
    );
    assert_eq!(
        owner_read_decision("legacy", false, Some(&Principal::super_admin("root"))),
        OwnerReadDecision::Skip
    );
    // 内部表永不过滤。
    set_rls_mode(RlsMode::Strict);
    assert_eq!(
        owner_read_decision("__audit_log", true, Some(&u)),
        OwnerReadDecision::Skip
    );
    set_rls_mode(RlsMode::Off); // 复位，避免污染其它测试
}

/// 读侧入口的 strip-then-inject + fail-closed（在 scope 内验证 principal 传播）。
#[tokio::test]
async fn apply_filter_strips_then_injects() {
    set_rls_mode(RlsMode::Owner);
    let u = user("u1", Some("t1"));
    let mut filters: HashMap<String, Value> = HashMap::new();
    filters.insert(OWNER_FIELD.into(), Value::String("t1:victim".into()));
    let applied = principal_context::scope(Some(u), async {
        apply_owner_read_filter(&mut filters, "orders", true)
    })
    .await
    .unwrap();
    assert!(applied);
    // 组形态：$in 数组（单元素组 = 无映射的 v1 语义）。
    assert_eq!(
        filters.get(OWNER_FIELD).unwrap(),
        &serde_json::json!({"$in": ["t1:u1"]})
    );

    // 无 principal + 受保护表 = fail-closed。
    let mut filters: HashMap<String, Value> = HashMap::new();
    let err = apply_owner_read_filter(&mut filters, "orders", true).unwrap_err();
    assert!(matches!(err, pks_common::error::PksError::PermissionDenied(_)));
    set_rls_mode(RlsMode::Off);
}

/// UPDATE 归属偷渡剥离（B7）。
#[test]
fn update_strips_owner() {
    let mut updates: HashMap<String, Value> = HashMap::new();
    updates.insert("amount".into(), Value::Number(9.into()));
    updates.insert(OWNER_FIELD.into(), Value::String("t1:victim".into()));
    strip_owner_from_update(&mut updates);
    assert!(!updates.contains_key(OWNER_FIELD));
    assert!(updates.contains_key("amount"));
}

/// 表名前缀豁免判定。
#[test]
fn internal_table_detection() {
    assert!(is_internal_table("__audit_log"));
    assert!(is_internal_table("__pks_cdc"));
    assert!(!is_internal_table("orders"));
    assert!(!is_internal_table("_pks_owner_itself"));
