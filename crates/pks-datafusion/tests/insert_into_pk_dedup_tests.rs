//! DF insert_into PK 判重契约（2026-10-09，BATCH 清偿）：INSERT INTO ... SELECT
//! 与 DSQP 单行通道 ensure_pk_unique 同语义——批内重复/存量撞键报 DuplicateKey，
//! 不再被 insert_many LWW 静默吞行。
//!
//! harness 同 pk_ordering_tests（PaxBackend::new_with_wal + dyn StorageBackend）。

use datafusion::prelude::SessionContext;
use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use std::collections::HashMap;
use std::sync::Arc;

fn entity() -> EntityDef {
    EntityDef {
        table_name: "dd".into(),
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
    }
}

struct Ctx {
    ctx: SessionContext,
    backend: Arc<dyn StorageBackend>,
    _dir: tempfile::TempDir,
}

fn setup(seed_rows: i64) -> Ctx {
    let dir = tempfile::tempdir().unwrap();
    let b = pks_storage::pax_backend::PaxBackend::new_with_wal(dir.path()).unwrap();
    b.create_table(&entity()).unwrap();
    for i in 1..=seed_rows {
        let mut v = HashMap::new();
        v.insert("id".to_string(), serde_json::json!(i));
        v.insert("v".to_string(), serde_json::json!(i * 10));
        b.insert("dd", i, v).unwrap();
    }
    let backend: Arc<dyn StorageBackend> = Arc::new(b);
    let ctx = SessionContext::new();
    let provider = pks_datafusion::pks_provider::PksTableProvider::new(
        Arc::clone(&backend),
        "dd",
        Arc::new(entity()),
    );
    ctx.register_table("dd", Arc::new(provider)).unwrap();
    Ctx { ctx, backend, _dir: dir }
}

async fn run_insert(ctx: &SessionContext, sql: &str) -> Result<(), String> {
    let df = ctx.sql(sql).await.map_err(|e| e.to_string())?;
    let _ = df.collect().await.map_err(|e| e.to_string())?;
    Ok(())
}

#[tokio::test]
async fn insert_into_batch_internal_duplicate_rejected() {
    // SELECT 产出含重复 PK → 批内判重拒绝（此前 LWW 静默吞行）
    let c = setup(0);
    let err = run_insert(&c.ctx, "INSERT INTO dd SELECT * FROM (VALUES (1, 10), (1, 11)) AS t(id, v)")
        .await
        .expect_err("批内重复 PK 必须拒绝");
    assert!(err.contains("Duplicate primary key"), "{err}");
    // 判重先于写入：拒绝后零落库
    assert_eq!(c.backend.scan("dd").unwrap().len(), 0, "不得部分写入");
}

#[tokio::test]
async fn insert_into_existing_key_conflict_rejected() {
    // 与存量撞键 → 拒绝（DSQP 单行路径同语义）
    let c = setup(2);
    let err = run_insert(&c.ctx, "INSERT INTO dd VALUES (1, 99)")
        .await
        .expect_err("与存量撞键必须拒绝");
    assert!(err.contains("Duplicate primary key"), "{err}");
    // 存量不被覆盖（v 仍 10）
    let row = c.backend.get("dd", 1).unwrap().unwrap();
    let v = row
        .iter()
        .find(|(n, _)| *n == "v")
        .map(|(_, v)| v.to_json_value());
    assert_eq!(v, Some(serde_json::json!(10)), "存量行不被 LWW 覆盖");
}

#[tokio::test]
async fn insert_into_distinct_keys_accepted() {
    // 控制组：唯一键正常写入（判重不误伤）
    let c = setup(1);
    run_insert(&c.ctx, "INSERT INTO dd VALUES (2, 20), (3, 30)")
        .await
        .expect("唯一键写入成功");
    assert_eq!(c.backend.scan("dd").unwrap().len(), 3, "seed 1 + 2 行");
}
