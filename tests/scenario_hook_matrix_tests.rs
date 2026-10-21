//! plan66 S5 场景 3/6：钩子体系——同一写入在 RLS / 脱敏 / 审计 / CDC 四个钩子面的
//! 可观测性（插件优先范式的场景级验收）。
//!
//! 期望值 = 钩子契约的手工推导，不跑引擎取输出：
//! 1. **RLS**：行 owner=alice；alice 的 update 过闸，bob 的 update 被拒（同一行、同一写）。
//! 2. **审计**（AuditValueHook, after_wal）：Old Value = 变更前整行（title=secret-report），
//!    New Value = 变更后载荷（values 通道 → col_N 键）；SM3 链校验通过。
//! 3. **CDC**（CdcHook, after_wal）：同一写产生一条 Update 事件，载荷含新值。
//! 4. **脱敏**（MaskingHook, on_result）：结果集 title 列被替换为 "***"，其余列不动。
//!
//! 口径说明：嵌入式 SQL 写路径不经过分布式入口的 after_wal（WAL/审计三线分工见
//! AGENTS.md），故本场景直接驱动 HookRegistry 的挂载点契约——与 leader_dml /
//! state_machine 在分布式路径上的调用形态一致（同一 HookCtx），组件全部为真实件。
//!
//! 人核验锚点：alice 放行 / bob 拒绝（RLS）；old.title / new 载荷（审计）；
//! 1 条 Update 事件（CDC）；title="***" 且 id 不变（脱敏）。

#![cfg(feature = "distributed")]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use pks_db::auth::Principal;
use pks_db::distributed::cdc::DistributedCdcManager;
use pks_db::distributed::types::NodeId;
use pks_db::entity::EntityDef;
use pks_db::entity::field::{FieldDef, FieldType};
use pks_db::engine::PksDbBuilder;
use pks_db::hooks::adapters::{
    MaskingHook, RlsDecision, RlsHook, RlsPolicy, RowOwnerResolver, RowPredicate,
};
use pks_db::hooks::{HookCtx, QueryCtx};
use pks_db::storage::pks_backend::CompactValue;
use pks_db::storage::wal::WalOpType;
use serde_json::json;

/// 行 owner 解析器：固定 key→owner 映射（与生产 StorageRowOwnerResolver 同契约——
/// 命中 owner 即放行判定；不依赖存储层落盘形态，隔离钩子单测噪声）。
struct FixedOwnerResolver {
    owner: String,
}

impl RowOwnerResolver for FixedOwnerResolver {
    fn lookup(&self, _table: &str, _key: i64) -> Option<serde_json::Value> {
        Some(serde_json::Value::String(self.owner.clone()))
    }

    fn lookup_many(
        &self,
        _table: &str,
        keys: &[i64],
    ) -> Option<Vec<Option<serde_json::Value>>> {
        Some(
            keys.iter()
                .map(|_| Some(serde_json::Value::String(self.owner.clone())))
                .collect(),
        )
    }
}

/// 行级策略：owner 必须等于当前主体（`_pks_owner = current_user()` 的最小实现）。
struct OwnerEqualsPrincipal;

impl RowPredicate for OwnerEqualsPrincipal {
    fn eval(&self, principal: &Principal, owner: Option<&serde_json::Value>) -> RlsDecision {
        match owner.and_then(|v| v.as_str()) {
            Some(o) if o == principal.id => RlsDecision::Allow,
            Some(_) => RlsDecision::Deny("owner mismatch".into()),
            None => RlsDecision::Deny("row has no owner".into()),
        }
    }
}

/// 主体：超管（绕过表级 authz / ownership 闸门，但**仍受行级 RLS 约束**——
/// 这正是 RlsHook 要求的"表级通过后到行级"语义）。表级放行后，RLS 按
/// `principal.id` 与行 owner 比对，alice 命中放行、bob 跨主体拒绝。
fn principal(id: &str) -> Principal {
    Principal::super_admin(id)
}

/// 同一写的 HookCtx：UPDATE hook_doc key=1，新值 (1, revised-report, alice)。
fn update_ctx(actor: &str) -> HookCtx {
    let mut ctx = HookCtx::request(WalOpType::Update, "hook_doc", 1);
    ctx.principal = Some(Arc::new(principal(actor)));
    ctx.values = Some(vec![
        CompactValue::from_json_value(json!(1)),
        CompactValue::from_json_value(json!("revised-report")),
        CompactValue::from_json_value(json!("alice")),
    ]);
    ctx
}

fn row_map(title: &str) -> HashMap<String, serde_json::Value> {
    let mut m = HashMap::new();
    m.insert("id".to_string(), json!(1));
    m.insert("title".to_string(), json!(title));
    m.insert("_pks_owner".to_string(), json!("alice"));
    m
}

#[test]
fn one_write_observable_on_rls_masking_audit_cdc() {
    let cdc = Arc::new(DistributedCdcManager::new(NodeId::new(1)));
    let db = PksDbBuilder::memory()
        .with_cdc_manager(Arc::clone(&cdc))
        .build()
        .expect("build memory db");

    // 实体：hook_doc(id, title, _pks_owner)
    let entity = EntityDef {
        table_name: "hook_doc".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "title".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "_pks_owner".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("create hook_doc");

    // 基线行（写入前状态；直落存储 模拟存量数据）
    db.storage
        .insert("hook_doc", 1, row_map("secret-report"))
        .expect("基线行写入");

    // 实时 registry（统一钩子链已在 builder 装配：审计/CDC 钩子在座）
    let reg = db
        .hook_registry
        .as_ref()
        .expect("unified hooks registry 必须存在");
    // 追加行级 RLS 策略 + 脱敏插件（同一挂载点组合式叠加，不替换默认链）
    reg.register(Arc::new(RlsHook::new(
        Arc::new(FixedOwnerResolver {
            owner: "alice".into(),
        }),
        Arc::new(RlsPolicy::RowPredicate(Arc::new(OwnerEqualsPrincipal))),
    )));
    reg.register(Arc::new(MaskingHook {
        masked_columns: ["title".to_string()].into(),
    }));

    // ── 面 1：RLS（before_gate）——同一写，两个主体两种结局 ──
    let alice_ctx = update_ctx("alice");
    assert!(
        reg.run_before_gate(&alice_ctx).is_none(),
        "owner=alice 的行，alice 的 update 必须放行"
    );
    let bob_ctx = update_ctx("bob");
    let bob_gate = reg.run_before_gate(&bob_ctx);
    assert!(
        bob_gate.is_some_and(|r| r.is_err()),
        "owner=alice 的行，bob 的 update 必须被 RLS 拒绝（跨主体不可见/不可写）"
    );

    // ── 面 2+3：after_wal（审计 Old/New + CDC 载荷），在 apply 覆盖前捕获旧值 ──
    reg.run_after_wal(&alice_ctx);

    // apply（WAL 之后落数据；顺序与 leader_dml 一致）
    db.storage
        .insert("hook_doc", 1, row_map("revised-report"))
        .expect("apply 写入");

    // 审计：异步 writer 落 __audit_log，轮询至可见（fail-open 队列，超时报错）
    let audit = Arc::clone(&db.executor.audit_manager);
    let deadline = Instant::now() + Duration::from_secs(3);
    while audit.audit_log_count() == 0 {
        assert!(Instant::now() < deadline, "审计条目 3s 内未落表");
        std::thread::sleep(Duration::from_millis(10));
    }
    let entries = audit.query_audit_log(10, Some("hook_doc"));
    // 只统计本次写的 update 审计；create_table 等系统审计（agent=system）不计入。
    let updates: Vec<_> = entries.iter().filter(|e| e.operation == "update").collect();
    assert_eq!(updates.len(), 1, "同一写应恰有 1 条 update 审计: {entries:?}");
    let e = updates[0];
    assert_eq!(e.operation, "update");
    assert_eq!(e.agent_id, "alice");
    assert_eq!(
        e.old_value.as_ref().and_then(|v| v.get("title")),
        Some(&json!("secret-report")),
        "Old Value 必须是变更前整行（title 未被覆盖前捕获）"
    );
    let new = e.new_value.as_ref().expect("New Value 必须存在");
    assert_eq!(
        new.get("col_1"),
        Some(&json!("revised-report")),
        "New Value 载荷（values 通道按列序 col_N）必须是本次写入的新值: {new}"
    );
    assert!(
        audit.verify_audit_chain().is_ok(),
        "SM3 哈希链校验必须通过（未篡改）"
    );

    // CDC：同一写产生一条 Update 事件，载荷含新值
    let stream = cdc.create_stream("scenario-s5c");
    let set = stream.pull(0, 10).expect("cdc pull");
    assert_eq!(set.events.len(), 1, "同一写应恰有 1 条 CDC 事件");
    let evt = &set.events[0];
    assert_eq!(evt.table, "hook_doc");
    assert_eq!(evt.id, 1);
    assert!(
        matches!(evt.change_type, pks_db::protocol::event::ChangeEventType::Update),
        "CDC 事件类型必须是 Update: {:?}",
        evt.change_type
    );
    assert!(
        evt.after
            .values()
            .any(|v| v.as_str() == Some("revised-report")),
        "CDC after 载荷必须携带真实新值: {:?}",
        evt.after
    );

    // ── 面 4：脱敏（on_result）──
    let qctx = QueryCtx {
        statement: "SELECT id, title FROM hook_doc".into(),
        tables: vec!["hook_doc".into()],
        principal_id: Some("alice".into()),
        column_source_map: None,
    };
    let mut rows = vec![row_map("revised-report")];
    reg.run_on_result(&qctx, &mut rows)
        .expect("on_result 钩子链不应失败");
    assert_eq!(rows[0].get("title"), Some(&json!("***")), "title 列必须脱敏");
    assert_eq!(rows[0].get("id"), Some(&json!(1)), "非脱敏列必须原值");
}
