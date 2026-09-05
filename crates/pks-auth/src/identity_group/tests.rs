//! identity_group 单元测试（自 identity_group.rs 内嵌 mod tests 平移，第二十五拆）。

use super::*;

fn user(id: &str, tenant: Option<&str>) -> Principal {
    Principal {
        id: id.into(),
        kind: crate::PrincipalKind::Agent,
        tenant_id: tenant.map(Into::into),
        roles: vec![],
        enabled: true,
    }
}

/// 无映射 → 单元素组（v1 语义回归锚）。
#[test]
fn unlinked_principal_is_singleton() {
    let reg = IdentityGroupRegistry::new();
    assert_eq!(
        reg.owners_of(&user("agent-1", Some("t1"))),
        vec!["t1:agent-1"]
    );
}

/// 有映射 → [user, ...]（用户身份首位），无兄弟 agent 时 = [user, self]。
#[test]
fn linked_agent_group_contains_user_and_self() {
    let reg = IdentityGroupRegistry::new();
    reg.link("agent-1", "xiaowang");
    assert_eq!(
        reg.owners_of(&user("agent-1", Some("t1"))),
        vec!["t1:xiaowang", "t1:agent-1"]
    );
}

/// **等价类核心**：同 user 的兄弟 agent 互相在组内（agent-2 能读
/// agent-1 写的行——都是同一身份的数据）；用户本人的组含全部 agent
/// （小王能读 agent-1/agent-2 写的行）。集成语义的单元锚。
/// （成员来自 HashSet，顺序不定——断言集合相等而非序列相等。）
#[test]
fn full_equivalence_class_agents_and_user() {
    let reg = IdentityGroupRegistry::new();
    reg.link("agent-1", "xiaowang");
    reg.link("agent-2", "xiaowang");

    let mut g1 = reg.owners_of(&user("agent-2", Some("t1")));
    g1.sort();
    assert_eq!(g1, vec!["t1:agent-1", "t1:agent-2", "t1:xiaowang"]);
    // 小王（用户身份）的组 = 同一等价类。
    let mut g2 = reg.owners_of(&user("xiaowang", Some("t1")));
    g2.sort();
    assert_eq!(g2, vec!["t1:agent-1", "t1:agent-2", "t1:xiaowang"]);
}

/// 用户无挂载 agent 时 → 单元素组（有映射的用户身份不额外扩展）。
#[test]
fn user_without_agents_is_singleton() {
    let reg = IdentityGroupRegistry::new();
    reg.link("agent-1", "xiaowang");
    // 未挂任何 agent 的 bob 仍单元素；xiaowang 若 unlink 全部 agent 后同理。
    assert_eq!(reg.owners_of(&user("bob", Some("t1"))), vec!["t1:bob"]);
    reg.unlink("agent-1");
    assert_eq!(
        reg.owners_of(&user("xiaowang", Some("t1"))),
        vec!["t1:xiaowang"]
    );
}

/// 环防御：user→user 的链式映射不递归解析（一层即止）。
#[test]
fn chained_links_do_not_recurse() {
    let reg = IdentityGroupRegistry::new();
    reg.link("a", "b");
    reg.link("b", "c");
    // b 的组 = [c, b]，不继续解析 c 的映射。
    assert_eq!(reg.owners_of(&user("b", Some("t1"))), vec!["t1:c", "t1:b"]);
}

/// 自映射（agent link 到自己）→ 退化为单元素组。
#[test]
fn self_link_degrades_to_singleton() {
    let reg = IdentityGroupRegistry::new();
    reg.link("agent-1", "agent-1");
    assert_eq!(
        reg.owners_of(&user("agent-1", Some("t1"))),
        vec!["t1:agent-1"]
    );
}

/// 解除映射回滚到单元素组。
#[test]
fn unlink_reverts_to_singleton() {
    let reg = IdentityGroupRegistry::new();
    reg.link("agent-1", "xiaowang");
    reg.unlink("agent-1");
    assert_eq!(
        reg.owners_of(&user("agent-1", Some("t1"))),
        vec!["t1:agent-1"]
    );
    assert_eq!(reg.linked_user("agent-1"), None);
}

/// 跨租户：agent 与 user 的 owner 值同 tenant 前缀（组不跨租户混合）。
#[test]
fn group_is_tenant_scoped() {
    let reg = IdentityGroupRegistry::new();
    reg.link("agent-1", "xiaowang");
    // 同一映射下，无租户主体（超管式）的组也用 "_" 前缀，不与 t1 混。
    assert_eq!(
        reg.owners_of(&user("agent-1", None)),
        vec!["_:xiaowang", "_:agent-1"]
    );
}
