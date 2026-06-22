use pks_db::engine::PksDb;
use pks_db::entity::relation::NamespaceMode;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::pks_backend::StorageBackend;
use std::collections::HashMap;
use std::time::Instant;

fn setup() -> (PksDb, PksDb) {
    let entity = EntityDef {
        table_name: "users".into(),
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
    };

    let db_bc = PksDb::open_memory().unwrap();
    db_bc.create_table(entity.clone()).unwrap();

    let db_pax = PksDb::open_pax_memory().unwrap();
    db_pax.create_table(entity.clone()).unwrap();

    (db_bc, db_pax)
}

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
        storage.insert("users", i, m).unwrap();
    }
}

#[test]
#[ignore = "性能基准：cargo test --release --test pax_scan_bench -- --ignored，详见 bench.md"]
fn compare_scan_performance() {
    let (db_bc, db_pax) = setup();
    let storage_bc = db_bc.storage();
    let storage_pax = db_pax.storage();

    let n: i64 = 10_000;
    insert_data(&*storage_bc, n);
    insert_data(&*storage_pax, n);
    storage_pax.flush().unwrap();

    // Bitcask 全扫
    let t0 = Instant::now();
    for _ in 0..10 {
        storage_bc.scan("users").unwrap();
    }
    let bc_scan = t0.elapsed().as_micros() as f64 / 10.0;

    // PAX 全扫（优化后：按列读取 + 旋转）
    let t0 = Instant::now();
    for _ in 0..10 {
        storage_pax.scan("users").unwrap();
    }
    let pax_scan = t0.elapsed().as_micros() as f64 / 10.0;

    // PAX 投影扫描 2 列
    let t0 = Instant::now();
    for _ in 0..10 {
        storage_pax
            .scan_projected("users", &["name".into(), "age".into()])
            .unwrap();
    }
    let pax_proj2 = t0.elapsed().as_micros() as f64 / 10.0;

    // PAX 投影扫描 1 列
    let t0 = Instant::now();
    for _ in 0..10 {
        storage_pax
            .scan_projected("users", &["age".into()])
            .unwrap();
    }
    let pax_proj1 = t0.elapsed().as_micros() as f64 / 10.0;

    // Bitcask 过滤扫
    let mut filters = HashMap::new();
    filters.insert("age".into(), serde_json::json!(30));
    let t0 = Instant::now();
    for _ in 0..10 {
        storage_bc.scan_filtered("users", &filters).unwrap();
    }
    let bc_filtered = t0.elapsed().as_micros() as f64 / 10.0;

    // PAX 过滤扫
    let t0 = Instant::now();
    for _ in 0..10 {
        storage_pax.scan_filtered("users", &filters).unwrap();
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
