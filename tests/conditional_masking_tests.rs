//! plan38 S3 验证：条件脱敏——`ConditionalMask` 行级谓词求值。
//!
//! 验收攻击矩阵（plan38 §2.C）：
//! - 行级正确性：`salary > 100000` 的行 ssn 被脱敏，`<=` 的行不脱敏；
//! - 角色门优先：hr 角色对全部行可见 ssn（条件规则不越角色门——注意：
//!   条件规则独立于角色门存在时对 hr 也生效，本测验证叠加序）；
//! - 超管豁免不变；
//! - 谓词不命中/前提字段缺失 = 不脱敏；
//! - 三种动作：Remove / Mask / Partial。

use pks_db::auth::column_security::{
    ColumnSecurity, ColumnSecurityPolicy, ConditionalMask, MaskAction,
};
use pks_db::auth::{Principal, PrincipalKind};
use serde_json::json;
use std::collections::HashMap;

fn user(roles: &[&str]) -> Principal {
    Principal {
        id: "u1".into(),
        kind: PrincipalKind::User,
        tenant_id: None,
        roles: roles.iter().map(|s| s.to_string()).collect(),
        enabled: true,
    }
}

fn row(salary: i64, ssn: &str) -> HashMap<String, serde_json::Value> {
    HashMap::from([
        ("salary".to_string(), json!(salary)),
        ("ssn".to_string(), json!(ssn)),
        ("name".to_string(), json!("x")),
    ])
}

#[test]
fn high_salary_rows_get_masked_low_rows_visible() {
    let policy = ColumnSecurityPolicy::new().with_conditional(ConditionalMask {
        table: "employees".into(),
        column: "ssn".into(),
        when: HashMap::from([("salary".to_string(), json!({"$gt": 100000}))]),
        action: MaskAction::Mask,
    });
    let sec = ColumnSecurity::new(policy);
    let p = user(&["read_write"]);

    let mut high = row(150000, "123-45-6789");
    let removed = sec.filter_row(&mut high, "employees", &p);
    assert!(removed.is_empty(), "Mask 动作不移除列");
    assert_eq!(high.get("ssn"), Some(&json!("***")), "高薪行 ssn 应脱敏");

    let mut low = row(80000, "123-45-6789");
    sec.filter_row(&mut low, "employees", &p);
    assert_eq!(
        low.get("ssn"),
        Some(&json!("123-45-6789")),
        "低薪行不脱敏"
    );
}

#[test]
fn partial_mask_keeps_prefix() {
    let policy = ColumnSecurityPolicy::new().with_conditional(ConditionalMask {
        table: "employees".into(),
        column: "ssn".into(),
        when: HashMap::from([("salary".to_string(), json!({"$gte": 100000}))]),
        action: MaskAction::Partial(3),
    });
    let sec = ColumnSecurity::new(policy);
    let p = user(&["read_write"]);

    let mut r = row(100000, "123-45-6789");
    sec.filter_row(&mut r, "employees", &p);
    assert_eq!(r.get("ssn"), Some(&json!("123********")), "保留前 3 位");
}

#[test]
fn remove_action_drops_column_and_audits() {
    let policy = ColumnSecurityPolicy::new().with_conditional(ConditionalMask {
        table: "employees".into(),
        column: "ssn".into(),
        when: HashMap::from([("salary".to_string(), json!({"$lt": 50000}))]),
        action: MaskAction::Remove,
    });
    let sec = ColumnSecurity::new(policy);
    let p = user(&["read_write"]);

    let mut r = row(40000, "123-45-6789");
    let removed = sec.filter_row(&mut r, "employees", &p);
    assert_eq!(removed, vec!["ssn".to_string()], "Remove 记入移除审计");
    assert!(!r.contains_key("ssn"));
}

#[test]
fn role_gate_takes_precedence_over_conditional() {
    // ssn 角色门 = 仅 hr；条件规则 Mask 高薪行。hr 对可见行仍按条件脱敏，
    // 非 hr 全移除（角色门先拦）。
    let policy = ColumnSecurityPolicy::new()
        .allow_role("employees", "ssn", "hr")
        .with_conditional(ConditionalMask {
            table: "employees".into(),
            column: "ssn".into(),
            when: HashMap::from([("salary".to_string(), json!({"$gt": 100000}))]),
            action: MaskAction::Mask,
        });
    let sec = ColumnSecurity::new(policy);

    // 非 hr：角色门移除（无论薪资）。
    let mut r = row(150000, "123");
    let removed = sec.filter_row(&mut r, "employees", &user(&["read_write"]));
    assert!(removed.contains(&"ssn".to_string()), "角色门优先移除");

    // hr + 高薪：角色门放行 → 条件脱敏生效。
    let mut r = row(150000, "123");
    sec.filter_row(&mut r, "employees", &user(&["hr"]));
    assert_eq!(r.get("ssn"), Some(&json!("***")));

    // hr + 低薪：两道门都放行。
    let mut r = row(80000, "123");
    sec.filter_row(&mut r, "employees", &user(&["hr"]));
    assert_eq!(r.get("ssn"), Some(&json!("123")));
}

#[test]
fn super_admin_exempts_from_conditional() {
    let policy = ColumnSecurityPolicy::new().with_conditional(ConditionalMask {
        table: "employees".into(),
        column: "ssn".into(),
        when: HashMap::new(), // 空 when = 恒命中
        action: MaskAction::Mask,
    });
    let sec = ColumnSecurity::new(policy);
    let mut r = row(1, "123-45-6789");
    let removed = sec.filter_row(&mut r, "employees", &Principal::super_admin("root"));
    assert!(removed.is_empty());
    assert_eq!(r.get("ssn"), Some(&json!("123-45-6789")), "超管豁免");
}

#[test]
fn missing_predicate_field_means_no_mask() {
    // 行缺 salary 字段（前提不成立）→ 不脱敏（fail-open on predicate）。
    let policy = ColumnSecurityPolicy::new().with_conditional(ConditionalMask {
        table: "employees".into(),
        column: "ssn".into(),
        when: HashMap::from([("salary".to_string(), json!({"$gt": 0}))]),
        action: MaskAction::Mask,
    });
    let sec = ColumnSecurity::new(policy);
    let mut r = HashMap::from([
        ("ssn".to_string(), json!("123")),
        ("name".to_string(), json!("x")),
    ]);
    sec.filter_row(&mut r, "employees", &user(&["read_write"]));
    assert_eq!(r.get("ssn"), Some(&json!("123")));
}

#[test]
fn composite_predicates_are_anded() {
    // salary > 90000 AND name = "vip" 才脱敏。
    let policy = ColumnSecurityPolicy::new().with_conditional(ConditionalMask {
        table: "employees".into(),
        column: "ssn".into(),
        when: HashMap::from([
            ("salary".to_string(), json!({"$gt": 90000})),
            ("name".to_string(), json!("vip")),
        ]),
        action: MaskAction::Mask,
    });
    let sec = ColumnSecurity::new(policy);
    let p = user(&["read_write"]);

    let mut hit = HashMap::from([
        ("salary".to_string(), json!(95000)),
        ("name".to_string(), json!("vip")),
        ("ssn".to_string(), json!("123")),
    ]);
    sec.filter_row(&mut hit, "employees", &p);
    assert_eq!(hit.get("ssn"), Some(&json!("***")), "两条件全中 → 脱敏");

    let mut miss = HashMap::from([
        ("salary".to_string(), json!(95000)),
        ("name".to_string(), json!("普通")),
        ("ssn".to_string(), json!("123")),
    ]);
    sec.filter_row(&mut miss, "employees", &p);
    assert_eq!(miss.get("ssn"), Some(&json!("123")), "name 不中 → 不脱敏");
}
