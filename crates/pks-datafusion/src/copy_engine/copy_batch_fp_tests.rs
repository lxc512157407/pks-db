use super::*;
use crate::engine::PksDb;
use crate::storage::pks_backend::StorageBackend as _;
use std::collections::HashMap;

/// fail::cfg 是进程级全局态：串行锁防测试间互相干扰
///（transaction_state_fp_tests 同款模式）
fn failpoint_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn db_with_table() -> PksDb {
    let db = PksDb::open_memory().expect("open_memory");
    let entity = crate::entity::EntityDef {
        table_name: "t_fp".into(),
        fields: vec![crate::entity::FieldDef {
            name: "id".into(),
            field_type: crate::entity::FieldType::I64,
            primary_key: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    use crate::storage::pks_backend::StorageBackend as _;
    db.storage_handle()
        .create_table(&entity)
        .expect("create_table");
    db
}

fn rows(pairs: &[(i64, i64)]) -> Vec<(i64, HashMap<String, serde_json::Value>)> {
    pairs
        .iter()
        .map(|(k, v)| {
            (
                *k,
                HashMap::from([("id".to_string(), serde_json::json!(v))]),
            )
        })
        .collect()
}

#[test]
fn failpoint_injection_fails_batch_write() {
    let _fp = failpoint_lock();
    let db = db_with_table();
    fail::cfg("copy_batch_write", "return").unwrap();

    let err = CopyEngine::write_batch_isolating_errors(
        db.storage_handle().as_ref(),
        "t_fp",
        &rows(&[(1, 1), (2, 2)]),
        WriteMode::Append,
    )
    .expect_err("注入期间批次写入必须 Err");
    fail::cfg("copy_batch_write", "off").unwrap();

    assert!(
        err.to_string().contains("copy_batch_write"),
        "错误须来自注入点，got: {err}"
    );
    // 注入失败 = 该批未写入（0 行落库）
    let scan = db.storage_handle().scan("t_fp").expect("scan");
    assert!(scan.is_empty(), "注入失败的批次不得有数据落盘");
}

#[test]
fn midpoint_interrupt_keeps_committed_batches_visible() {
    // 中途断契约：批1 正常提交 → 批2 注入 Err 中断 → 批1 数据仍可见
    let _fp = failpoint_lock();
    let db = db_with_table();
    let storage = db.storage_handle();

    // 批1：正常写入（failpoint 关闭态）
    let (ok, skip) = CopyEngine::write_batch_isolating_errors(
        storage.as_ref(),
        "t_fp",
        &rows(&[(1, 1), (2, 2)]),
        WriteMode::Append,
    )
    .expect("批1 正常写入");
    assert_eq!((ok, skip), (2, 0));

    // 批2：failpoint 注入 → Err 上抛（模拟进程在批2 写入前崩溃）
    fail::cfg("copy_batch_write", "return").unwrap();
    let interrupted = CopyEngine::write_batch_isolating_errors(
        storage.as_ref(),
        "t_fp",
        &rows(&[(3, 3)]),
        WriteMode::Append,
    );
    fail::cfg("copy_batch_write", "off").unwrap();
    assert!(interrupted.is_err(), "批2 必须被注入中断");

    // 断点前已提交的批1 必须可见（不随 copy 中断回滚）
    let scan = storage.scan("t_fp").expect("scan");
    assert_eq!(scan.len(), 2, "批1 两行数据保留，实际 {} 行", scan.len());
}

#[test]
fn failpoint_off_passes_through_normally() {
    let _fp = failpoint_lock();
    let db = db_with_table();
    fail::cfg("copy_batch_write", "off").unwrap();

    let (ok, skip) = CopyEngine::write_batch_isolating_errors(
        db.storage_handle().as_ref(),
        "t_fp",
        &rows(&[(5, 5)]),
        WriteMode::Append,
    )
    .expect("off 态直通");
    assert_eq!((ok, skip), (1, 0), "failpoint 关闭零影响");
}
