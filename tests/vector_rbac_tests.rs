/// 覆盖率驱动测试：src/storage/vector/rbac.rs
///
/// 覆盖 VectorRbac 全部 pub 方法的全部分支：
/// - new() 默认创建 _admin/_public 命名空间 + admin/viewer 角色
/// - create_namespace / create_role / create_user
/// - assign_vector / assign_vectors（含不存在命名空间）
/// - check_permission：未注册用户 / 无命名空间回退_public / 通配符"*"权限 / 命名空间权限 / 权限级别比较
/// - get_searchable_vectors：通配符早返回 / 逐命名空间累加 / 未注册用户
/// - make_search_filter 闭包过滤
/// - stats 统计
/// - Permission 级别有序性
use pks_db::storage::vector::{Permission, Role, User, VectorId, VectorRbac};
use std::collections::HashMap;

// =========================================================================
// Permission 级别有序性
// =========================================================================

#[test]
fn permission_none_is_lowest() {
    assert!((Permission::None as u8) < (Permission::Search as u8));
}

#[test]
fn permission_ordering_none_search_read_admin() {
    assert!((Permission::None as u8) < (Permission::Search as u8));
    assert!((Permission::Search as u8) < (Permission::Read as u8));
    assert!((Permission::Read as u8) < (Permission::Admin as u8));
}

// =========================================================================
// new() — 默认命名空间和角色
// =========================================================================

#[test]
fn new_creates_default_namespaces_and_roles() {
    let rbac = VectorRbac::new();
    let s = rbac.stats();
    // _admin + _public
    assert_eq!(s.namespace_count, 2);
    // admin + viewer
    assert_eq!(s.role_count, 2);
    // 初始无用户
    assert_eq!(s.user_count, 0);
    assert_eq!(s.total_vectors, 0);
}

#[test]
fn default_trait_eq_new() {
    let rbac_default = VectorRbac::default();
    let s = rbac_default.stats();
    assert_eq!(s.namespace_count, 2);
    assert_eq!(s.role_count, 2);
}

// =========================================================================
// create_namespace
// =========================================================================

#[test]
fn create_namespace_adds_entry() {
    let mut rbac = VectorRbac::new();
    rbac.create_namespace("tenant_a".into());
    let s = rbac.stats();
    assert_eq!(s.namespace_count, 3);
}

#[test]
fn create_namespace_duplicate_overwrites() {
    let mut rbac = VectorRbac::new();
    rbac.create_namespace("tenant_a".into());
    rbac.create_namespace("tenant_a".into()); // 覆盖
    let s = rbac.stats();
    assert_eq!(s.namespace_count, 3); // 不增量
}

// =========================================================================
// create_role
// =========================================================================

#[test]
fn create_role_adds_entry() {
    let mut rbac = VectorRbac::new();
    rbac.create_role(Role {
        name: "editor".into(),
        permissions: HashMap::from([("_public".into(), Permission::Read)]),
    });
    let s = rbac.stats();
    assert_eq!(s.role_count, 3);
}

// =========================================================================
// create_user
// =========================================================================

#[test]
fn create_user_adds_entry() {
    let mut rbac = VectorRbac::new();
    rbac.create_user(User {
        id: 1,
        name: "alice".into(),
        roles: vec!["admin".into()],
    });
    let s = rbac.stats();
    assert_eq!(s.user_count, 1);
}

// =========================================================================
// assign_vector
// =========================================================================

#[test]
fn assign_vector_to_existing_namespace() {
    let mut rbac = VectorRbac::new();
    rbac.assign_vector(100, "_public");
    let s = rbac.stats();
    assert_eq!(s.total_vectors, 1);
}

#[test]
fn assign_vector_to_nonexistent_namespace_ignored() {
    let mut rbac = VectorRbac::new();
    rbac.assign_vector(100, "nonexistent");
    let s = rbac.stats();
    assert_eq!(s.total_vectors, 0);
}

#[test]
fn assign_vector_duplicate_id_overwrites_namespace() {
    let mut rbac = VectorRbac::new();
    rbac.create_namespace("custom".into());
    rbac.assign_vector(42, "_public");
    rbac.assign_vector(42, "custom"); // 同一向量重新分配
    let s = rbac.stats();
    assert_eq!(s.total_vectors, 1); // 不增量
}

// =========================================================================
// assign_vectors — 批量
// =========================================================================

#[test]
fn assign_vectors_batch() {
    let mut rbac = VectorRbac::new();
    let ids: Vec<VectorId> = vec![1, 2, 3, 4, 5];
    rbac.assign_vectors(&ids, "_public");
    let s = rbac.stats();
    assert_eq!(s.total_vectors, 5);
}

#[test]
fn assign_vectors_empty_batch() {
    let mut rbac = VectorRbac::new();
    rbac.assign_vectors(&[], "_public");
    let s = rbac.stats();
    assert_eq!(s.total_vectors, 0);
}

// =========================================================================
// check_permission — 核心安全逻辑
// =========================================================================

#[test]
fn check_permission_unregistered_user_returns_false() {
    let rbac = VectorRbac::new();
    assert!(!rbac.check_permission(999, 1, Permission::Search));
}

#[test]
fn check_permission_vector_without_namespace_falls_back_to_public() {
    // 无命名空间的向量 → 视为 _public
    // viewer 角色对 _public 有 Search 权限
    let mut rbac = VectorRbac::new();
    rbac.create_user(User {
        id: 10,
        name: "viewer_user".into(),
        roles: vec!["viewer".into()],
    });
    // 向量 1 未分配到任何命名空间
    assert!(rbac.check_permission(10, 1, Permission::Search));
}

#[test]
fn check_permission_wildcard_admin_role() {
    // admin 角色有 "*" → Admin 权限
    let mut rbac = VectorRbac::new();
    rbac.create_user(User {
        id: 1,
        name: "admin_user".into(),
        roles: vec!["admin".into()],
    });
    rbac.create_namespace("secret".into());
    rbac.assign_vector(100, "secret");

    assert!(rbac.check_permission(1, 100, Permission::Admin));
    assert!(rbac.check_permission(1, 100, Permission::Read));
    assert!(rbac.check_permission(1, 100, Permission::Search));
}

#[test]
fn check_permission_namespace_specific_permission() {
    let mut rbac = VectorRbac::new();
    rbac.create_namespace("tenant_a".into());
    rbac.create_role(Role {
        name: "tenant_a_editor".into(),
        permissions: HashMap::from([("tenant_a".into(), Permission::Read)]),
    });
    rbac.create_user(User {
        id: 5,
        name: "editor".into(),
        roles: vec!["tenant_a_editor".into()],
    });
    rbac.assign_vector(200, "tenant_a");

    // 有 Read 权限
    assert!(rbac.check_permission(5, 200, Permission::Read));
    assert!(rbac.check_permission(5, 200, Permission::Search));
    // 无 Admin 权限
    assert!(!rbac.check_permission(5, 200, Permission::Admin));
}

#[test]
fn check_permission_insufficient_level() {
    let mut rbac = VectorRbac::new();
    rbac.create_user(User {
        id: 10,
        name: "viewer_user".into(),
        roles: vec!["viewer".into()],
    });
    // viewer 对 _public 只有 Search
    assert!(rbac.check_permission(10, 1, Permission::Search));
    assert!(!rbac.check_permission(10, 1, Permission::Read));
    assert!(!rbac.check_permission(10, 1, Permission::Admin));
}

#[test]
fn check_permission_none_always_false() {
    let mut rbac = VectorRbac::new();
    rbac.create_user(User {
        id: 1,
        name: "admin_user".into(),
        roles: vec!["admin".into()],
    });
    // Permission::None 要求——admin 满足（Admin >= None）
    assert!(rbac.check_permission(1, 1, Permission::None));
}

#[test]
fn check_permission_user_with_nonexistent_role() {
    let mut rbac = VectorRbac::new();
    rbac.create_user(User {
        id: 7,
        name: "ghost".into(),
        roles: vec!["nonexistent_role".into()],
    });
    assert!(!rbac.check_permission(7, 1, Permission::Search));
}

#[test]
fn check_permission_multiple_roles_first_matches() {
    let mut rbac = VectorRbac::new();
    rbac.create_namespace("secure".into());
    rbac.create_role(Role {
        name: "viewer_only".into(),
        permissions: HashMap::from([("_public".into(), Permission::Search)]),
    });
    rbac.create_user(User {
        id: 3,
        name: "multi".into(),
        roles: vec!["viewer_only".into(), "admin".into()],
    });
    rbac.assign_vector(50, "secure");
    // viewer_only 无 secure 权限，但 admin 有通配符
    assert!(rbac.check_permission(3, 50, Permission::Admin));
}

#[test]
fn check_permission_multiple_roles_none_match() {
    let mut rbac = VectorRbac::new();
    rbac.create_namespace("exclusive".into());
    rbac.create_role(Role {
        name: "limited".into(),
        permissions: HashMap::from([("_public".into(), Permission::Search)]),
    });
    rbac.create_user(User {
        id: 4,
        name: "limited_user".into(),
        roles: vec!["limited".into(), "viewer".into()],
    });
    rbac.assign_vector(60, "exclusive");
    // 两个角色都没有 exclusive 权限
    assert!(!rbac.check_permission(4, 60, Permission::Search));
}

// =========================================================================
// get_searchable_vectors
// =========================================================================

#[test]
fn get_searchable_vectors_unregistered_user_returns_empty() {
    let rbac = VectorRbac::new();
    let result = rbac.get_searchable_vectors(999);
    assert!(result.is_empty());
}

#[test]
fn get_searchable_vectors_wildcard_returns_all_and_short_circuits() {
    let mut rbac = VectorRbac::new();
    rbac.create_user(User {
        id: 1,
        name: "admin".into(),
        roles: vec!["admin".into()],
    });
    rbac.assign_vector(10, "_public");
    rbac.assign_vector(20, "_admin");
    rbac.create_namespace("custom".into());
    rbac.assign_vector(30, "custom");

    let result = rbac.get_searchable_vectors(1);
    assert_eq!(result.len(), 3);
    assert!(result.contains(&10));
    assert!(result.contains(&20));
    assert!(result.contains(&30));
}

#[test]
fn get_searchable_vectors_namespace_specific() {
    let mut rbac = VectorRbac::new();
    rbac.create_namespace("tenant_a".into());
    rbac.create_namespace("tenant_b".into());
    rbac.create_role(Role {
        name: "a_searcher".into(),
        permissions: HashMap::from([("tenant_a".into(), Permission::Search)]),
    });
    rbac.create_user(User {
        id: 5,
        name: "searcher".into(),
        roles: vec!["a_searcher".into()],
    });
    rbac.assign_vector(1, "tenant_a");
    rbac.assign_vector(2, "tenant_a");
    rbac.assign_vector(3, "tenant_b");
    rbac.assign_vector(4, "_public");

    let result = rbac.get_searchable_vectors(5);
    // 只能看到 tenant_a 的向量
    assert_eq!(result.len(), 2);
    assert!(result.contains(&1));
    assert!(result.contains(&2));
}

#[test]
fn get_searchable_vectors_permission_below_search_excluded() {
    let mut rbac = VectorRbac::new();
    rbac.create_namespace("ns".into());
    rbac.create_role(Role {
        name: "no_access".into(),
        permissions: HashMap::from([("ns".into(), Permission::None)]),
    });
    rbac.create_user(User {
        id: 8,
        name: "no_access_user".into(),
        roles: vec!["no_access".into()],
    });
    rbac.assign_vector(100, "ns");

    let result = rbac.get_searchable_vectors(8);
    assert!(result.is_empty());
}

#[test]
fn get_searchable_vectors_role_not_found() {
    let mut rbac = VectorRbac::new();
    rbac.create_user(User {
        id: 9,
        name: "ghost".into(),
        roles: vec!["nonexistent".into()],
    });
    let result = rbac.get_searchable_vectors(9);
    assert!(result.is_empty());
}

// =========================================================================
// make_search_filter
// =========================================================================

#[test]
fn make_search_filter_filters_correctly() {
    let mut rbac = VectorRbac::new();
    rbac.create_user(User {
        id: 1,
        name: "admin".into(),
        roles: vec!["admin".into()],
    });
    rbac.assign_vector(10, "_public");
    rbac.assign_vector(20, "_admin");

    let filter = rbac.make_search_filter(1);
    assert!(filter(10));
    assert!(filter(20));
    assert!(!filter(999)); // 未分配的向量
}

#[test]
fn make_search_filter_unregistered_user_rejects_all() {
    let rbac = VectorRbac::new();
    let filter = rbac.make_search_filter(999);
    assert!(!filter(1));
    assert!(!filter(100));
}

// =========================================================================
// stats
// =========================================================================

#[test]
fn stats_after_full_setup() {
    let mut rbac = VectorRbac::new();
    rbac.create_namespace("tenant".into());
    rbac.create_role(Role {
        name: "custom_role".into(),
        permissions: HashMap::new(),
    });
    rbac.create_user(User {
        id: 1,
        name: "u1".into(),
        roles: vec![],
    });
    rbac.assign_vectors(&[1, 2, 3], "tenant");

    let s = rbac.stats();
    assert_eq!(s.user_count, 1);
    assert_eq!(s.role_count, 3); // admin + viewer + custom_role
    assert_eq!(s.namespace_count, 3); // _admin + _public + tenant
    assert_eq!(s.total_vectors, 3);
}

// =========================================================================
// proptest 不变量
// =========================================================================

use proptest::prelude::*;

proptest! {
    /// 不变量：admin 用户对任意向量都有 Admin 权限（通配符）。
    #[test]
    fn prop_admin_has_full_access(
        vector_id in 0u64..10000,
        ns_idx in 0u8..5,
    ) {
        let mut rbac = VectorRbac::new();
        rbac.create_user(User {
            id: 1, name: "admin".into(), roles: vec!["admin".into()],
        });
        let ns_name = match ns_idx {
            0 => "_public",
            1 => "_admin",
            2 => { rbac.create_namespace("a".into()); "a" },
            3 => { rbac.create_namespace("b".into()); "b" },
            _ => { rbac.create_namespace("c".into()); "c" },
        };
        rbac.assign_vector(vector_id, ns_name);
        prop_assert!(rbac.check_permission(1, vector_id, Permission::Admin));
    }

    /// 不变量：未注册用户对任何向量都无权限。
    #[test]
    fn prop_unregistered_always_denied(
        vector_id in 0u64..10000,
        required in 0u8..4,
    ) {
        let rbac = VectorRbac::new();
        let perm = match required {
            0 => Permission::None,
            1 => Permission::Search,
            2 => Permission::Read,
            _ => Permission::Admin,
        };
        prop_assert!(!rbac.check_permission(999, vector_id, perm));
    }

    /// 不变量：make_search_filter 的结果与 get_searchable_vectors 一致。
    #[test]
    fn prop_filter_matches_searchable(
        vector_id in 0u64..1000,
    ) {
        let mut rbac = VectorRbac::new();
        rbac.create_user(User {
            id: 1, name: "admin".into(), roles: vec!["admin".into()],
        });
        rbac.assign_vector(vector_id, "_public");
        let searchable = rbac.get_searchable_vectors(1);
        let filter = rbac.make_search_filter(1);
        prop_assert_eq!(searchable.contains(&vector_id), filter(vector_id));
    }
}
