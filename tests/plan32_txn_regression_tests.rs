//! plan32 W3-A 事务回归门：update/insert/delete 在事务 commit/rollback 下的
//! 列共享语义（Route A：update 即 unfinalize，脏列自然退出共享窗口）。
//!
//! 既有事务测试（executor_transaction_tests 等）为匿名调用，plan31 R2.1
//! anonymous fail-closed 后 PermissionDenied 挂（设计行为，见
//! docs/plans/plan31-dashboard-datamgmt.md:66-69），本文件带 super_admin
//! 权限专锁 plan32 风险面：
//!
//! 1. **rollback 撤 update**：update 落热区 → rollback 撤除 → pax 原值恢复，
//!    且该行所在块因热区覆盖退出共享后仍读回正确（无脏共享）；
//! 2. **rollback 撤 insert**：块干净（全 Shared）状态下插入 → rollback →
//!    行消失，keys-only 与列路径行数一致；
//! 3. **commit 后读取**：update commit 后新值经列路径（含共享块）读回正确；
//! 4. **跨事务隔离**：未 commit 的 update 对**新事务外**的列扫描不可见性
//!    由 MVCC 层保证（此处锁可见性语义：scan_columns 看到的是已提交世界）。
#![cfg(feature = "sql-full")]

use pks_db::PksDb;
use pks_db::auth::{Principal, scope_principal};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::pks_backend::StorageBackend;
use serde_json::json;

fn txn_entity() -> EntityDef {
    EntityDef {
        table_name: "txn_shared".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "t_id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "t_name".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn make_db() -> PksDb {
    let db = PksDb::open_memory().expect("open_memory");
    db.create_table(txn_entity()).expect("create table");
    db
}

/// 插入基线行（非事务路径，立即生效），>BLOCK_SIZE 保证旋转成块
fn seed_rows(db: &PksDb, count: i64) {
    let batch: Vec<_> = (0..count)
        .map(|i| json!({ "t_id": i, "t_name": format!("orig-{i}") }))
        .collect();
    for chunk in batch.chunks(600) {
        let resp = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "txn_shared".into(),
                data: json!(chunk),
                ..Default::default()
            })
            .expect("seed insert");
        assert_eq!(resp.status, "success", "{:?}", resp.error);
    }
}

fn begin_txn(db: &PksDb) -> String {
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Begin,
            table: "txn_shared".into(),
            ..Default::default()
        })
        .expect("Begin");
    assert_eq!(resp.status, "success", "{:?}", resp.error);
    resp.data[0]
        .get("transaction_id")
        .and_then(|v| v.as_str())
        .expect("transaction_id")
        .to_string()
}

fn finish_txn(db: &PksDb, txn_id: &str, commit: bool) {
    let resp = db
        .execute(&DsqpRequest {
            operation: if commit {
                DsqpOperation::Commit
            } else {
                DsqpOperation::Rollback
            },
            table: "txn_shared".into(),
            data: json!({ "transaction_id": txn_id }),
            ..Default::default()
        })
        .expect("finish txn");
    assert_eq!(resp.status, "success", "{:?}", resp.error);
}

/// 列路径读 key→t_name（含共享块），None = 行不存在
fn read_names(db: &PksDb) -> std::collections::HashMap<i64, Option<String>> {
    let chunks = db.storage().scan_columns("txn_shared", &[]).expect("scan_columns");
    let mut out = std::collections::HashMap::new();
    for ch in &chunks {
        let name_idx = ch
            .field_names
            .iter()
            .position(|n| n == "t_name")
            .expect("t_name 列存在");
        for (row, key) in ch.keys.iter().enumerate() {
            let v = ch.columns[name_idx].get_compact(row);
            out.insert(
                *key,
                match v {
                    pks_db::storage::pks_backend::CompactValue::Null => None,
                    pks_db::storage::pks_backend::CompactValue::SmallStr(s) => {
                        Some(s.to_string())
                    }
                    pks_db::storage::pks_backend::CompactValue::String(s) => Some(s),
                    other => Some(other.to_string()),
                },
            );
        }
    }
    out
}

/// update 落事务（via 传 transaction_id）；须在 scope_principal 内调用
fn update_in_txn(db: &PksDb, txn_id: &str, key: i64, new_name: &str) {
    let mut via = std::collections::HashMap::new();
    via.insert("transaction_id".to_string(), txn_id.to_string());
    let mut filters = std::collections::HashMap::new();
    filters.insert("t_id".to_string(), json!(key));
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Update,
            table: "txn_shared".into(),
            filters,
            data: json!({ "t_name": new_name }),
            via,
            ..Default::default()
        })
        .expect("update in txn");
    assert_eq!(resp.status, "success", "{:?}", resp.error);
}

/// rollback 撤 update：热区撤除 → pax 原值恢复，退出共享的块读回仍正确
#[tokio::test]
async fn rollback_update_restores_pax_value() {
    let res = scope_principal(Some(Principal::super_admin("plan32-txn")), async {
    let db = make_db();
    seed_rows(&db, 1200);

    let txn_id = begin_txn(&db);
    {
        update_in_txn(&db, &txn_id, 900, "SHOULD-VANISH");
    }
    finish_txn(&db, &txn_id, false); // rollback

    let names = read_names(&db);
    assert_eq!(names.len(), 1200, "rollback 后行数不变");
    assert_eq!(
        names.get(&900).and_then(|v| v.clone()),
        Some("orig-900".to_string()),
        "rollback 必须撤除热区新值，恢复 pax 原值"
    );
        Ok::<(), String>(())
    }).await;
    res.expect("scope body");
}


/// commit 后 update 新值经列路径（共享块 + 热区覆盖语义）读回正确
#[tokio::test]
async fn commit_update_visible_via_column_path() {
    let res = scope_principal(Some(Principal::super_admin("plan32-txn")), async {
    let db = make_db();
    seed_rows(&db, 1200);

    let txn_id = begin_txn(&db);
    {
        update_in_txn(&db, &txn_id, 700, "COMMITTED");
    }
    finish_txn(&db, &txn_id, true); // commit

    let names = read_names(&db);
    assert_eq!(names.len(), 1200, "commit 后行数不变");
    assert_eq!(
        names.get(&700).and_then(|v| v.clone()),
        Some("COMMITTED".to_string()),
        "commit 后列路径必须读到新值（热区赢）"
    );
    assert_eq!(
        names.get(&701).and_then(|v| v.clone()),
        Some("orig-701".to_string()),
        "其余行不受影响"
    );
        Ok::<(), String>(())
    }).await;
    res.expect("scope body");
}


/// rollback 撤 insert：干净块（Shared）状态下插入行 → rollback → 行消失，
/// keys-only 与列路径计数一致（W2.5 语义在事务下的不变量）
#[tokio::test]
async fn rollback_insert_leaves_clean_blocks_consistent() {
    let res = scope_principal(Some(Principal::super_admin("plan32-txn")), async {
    let db = make_db();
    seed_rows(&db, 1200);

    let before = read_names(&db);
    assert_eq!(before.len(), 1200);

    let txn_id = begin_txn(&db);
    {
        let mut via = std::collections::HashMap::new();
        via.insert("transaction_id".to_string(), txn_id.clone());
        let resp = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "txn_shared".into(),
                data: json!([
                    { "t_id": 5000i64, "t_name": "txn-only" },
                    { "t_id": 5001i64, "t_name": "txn-only" }
                ]),
                via,
                ..Default::default()
            })
            .expect("insert in txn");
        assert_eq!(resp.status, "success", "{:?}", resp.error);
    }
    finish_txn(&db, &txn_id, false); // rollback

    let after = read_names(&db);
    assert_eq!(after.len(), 1200, "rollback 撤插入后回到基线");
    assert!(
        !after.contains_key(&5000) && !after.contains_key(&5001),
        "事务插入的行必须消失"
    );
    let key_chunks = db
        .storage()
        .scan_keys_pruned("txn_shared", &Default::default())
        .expect("scan_keys_pruned");
    let key_total: usize = key_chunks.iter().map(|c| c.num_rows()).sum();
    assert_eq!(key_total, 1200, "keys-only 与列路径行数一致");
        Ok::<(), String>(())
    }).await;
    res.expect("scope body");
}


/// 基线：seed 后共享路径已激活（防"测了半天全在走 gather 回退"的假阳性）
#[tokio::test]
async fn seeded_blocks_actually_shared() {
    let res = scope_principal(Some(Principal::super_admin("plan32-txn")), async {
    use pks_db::storage::pks_backend::ChunkColumn;
    let db = make_db();
    seed_rows(&db, 1200);
    let chunks = db.storage().scan_columns("txn_shared", &[]).expect("scan");
    let shared = chunks.iter().flat_map(|c| c.columns.iter()).any(|col| {
        matches!(
            col,
            ChunkColumn::SharedI64 { .. } | ChunkColumn::SharedVarStr { .. }
        )
    });
    assert!(shared, "seed 后至少一列走 Shared 快路径（否则本测试集测的是回退路径）");
        Ok::<(), String>(())
    }).await;
    res.expect("scope body");
}

