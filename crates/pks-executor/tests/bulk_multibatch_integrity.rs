// F1 root-cause repro (wire_compare v11): after 10 BulkInsert batches x1000
// rows via pgwire, DF count(aid) = 2000/10000 (journal rows misaligned/null).
// All four bitcask-level insert paths are clean, so the defect is in the
// executor chain (execute_insert -> insert_persist -> insert_many_binary).
// This test drives the full executor chain and checks count(aid) == count(*).
use pks_executor::auth::{Principal, principal_context::scope_with_auth_sync};
use pks_executor::storage::bitcask_backend::BitcaskBackend;
use pks_executor::DsqpExecutor;
use pks_common::protocol_types::request::DsqpRequest;
use pks_common::protocol_types::types::{AggregateField, AggregateFunction, AggregateSpec};
use pks_common::protocol_types::DsqpOperation;
use serde_json::json;
use std::sync::Arc;

fn count_cols(ex: &DsqpExecutor, table: &str, col: &str) -> (u64, u64) {
    let req = DsqpRequest {
        operation: DsqpOperation::Aggregate,
        table: table.into(),
        data: json!({}),
        aggregate: Some(AggregateSpec {
            aggregates: vec![
                AggregateField { function: AggregateFunction::Count, field: Some(col.into()), alias: Some("c".into()) },
                AggregateField { function: AggregateFunction::Count, field: None, alias: Some("total".into()) },
            ],
            group_by: vec![],
            having: Default::default(),
        }),
        ..Default::default()
    };
    let resp = ex.execute(&req).unwrap();
    let row = resp.data.first().cloned().unwrap_or_default();
    let c = row.get("c").and_then(|v| v.as_u64()).unwrap_or(0);
    let total = row.get("total").and_then(|v| v.as_u64()).unwrap_or(0);
    (total, c)
}

#[test]
fn bulk_insert_ten_batches_integrity() {
    scope_with_auth_sync(Some(Principal::super_admin("f1-repro")), None, || {
        let ex = DsqpExecutor::new(Arc::new(BitcaskBackend::open_memory().unwrap()))
            .with_admin_enabled(true)
            .with_authorizer(Arc::new(pks_executor::auth::rbac::DenyAllAuthorizer));
        let create = DsqpRequest {
            operation: DsqpOperation::Admin,
            table: "acc".into(),
            action: Some("create_table".into()),
            data: json!({
                "table_name": "acc",
                "fields": [
                    {"name": "aid", "field_type": "I64", "primary_key": true, "nullable": false},
                    {"name": "bid", "field_type": "I64"},
                    {"name": "abalance", "field_type": "I64"},
                    {"name": "filler", "field_type": "String"}
                ]
            }),
            ..Default::default()
        };
        let resp = ex.execute(&create).unwrap();
        assert!(resp.error.is_none(), "create: {:?}", resp.error);

        for batch in 0..10 {
            let start = batch * 1000 + 1;
            let rows: Vec<serde_json::Value> = (start..start + 1000)
                .map(|g| json!({"aid": g, "bid": 1, "abalance": 0, "filler": ""}))
                .collect();
            let ins = DsqpRequest {
                operation: DsqpOperation::BulkInsert,
                table: "acc".into(),
                data: json!(rows),
                ..Default::default()
            };
            let resp = ex.execute(&ins).unwrap();
            assert!(resp.error.is_none(), "batch {}: {:?}", batch + 1, resp.error);
            let (total, c) = count_cols(&ex, "acc", "aid");
            eprintln!("batch {}: count(*)={} count(aid)={}", batch + 1, total, c);
            assert_eq!(c, total, "batch {} journal row misaligned (aid null)", batch + 1);
        }
    });
}

#[test]
fn bulk_then_double_update_integrity() {
    scope_with_auth_sync(Some(Principal::super_admin("f1-repro2")), None, || {
        let ex = DsqpExecutor::new(Arc::new(BitcaskBackend::open_memory().unwrap()))
            .with_admin_enabled(true)
            .with_authorizer(Arc::new(pks_executor::auth::rbac::DenyAllAuthorizer));
        let create = DsqpRequest {
            operation: DsqpOperation::Admin,
            table: "acc".into(),
            action: Some("create_table".into()),
            data: json!({
                "table_name": "acc",
                "fields": [
                    {"name": "aid", "field_type": "I64", "primary_key": true, "nullable": false},
                    {"name": "bid", "field_type": "I64"},
                    {"name": "abalance", "field_type": "I64"},
                    {"name": "filler", "field_type": "String"}
                ]
            }),
            ..Default::default()
        };
        ex.execute(&create).unwrap();

        for batch in 0..10 {
            let start = batch * 1000 + 1;
            let rows: Vec<serde_json::Value> = (start..start + 1000)
                .map(|g| json!({"aid": g, "bid": 1, "abalance": 0, "filler": ""}))
                .collect();
            let ins = DsqpRequest {
                operation: DsqpOperation::BulkInsert,
                table: "acc".into(),
                data: json!(rows),
                ..Default::default()
            };
            ex.execute(&ins).unwrap();
        }

        // production bad-row sequence: literal set + negative arith on row 2
        let mut f = std::collections::HashMap::new();
        f.insert("aid".to_string(), json!(2));
        let lit = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "acc".into(),
            data: json!({"abalance": 500}),
            filters: f.clone(),
            ..Default::default()
        };
        ex.execute(&lit).unwrap();
        let neg = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "acc".into(),
            data: json!({"abalance": {"$add": -700}}),
            filters: f.clone(),
            ..Default::default()
        };
        let resp = ex.execute(&neg).unwrap();
        assert!(resp.error.is_none(), "neg update: {:?}", resp.error);

        // point read integrity
        let sel = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "acc".into(),
            data: json!({}),
            filters: f,
            ..Default::default()
        };
        let out = ex.execute(&sel).unwrap();
        let (total, c) = count_cols(&ex, "acc", "aid");
        eprintln!("after double-touch: count(*)={} count(aid)={} sel_rows={}", total, c, out.data.len());
        assert_eq!(out.data.len(), 1, "PK 点查丢行: {:?}", out.data);
        assert_eq!(c, total, "aid 列错位: count(aid)={}", c);
    });
}

#[test]
fn bulk_double_touch_sub_form() {
    // 生产精确形态：literal SET + $sub（translate fold 的 + -X 产物）
    scope_with_auth_sync(Some(Principal::super_admin("f1-repro3")), None, || {
        let ex = DsqpExecutor::new(Arc::new(BitcaskBackend::open_memory().unwrap()))
            .with_admin_enabled(true)
            .with_authorizer(Arc::new(pks_executor::auth::rbac::DenyAllAuthorizer));
        let create = DsqpRequest {
            operation: DsqpOperation::Admin,
            table: "acc".into(),
            action: Some("create_table".into()),
            data: json!({
                "table_name": "acc",
                "fields": [
                    {"name": "aid", "field_type": "I64", "primary_key": true, "nullable": false},
                    {"name": "bid", "field_type": "I64"},
                    {"name": "abalance", "field_type": "I64"},
                    {"name": "filler", "field_type": "String"}
                ]
            }),
            ..Default::default()
        };
        ex.execute(&create).unwrap();
        for batch in 0..10 {
            let start = batch * 1000 + 1;
            let rows: Vec<serde_json::Value> = (start..start + 1000)
                .map(|g| json!({"aid": g, "bid": 1, "abalance": 0, "filler": ""}))
                .collect();
            let ins = DsqpRequest {
                operation: DsqpOperation::BulkInsert,
                table: "acc".into(),
                data: json!(rows),
                ..Default::default()
            };
            ex.execute(&ins).unwrap();
        }
        let mut f = std::collections::HashMap::new();
        f.insert("aid".to_string(), json!(2));
        // 第 1 触碰：字面量
        let lit = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "acc".into(),
            data: json!({"abalance": 500}),
            filters: f.clone(),
            ..Default::default()
        };
        ex.execute(&lit).unwrap();
        // 第 2 触碰：$sub 700（生产 + -700 的折叠产物）
        let sub = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "acc".into(),
            data: json!({"abalance": {"$sub": 700}}),
            filters: f.clone(),
            ..Default::default()
        };
        let resp = ex.execute(&sub).unwrap();
        assert!(resp.error.is_none(), "sub update: {:?}", resp.error);
        let sel = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "acc".into(),
            data: json!({}),
            filters: f,
            ..Default::default()
        };
        let out = ex.execute(&sel).unwrap();
        let (total, c) = count_cols(&ex, "acc", "aid");
        eprintln!("sub form: count(*)={} count(aid)={} sel_rows={}", total, c, out.data.len());
        assert_eq!(out.data.len(), 1, "PK 点查丢行: {:?}", out.data);
        assert_eq!(c, total, "aid 错位: count(aid)={}", c);
    });
}

#[test]
fn bulk_then_negative_via_translator_shaped_filters() {
    // 100% 形态对齐：filters 由 sqlparser 语义（字符串 key "aid"）+
    // data 是 translate 产物。此前测试手工构造可能走偏（如 key 大小写）。
    scope_with_auth_sync(Some(Principal::super_admin("f1-repro4")), None, || {
        let ex = DsqpExecutor::new(Arc::new(BitcaskBackend::open_memory().unwrap()))
            .with_admin_enabled(true)
            .with_authorizer(Arc::new(pks_executor::auth::rbac::DenyAllAuthorizer));
        let create = DsqpRequest {
            operation: DsqpOperation::Admin,
            table: "acc".into(),
            action: Some("create_table".into()),
            data: json!({
                "table_name": "acc",
                "fields": [
                    {"name": "aid", "field_type": "I64", "primary_key": true, "nullable": false},
                    {"name": "bid", "field_type": "I64"},
                    {"name": "abalance", "field_type": "I64"},
                    {"name": "filler", "field_type": "String"}
                ]
            }),
            ..Default::default()
        };
        ex.execute(&create).unwrap();
        for batch in 0..10 {
            let start = batch * 1000 + 1;
            let rows: Vec<serde_json::Value> = (start..start + 1000)
                .map(|g| json!({"aid": g, "bid": 1, "abalance": 0, "filler": ""}))
                .collect();
            let ins = DsqpRequest {
                operation: DsqpOperation::BulkInsert,
                table: "acc".into(),
                data: json!(rows),
                ..Default::default()
            };
            ex.execute(&ins).unwrap();
        }
        // 生产 filters 形态：WHERE aid = 2 → {"aid": Number(2)}
        let mut f = std::collections::HashMap::new();
        f.insert("aid".to_string(), json!(2));
        let lit = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "acc".into(),
            data: json!({"abalance": 500}),
            filters: f.clone(),
            ..Default::default()
        };
        ex.execute(&lit).unwrap();
        // 负数折叠产物
        let neg = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "acc".into(),
            data: json!({"abalance": {"$sub": 700}}),
            filters: f.clone(),
            ..Default::default()
        };
        ex.execute(&neg).unwrap();
        let sel = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "acc".into(),
            data: json!({}),
            filters: f,
            ..Default::default()
        };
        let out = ex.execute(&sel).unwrap();
        eprintln!("translator-shaped: sel_rows={} first={:?}", out.data.len(), out.data.first());
        let (total, c) = count_cols(&ex, "acc", "aid");
        assert_eq!(out.data.len(), 1);
        assert_eq!(c, total, "count(aid)={c} < count(*)={total}");
    });
}

#[test]
fn concurrent_reads_with_updates_integrity() {
    // 线上真实负载 = UPDATE（psql 会话）与 pgbench 4 并发点查交错。
    // 串行全绿；并发下 record_cache/Arc<Row> 共享写回可能踩
    // plan53 §2.1 快照共享的不变式。
    use std::sync::Arc as StdArc;
    scope_with_auth_sync(Some(Principal::super_admin("f1-repro5")), None, || {
        let ex = StdArc::new(
            DsqpExecutor::new(Arc::new(BitcaskBackend::open_memory().unwrap()))
                .with_admin_enabled(true)
                .with_authorizer(Arc::new(pks_executor::auth::rbac::DenyAllAuthorizer)),
        );
        let create = DsqpRequest {
            operation: DsqpOperation::Admin,
            table: "acc".into(),
            action: Some("create_table".into()),
            data: json!({
                "table_name": "acc",
                "fields": [
                    {"name": "aid", "field_type": "I64", "primary_key": true, "nullable": false},
                    {"name": "bid", "field_type": "I64"},
                    {"name": "abalance", "field_type": "I64"},
                    {"name": "filler", "field_type": "String"}
                ]
            }),
            ..Default::default()
        };
        ex.execute(&create).unwrap();
        for batch in 0..10 {
            let start = batch * 1000 + 1;
            let rows: Vec<serde_json::Value> = (start..start + 1000)
                .map(|g| json!({"aid": g, "bid": 1, "abalance": 0, "filler": ""}))
                .collect();
            let ins = DsqpRequest {
                operation: DsqpOperation::BulkInsert,
                table: "acc".into(),
                data: json!(rows),
                ..Default::default()
            };
            ex.execute(&ins).unwrap();
        }

        // 并发读集群：8 线程持续点查全表随机 key
        let mut handles = Vec::new();
        for t in 0..8 {
            let ex2 = StdArc::clone(&ex);
            handles.push(std::thread::spawn(move || {
                for i in 0..200 {
                    let key = ((t * 977 + i * 131) % 10000) + 1;
                    let mut f = std::collections::HashMap::new();
                    f.insert("aid".to_string(), json!(key));
                    let sel = DsqpRequest {
                        operation: DsqpOperation::Select,
                        table: "acc".into(),
                        data: json!({}),
                        filters: f,
                        ..Default::default()
                    };
                    let _ = ex2.execute(&sel);
                }
            }));
        }

        // 主线程：对 aid=2 字面量 SET + 负数算术
        let mut f = std::collections::HashMap::new();
        f.insert("aid".to_string(), json!(2));
        let lit = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "acc".into(),
            data: json!({"abalance": 500}),
            filters: f.clone(),
            ..Default::default()
        };
        ex.execute(&lit).unwrap();
        let neg = DsqpRequest {
            operation: DsqpOperation::Update,
            table: "acc".into(),
            data: json!({"abalance": {"$sub": 700}}),
            filters: f.clone(),
            ..Default::default()
        };
        ex.execute(&neg).unwrap();

        for h in handles {
            h.join().unwrap();
        }
        let sel = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "acc".into(),
            data: json!({}),
            filters: f,
            ..Default::default()
        };
        let out = ex.execute(&sel).unwrap();
        let (total, c) = count_cols(&ex, "acc", "aid");
        eprintln!("concurrent: sel_rows={} total={} aid_cnt={}", out.data.len(), total, c);
        assert_eq!(out.data.len(), 1, "并发下 PK 点查丢行: {:?}", out.data.first());
        assert_eq!(c, total, "并发下 aid 错位");
    });
}
