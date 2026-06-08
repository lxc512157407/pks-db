//! PAX 存储引擎三方对比基准测试
//!
//! PKS-DB Bitcask vs PKS-DB PAX vs emdb
//! 运行: cargo bench --bench pax_benchmark

use criterion::{black_box, criterion_group, criterion_main, Criterion};
use pks_db::engine::PksDb;
use pks_db::entity::{clear_entities, EntityDef, FieldDef, FieldType, NamespaceMode};
use pks_db::storage::pks_backend::StorageBackend;
use std::collections::HashMap;
use std::io::Write;

fn fmt_ns(ns: f64) -> String {
    if ns < 1000.0 { format!("{:.1} ns", ns) }
    else if ns < 1_000_000.0 { format!("{:.2} µs", ns / 1000.0) }
    else { format!("{:.2} ms", ns / 1_000_000.0) }
}

fn make_user_vals(i: i64) -> HashMap<String, serde_json::Value> {
    let mut m = HashMap::new();
    m.insert("id".into(), serde_json::json!(i));
    m.insert("name".into(), serde_json::json!(format!("user_{i}")));
    m.insert("email".into(), serde_json::json!(format!("user_{i}@example.com")));
    m.insert("age".into(), serde_json::json!(25 + i % 50));
    m.insert("salary".into(), serde_json::json!(50000.0 + i as f64 * 100.0));
    m.insert("status".into(), serde_json::json!("active"));
    m
}

fn setup_users_table(db: &PksDb) {
    db.create_table(EntityDef {
        table_name: "users".into(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "name".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "email".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "age".into(), field_type: FieldType::I64, ..Default::default() },
            FieldDef { name: "salary".into(), field_type: FieldType::F64, ..Default::default() },
            FieldDef { name: "status".into(), field_type: FieldType::String, ..Default::default() },
        ],
        relations: HashMap::new(),
        mode: NamespaceMode::Region,
    }).unwrap();
}

/// 批量写入对比
fn bench_batch_insert(c: &mut Criterion) {
    let mut group = c.benchmark_group("batch_insert_10k");
    group.sample_size(10);

    // Bitcask 行存
    group.bench_function("bitcask", |b| {
        b.iter(|| {
            clear_entities();
            let db = PksDb::open_memory().unwrap();
            setup_users_table(&db);
            let storage = db.storage();
            for i in 0..10_000i64 {
                storage.insert("users", i, make_user_vals(i)).unwrap();
            }
        })
    });

    // PAX 列存
    group.bench_function("pax", |b| {
        b.iter(|| {
            clear_entities();
            let db = PksDb::open_pax_memory().unwrap();
            setup_users_table(&db);
            let storage = db.storage();
            for i in 0..10_000i64 {
                storage.insert("users", i, make_user_vals(i)).unwrap();
            }
        })
    });

    // emdb
    group.bench_function("emdb", |b| {
        b.iter(|| {
            let emdb = emdb::Emdb::open_in_memory();
            let items: Vec<(Vec<u8>, Vec<u8>)> = (0..10_000i64).map(|i| {
                (i.to_le_bytes().to_vec(), serde_json::to_vec(&serde_json::json!({"name": format!("user_{i}"), "age": 25 + i % 50})).unwrap())
            }).collect();
            let refs: Vec<(&[u8], &[u8])> = items.iter().map(|(k, v)| (k.as_slice(), v.as_slice())).collect();
            emdb.insert_many(refs).unwrap();
        })
    });

    group.finish();
}

/// 点查对比
fn bench_point_lookup(c: &mut Criterion) {
    let mut group = c.benchmark_group("point_lookup_10k");
    group.sample_size(1000);

    // Bitcask 行存
    clear_entities();
    let db_bitcask = PksDb::open_memory().unwrap();
    setup_users_table(&db_bitcask);
    let storage_bc = db_bitcask.storage();
    for i in 0..10_000i64 {
        storage_bc.insert("users", i, make_user_vals(i)).unwrap();
    }

    group.bench_function("bitcask", |b| {
        b.iter(|| {
            let key = black_box(5000i64);
            storage_bc.get("users", key).unwrap();
        })
    });

    // PAX 列存
    clear_entities();
    let db_pax = PksDb::open_pax_memory().unwrap();
    setup_users_table(&db_pax);
    let storage_pax = db_pax.storage();
    for i in 0..10_000i64 {
        storage_pax.insert("users", i, make_user_vals(i)).unwrap();
    }
    storage_pax.flush().unwrap();

    group.bench_function("pax", |b| {
        b.iter(|| {
            let key = black_box(5000i64);
            storage_pax.get("users", key).unwrap();
        })
    });

    // emdb
    let emdb = emdb::Emdb::open_in_memory();
    let items: Vec<(Vec<u8>, Vec<u8>)> = (0..10_000i64).map(|i| {
        (i.to_le_bytes().to_vec(), serde_json::to_vec(&serde_json::json!({"name": format!("user_{i}")})).unwrap())
    }).collect();
    let refs: Vec<(&[u8], &[u8])> = items.iter().map(|(k, v)| (k.as_slice(), v.as_slice())).collect();
    emdb.insert_many(refs).unwrap();

    group.bench_function("emdb", |b| {
        b.iter(|| {
            let key = black_box(5000i64);
            emdb.get(key.to_le_bytes());
        })
    });

    group.finish();
}

/// 全扫描对比
fn bench_full_scan(c: &mut Criterion) {
    let mut group = c.benchmark_group("full_scan_10k");
    group.sample_size(100);

    // Bitcask 行存
    clear_entities();
    let db_bitcask = PksDb::open_memory().unwrap();
    setup_users_table(&db_bitcask);
    let storage_bc = db_bitcask.storage();
    for i in 0..10_000i64 {
        storage_bc.insert("users", i, make_user_vals(i)).unwrap();
    }

    group.bench_function("bitcask_scan", |b| {
        b.iter(|| {
            storage_bc.scan("users").unwrap();
        })
    });

    // PAX 列存 - 全扫描
    clear_entities();
    let db_pax = PksDb::open_pax_memory().unwrap();
    setup_users_table(&db_pax);
    let storage_pax = db_pax.storage();
    for i in 0..10_000i64 {
        storage_pax.insert("users", i, make_user_vals(i)).unwrap();
    }
    storage_pax.flush().unwrap();

    group.bench_function("pax_scan", |b| {
        b.iter(|| {
            storage_pax.scan("users").unwrap();
        })
    });

    // PAX - 投影扫描 2 列
    group.bench_function("pax_scan_2col", |b| {
        b.iter(|| {
            storage_pax.scan_projected("users", &["name".into(), "age".into()]).unwrap();
        })
    });

    // PAX - 投影扫描 1 列
    group.bench_function("pax_scan_1col", |b| {
        b.iter(|| {
            storage_pax.scan_projected("users", &["age".into()]).unwrap();
        })
    });

    group.finish();
}

/// 过滤扫描对比
fn bench_filtered_scan(c: &mut Criterion) {
    let mut group = c.benchmark_group("filtered_scan_10k");
    group.sample_size(100);

    // Bitcask 行存
    clear_entities();
    let db_bitcask = PksDb::open_memory().unwrap();
    setup_users_table(&db_bitcask);
    let storage_bc = db_bitcask.storage();
    for i in 0..10_000i64 {
        storage_bc.insert("users", i, make_user_vals(i)).unwrap();
    }

    let mut filters = HashMap::new();
    filters.insert("age".into(), serde_json::json!(30));

    group.bench_function("bitcask_filtered", |b| {
        b.iter(|| {
            storage_bc.scan_filtered("users", &filters).unwrap();
        })
    });

    // PAX 列存
    clear_entities();
    let db_pax = PksDb::open_pax_memory().unwrap();
    setup_users_table(&db_pax);
    let storage_pax = db_pax.storage();
    for i in 0..10_000i64 {
        storage_pax.insert("users", i, make_user_vals(i)).unwrap();
    }
    storage_pax.flush().unwrap();

    group.bench_function("pax_filtered", |b| {
        b.iter(|| {
            storage_pax.scan_filtered("users", &filters).unwrap();
        })
    });

    group.finish();
}

criterion_group!(
    pax_benches,
    bench_batch_insert,
    bench_point_lookup,
    bench_full_scan,
    bench_filtered_scan,
);
criterion_main!(pax_benches);
