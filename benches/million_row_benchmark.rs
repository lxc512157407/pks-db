//! 100 万行大规模基准测试
//! pks-db V1 (bincode) vs V2 (bitmap) vs emdb (KV)
//!
//! 测试维度：写入性能、读取性能、全表扫描、过滤扫描、Aggregate

use criterion::{criterion_group, criterion_main, BenchmarkId, Criterion};
use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::time::Instant;

const SIZES: &[usize] = &[100_000, 500_000, 1_000_000];

// ─── 辅助函数 ───

fn pks_v1_insert(db: &PksDb, table: &str, n: usize) {
    // V1: 不注册 EntityDef，走 bincode 路径
    for i in 0..n {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: table.to_string(),
            data: json!({
                "key": i as i64,
                "fields": {
                    "id": i as i64,
                    "name": format!("user_{i}"),
                    "age": (i % 100) as i64,
                    "score": (i as f64) * 0.5,
                    "active": i % 2 == 0
                }
            }),
            ..Default::default()
        };
        db.execute(&req).unwrap();
    }
}

fn pks_v2_insert(db: &PksDb, table: &str, n: usize) {
    // V2: 先注册 EntityDef，走 bitmap 路径
    db.create_table(EntityDef {
        table_name: table.to_string(),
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
                name: "age".into(),
                field_type: FieldType::I64,
                zone_map: true,
                ..Default::default()
            },
            FieldDef {
                name: "score".into(),
                field_type: FieldType::F64,
                zone_map: true,
                ..Default::default()
            },
            FieldDef {
                name: "active".into(),
                field_type: FieldType::Bool,
                ..Default::default()
            },
        ],
        ..Default::default()
    })
    .unwrap();

    for i in 0..n {
        let req = DsqpRequest {
            operation: DsqpOperation::Insert,
            table: table.to_string(),
            data: json!({
                "key": i as i64,
                "fields": {
                    "id": i as i64,
                    "name": format!("user_{i}"),
                    "age": (i % 100) as i64,
                    "score": (i as f64) * 0.5,
                    "active": i % 2 == 0
                }
            }),
            ..Default::default()
        };
        db.execute(&req).unwrap();
    }
}

fn emdb_insert(db: &emdb::Emdb, n: usize) {
    for i in 0..n {
        let key = format!("user:{i}");
        let val = json!({
            "id": i as i64,
            "name": format!("user_{i}"),
            "age": (i % 100) as i64,
            "score": (i as f64) * 0.5,
            "active": i % 2 == 0
        });
        db.insert(key.as_bytes(), val.to_string().as_bytes())
            .unwrap();
    }
}

fn emdb_insert_batch(db: &emdb::Emdb, n: usize) {
    // 分批 insert_many
    let batch_size = 1000;
    let mut batch: Vec<(Vec<u8>, Vec<u8>)> = Vec::with_capacity(batch_size);
    for i in 0..n {
        let key = format!("user:{i}");
        let val = json!({
            "id": i as i64,
            "name": format!("user_{i}"),
            "age": (i % 100) as i64,
            "score": (i as f64) * 0.5,
            "active": i % 2 == 0
        });
        batch.push((key.into_bytes(), val.to_string().into_bytes()));
        if batch.len() >= batch_size {
            db.insert_many(batch.iter().map(|(k, v)| (k.as_slice(), v.as_slice())))
                .unwrap();
            batch.clear();
        }
    }
    if !batch.is_empty() {
        db.insert_many(batch.iter().map(|(k, v)| (k.as_slice(), v.as_slice())))
            .unwrap();
    }
}

// ─── 1. 写入基准测试 ───

fn bench_insert(c: &mut Criterion) {
    let mut group = c.benchmark_group("Insert_1M");
    group.sample_size(10);

    for &n in SIZES {
        // pks-db V1
        group.bench_with_input(BenchmarkId::new("pks_v1", n), &n, |b, &n| {
            b.iter_custom(|iters| {
                let mut total = std::time::Duration::ZERO;
                for _ in 0..iters {
                    let db = PksDb::open_memory().unwrap();
                    let start = Instant::now();
                    pks_v1_insert(&db, &format!("v1_{n}"), n);
                    total += start.elapsed();
                }
                total
            });
        });

        // pks-db V2
        group.bench_with_input(BenchmarkId::new("pks_v2", n), &n, |b, &n| {
            b.iter_custom(|iters| {
                let mut total = std::time::Duration::ZERO;
                for _ in 0..iters {
                    let db = PksDb::open_memory().unwrap();
                    let start = Instant::now();
                    pks_v2_insert(&db, &format!("v2_{n}"), n);
                    total += start.elapsed();
                }
                total
            });
        });

        // emdb 单条
        group.bench_with_input(BenchmarkId::new("emdb_single", n), &n, |b, &n| {
            b.iter_custom(|iters| {
                let mut total = std::time::Duration::ZERO;
                for _ in 0..iters {
                    let db = emdb::Emdb::open_in_memory();
                    let start = Instant::now();
                    emdb_insert(&db, n);
                    total += start.elapsed();
                }
                total
            });
        });

        // emdb 批量
        group.bench_with_input(BenchmarkId::new("emdb_batch", n), &n, |b, &n| {
            b.iter_custom(|iters| {
                let mut total = std::time::Duration::ZERO;
                for _ in 0..iters {
                    let db = emdb::Emdb::open_in_memory();
                    let start = Instant::now();
                    emdb_insert_batch(&db, n);
                    total += start.elapsed();
                }
                total
            });
        });
    }
    group.finish();
}

// ─── 2. Point Get 基准测试 ───

fn bench_point_get(c: &mut Criterion) {
    let mut group = c.benchmark_group("PointGet_After_1M");
    group.sample_size(100);

    let n = 1_000_000;

    // 预填充 pks-db V1
    let db_v1 = PksDb::open_memory().unwrap();
    pks_v1_insert(&db_v1, "pg_v1", n);

    // 预填充 pks-db V2
    let db_v2 = PksDb::open_memory().unwrap();
    pks_v2_insert(&db_v2, "pg_v2", n);

    // 预填充 emdb
    let db_emdb = emdb::Emdb::open_in_memory();
    emdb_insert(&db_emdb, n);

    // 随机 key 序列
    let keys: Vec<i64> = (0..1000).map(|i| (i * 1337 + 42) % n as i64).collect();

    group.bench_function("pks_v1", |b| {
        let mut idx = 0;
        b.iter(|| {
            let key = keys[idx % keys.len()];
            idx += 1;
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "pg_v1".into(),
                data: json!({"filters": [{"field": "id", "op": "=", "value": key}]}),
                ..Default::default()
            };
            db_v1.execute(&req).unwrap();
        });
    });

    group.bench_function("pks_v2", |b| {
        let mut idx = 0;
        b.iter(|| {
            let key = keys[idx % keys.len()];
            idx += 1;
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "pg_v2".into(),
                data: json!({"filters": [{"field": "id", "op": "=", "value": key}]}),
                ..Default::default()
            };
            db_v2.execute(&req).unwrap();
        });
    });

    group.bench_function("emdb", |b| {
        let mut idx = 0;
        b.iter(|| {
            let key = keys[idx % keys.len()];
            idx += 1;
            let kv_key = format!("user:{key}");
            db_emdb.get(kv_key.as_bytes()).unwrap();
        });
    });

    group.finish();
}

// ─── 3. Full Scan 基准测试 ───

fn bench_full_scan(c: &mut Criterion) {
    let mut group = c.benchmark_group("FullScan_1M");
    group.sample_size(10);

    let n = 1_000_000;

    let db_v1 = PksDb::open_memory().unwrap();
    pks_v1_insert(&db_v1, "fs_v1", n);

    let db_v2 = PksDb::open_memory().unwrap();
    pks_v2_insert(&db_v2, "fs_v2", n);

    let db_emdb = emdb::Emdb::open_in_memory();
    emdb_insert(&db_emdb, n);

    group.bench_function("pks_v1", |b| {
        b.iter(|| {
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "fs_v1".into(),
                ..Default::default()
            };
            let resp = db_v1.execute(&req).unwrap();
            assert!(!resp.data.is_empty());
        });
    });

    group.bench_function("pks_v2", |b| {
        b.iter(|| {
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "fs_v2".into(),
                ..Default::default()
            };
            let resp = db_v2.execute(&req).unwrap();
            assert!(!resp.data.is_empty());
        });
    });

    group.bench_function("emdb_range_prefix", |b| {
        b.iter(|| {
            let rows = db_emdb.range_prefix(b"user").unwrap();
            assert!(!rows.is_empty());
        });
    });

    group.finish();
}

// ─── 4. Filtered Scan 基准测试 ───

fn bench_filtered_scan(c: &mut Criterion) {
    let mut group = c.benchmark_group("FilteredScan_1M");
    group.sample_size(10);

    let n = 1_000_000;

    let db_v2 = PksDb::open_memory().unwrap();
    pks_v2_insert(&db_v2, "flt", n);

    let db_emdb = emdb::Emdb::open_in_memory();
    emdb_insert(&db_emdb, n);

    group.bench_function("pks_v2_zone_map", |b| {
        b.iter(|| {
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "flt".into(),
                data: json!({"filters": [{"field": "age", "op": ">", "value": 80}]}),
                ..Default::default()
            };
            let resp = db_v2.execute(&req).unwrap();
            assert!(!resp.data.is_empty());
        });
    });

    group.bench_function("emdb_fullscan_filter", |b| {
        b.iter(|| {
            let rows = db_emdb.range_prefix(b"user").unwrap();
            let mut count = 0;
            for (_k, v) in &rows {
                if let Ok(val) = serde_json::from_slice::<serde_json::Value>(v) {
                    if val["age"].as_i64().unwrap_or(0) > 80 {
                        count += 1;
                    }
                }
            }
            assert!(count > 0);
        });
    });

    group.finish();
}

// ─── 5. Aggregate 基准测试 ───

fn bench_aggregate(c: &mut Criterion) {
    let mut group = c.benchmark_group("Aggregate_1M");
    group.sample_size(10);

    let n = 1_000_000;

    let db_v2 = PksDb::open_memory().unwrap();
    pks_v2_insert(&db_v2, "agg", n);

    group.bench_function("COUNT", |b| {
        b.iter(|| {
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "agg".into(),
                data: json!({"aggregate": {"op": "COUNT", "field": "*"}}),
                ..Default::default()
            };
            db_v2.execute(&req).unwrap();
        });
    });

    group.bench_function("SUM", |b| {
        b.iter(|| {
            let req = DsqpRequest {
                operation: DsqpOperation::Select,
                table: "agg".into(),
                data: json!({"aggregate": {"op": "SUM", "field": "age"}}),
                ..Default::default()
            };
            db_v2.execute(&req).unwrap();
        });
    });

    group.finish();
}

criterion_group!(
    benches,
    bench_insert,
    bench_point_get,
    bench_full_scan,
    bench_filtered_scan,
    bench_aggregate,
);
criterion_main!(benches);
