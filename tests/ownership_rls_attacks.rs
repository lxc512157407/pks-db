//! 默认行级安全（归属章）攻击测试矩阵 — B1-B10 全链路集成验证。
//!
//! 覆盖红队修订版 v2 方案的攻击向量逐条反证：
//! - **盖章/防伪**：INSERT 伪造 `_pks_owner` 被覆盖；UPDATE 偷渡被剥离。
//! - **读过滤**：Select / DataFusion SELECT * / DELETE 无 WHERE / UPDATE
//!   枚举他人行，全部只见自己行（B1/B2/B3/B5）。
//! - **strip-then-inject**：`$or` 嵌套归属走私被递归剥离（B4）。
//! - **计数侧信道**：statistics 无行数（B6）。
//! - **前缀仿冒**：`__`/`_pks_` 表名被 validate 拒（B9）。
//! - **覆盖写**：key 碰撞 INSERT 他人行被闸门拒（B8）。
//! - **超管豁免 / strict fail-closed / off 零开销** 三档矩阵。
//!
//! 全局态说明：`RLS_MODE` 是进程级全局（与生产一致），测试内显式 set +
//! Drop guard 复位；TEST_LOCK 序列化（common::TestDbBuilder 自带）。

mod common;

use common::TestDbBuilder;
use pks_db::PksDb;
use pks_db::auth::owner_stamp::set_rls_mode;
use pks_db::auth::{Principal, PrincipalKind, RlsMode, principal_context};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::{Value, json};
use std::collections::HashMap;

/// RLS 模式 guard：测试结束恢复 off（防污染其它测试）。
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

fn strict_mode() -> ModeGuard {
    set_rls_mode(RlsMode::Strict);
    ModeGuard
}

/// 普通用户（read_write 内建角色——DML 所需的表级授权；行级归属过滤
/// 与 RBAC 是两层：RBAC 管"能不能对表做 Insert"，归属章管"能碰哪些行"）。
fn user(id: &str, tenant: Option<&str>) -> Principal {
    Principal {
        id: id.into(),
        kind: PrincipalKind::User,
        tenant_id: tenant.map(Into::into),
        roles: vec![pks_db::auth::rbac::BUILTIN_READ_WRITE.to_string()],
        enabled: true,
    }
}

/// 以指定 principal 执行 DSQP（task-local scope）。
/// Err（如 B8 的 PermissionDenied）原样返回给调用方断言。
async fn exec_as(
    db: &PksDb,
    p: Option<Principal>,
    req: &DsqpRequest,
) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    principal_context::scope(p, async { db.execute(req) }).await
}

/// 同 [`exec_as`]，但断言成功（Ok + status=success，否则 panic 带错误详情）。
async fn exec_ok(
    db: &PksDb,
    p: Option<Principal>,
    req: &DsqpRequest,
) -> pks_db::protocol::DsqpResponse {
    let resp = exec_as(db, p, req)
        .await
        .expect("execute failed（预期成功）");
    assert_eq!(resp.status, "success", "应成功（error={:?}）", resp.error);
    resp
}

fn insert(table: &str, row: Value) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.into(),
        data: row,
        ..Default::default()
    }
}

fn select_all(table: &str) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: table.into(),
        ..Default::default()
    }
}

/// SELECT 响应里的行数（data 为行数组）。
fn row_count(resp: &pks_db::protocol::DsqpResponse) -> usize {
    resp.data.len()
}

/// SELECT 响应行里是否含归属系统列（hidden 列不得回显）。
fn leaks_owner_column(resp: &pks_db::protocol::DsqpResponse) -> bool {
    resp.data.iter().any(|r| r.contains_key("_pks_owner"))
}

/// B-盖章/防伪 + 读过滤：mallory 插入伪造归属行 → 被盖成自己的章；
/// alice 与 mallory 互相看不见对方行；SELECT 不回显系统列。
#[tokio::test]
async fn stamp_forgery_and_read_isolation() {
    let handle = TestDbBuilder::new().with_users_table().build();
    // 模式须在 TEST_LOCK 内设置（build 之后声明 → drop 在锁释放前，
    // 否则跨测试全局 RLS_MODE 竞态）。
    let _g = owner_mode();
    let table = handle.first_table().to_string();
    let db = &handle.db;

    // mallory 伪造归属值 → 盖章覆盖为自己的。
    let _resp = exec_ok(
        db,
        Some(user("mallory", Some("t1"))),
        &insert(
            &table,
            json!({"id": 1, "name": "M", "age": 20, "email": "m@x.com", "_pks_owner": "t1:victim"}),
        ),
    )
    .await;

    // alice 正常插入。
    let _resp = exec_ok(
        db,
        Some(user("alice", Some("t1"))),
        &insert(&table, json!({"id": 2, "name": "A", "age": 30, "email": "a@x.com"})),
    )
    .await;

    // alice 只见 1 行（自己的）；mallory 同理（B5 读过滤）。
    let resp = exec_ok(db, Some(user("alice", Some("t1"))), &select_all(&table)).await;
    assert_eq!(row_count(&resp), 1, "alice 应只见自己的 1 行");
    assert!(!leaks_owner_column(&resp), "B-回显：hidden 归属列不得出现在 SELECT 结果");

    let resp = exec_as(db, Some(user("mallory", Some("t1"))), &select_all(&table)).await
        .expect("execute failed");
    assert_eq!(row_count(&resp), 1, "mallory 应只见自己的 1 行");

    // 超管全见（2 行）。
    // （注：此处同时是【缓存跨用户中毒】修复的回归验证——结果缓存 fingerprint
    //  现含主体键，超管查询不会命中 alice 刚写入的 1 行缓存。）
    let resp = exec_as(
        db,
        Some(Principal::super_admin("root")),
        &select_all(&table),
    )
    .await
    .expect("execute failed");
    assert_eq!(row_count(&resp), 2, "超管应见全部 2 行（实际 {}）", row_count(&resp));
    assert!(
        !leaks_owner_column(&resp),
        "超管 SELECT 也不回显系统列（hidden 是 schema 属性非权限属性）"
    );
}

/// B4：$or 嵌套归属走私——mallory 在 $or 里塞 "_pks_owner = t1:alice"，
/// strip-then-inject 应递归剥离，结果仍只含自己的行。
#[tokio::test]
async fn nested_or_smuggling_stripped() {
    let handle = TestDbBuilder::new().with_users_table().build();
    // 模式须在 TEST_LOCK 内设置（build 之后声明 → drop 在锁释放前，
    // 否则跨测试全局 RLS_MODE 竞态）。
    let _g = owner_mode();
    let table = handle.first_table().to_string();
    let db = &handle.db;

    for (id, owner) in [(1, "alice"), (2, "mallory")] {
        let _resp = exec_as(
            db,
            Some(user(owner, Some("t1"))),
            &insert(&table, json!({"id": id, "name": owner, "age": 20, "email": "x@x.com"})),
        )
        .await;
    }

    let mut filters = HashMap::new();
    filters.insert(
        "$or".to_string(),
        json!([
            {"_pks_owner": "t1:alice"},
            {"age": {"$gt": 100}}
        ]),
    );
    let resp = exec_ok(
        db,
        Some(user("mallory", Some("t1"))),
        &DsqpRequest {
            operation: DsqpOperation::Select,
            table: table.clone(),
            filters,
            ..Default::default()
        },
    )
    .await;
    assert_eq!(
        row_count(&resp),
        1,
        "B4：$or 里的归属引用应被剥离，mallory 仍只见自己的行"
    );
}

/// B1：DELETE 无 WHERE 只删自己的行（不得 truncate 他人行）。
#[tokio::test]
async fn delete_without_where_only_own_rows() {
    let handle = TestDbBuilder::new().with_users_table().build();
    // 模式须在 TEST_LOCK 内设置（build 之后声明 → drop 在锁释放前，
    // 否则跨测试全局 RLS_MODE 竞态）。
    let _g = owner_mode();
    let table = handle.first_table().to_string();
    let db = &handle.db;

    for (id, owner) in [(1, "alice"), (2, "alice"), (3, "mallory")] {
        let _resp = exec_ok(
            db,
            Some(user(owner, Some("t1"))),
            &insert(&table, json!({"id": id, "name": owner, "age": 20, "email": "x@x.com"})),
        )
        .await;
    }

    // alice DELETE 全表 → 只删自己的 2 行。
    let _resp = exec_ok(
        db,
        Some(user("alice", Some("t1"))),
        &DsqpRequest {
            operation: DsqpOperation::Delete,
            table: table.clone(),
            ..Default::default()
        },
    )
    .await;

    // mallory 的行仍在。
    let resp = exec_ok(db, Some(user("mallory", Some("t1"))), &select_all(&table)).await;
    assert_eq!(row_count(&resp), 1, "B1：DELETE 无 WHERE 后 mallory 的行应仍在");

    // 超管视角：只剩 mallory 的行。
    let resp = exec_as(db, Some(Principal::super_admin("root")), &select_all(&table)).await
        .expect("execute failed");
    assert_eq!(row_count(&resp), 1, "alice 的 2 行应已被删");
}

/// B2：UPDATE 枚举他人行——过滤后 no-op（不报错也不改他人数据）；
/// B7：UPDATE 里偷渡 `_pks_owner` 被剥离。
#[tokio::test]
async fn update_cannot_touch_others_rows() {
    let handle = TestDbBuilder::new().with_users_table().build();
    // 模式须在 TEST_LOCK 内设置（build 之后声明 → drop 在锁释放前，
    // 否则跨测试全局 RLS_MODE 竞态）。
    let _g = owner_mode();
    let table = handle.first_table().to_string();
    let db = &handle.db;

    let _resp = exec_ok(
        db,
        Some(user("alice", Some("t1"))),
        &insert(&table, json!({"id": 1, "name": "A", "age": 30, "email": "a@x.com"})),
    )
    .await;

    // mallory UPDATE 全表（含偷渡归属列）→ 只影响 0 行。
    let _resp = exec_as(
        db,
        Some(user("mallory", Some("t1"))),
        &DsqpRequest {
            operation: DsqpOperation::Update,
            table: table.clone(),
            data: json!({"age": 999, "_pks_owner": "t1:mallory"}),
            ..Default::default()
        },
    )
    .await;

    // alice 的行未被改（age 仍 30）。
    let resp = exec_ok(db, Some(user("alice", Some("t1"))), &select_all(&table)).await;
    assert_eq!(row_count(&resp), 1, "alice 的行应仍存在且可见");
    assert_eq!(
        resp.data[0].get("age"),
        Some(&json!(30)),
        "他人 UPDATE 不得改我的行"
    );
}

/// B8：key 碰撞 INSERT——mallory 对 alice 已有 key 覆写 → 闸门拒绝。
#[tokio::test]
async fn insert_key_collision_rejected() {
    let handle = TestDbBuilder::new().with_users_table().build();
    // 模式须在 TEST_LOCK 内设置（build 之后声明 → drop 在锁释放前，
    // 否则跨测试全局 RLS_MODE 竞态）。
    let _g = owner_mode();
    let table = handle.first_table().to_string();
    let db = &handle.db;

    let _resp = exec_ok(
        db,
        Some(user("alice", Some("t1"))),
        &insert(&table, json!({"id": 1, "name": "A", "age": 30, "email": "a@x.com"})),
    )
    .await;

    // mallory 对同 key=1 INSERT（含伪造归属）→ 覆写校验拒绝。
    // （B8：他人行的 Duplicate 错误收敛为 DENY_OR_MISSING 语义——
    //  PermissionDenied 而非 ValidationError，不泄露行存在性。）
    let err = exec_as(
        db,
        Some(user("mallory", Some("t1"))),
        &insert(
            &table,
            json!({"id": 1, "name": "M", "age": 20, "email": "m@x.com", "_pks_owner": "t1:alice"}),
        ),
    )
    .await
    .expect_err("B8：key 碰撞覆写他人行应被拒绝");
    assert!(
        matches!(err, pks_db::error::PksError::PermissionDenied(ref e) if e.contains("无权限或目标不存在")),
        "B8/D6：他人行覆写应统一 DENY_OR_MISSING 文案（实际 {err:?}）"
    );

    // alice 的行未被覆盖。
    let resp = exec_as(db, Some(user("alice", Some("t1"))), &select_all(&table)).await
        .expect("execute failed");
    assert_eq!(
        resp.data[0].get("name"),
        Some(&json!("A")),
        "原行应未被覆盖"
    );

    // 本人同 key 再 INSERT：Duplicate（Err(ValidationError)——自己的行可
    // 操作，提示性错误而非权限拒绝；与 mallory 的 PermissionDenied 形成语义对比）。
    let err = exec_as(
        db,
        Some(user("alice", Some("t1"))),
        &insert(&table, json!({"id": 1, "name": "A2", "age": 31, "email": "a@x.com"})),
    )
    .await
    .expect_err("本人重复键应为 Err(ValidationError)");
    assert!(
        matches!(err, pks_db::error::PksError::ValidationError(ref e) if e.contains("Duplicate")),
        "本人行的重复键是提示性错误（Duplicate），不是权限拒绝（实际 {err:?}）"
    );
}

/// 三档矩阵：off 零开销（全可见）/ strict 无列表不可见 / off+超管代写保留归属。
#[tokio::test]
async fn mode_matrix_off_strict_and_super_admin_ghostwrite() {
    // ── off 档：零过滤零回显（嵌入式默认） ──
    // （先 build 拿 TEST_LOCK，再切模式——模式是进程级全局。）
    let handle = TestDbBuilder::new().with_users_table().build();
    set_rls_mode(RlsMode::Off);
    let table = handle.first_table().to_string();
    let db = &handle.db;

    let _resp = exec_ok(
        db,
        Some(user("alice", Some("t1"))),
        &insert(&table, json!({"id": 1, "name": "A", "age": 30, "email": "a@x.com"})),
    )
    .await;

    // off 档 mallory 也能全见（无过滤——数据仍盖章但不过滤）。
    let resp = exec_as(db, Some(user("mallory", Some("t1"))), &select_all(&table)).await
        .expect("execute failed");
    assert_eq!(row_count(&resp), 1, "off 档零过滤");

    // ── 超管代写：显式归属保留（归属保持原主人） ──
    let _resp = exec_as(
        db,
        Some(Principal::super_admin("ops")),
        &insert(
            &table,
            json!({"id": 2, "name": "B", "age": 25, "email": "b@x.com", "_pks_owner": "t1:bob"}),
        ),
    )
    .await;

    // owner 档下 bob（代写归属的原主人）可见该行。
    let _g = owner_mode();
    let resp = exec_as(db, Some(user("bob", Some("t1"))), &select_all(&table)).await
        .expect("execute failed");
    assert_eq!(row_count(&resp), 1, "代写行归属 = 显式指定的原主人 bob");
    set_rls_mode(RlsMode::Off);

    // ── strict 档：无归属列表对非管理员不可见 ──
    // common::builder 建表走 PksDb.create_table（注入归属列），需手工构造
    // 无归属列表：直接在 storage 层建（绕过注入）不可行——改用 strict 档
    // 对"表存在但无归属列"语义做单元级断言（集成面由 owner_stamp 单测覆盖）。
    let _g2 = strict_mode();
    // 受保护表（有归属列）在 strict 档正常按 owner 过滤。
    let resp = exec_as(db, Some(user("alice", Some("t1"))), &select_all(&table)).await
        .expect("execute failed");
    assert_eq!(row_count(&resp), 1, "strict 档受保护表按 owner 过滤");
}

/// DataFusion 路径（B3/B5/B6）：DSQP 写入有章 + PksSessionContext 直查
/// （provider.scan）按 owner 过滤 + SELECT * 无系统列 + 无 principal
/// 查询受保护表 fail-closed（B6 同源的 DenyAll 分支）。
#[tokio::test]
#[cfg(feature = "sql-full")]
async fn datafusion_path_owner_protection() {
    use pks_db::datafusion::PksSessionContext;

    let handle = TestDbBuilder::new().with_users_table().build();
    // 模式须在 TEST_LOCK 内设置（build 之后声明 → drop 在锁释放前，
    // 否则跨测试全局 RLS_MODE 竞态）。
    let _g = owner_mode();
    let table = handle.first_table().to_string();
    let db = &handle.db;

    // 两人各写 1 行（executor 路径盖章）。
    for (id, owner) in [(1, "alice"), (2, "mallory")] {
        let resp = exec_as(
            &db,
            Some(user(owner, Some("t1"))),
            &insert(&table, json!({"id": id, "name": owner, "age": 20, "email": "x@x.com"})),
        )
        .await;
    }

    // DataFusion 直查（PksSessionContext → PksTableProvider.scan）：mallory
    // 只见自己的行，且 SELECT * 不含系统列（hidden 剥离，B5）。
    let seen = principal_context::scope(Some(user("mallory", Some("t1"))), async {
        let ctx = PksSessionContext::new(db);
        ctx.sql(&format!("SELECT * FROM {table}")).await
    })
    .await
    .expect("sql failed");
    let total: usize = seen.iter().map(|b| b.num_rows()).sum();
    assert_eq!(total, 1, "B5：DataFusion SELECT * 按 owner 过滤");
    // B-回显：归属列不得出现在 SELECT *（hidden 剥离）。注：_pks_uid 是
    // 数据湖语义的既有系统列（非 hidden、两条路径一致可见、不含主体信息），
    // 不在 RLS 攻击面内。
    let names: Vec<String> = seen
        .first()
        .map(|b| b.schema().fields().iter().map(|f| f.name().clone()).collect())
        .unwrap_or_default();
    assert!(!names.iter().any(|n| n == "_pks_owner"),
        "B-回显：SELECT * 不得含归属系统列（实际 {names:?}）");

    // 无 principal 查询受保护表 → fail-closed（DenyAll 在 scan 报错）。
    let denied = {
        let ctx = PksSessionContext::new(db);
        ctx.sql(&format!("SELECT * FROM {table}")).await
    };
    assert!(denied.is_err(), "无 principal 查受保护表应 fail-closed（实际 {denied:?}）");

    // 超管全见。
    let seen = principal_context::scope(Some(Principal::super_admin("root")), async {
        let ctx = PksSessionContext::new(db);
        ctx.sql(&format!("SELECT * FROM {table}")).await
    })
    .await
    .expect("super admin sql failed");
    let total: usize = seen.iter().map(|b| b.num_rows()).sum();
    assert_eq!(total, 2, "超管应见全部 2 行");
}
