//! P1-H1（codeview 2026-09-27）：读路径钩子收敛契约测试。
//!
//! 修复前 `on_query`/`before_scan` 只散落在 select_core 的 JOIN / 单表两条
//! 分支里，Aggregate / compound / PK 短路 / Arrow 直通 / Vector / Graph 等
//! 读路径**完全不过读钩子**——Deny 类钩子（SQL 防火墙、查询限流）fail-open。
//! 收敛后：所有读操作在 dispatch 咽喉点过闸，且只过一次（不重复记账）。

use crate::DsqpExecutor;
use crate::protocol::operation::DsqpOperation;
use crate::protocol::request::DsqpRequest;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::protocol_types::types::{AggregateField, AggregateFunction, AggregateSpec};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

fn executor() -> DsqpExecutor {
    let storage = Arc::new(pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap());
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(
            Arc::new(crate::auth::rbac::RoleRegistry::default()),
        ),
    ));
    let entity = EntityDef {
        table_name: "t".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "v".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    e.entity_graph.insert("t".into(), entity.clone());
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

/// 全拒钩子：任何查询都 Deny（模拟 SQL 防火墙/配额熔断）。
struct DenyAllQueryHook;

impl pks_hooks::PksHook for DenyAllQueryHook {
    fn name(&self) -> &'static str {
        "deny_all_query"
    }
    fn on_query(&self, _ctx: &pks_hooks::QueryCtx) -> pks_hooks::QueryAction {
        pks_hooks::QueryAction::Deny(Err(pks_common::error::PksError::ValidationError(
            "query blocked by policy".into(),
        )))
    }
}

/// 放行钩子：只计数不拒绝（验证触发次数与"不回归"）。
///
/// 计数用 **实例内** `Arc<AtomicUsize>` 而非全局 static——测试并行执行，
/// 全局计数会被同时运行的其它用例污染（实测：断言 1 次却读到 3 次）。
struct AllowQueryHook {
    calls: Arc<AtomicUsize>,
}

impl pks_hooks::PksHook for AllowQueryHook {
    fn name(&self) -> &'static str {
        "allow_query"
    }
    fn on_query(&self, _ctx: &pks_hooks::QueryCtx) -> pks_hooks::QueryAction {
        self.calls.fetch_add(1, Ordering::Relaxed);
        pks_hooks::QueryAction::Allow
    }
}

/// 注册放行钩子并返回其计数器（每个测试独占一份）。
fn with_allow_hook(e: DsqpExecutor) -> (DsqpExecutor, Arc<AtomicUsize>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let mut e = e;
    let reg = Arc::new(pks_hooks::HookRegistry::new());
    reg.register(Arc::new(AllowQueryHook {
        calls: calls.clone(),
    }));
    e.hook_registry = Some(reg);
    (e, calls)
}

fn with_hook<H: pks_hooks::PksHook + 'static>(e: DsqpExecutor, hook: H) -> DsqpExecutor {
    let mut e = e;
    let reg = Arc::new(pks_hooks::HookRegistry::new());
    reg.register(Arc::new(hook));
    e.hook_registry = Some(reg);
    e
}

fn seed(e: &DsqpExecutor) {
    as_admin(e, |e| {
        for id in [1i64, 2, 3] {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "t".into(),
                data: json!({"id": id, "v": id * 10}),
                ..Default::default()
            };
            e.execute(&req).expect("seed");
        }
    })
}

fn select_req() -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Select,
        table: "t".into(),
        ..Default::default()
    }
}

fn aggregate_req() -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: "t".into(),
        aggregate: Some(AggregateSpec {
            aggregates: vec![AggregateField {
                function: AggregateFunction::Count,
                field: Some("*".into()),
                alias: None,
            }],
            group_by: vec![],
            having: std::collections::HashMap::new(),
        }),
        ..Default::default()
    }
}

/// 单表 select：读闸门生效（修复前已接线，验证未回归）。
#[test]
fn select_is_gated() {
    let e = with_hook(executor(), DenyAllQueryHook);
    seed(&e);
    as_admin(&e, |e| {
        assert!(e.execute(&select_req()).is_err(), "select 必须被读闸门拒绝");
    })
}

/// Aggregate：修复前**完全绕过**读钩子，是 P1-H1 的主要漏接口。
#[test]
fn aggregate_is_gated() {
    let e = with_hook(executor(), DenyAllQueryHook);
    seed(&e);
    as_admin(&e, |e| {
        assert!(
            e.execute(&aggregate_req()).is_err(),
            "aggregate 必须被读闸门拒绝（P1-H1 修复前漏接）"
        );
    })
}

/// 复合查询（$or）路径同样过闸。
#[test]
fn compound_query_is_gated() {
    let e = with_hook(executor(), DenyAllQueryHook);
    seed(&e);
    as_admin(&e, |e| {
        let mut req = select_req();
        let mut filters = std::collections::HashMap::new();
        filters.insert("$or".to_string(), json!([{"id": 1}, {"id": 2}]));
        req.filters = filters;
        assert!(e.execute(&req).is_err(), "compound 查询必须被读闸门拒绝");
    })
}

/// 收敛后每条读请求只过闸**一次**（审计不重复记账、限流不双倍扣减）。
#[test]
fn read_gate_fires_exactly_once() {
    let (e, calls) = with_allow_hook(executor());
    seed(&e);
    as_admin(&e, |e| {
        let _ = e.execute(&select_req());
        assert_eq!(
            calls.load(Ordering::Relaxed),
            1,
            "select 的 on_query 必须只触发一次"
        );
        calls.store(0, Ordering::Relaxed);
        let _ = e.execute(&aggregate_req());
        assert_eq!(
            calls.load(Ordering::Relaxed),
            1,
            "aggregate 的 on_query 必须只触发一次"
        );
    })
}

/// 放行钩子下读操作结果不受影响（收敛不回归）。
#[test]
fn allow_hook_keeps_results() {
    let (e, _calls) = with_allow_hook(executor());
    seed(&e);
    as_admin(&e, |e| {
        let resp = e.execute(&select_req()).expect("放行钩子下 select 应成功");
        assert_eq!(resp.data.len(), 3, "3 行数据完整返回");
        let agg = e
            .execute(&aggregate_req())
            .expect("放行钩子下 aggregate 应成功");
        assert_eq!(agg.data.len(), 1, "count(*) 返回 1 行");
    })
}

/// 写操作不走读闸门（on_query 名单只含读操作，避免写路径被查询策略误伤）。
#[test]
fn write_ops_skip_read_gate() {
    let e = with_hook(executor(), DenyAllQueryHook);
    as_admin(&e, |e| {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "t".into(),
            data: json!({"id": 9, "v": 90}),
            ..Default::default()
        };
        assert!(
            e.execute(&req).is_ok(),
            "写操作不得被 on_query 钩子拒绝（名单隔离）"
        );
    })
}
