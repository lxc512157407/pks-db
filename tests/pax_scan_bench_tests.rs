//! PAX vs Bitcask 扫描性能对比测试
//!
//! 从 src/pax_scan_bench.rs 迁移（铁律 16：测试代码与正式代码分离）。
//! 验证 PAX 列式引擎在投影扫描、过滤扫描场景下相对 Bitcask 行式引擎的性能优势。

use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType, NamespaceMode};
use pks_db::storage::pks_backend::StorageBackend;
use std::collections::HashMap;
use std::time::Instant;

/// 构造双引擎实例并建表，返回 (Bitcask 实例, PAX 实例)。
fn setup() -> (PksDb, PksDb) {
    // Plan 4 P4.R1：实例隔离，PksDb 各自持有空 entity_graph
    let entity = EntityDef {
        table_name: "users".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "email".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "salary".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
            FieldDef {
                name: "status".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        relations: HashMap::new(),
        mode: NamespaceMode::Region,
        checks: std::collections::HashMap::new(),
    foreign_keys: std::collections::HashMap::new(),
    indexes: std::collections::HashMap::new(),
};

    let db_bc = PksDb::open_memory().expect("Bitcask 实例创建失败");
    db_bc
        .create_table(entity.clone())
        .expect("Bitcask 建表失败");

    let db_pax = PksDb::open_pax_memory().expect("PAX 实例创建失败");
    db_pax.create_table(entity.clone()).expect("PAX 建表失败");

    (db_bc, db_pax)
}

/// 向指定后端批量插入 n 行 6 列数据。
fn insert_data(storage: &dyn StorageBackend, n: i64) {
    for i in 0..n {
        let mut m = HashMap::new();
        m.insert("id".into(), serde_json::json!(i));
        m.insert("name".into(), serde_json::json!(format!("user_{i}")));
        m.insert(
            "email".into(),
            serde_json::json!(format!("user_{i}@example.com")),
        );
        m.insert("age".into(), serde_json::json!(25 + i % 50));
        m.insert(
            "salary".into(),
            serde_json::json!(50000.0 + i as f64 * 100.0),
        );
        m.insert("status".into(), serde_json::json!("active"));
        storage.insert("users", i, m).expect("插入应成功");
    }
}

/// 对比 Bitcask（行式）与 PAX（列式）在全扫、投影扫、过滤扫的耗时。
#[test]
#[ignore = "性能基准：cargo test --release --test pax_scan_bench_tests -- --ignored，详见 bench.md"]
fn compare_scan_performance() {
    let (db_bc, db_pax) = setup();
    let storage_bc = db_bc.storage();
    let storage_pax = db_pax.storage();

    let n: i64 = 10_000;
    insert_data(&*storage_bc, n);
    insert_data(&*storage_pax, n);
    storage_pax.flush().expect("PAX flush 失败");

    // Bitcask 全扫
    let t0 = Instant::now();
    for _ in 0..10 {
        storage_bc.scan("users").expect("Bitcask scan 失败");
    }
    let bc_scan = t0.elapsed().as_micros() as f64 / 10.0;

    // PAX 全扫（优化后：按列读取 + 旋转）
    let t0 = Instant::now();
    for _ in 0..10 {
        storage_pax.scan("users").expect("PAX scan 失败");
    }
    let pax_scan = t0.elapsed().as_micros() as f64 / 10.0;

    // PAX 投影扫描 2 列
    let t0 = Instant::now();
    for _ in 0..10 {
        storage_pax
            .scan_projected("users", &["name".into(), "age".into()])
            .expect("PAX 投影扫失败");
    }
    let pax_proj2 = t0.elapsed().as_micros() as f64 / 10.0;

    // PAX 投影扫描 1 列
    let t0 = Instant::now();
    for _ in 0..10 {
        storage_pax
            .scan_projected("users", &["age".into()])
            .expect("PAX 投影扫失败");
    }
    let pax_proj1 = t0.elapsed().as_micros() as f64 / 10.0;

    // Bitcask 过滤扫
    let mut filters = HashMap::new();
    filters.insert("age".into(), serde_json::json!(30));
    let t0 = Instant::now();
    for _ in 0..10 {
        storage_bc
            .scan_filtered("users", &filters)
            .expect("Bitcask 过滤扫失败");
    }
    let bc_filtered = t0.elapsed().as_micros() as f64 / 10.0;

    // PAX 过滤扫
    let t0 = Instant::now();
    for _ in 0..10 {
        storage_pax
            .scan_filtered("users", &filters)
            .expect("PAX 过滤扫失败");
    }
    let pax_filtered = t0.elapsed().as_micros() as f64 / 10.0;

    println!("\n=== 扫描性能对比 (N=10K, 6列) [优化后] ===");
    println!("全扫:");
    println!("  Bitcask:  {:.1} µs", bc_scan);
    println!(
        "  PAX:      {:.1} µs  ({:.1}x)",
        pax_scan,
        bc_scan / pax_scan
    );
    println!("投影扫 2列:");
    println!(
        "  PAX:      {:.1} µs  ({:.1}x vs Bitcask全扫)",
        pax_proj2,
        bc_scan / pax_proj2
    );
    println!("投影扫 1列:");
    println!(
        "  PAX:      {:.1} µs  ({:.1}x vs Bitcask全扫)",
        pax_proj1,
        bc_scan / pax_proj1
    );
    println!("过滤扫:");
    println!("  Bitcask:  {:.1} µs", bc_filtered);
    println!(
        "  PAX:      {:.1} µs  ({:.1}x)",
        pax_filtered,
        bc_filtered / pax_filtered
    );
}
