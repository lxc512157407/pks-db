//! plan38 S2 端到端验证：identity EAV 委派——`__pks_identity_attrs` +
//! validity 时间窗。
//!
//! 验收（plan38 §2.B）：
//! - link 带 `validity_end=过去` → 组判定回到单元素（委派到期即失效）；
//! - `validity_start=未来` 同理（未生效）；
//! - 无属性行 = 永久有效（现状语义回归锚，零迁移）；
//! - 属性写穿系统表 + 重启（重载）后语义保持；
//! - 非超管 DML 拒绝；保留键值格式校验。

mod common;

use common::TestDbBuilder;
use pks_db::auth::identity_group::IdentityGroupRegistry;
use pks_db::auth::owner_stamp::set_rls_mode;
use pks_db::auth::{Principal, PrincipalKind, RlsMode, principal_context};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

struct ModeGuard;
impl Drop for ModeGuard {
    fn drop(&mut self) {
        set_rls_mode(RlsMode::Off);
    }
}

fn owner_mode() -> ModeGuard {
    set_rls_mode(RlsMode::Owner);
    ModeGuard
}

fn agent(id: &str) -> Principal {
    Principal {
        id: id.into(),
        kind: PrincipalKind::Agent,
        tenant_id: Some("t1".into()),
        roles: vec![pks_db::auth::rbac::BUILTIN_READ_WRITE.to_string()],
        enabled: true,
    }
}

fn admin<T>(f: impl FnOnce() -> T) -> T {
    principal_context::scope_with_auth_sync(Some(Principal::super_admin("root")), None, f)
}

fn insert_row(db: &pks_db::engine::PksDb, table: &str, id: i64, name: &str, p: Principal) {
    let req = DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.into(),
        data: json!({"id": id, "name": name, "age": 20, "email": "x@x.com"}),
        ..Default::default()
    };
    principal_context::scope_with_auth_sync(Some(p), None, || {
        db.execute(&req).expect("insert ok");
    });
}

fn select_count(db: &pks_db::engine::PksDb, table: &str, p: Principal) -> u64 {
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: table.into(),
        ..Default::default()
    };
    principal_context::scope_with_auth_sync(Some(p), None, || db.execute(&req))
        .expect("select ok")
        .total
        .unwrap_or(0)
}

/// 到期委派：validity_end 已过 → agent 的 link 失效，组回到单元素
/// （读不到 user 的行、user 也读不到 agent 的行）。
#[test]
fn expired_delegation_shrinks_group_to_singleton() {
    let handle = TestDbBuilder::new().with_users_table().build();
    let _g = owner_mode();
    let table = handle.first_table().to_string();
    let db = &handle.db;

    admin(|| db.link_identity("agent-1", "xiaowang").expect("link"));
    insert_row(db, &table, 1, "from-user", agent("xiaowang"));
    insert_row(db, &table, 2, "from-agent", agent("agent-1"));

    // 窗口内：互通（2 行）。
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    admin(|| {
        db.set_identity_attr("agent-1", "validity_end", &(now + 3600).to_string())
            .expect("set end");
    });
    assert_eq!(select_count(db, &table, agent("agent-1")), 2, "窗口内组互通");

    // 到期（end = 过去）：双方各只见自己的 1 行。
    admin(|| {
        db.set_identity_attr("agent-1", "validity_end", &(now - 1).to_string())
            .expect("set past end");
    });
    assert_eq!(
        select_count(db, &table, agent("agent-1")),
        1,
        "到期委派：agent 只见自己"
    );
    assert_eq!(
        select_count(db, &table, agent("xiaowang")),
        1,
        "到期委派：user 只见自己"
    );
}

/// 未生效委派：validity_start 在未来 → link 同样不参与判定。
#[test]
fn future_validity_start_defers_delegation() {
    let handle = TestDbBuilder::new().with_users_table().build();
    let _g = owner_mode();
    let table = handle.first_table().to_string();
    let db = &handle.db;

    admin(|| db.link_identity("agent-2", "xiaowang").expect("link"));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    admin(|| {
        db.set_identity_attr("agent-2", "validity_start", &(now + 3600).to_string())
            .expect("set start");
    });
    insert_row(db, &table, 1, "u", agent("xiaowang"));

    assert_eq!(
        select_count(db, &table, agent("agent-2")),
        0,
        "未生效委派：agent 读不到 user 行（自己也还没写行）"
    );
}

/// 无属性 = 永久有效（现状语义回归锚）+ 清除属性回到永久。
#[test]
fn no_attrs_means_permanent_and_clear_restores() {
    let handle = TestDbBuilder::new().with_users_table().build();
    let _g = owner_mode();
    let table = handle.first_table().to_string();
    let db = &handle.db;

    admin(|| db.link_identity("agent-3", "xiaowang").expect("link"));
    insert_row(db, &table, 1, "u", agent("xiaowang"));

    // 无属性：互通（v1 语义）。
    assert_eq!(select_count(db, &table, agent("agent-3")), 1);

    // 加过期属性 → 失效；清除属性 → 恢复互通。
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    admin(|| {
        db.set_identity_attr("agent-3", "validity_end", &(now - 1).to_string())
            .expect("set");
    });
    assert_eq!(select_count(db, &table, agent("agent-3")), 0, "过期后失效");

    admin(|| {
        db.clear_identity_attr("agent-3", "validity_end").expect("clear");
    });
    assert_eq!(
        select_count(db, &table, agent("agent-3")),
        1,
        "清除属性 = 回到永久有效"
    );
}

/// 属性写穿系统表：新注册表从 storage 重载后窗口语义保持（重启语义）。
#[test]
fn attrs_persist_and_reload() {
    let handle = TestDbBuilder::new().with_users_table().build();
    let db = &handle.db;

    admin(|| db.link_identity("agent-4", "xiaowang").expect("link"));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    admin(|| {
        db.set_identity_attr("agent-4", "validity_end", &(now - 1).to_string())
            .expect("set");
    });

    // 新注册表（模拟重启）从表重载。
    let reg2 = IdentityGroupRegistry::new();
    reg2.load_from_storage(db.storage().as_ref()).expect("links");
    reg2.load_attrs_from_storage(db.storage().as_ref())
        .expect("attrs");
    let a = agent("agent-4");
    let now2 = now;
    assert!(
        !reg2.link_active_at("agent-4", now2),
        "重载后过期窗口语义保持"
    );
    assert_eq!(reg2.attr_of("agent-4", "validity_end").as_deref(), Some((now - 1).to_string().as_str()));
}

/// 非超管 DML 拒绝 + 保留键格式校验。
#[test]
fn dml_permissions_and_validation() {
    let handle = TestDbBuilder::new().with_users_table().build();
    let db = &handle.db;
    admin(|| db.link_identity("agent-5", "xiaowang").expect("link"));

    // 非超管（普通 agent）设置属性 → PermissionDenied。
    let denied = principal_context::scope_with_auth_sync(Some(agent("agent-5")), None, || {
        db.set_identity_attr("agent-5", "validity_end", "9999999999")
    });
    assert!(denied.is_err(), "非超管不得管理委派窗口");

    // 超管但值非数字 → ValidationError。
    let bad = admin(|| {
        db.set_identity_attr("agent-5", "validity_end", "not-a-timestamp")
    });
    assert!(bad.is_err(), "保留键值必须为 Unix 秒");
}
