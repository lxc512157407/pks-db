//! 校验体系补课 ④：PAX 写路径故障注入测试（fail-rs）。
//!
//! 覆盖两个注入点（`failpoints` feature 门控，生产构建零开销）：
//! 1. `pax_flush_write`：检查点 flush 写入前失败 → 调用方得 Err，
//!    目标 .pax 保持原状（旧文件完整可读），tmp 文件被清理。
//! 2. `pax_block_write`：块写入循环中失败 → 同上（部分写入的 tmp 被清理，
//!    旧文件不受影响——原子写语义 = 要么旧要么新，绝无中间态）。
//!
//! 运行：cargo test -p pks-storage --features failpoints --test pax_failpoints_tests

#![cfg(feature = "failpoints")]

use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_storage::pax_backend::PaxBackend;

fn entity() -> EntityDef {
    EntityDef {
        table_name: "fp_t".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "note".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 建库 + 插入 N 行 + 首次 flush（产出合法 v3 文件），返回 (dir, db)。
fn setup(n: usize) -> (tempfile::TempDir, PaxBackend) {
    let dir = tempfile::tempdir().unwrap();
    let db = PaxBackend::open_path(dir.path()).unwrap();
    db.create_table(&entity()).unwrap();
    for i in 0..n as i64 {
        let mut row = std::collections::HashMap::new();
        row.insert("id".to_string(), serde_json::json!(i));
        row.insert("note".to_string(), serde_json::json!(format!("n{}", i % 17)));
        db.insert("fp_t", i, row).unwrap();
    }
    db.save(dir.path()).unwrap();
    (dir, db)
}

fn load_row_count(dir: &std::path::Path) -> usize {
    let db = PaxBackend::open_path(dir).unwrap();
    db.scan_columns("fp_t", &[])
        .unwrap()
        .iter()
        .map(|c| c.num_rows())
        .sum()
}

/// 注入点 1：flush 写入前失败——旧文件必须保持完整可读。
#[test]
fn failpoint_pax_flush_write_keeps_old_file() {
    let (dir, db) = setup(1500);
    assert_eq!(load_row_count(dir.path()), 1500);

    fail::cfg("pax_flush_write", "return").unwrap();
    let result = db.save(dir.path());
    fail::cfg("pax_flush_write", "off").unwrap();
    assert!(result.is_err(), "注入失败必须上抛 Err");

    // 旧文件完好：重开行数不变
    assert_eq!(load_row_count(dir.path()), 1500, "目标文件不得被破坏");
    // tmp 清理：目录内无 PID+TID 命名残留
    let tmp_files: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
        .collect();
    assert!(tmp_files.is_empty(), "写入失败后 tmp 必须清理");
}

/// 注入点 2：块写入循环中失败——同样原子语义 + tmp 清理。
#[test]
fn failpoint_pax_block_write_keeps_old_file() {
    let (dir, db) = setup(1500);
    assert_eq!(load_row_count(dir.path()), 1500);

    fail::cfg("pax_block_write", "return").unwrap();
    let result = db.save(dir.path());
    fail::cfg("pax_block_write", "off").unwrap();
    assert!(result.is_err(), "注入失败必须上抛 Err");
    assert_eq!(load_row_count(dir.path()), 1500, "目标文件不得被破坏");
    let tmp_files: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().contains(".tmp"))
        .collect();
    assert!(tmp_files.is_empty(), "写入失败后 tmp 必须清理");
}

/// 对照组：无注入时 flush 正常（failpoint 关闭后路径恢复）。
#[test]
fn failpoints_off_flush_works() {
    let (dir, db) = setup(300);
    for i in 300..600i64 {
        let mut row = std::collections::HashMap::new();
        row.insert("id".to_string(), serde_json::json!(i));
        row.insert("note".to_string(), serde_json::json!("delta"));
        db.insert("fp_t", i, row).unwrap();
    }
    db.save(dir.path()).unwrap();
    assert_eq!(load_row_count(dir.path()), 600);
}
