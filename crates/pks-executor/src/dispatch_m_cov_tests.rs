//! dispatch.rs 补缺单元测试（plan41.1 P0 批次M：意图闸门主路径 pending/幂等
//! 缓存 + 无条件危险集 + 毁灭 DropTable + idempotency Pending 冲突）。

use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpErrorCode;
use crate::protocol::DsqpRequest;
use crate::DsqpExecutor;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn executor() -> DsqpExecutor {
    let storage = Arc::new(
        pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap(),
    );
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let entity = EntityDef {
        table_name: "tx".into(),
        fields: vec![FieldDef {
            name: "id".into(),
            field_type: FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    e.entity_graph.insert("tx".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
    e
}

fn as_admin<F, T>(e: &DsqpExecutor, f: F) -> T
where
    F: FnOnce(&DsqpExecutor) -> T,
{
    crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("root")),
        None,
        || f(e),
    )
}

fn set_enforce_policy(e: &DsqpExecutor) {
    use crate::admin::dispatch_admin_action;
    dispatch_admin_action(
        &e.storage,
        "set_intent_policy",
        &json!({"table": "tx", "policy": {"intent_labels": ["bulk_delete"], "governance_mode": "enforce"}}),
        None,
    )
    .expect("set policy");
}

fn destructive_delete(why: Option<&str>, token: Option<&str>, idem: Option<&str>) -> DsqpRequest {
    let mut del = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "tx".into(),
        ..Default::default()
    };
    del.meta = Some(crate::protocol::RequestMeta {
        why: why.map(String::from),
        note: None,
        confirm_token: token.map(String::from),
        approval: None,
    });
    del.idempotency_key = idem.map(String::from);
    del
}

// ===== 意图闸门主路径：pending 挑战 + 幂等缓存同 token =====

#[test]
fn destructive_delete_pends_with_token() {
    let e = executor();
    as_admin(&e, |e| {
        set_enforce_policy(e);
        // 毁灭 delete + 匹配 why → L2 pending 挑战（token + impact）
        let resp = e
            .execute(&destructive_delete(Some("bulk_delete"), None, None))
            .expect("pending 响应");
        assert_eq!(resp.status, "pending_confirmation", "{:?}", resp.error);
        assert!(resp.confirm_token.as_deref().unwrap_or("").starts_with("ctk_"));
        assert!(resp.impact.is_some(), "impact 摘要随挑战回传");
        assert_eq!(resp.error_code, None);
    })
}

#[test]
fn pending_idempotent_same_key_same_token() {
    let e = executor();
    as_admin(&e, |e| {
        set_enforce_policy(e);
        let r1 = e
            .execute(&destructive_delete(Some("bulk_delete"), None, Some("k1")))
            .expect("pending 1");
        let r2 = e
            .execute(&destructive_delete(Some("bulk_delete"), None, Some("k1")))
            .expect("pending 2（幂等缓存命中）");
        let t1 = r1.confirm_token.as_deref().expect("token1");
        let t2 = r2.confirm_token.as_deref().expect("token2");
        assert_eq!(t1, t2, "幂等 × pending 规则 1：同键重试同 token 不换发");
    })
}

#[test]
fn idempotency_pending_replays_same_token() {
    let e = executor();
    as_admin(&e, |e| {
        set_enforce_policy(e);
        // 首次 pending 占用 idempotency key（pending 态缓存 finalize）
        let r1 = e
            .execute(&destructive_delete(Some("bulk_delete"), None, Some("k2")))
            .expect("pending 1");
        assert_eq!(r1.status, "pending_confirmation");
        // 同键重试（即使换 why）→ 幂等缓存命中回放原 pending：同 token 不换发
        // （§10.3.16 幂等 × pending 规则 1）
        let mut diff = destructive_delete(Some("bulk_delete"), None, Some("k2"));
        diff.meta.as_mut().unwrap().why = Some("other_label".into());
        let r3 = e.execute(&diff).expect("幂等缓存命中回放");
        assert_eq!(r3.status, "pending_confirmation", "{r3:?}");
        assert_eq!(
            r3.confirm_token.as_deref(),
            r1.confirm_token.as_deref(),
            "缓存回放：token 与首次 pending 完全一致"
        );
    })
}

// ===== 无条件危险集与毁灭 DropTable =====

#[test]
fn backup_unconditionally_dangerous_requires_why() {
    let e = executor();
    as_admin(&e, |e| {
        // Backup ∈ 无条件危险集 → 无 why 过闸门必拒（MetaWhyRequired）
        let mut bk = DsqpRequest {
            operation: DsqpOperation::Backup,
            table: "tx".into(),
            ..Default::default()
        };
        bk.data = json!({"path": "/tmp/bk.pks"});
        let resp = e.execute(&bk).expect("error response");
        assert_eq!(resp.error_code, Some(DsqpErrorCode::MetaWhyRequired), "{:?}", resp.error);
    })
}

#[test]
fn drop_table_destructive_requires_why_at_gate() {
    let e = executor();
    as_admin(&e, |e| {
        // DropTable 空 filters = 毁灭 → 闸门先于路由，无 why 拒（表都不用存在）
        let dt = DsqpRequest {
            operation: DsqpOperation::DropTable,
            table: "tx".into(),
            ..Default::default()
        };
        let resp = e.execute(&dt).expect("error response");
        assert_eq!(resp.error_code, Some(DsqpErrorCode::MetaWhyRequired), "{:?}", resp.error);
    })
}

// P2 测试基建修复（codeview 2026-09-29）：本测试断言 VectorCompact 真实现，
// 而该实现被 #[cfg(feature = "vector-search")] 门控、executor default features
// 为空——默认面下此测试必落 B80 兜底臂（8be33557 改写断言时未配门控，
// 一直以"基线失败"身份存在）。门控后默认面全绿；feature 面随
// --features vector-search 跑。
#[cfg(feature = "vector-search")]
#[test]
fn unimplemented_operation_returns_err() {
    let e = executor();
    as_admin(&e, |e| {
        // B80：未实现操作兜底返回 Err（区别于 Ok(error_response)）。
        // VectorCompact ∈ 无条件危险集 → 两步挑战-响应：首发 pending 拿 token，
        // 带 token 重放过闸门。
        // 终验修正（2026-09-25）：VectorCompact 真实现已上线（execute_vector_compact，
        // 幽灵表 → Ok("vector index not found")），原断言"重放抵达 B80 兜底臂"已
        // 过时——现断言：重放**不再落 not_yet_implemented 兜底**，而是抵达真实路径
        //（Ok + not found 消息）。兜底臂语义由其余未实现操作守卫。
        let first = e
            .execute(&DsqpRequest {
                operation: DsqpOperation::VectorCompact,
                table: "tx".into(),
                meta: Some(crate::protocol::RequestMeta {
                    why: Some("bulk_delete".into()),
                    ..Default::default()
                }),
                ..Default::default()
            })
            .expect("首发 pending");
        assert_eq!(first.status, "pending_confirmation", "{first:?}");
        let token = first.confirm_token.clone().expect("token");

        let replay = DsqpRequest {
            operation: DsqpOperation::VectorCompact,
            table: "tx".into(),
            meta: Some(crate::protocol::RequestMeta {
                why: Some("bulk_delete".into()),
                confirm_token: Some(token),
                ..Default::default()
            }),
            ..Default::default()
        };
        // 终验修正（2026-09-25）：真实现已上线，重放应 Ok 且**不落兜底臂**
        let replayed = e.execute(&replay).expect("确认后抵达 VectorCompact 真实现");
        assert_eq!(replayed.status, "success", "{replayed:?}");
        assert!(
            !replayed
                .error
                .as_deref()
                .is_some_and(|e| e.contains("not yet implemented")),
            "不得回落 B80 兜底臂: {:?}",
            replayed.error
        );
    })
}

#[test]
fn invalid_protocol_version_rejected() {
    let e = executor();
    let mut r = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "tx".into(),
        ..Default::default()
    };
    r.protocol_version = Some("9.9-unsupported".into());
    let err = e.execute(&r).expect_err("非法协议版本必须拒");
    assert!(err.to_string().contains("protocol") || !err.to_string().is_empty(), "{err}");
}

#[test]
fn metrics_operation_no_table_ok() {
    let e = executor();
    as_admin(&e, |e| {
        let resp = e
            .execute(&DsqpRequest {
                operation: DsqpOperation::Metrics,
                table: String::new(),
                ..Default::default()
            })
            .expect("metrics 免表路由");
        assert_eq!(resp.status, "ok");
    })
}
