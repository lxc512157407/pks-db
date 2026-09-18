//! execute_batch_transaction flush 失败臂 failpoint 测试（plan41.1 P0 批次N）。
//!
//! 覆盖批次D 修复引入的 F4 刷盘失败回滚臂：工作集刷盘失败 → 存储回滚 +
//! 释放表写锁 + 清 TTL 时间表 + Err 传播。

#![cfg(feature = "failpoints")]

use crate::protocol::operation::DsqpOperation;
use crate::protocol::DsqpRequest;
use crate::DsqpExecutor;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;

fn failpoint_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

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

fn insert_req(id: i64) -> DsqpRequest {
    DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "tx".into(),
        data: json!({"id": id}),
        ..Default::default()
    }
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

#[test]
fn batch_txn_flush_failure_rolls_back_and_releases_locks() {
    let _fp = failpoint_lock();
    let e = executor();
    as_admin(&e, |e| {
        let ops = vec![insert_req(1), insert_req(2)];
        let batch = crate::protocol::DsqpBatchTransaction {
            operations: ops,
            isolation_level: None,
            timeout_ms: None,
        };

        fail::cfg("txn_flush_workspace", "return").unwrap();
        let r = e.execute_batch_transaction(&batch);
        fail::cfg("txn_flush_workspace", "off").unwrap();

        let err = r.err().expect("flush 失败必须 Err");
        assert!(err.to_string().contains("txn_flush_workspace"), "{err}");
        // 回滚臂：无数据落盘
        assert!(e.storage.scan("tx").unwrap().is_empty(), "flush 失败不得落盘");
        // 表写锁已释放：后续写立即成功
        let mut follow = insert_req(3);
        follow.via = HashMap::new();
        e.execute(&follow).expect("锁须已释放");
    })
}
