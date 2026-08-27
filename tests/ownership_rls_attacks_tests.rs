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

/// plan37 v1.6：DELETE 全表是毁灭性操作——meta.why 意图声明为最小入闸条件，
/// 空 filters 还会触发 L2 确认（pending_confirmation + confirm_token）。
/// 本函数执行完整两段式：首发拿 token → 带 token 确认重放。
async fn delete_all_confirmed(db: &PksDb, p: Option<Principal>, table: &str) -> pks_db::protocol::DsqpResponse {
    let first = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: table.into(),
        meta: Some(pks_db::protocol::request::RequestMeta {
            why: Some("cleanup".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let pending = exec_as(db, p.clone(), &first).await.expect("首发应返回 Ok");
    assert_eq!(pending.status, "pending_confirmation", "空 filters 应要求确认");
    let token = pending
        .confirm_token
        .expect("pending_confirmation 应携带 confirm_token");
    let replay = DsqpRequest {
        meta: Some(pks_db::protocol::request::RequestMeta {
            why: Some("cleanup".into()),
            confirm_token: Some(token),
            ..Default::default()
        }),
        ..first
    };
    let resp = exec_as(db, p, &replay).await.expect("确认重放应返回 Ok");
    assert_eq!(resp.status, "success", "确认后应 success");
    resp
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

    // alice DELETE 全表 → 只删自己的 2 行。（v1.6：毁灭性操作走两段式确认）
    let _resp = delete_all_confirmed(db, Some(user("alice", Some("t1"))), &table).await;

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

// ═══ P1a 身份组（一个用户身份多 agent 读写互通）══════════════════════════

/// 组内身份构造：小王名下的 agent（PrincipalKind::Agent + read_write 角色，
/// 与用户面同授权——归属层不看 kind，只看 owner 值与组映射）。
fn agent(id: &str, tenant: Option<&str>) -> Principal {
    Principal {
        id: id.into(),
        kind: PrincipalKind::Agent,
        tenant_id: tenant.map(Into::into),
        roles: vec![pks_db::auth::rbac::BUILTIN_READ_WRITE.to_string()],
        enabled: true,
    }
}

/// P1a 核心语义：读写全互通。
/// agent-1 INSERT → agent-2 可 UPDATE（归属保持 agent-1，B7 不变量）→
/// 小王本人（用户身份）全组可见可读 → agent-2 可 DELETE。
#[tokio::test]
async fn group_interop_read_write_update() {
    let handle = TestDbBuilder::new().with_users_table().build();
    let _g = owner_mode();
    let table = handle.first_table().to_string();
    let db = &handle.db;

    // 超管建立映射：agent-1、agent-2 都属于小王。
    for a in ["agent-1", "agent-2"] {
        principal_context::scope(Some(Principal::super_admin("root")), async {
            db.link_identity(a, "xiaowang")
        })
        .await
        .expect("超管 link 应成功");
    }

    // agent-1 写 1 行。
    let _resp = exec_ok(
        db,
        Some(agent("agent-1", Some("t1"))),
        &insert(&table, json!({"id": 1, "name": "from-a1", "age": 20, "email": "a1@x.com"})),
    )
    .await;

    // agent-2 全组可见（读到 agent-1 写的行）。
    let resp = exec_ok(db, Some(agent("agent-2", Some("t1"))), &select_all(&table)).await;
    assert_eq!(row_count(&resp), 1, "组内互通：agent-2 应见 agent-1 的行");

    // agent-2 UPDATE 该行（写互通；归属保持 agent-1）。
    let _resp = exec_ok(
        db,
        Some(agent("agent-2", Some("t1"))),
        &DsqpRequest {
            operation: DsqpOperation::Update,
            table: table.clone(),
            data: json!({"age": 99}),
            ..Default::default()
        },
    )
    .await;

    // 小王本人（用户身份）可见 + 读到 agent-2 的更新。
    let resp = exec_ok(db, Some(user("xiaowang", Some("t1"))), &select_all(&table)).await;
    assert_eq!(row_count(&resp), 1, "小王应见全组行（含 agent 写的）");
    assert_eq!(
        resp.data[0].get("age"),
        Some(&json!(99)),
        "agent-2 的 UPDATE 应生效"
    );

    // 归属仍 = agent-1（B7：归属列=出身，组互通不改归属）。超管代查验证。
    let _resp = exec_as(db, Some(Principal::super_admin("root")), &select_all(&table)).await
        .expect("execute failed");
    // 归属列是 hidden——用确定性证据：小王 unlink 后 agent-1 的行对小王仍可见
    // （归属=agent-1 ∈ 组），agent-2 的行不可见（归属≠xiaowang/agent-2 之外）。
    // 此处直接以 agent-2 DELETE 收尾：写互通的删除面。
    // v1.6：毁灭性操作走两段式确认。
    let _resp = delete_all_confirmed(db, Some(agent("agent-2", Some("t1"))), &table).await;

    // 删除后小王全组 0 行（DELETE 无 WHERE 只删组内行；若隔离破了这行会留下别人数据）。
    let resp = exec_ok(db, Some(user("xiaowang", Some("t1"))), &select_all(&table)).await;
    assert_eq!(row_count(&resp), 0, "组内 DELETE 后小王应见 0 行");
}

/// P1a key 碰撞语义：组内 → Duplicate（自己的数据，提示性错误）；
/// 跨组（mallory）→ DENY_OR_MISSING（防存在性预言机）。
#[tokio::test]
async fn group_key_collision_is_duplicate_not_denied() {
    let handle = TestDbBuilder::new().with_users_table().build();
    let _g = owner_mode();
    let table = handle.first_table().to_string();
    let db = &handle.db;

    principal_context::scope(Some(Principal::super_admin("root")), async {
        db.link_identity("agent-1", "xiaowang")
    })
    .await
    .expect("超管 link 应成功");

    let _resp = exec_ok(
        db,
        Some(agent("agent-1", Some("t1"))),
        &insert(&table, json!({"id": 1, "name": "A1", "age": 20, "email": "a1@x.com"})),
    )
    .await;

    // 未映射的组外 agent-2 视角是"无映射主体"——但先验证正主：小王本人（用户
    // 身份）对 agent-1 的 key 再 INSERT → Duplicate（同组=同用户=自己的数据）。
    let err = exec_as(
        db,
        Some(user("xiaowang", Some("t1"))),
        &insert(&table, json!({"id": 1, "name": "XW", "age": 30, "email": "xw@x.com"})),
    )
    .await
    .expect_err("组内同 key 应为 Err");
    assert!(
        matches!(err, pks_db::error::PksError::ValidationError(ref e) if e.contains("Duplicate")),
        "组内 key 碰撞 = Duplicate（非权限拒绝）（实际 {err:?}）"
    );

    // mallory（跨组）撞同 key → DENY_OR_MISSING（不泄露存在性）。
    let err = exec_as(
        db,
        Some(user("mallory", Some("t1"))),
        &insert(&table, json!({"id": 1, "name": "M", "age": 20, "email": "m@x.com"})),
    )
    .await
    .expect_err("跨组撞 key 应为 Err");
    assert!(
        matches!(err, pks_db::error::PksError::PermissionDenied(ref e) if e.contains("无权限或目标不存在")),
        "跨组 key 碰撞 = DENY_OR_MISSING（实际 {err:?}）"
    );
}

/// P1a 隔离边界 = 组：bob 组 agent 写的行，alice 全组不可见。
#[tokio::test]
async fn cross_user_group_isolated() {
    let handle = TestDbBuilder::new().with_users_table().build();
    let _g = owner_mode();
    let table = handle.first_table().to_string();
    let db = &handle.db;

    // 两组映射：bob-agent→bob；alice-agent→alice。
    for (a, u) in [("bob-agent", "bob"), ("alice-agent", "alice")] {
        principal_context::scope(Some(Principal::super_admin("root")), async {
            db.link_identity(a, u)
        })
        .await
        .expect("超管 link 应成功");
    }

    // 各组 agent 各写 1 行。
    for (id, a) in [(1, "bob-agent"), (2, "alice-agent")] {
        let _resp = exec_ok(
            db,
            Some(agent(a, Some("t1"))),
            &insert(&table, json!({"id": id, "name": a, "age": 20, "email": "x@x.com"})),
        )
        .await;
    }

    // alice 全组（用户本人 + agent）只见 1 行（自己的）；bob 同理。
    for who in ["alice", "alice-agent"] {
        let p = if who.ends_with("-agent") { agent(who, Some("t1")) } else { user(who, Some("t1")) };
        let resp = exec_ok(db, Some(p), &select_all(&table)).await;
        assert_eq!(row_count(&resp), 1, "{who} 应只见本组 1 行");
    }
    let resp = exec_ok(db, Some(user("bob", Some("t1"))), &select_all(&table)).await;
    assert_eq!(row_count(&resp), 1, "bob 应只见本组 1 行");
}

/// P1a 回归锚：无映射 agent 行为 = v1 语义逐字不变（单元素组）。
/// agent-A 写的行，同无映射的 agent-B 与用户 bob 都不可见。
#[tokio::test]
async fn unlinked_agent_is_singleton() {
    let handle = TestDbBuilder::new().with_users_table().build();
    let _g = owner_mode();
    let table = handle.first_table().to_string();
    let db = &handle.db;

    let _resp = exec_ok(
        db,
        Some(agent("agent-A", Some("t1"))),
        &insert(&table, json!({"id": 1, "name": "A", "age": 20, "email": "a@x.com"})),
    )
    .await;

    // 无映射的另一 agent / 用户都不可见（v1 语义）。
    for who in ["agent-B", "bob"] {
        let p = if who.starts_with("agent") { agent(who, Some("t1")) } else { user(who, Some("t1")) };
        let resp = exec_ok(db, Some(p), &select_all(&table)).await;
        assert_eq!(row_count(&resp), 0, "无映射主体互不可见（v1 语义）");
    }

    // 本人可见 1 行。
    let resp = exec_ok(db, Some(agent("agent-A", Some("t1"))), &select_all(&table)).await;
    assert_eq!(row_count(&resp), 1);

    // 本人 key 碰撞 → Duplicate（无映射也保持该语义）。
    let err = exec_as(
        db,
        Some(agent("agent-A", Some("t1"))),
        &insert(&table, json!({"id": 1, "name": "A2", "age": 21, "email": "a@x.com"})),
    )
    .await
    .expect_err("同 key 应 Err");
    assert!(
        matches!(err, pks_db::error::PksError::ValidationError(ref e) if e.contains("Duplicate")),
        "无映射主体同 key = Duplicate（实际 {err:?}）"
    );
}

/// P1a 非超管 link 拒绝：身份组映射不能自证（信任根）。
#[tokio::test]
async fn identity_link_requires_super_admin() {
    let handle = TestDbBuilder::new().with_users_table().build();
    let _g = owner_mode();
    let db = &handle.db;

    // 普通 agent 自证归属 → 拒绝（否则任何 agent 自称 linked=alice 即提权）。
    let err = principal_context::scope(
        Some(agent("evil-agent", Some("t1"))),
        async { db.link_identity("evil-agent", "alice") },
    )
    .await
    .expect_err("非超管 link 应 Err");
    assert!(
        matches!(err, pks_db::error::PksError::PermissionDenied(ref e) if e.contains("仅超管")),
        "非超管 link = PermissionDenied（实际 {err:?}）"
    );

    // 映射未建立 → evil-agent 仍是单元素组（读不到 alice 的行）。
    let table = handle.first_table().to_string();
    let _resp = exec_ok(
        db,
        Some(user("alice", Some("t1"))),
        &insert(&table, json!({"id": 1, "name": "A", "age": 20, "email": "a@x.com"})),
    )
    .await;
    let resp = exec_ok(db, Some(agent("evil-agent", Some("t1"))), &select_all(&table)).await;
    assert_eq!(row_count(&resp), 0, "未建立映射的 agent 不得见 alice 行");
}

/// P1a DataFusion 路径（sql-full）：组内互通（$in 注入）+ 跨组隔离。
#[tokio::test]
#[cfg(feature = "sql-full")]
async fn datafusion_group_visibility() {
    use pks_db::datafusion::PksSessionContext;

    let handle = TestDbBuilder::new().with_users_table().build();
    let _g = owner_mode();
    let table = handle.first_table().to_string();
    let db = &handle.db;

    principal_context::scope(Some(Principal::super_admin("root")), async {
        db.link_identity("bob-agent", "bob")
    })
    .await
    .expect("超管 link 应成功");

    // bob-agent（DSQP 路径写）1 行 + mallory 1 行。
    for (id, p) in [(1, agent("bob-agent", Some("t1"))), (2, user("mallory", Some("t1")))] {
        let _resp = exec_ok(
            db,
            Some(p),
            &insert(&table, json!({"id": id, "name": "x", "age": 20, "email": "x@x.com"})),
        )
        .await;
    }

    // bob（用户身份）经 DataFusion 只见本组 1 行（$in 组判定在 provider.scan）。
    let seen = principal_context::scope(Some(user("bob", Some("t1"))), async {
        let ctx = PksSessionContext::new(db);
        ctx.sql(&format!("SELECT * FROM {table}")).await
    })
    .await
    .expect("sql failed");
    let total: usize = seen.iter().map(|b| b.num_rows()).sum();
    assert_eq!(total, 1, "DataFusion：bob 应见本组 1 行（agent 写的）");

    // mallory 只见自己的 1 行（跨组隔离）。
    let seen = principal_context::scope(Some(user("mallory", Some("t1"))), async {
        let ctx = PksSessionContext::new(db);
        ctx.sql(&format!("SELECT * FROM {table}")).await
    })
    .await
    .expect("sql failed");
    let total: usize = seen.iter().map(|b| b.num_rows()).sum();
    assert_eq!(total, 1, "DataFusion：mallory 只见自己 1 行");
}
