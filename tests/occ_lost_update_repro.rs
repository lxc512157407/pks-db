//! 并发丢失更新最小复现（plan47/plan41 tpcc 守恒律违例定位，2026-09-05）
//!
//! 场景：N 线程对同一行做显式事务 RMW（begin→read→update→commit）。
//! 正确语义（OCC first-committer-wins / 2PL 串行化）：无论提交/中止比例如何，
//! 终值恒等于**成功提交的增量之和**（守恒律）；丢失更新 = 终值 ≠ Σ成功增量。
//!
//! 复跑：
//! ```text
//! cargo test --test occ_lost_update_repro --features sql-full -- --test-threads=1 --nocapture
//! ```
#![cfg(feature = "sql-full")]

use pks_db::auth::{scope_principal, Principal};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::PksDb;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

fn entity() -> EntityDef {
    EntityDef {
        table_name: "occ_rmw_repro".into(),
        cluster_by: None,
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "bal".into(), field_type: FieldType::I64, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }
}

fn exec(db: &PksDb, req: DsqpRequest) -> Result<Vec<HashMap<String, Value>>, String> {
    db.execute(&req).map_err(|e| e.to_string()).and_then(|resp| {
        if resp.status == "success" {
            Ok(resp.data)
        } else {
            Err(resp.error.unwrap_or_else(|| "unknown".into()))
        }
    })
}

fn begin(db: &PksDb) -> Result<String, String> {
    let rows = exec(db, DsqpRequest { operation: DsqpOperation::Begin, ..Default::default() })?;
    rows.first()
        .and_then(|r| r.get("transaction_id"))
        .and_then(Value::as_str)
        .map(String::from)
        .ok_or_else(|| "no txn id".into())
}

fn with_txn(mut req: DsqpRequest, txn: &str) -> DsqpRequest {
    req.via.insert("transaction_id".into(), txn.into());
    req
}

/// 单笔"转账式"RMW：read(id=1).bal → write bal+delta，事务包裹。
/// 返回 Ok(delta) 表示已提交；Err 表示任意一步失败（事务已尽力 rollback）。
fn rmw(db: &PksDb, delta: i64) -> Result<i64, String> {
    let txn = begin(db)?;
    let result = (|| -> Result<(), String> {
        let rows = exec(
            db,
            with_txn(
                DsqpRequest {
                    operation: DsqpOperation::Select,
                    table: "occ_rmw_repro".into(),
                    filters: [("id".into(), json!(1))].into(),
                    ..Default::default()
                },
                &txn,
            ),
        )?;
        let bal = rows
            .first()
            .and_then(|r| r.get("bal"))
            .and_then(Value::as_i64)
            .ok_or("read failed")?;
        exec(
            db,
            with_txn(
                DsqpRequest {
                    operation: DsqpOperation::Update,
                    table: "occ_rmw_repro".into(),
                    filters: [("id".into(), json!(1))].into(),
                    data: json!({ "bal": bal + delta }),
                    ..Default::default()
                },
                &txn,
            ),
        )?;
        exec(
            db,
            with_txn(
                DsqpRequest { operation: DsqpOperation::Commit, ..Default::default() },
                &txn,
            ),
        )?;
        Ok(())
    })();
    match result {
        Ok(()) => Ok(delta),
        Err(e) => {
            let _ = exec(
                db,
                with_txn(
                    DsqpRequest { operation: DsqpOperation::Rollback, ..Default::default() },
                    &txn,
                ),
            );
            Err(e)
        }
    }
}

fn read_bal(db: &PksDb) -> i64 {
    let rows = exec(
        db,
        DsqpRequest {
            operation: DsqpOperation::Select,
            table: "occ_rmw_repro".into(),
            filters: [("id".into(), json!(1))].into(),
            ..Default::default()
        },
    )
    .expect("read");
    rows.first()
        .and_then(|r| r.get("bal"))
        .and_then(Value::as_i64)
        .expect("bal")
}

#[test]
fn concurrent_rmw_must_conserve() {
    let db = Arc::new(PksDb::open_memory().expect("open"));
    db.create_table(entity()).expect("create");

    let rt = tokio::runtime::Runtime::new().expect("rt");
    rt.block_on(scope_principal(Some(Principal::super_admin("occ-repro")), async {
        exec(
            &db,
            DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "occ_rmw_repro".into(),
                data: json!({ "id": 1, "bal": 0i64 }),
                ..Default::default()
            },
        )
        .expect("seed");
    }));

    const THREADS: usize = 4;
    const PER_THREAD: usize = 250;
    let committed_sum = Arc::new(AtomicU64::new(0));
    let committed_cnt = Arc::new(AtomicU64::new(0));
    let aborted_cnt = Arc::new(AtomicU64::new(0));

    let mut handles = Vec::new();
    for t in 0..THREADS {
        let db = db.clone();
        let sum = committed_sum.clone();
        let ok = committed_cnt.clone();
        let ab = aborted_cnt.clone();
        handles.push(std::thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().expect("rt");
            rt.block_on(scope_principal(Some(Principal::super_admin("occ-repro")), async {
                for i in 0..PER_THREAD {
                    // 正负交替使期望终值有符号，防偶发 0 掩盖对称丢失
                    let delta: i64 = if (t + i) % 2 == 0 { 1 } else { -1 };
                    match rmw(&db, delta) {
                        Ok(d) => {
                            sum.fetch_add(d as u64, Ordering::Relaxed);
                            ok.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(_) => {
                            ab.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                }
            }));
        }));
    }
    for h in handles {
        h.join().expect("join");
    }

    let rt = tokio::runtime::Runtime::new().expect("rt");
    let final_bal = rt.block_on(scope_principal(Some(Principal::super_admin("occ-repro")), async {
        read_bal(&db)
    }));

    // committed_sum 是 AtomicU64 累加带符号 delta——用 i64 读回（回绕在此量级不可能）
    let committed_total = committed_sum.load(Ordering::Relaxed) as i64;
    println!(
        "[occ-repro] committed={} aborted={} committed_total={} final_bal={} diff={}",
        committed_cnt.load(Ordering::Relaxed),
        aborted_cnt.load(Ordering::Relaxed),
        committed_total,
        final_bal,
        final_bal - committed_total
    );
    assert_eq!(
        final_bal, committed_total,
        "丢失更新：终值({final_bal}) ≠ 成功提交增量之和({committed_total})"
    );
}
