//! plan53 §2.1 乐观验证快路径（2026-10-08）：generation 快路径 + 逐键回落
//! + delete 读集登记。
//!
//! 契约：
//! 1. generation 未推进（读窗口零提交）→ 快路径跳过逐键点查——**可观测实证**：
//!    快照值故意与存储不同（逐键比较必判冲突），快路径仍判 Ok；
//! 2. generation 推进 → 回落逐键点查（key 级 first-committer-wins 粒度不变）：
//!    值漂移检出 Err、值未漂移放行 Ok；
//! 3. delete 读集登记：DELETE 决策后并发改同一行 → 提交必须检出丢失更新
//!    （读集不登记时该场景静默吞并发写——快车道 OCC 兜底的成立前提）。

use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use crate::storage::pks_backend::Row;
use crate::write_buffer::{PendingWrite, TxnWorkspace};
use crate::DsqpExecutor;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn executor() -> DsqpExecutor {
    let storage = Arc::new(pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap());
    let e = DsqpExecutor::new(storage).with_authorizer(Arc::new(
        crate::auth::rbac::RbacAuthorizer::new(Arc::new(
            crate::auth::rbac::RoleRegistry::default(),
        )),
    ));
    let entity = crate::entity::EntityDef {
        table_name: "fp".into(),
        fields: vec![
            crate::entity::FieldDef {
                name: "id".into(),
                field_type: crate::entity::FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            crate::entity::FieldDef {
                name: "v".into(),
                field_type: crate::entity::FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    e.entity_graph.insert("fp".into(), entity.clone());
    let _ = e.storage.create_table(&entity);
    let _ = e.storage.replace_binary(
        "fp",
        1,
        &[
            pks_common::value::CompactValue::I64(1),
            pks_common::value::CompactValue::I64(100),
        ],
    );
    e
}

/// 构造含 key=1 读集登记的工作集：`tamper` = Some(v) 时快照值被篡改
/// （与存储值不同——逐键比较必判冲突），None 时共享存储行句柄（零拷贝）。
fn workspace_with(read_gen: Option<u64>, tamper: Option<i64>) -> TxnWorkspace {
    let e = executor();
    let snap: Arc<Row> = match tamper {
        None => e.storage.get("fp", 1).unwrap().unwrap(),
        Some(v) => Arc::new(Row {
            key: 1,
            field_names: Arc::new(vec!["id".into(), "v".into()]),
            values: smallvec::smallvec![
                pks_common::value::CompactValue::I64(1),
                pks_common::value::CompactValue::I64(v)
            ],
            system_values: HashMap::new(),
        }),
    };
    let mut ws = TxnWorkspace::new();
    let t = ws.table_mut("fp");
    t.snapshot.insert(1, Some(snap));
    t.read_generation = read_gen;
    t.pending.insert(
        1,
        PendingWrite::Update {
            key: 1,
            values: HashMap::from([("v".to_string(), json!(999))]),
            put_mode: false,
        },
    );
    ws
}

fn validate(ws: &TxnWorkspace) -> Result<(), crate::error::PksError> {
    let e = executor();
    e.validate_occ_read_set("txn-fp", ws)
}

#[test]
fn generation_fastpath_skips_stale_snapshot_compare() {
    // 快照值被篡改成 999（存储实值 100）：逐键比较必判冲突。
    // read_generation 与当前一致 = 读窗口零提交 ⇒ 快路径跳过 ⇒ Ok
    // ——若快路径从未生效，本测试必红（可观测实证，非空转）。
    let e = executor();
    let sampled = e.read_generation("fp");
    let ws = workspace_with(Some(sampled), Some(999));
    e.validate_occ_read_set("txn-fp", &ws)
        .expect("generation 未推进 ⇒ 零提交窗口 ⇒ 快路径跳过逐键比较");
}

#[test]
fn stale_generation_falls_back_and_detects_drift() {
    // 采样后有并发提交（bump）→ 回落逐键比较 → 篡改值被检出
    let e = executor();
    let sampled = e.read_generation("fp");
    e.bump_generation("fp"); // 模拟读窗口内并发提交（产品提交路径必 bump）
    let ws = workspace_with(Some(sampled), Some(999));
    let err = e
        .validate_occ_read_set("txn-fp", &ws)
        .expect_err("回落逐键比较必须检出值漂移");
    assert!(
        err.to_string().contains("OCC") || err.to_string().contains("conflict"),
        "{err}"
    );
}

#[test]
fn fallback_passes_when_values_unchanged() {
    // 回落正证：值未漂移（快照=存储现值）→ 逐键比较放行
    let e = executor();
    let sampled = e.read_generation("fp");
    e.bump_generation("fp");
    let ws = workspace_with(Some(sampled), None);
    e.validate_occ_read_set("txn-fp", &ws)
        .expect("回落逐键比较：值未漂移放行（快车道不同 key 并行提交不误杀）");
}

#[test]
fn no_read_generation_falls_back_unconditionally() {
    // 无采样（旧工作集/未登记）→ 保守回落逐键比较（篡改值检出）
    let ws = workspace_with(None, Some(999));
    validate(&ws).expect_err("无 generation 凭据 = 保守回落，篡改值须检出");
}

// ═══ delete 读集登记（OCC 兜底面）═══

fn begin(e: &DsqpExecutor) -> String {
    let req = DsqpRequest {
        operation: DsqpOperation::Begin,
        table: "fp".into(),
        ..Default::default()
    };
    let resp = e.execute(&req).expect("begin");
    resp.data
        .first()
        .and_then(|d| d.get("transaction_id"))
        .and_then(|v| v.as_str())
        .unwrap_or_default()
        .to_string()
}

fn via(txn: &str) -> HashMap<String, String> {
    HashMap::from([("transaction_id".to_string(), txn.to_string())])
}

fn end_txn(e: &DsqpExecutor, op: DsqpOperation, txn: &str) -> Result<(), crate::error::PksError> {
    let req = DsqpRequest {
        operation: op,
        table: "fp".into(),
        via: via(txn),
        ..Default::default()
    };
    e.execute(&req).map(|_| ())
}

fn delete_row(e: &DsqpExecutor, txn: &str) {
    let req = DsqpRequest {
        operation: DsqpOperation::Delete,
        table: "fp".into(),
        via: via(txn),
        filters: HashMap::from([("id".to_string(), json!(1))]),
        ..Default::default()
    };
    let r = e.execute(&req).expect("buffered delete");
    assert!(r.error.is_none(), "{:?}", r.error);
}

#[test]
fn delete_read_set_detects_lost_update() {
    // T1 删除决策（缓冲 Delete，读集登记 key 1）后，**绕过表锁的并发写**
    // 改同一行并提交（GC/分布式 apply/特权直写等非锁路径——同 key 写写
    // 在锁层本就互斥，OCC 读集兜底的正是锁覆盖不到的写入面），T1 提交必须
    // 被 OCC 拒绝。读集不登记时此场景静默吞并发写（删除决策基线失真）。
    crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("root")),
        None,
        || {
            let e = executor();
            let t1 = begin(&e);
            delete_row(&e, &t1);
            // 并发改行：模拟一次非锁路径的并发提交（产品并发提交必 bump——
            // 快路径不变量同构，见 transaction_tests 同款注释）
            e.storage
                .update("fp", 1, HashMap::from([("v".to_string(), json!(777))]))
                .expect("concurrent write");
            e.bump_generation("fp");
            let err = end_txn(&e, DsqpOperation::Commit, &t1)
                .expect_err("T1 提交必须检出读集冲突（delete 读集登记）");
            assert!(
                err.to_string().contains("OCC") || err.to_string().contains("conflict"),
                "{err}"
            );
            // 并发写存活（T1 的删除被回滚，未覆盖对方成果）
            let row = e.storage.get("fp", 1).unwrap().expect("行未被 T1 删掉");
            let v = row
                .field_names
                .iter()
                .zip(row.values.iter())
                .find(|(n, _)| n.as_str() == "v")
                .map(|(_, v)| v.to_json_value());
            assert_eq!(v, Some(json!(777)), "并发提交的写不被丢失删除覆盖");
        },
    );
}

#[test]
fn delete_without_concurrent_change_commits_clean() {
    // 控制组：无并发改行 → delete 读集登记不误伤（提交成功、行删除）
    crate::auth::principal_context::scope_with_auth_sync(
        Some(crate::auth::Principal::super_admin("root")),
        None,
        || {
            let e = executor();
            let t1 = begin(&e);
            delete_row(&e, &t1);
            end_txn(&e, DsqpOperation::Commit, &t1).expect("无冲突提交成功");
            assert!(e.storage.get("fp", 1).unwrap().is_none(), "行已删");
        },
    );
}
