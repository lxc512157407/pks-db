//! ROUND-26 — 向量库 RBAC（src/storage/vector/rbac.rs）边界/不变量猎杀
//!
//! 重点：权限隔离一致性。check_permission 与 get_searchable_vectors/make_search_filter
//! 对「向量当前所属命名空间」的认知必须一致；assign_vector 重分配必须从旧命名空间清除向量，
//! 否则搜索过滤器会泄漏已移入受限命名空间的向量（权限泄漏）。

use pks_db::storage::vector::{Permission, Role, User, VectorId, VectorRbac};

fn limited_user(id: u64, ns: &str, perm: Permission) -> (User, Role) {
    let role_name = format!("role_{id}");
    let user = User {
        id,
        name: format!("u{id}"),
        roles: vec![role_name.clone()],
    };
    let role = Role {
        name: role_name,
        permissions: [(ns.to_string(), perm)].into_iter().collect(),
    };
    (user, role)
}

/// 重分配向量必须从旧命名空间移除——否则 get_searchable_vectors 经旧 ns 泄漏向量。
///
/// 复现：向量 v 先入 accessible（用户有 Search），再重分配到 restricted（用户无权限）。
/// check_permission 正确拒绝（用 vector_namespace 判 ns），但 get_searchable_vectors
/// 遍历 namespaces[accessible].vectors，若旧 ns 残留 v → 搜索结果泄漏 v。
#[test]
fn rbac_reassign_vector_must_remove_from_old_namespace() {
    let mut rbac = VectorRbac::new();
    rbac.create_namespace("accessible".into());
    rbac.create_namespace("restricted".into());
    let (user, role) = limited_user(1, "accessible", Permission::Search);
    rbac.create_role(role);
    rbac.create_user(user);

    let v: VectorId = 100;
    rbac.assign_vector(v, "accessible");
    // 重分配前：用户可搜索 v
    assert!(
        rbac.get_searchable_vectors(1).contains(&v),
        "v 在 accessible，用户应能搜索"
    );

    // 重分配到 restricted
    rbac.assign_vector(v, "restricted");

    // check_permission 应拒绝（v 现属 restricted，用户无权限）—— 用作对照
    assert!(
        !rbac.check_permission(1, v, Permission::Search),
        "v 已移至 restricted，check_permission 应拒绝"
    );
    // 揭示性断言：搜索集合不应再包含 v（旧 accessible 命名空间必须已清除 v）
    assert!(
        !rbac.get_searchable_vectors(1).contains(&v),
        "v 已从 accessible 移至 restricted，旧 ns 残留会令搜索泄漏 v（权限泄漏）"
    );
    // make_search_filter 同源，也必须排除 v
    let filter = rbac.make_search_filter(1);
    assert!(!filter(v), "search_filter 不应放行已移入 restricted 的向量");
}

/// 重分配后向量当前所属命名空间必须是新的（vector_namespace 视角）。
/// 间接验证：b 的 admin 能搜到 v；同时一个「仅 a 权限」用户搜不到 v（v 已不在 a）。
#[test]
fn rbac_reassigned_vector_moves_namespace_cleanly() {
    let mut rbac = VectorRbac::new();
    rbac.create_namespace("a".into());
    rbac.create_namespace("b".into());
    let v: VectorId = 7;
    rbac.assign_vector(v, "a");
    rbac.assign_vector(v, "b");

    // 仅 a 权限的用户：重分配后不应再搜到 v
    let (a_u, a_r) = limited_user(8, "a", Permission::Admin);
    rbac.create_role(a_r);
    rbac.create_user(a_u);
    assert!(
        !rbac.get_searchable_vectors(8).contains(&v),
        "v 已从 a 移至 b，仅 a 权限用户不应再搜到 v"
    );
    // b 的 admin 应能搜到 v
    let (b_u, b_r) = limited_user(9, "b", Permission::Admin);
    rbac.create_role(b_r);
    rbac.create_user(b_u);
    assert!(
        rbac.get_searchable_vectors(9).contains(&v),
        "b 的 admin 应能搜到 v"
    );
}

/// 未分配命名空间的向量 → check_permission 视为 _public（文档化设计）。
#[test]
fn rbac_unassigned_vector_defaults_to_public() {
    let mut rbac = VectorRbac::new();
    // 默认 viewer 角色有 _public 的 Search
    rbac.create_user(User {
        id: 2,
        name: "v".into(),
        roles: vec!["viewer".into()],
    });
    let unassigned: VectorId = 999;
    // 未调用 assign_vector → vector_namespace 无此向量 → 默认 _public
    assert!(
        rbac.check_permission(2, unassigned, Permission::Search),
        "未分配向量按 _public 处理（文档化设计），viewer 有 _public Search"
    );
    // 但 Read 应被拒（viewer 仅 Search）
    assert!(
        !rbac.check_permission(2, unassigned, Permission::Read),
        "viewer 仅 Search，Read 应被拒"
    );
}

/// assign_vector 到不存在的命名空间：静默无效（向量仍视为 _public）。
/// 记录当前行为（潜在风险：拼错的 ns 名 → 向量静默落入公开域）。
#[test]
fn rbac_assign_to_nonexistent_namespace_is_silent_noop() {
    let mut rbac = VectorRbac::new();
    let v: VectorId = 50;
    rbac.assign_vector(v, "typo_namespace_does_not_exist");
    // 向量未被登记 → 默认 _public
    rbac.create_user(User {
        id: 3,
        name: "v".into(),
        roles: vec!["viewer".into()],
    });
    let res = rbac.check_permission(3, v, Permission::Search);
    // 揭示性：拼错 ns 的向量被 viewer 视为可 Search（_public 默认）
    assert!(
        res,
        "assign 到不存在 ns 静默无效 → 向量落入 _public → viewer 可 Search（记录此风险行为）"
    );
}

/// Permission 判别值大小必须与权限高低一致（check_permission/as u8 比较依赖此不变量）。
#[test]
fn rbac_permission_discriminant_ordering_invariant() {
    // 用临时变量避免 `as u8 <` 被解析为泛型参数
    let (none, search, read, admin) = (
        Permission::None as u8,
        Permission::Search as u8,
        Permission::Read as u8,
        Permission::Admin as u8,
    );
    assert!(none < search, "None < Search");
    assert!(search < read, "Search < Read");
    assert!(read < admin, "Read < Admin");
}

/// 多角色 OR 语义：任一角色满足即放行；全不满足才拒。
#[test]
fn rbac_multiple_roles_or_semantics() {
    let mut rbac = VectorRbac::new();
    rbac.create_namespace("ns1".into());
    rbac.create_role(Role {
        name: "r_search".into(),
        permissions: [("ns1".to_string(), Permission::Search)]
            .into_iter()
            .collect(),
    });
    rbac.create_role(Role {
        name: "r_none".into(),
        permissions: [("ns1".to_string(), Permission::None)]
            .into_iter()
            .collect(),
    });
    rbac.create_user(User {
        id: 4,
        name: "u".into(),
        roles: vec!["r_none".into(), "r_search".into()],
    });
    let v: VectorId = 1;
    rbac.assign_vector(v, "ns1");
    // r_search 满足 → 放行 Search
    assert!(rbac.check_permission(4, v, Permission::Search));
    // 无角色给 Read → 拒
    assert!(!rbac.check_permission(4, v, Permission::Read));
}

/// 未知用户 / 未知角色名 → 拒绝（不 panic）。
#[test]
fn rbac_unknown_user_or_role_denies_without_panic() {
    let rbac = VectorRbac::new();
    assert!(
        !rbac.check_permission(9999, 1, Permission::Search),
        "未知用户应拒绝"
    );
    let searchable = rbac.get_searchable_vectors(9999);
    assert!(searchable.is_empty(), "未知用户可搜索集应为空");
}

/// 通配符 "*" 角色可访问所有命名空间（含默认 _admin）。
#[test]
fn rbac_wildcard_role_covers_all_namespaces() {
    let mut rbac = VectorRbac::new();
    rbac.create_role(Role {
        name: "global_search".into(),
        permissions: [("*".to_string(), Permission::Search)]
            .into_iter()
            .collect(),
    });
    rbac.create_user(User {
        id: 5,
        name: "g".into(),
        roles: vec!["global_search".into()],
    });
    // 在 _admin（默认存在）放一个向量
    rbac.assign_vector(42, "_admin");
    assert!(
        rbac.get_searchable_vectors(5).contains(&42),
        "通配符 Search 应覆盖 _admin 命名空间"
    );
    assert!(
        rbac.check_permission(5, 42, Permission::Search),
        "通配符角色应能 Search _admin 向量"
    );
}
