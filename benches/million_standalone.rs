//! 100 万行独立测试程序（非 criterion，直接测量）
//! pks-db V1 vs V2 vs emdb，输出完整对比报告

use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::time::{Duration, Instant};

const N: usize = 1_000_000;

fn fmt_dur(d: Duration) -> String {
    let us = d.as_micros() as f64;
    if us < 1_000.0 {
        format!("{:.1} µs", us)
    } else if us < 1_000_000.0 {
        format!("{:.2} ms", us / 1000.0)
    } else {
        format!("{:.2} s", us / 1_000_000.0)
    }
}

fn ops_per_sec(d: Duration, n: usize) -> f64 {
    if d.as_secs_f64() > 0.0 {
        n as f64 / d.as_secs_f64()
    } else {
        f64::INFINITY
    }
}

fn fmt_ops(ops: f64) -> String {
    if ops >= 1_000_000.0 {
        format!("{:.1}M", ops / 1_000_000.0)
    } else if ops >= 1_000.0 {
        format!("{:.1}K", ops / 1_000.0)
    } else {
        format!("{:.0}", ops)
    }
}

// ─── pks-db V1 插入 ───
fn pks_v1_insert(db: &PksDb, table: &str, n: usize) {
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

// ─── pks-db V2 插入 ───
fn pks_v2_insert(db: &PksDb, table: &str, n: usize) {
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

// ─── emdb 单条插入 ───
fn emdb_insert_single(db: &emdb::Emdb, n: usize) {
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

// ─── emdb 批量插入 ───
fn emdb_insert_batch(db: &emdb::Emdb, n: usize) {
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

fn main() {
    println!("═══════════════════════════════════════════════════════════════════");
    println!("  100 万行大规模基准测试: pks-db V1/V2 vs emdb");
    println!("  数据量: {} 行 × 5 字段 (id, name, age, score, active)", N);
    println!("═══════════════════════════════════════════════════════════════════\n");

    // ═══ 1. 写入性能 ═══
    println!("─── 1. 写入性能 ({} 行) ───", N);

    let db_v1 = PksDb::open_memory().unwrap();
    let start = Instant::now();
    pks_v1_insert(&db_v1, "v1", N);
    let t_v1 = start.elapsed();
    println!(
        "  pks-db V1 (bincode):  {} ({}/s)",
        fmt_dur(t_v1),
        fmt_ops(ops_per_sec(t_v1, N))
    );

    let db_v2 = PksDb::open_memory().unwrap();
    let start = Instant::now();
    pks_v2_insert(&db_v2, "v2", N);
    let t_v2 = start.elapsed();
    println!(
        "  pks-db V2 (bitmap):   {} ({}/s)",
        fmt_dur(t_v2),
        fmt_ops(ops_per_sec(t_v2, N))
    );

    let db_emdb = emdb::Emdb::open_in_memory();
    let start = Instant::now();
    emdb_insert_single(&db_emdb, N);
    let t_emdb_s = start.elapsed();
    println!(
        "  emdb 单条:            {} ({}/s)",
        fmt_dur(t_emdb_s),
        fmt_ops(ops_per_sec(t_emdb_s, N))
    );

    let db_emdb_b = emdb::Emdb::open_in_memory();
    let start = Instant::now();
    emdb_insert_batch(&db_emdb_b, N);
    let t_emdb_b = start.elapsed();
    println!(
        "  emdb 批量(1000/批):   {} ({}/s)",
        fmt_dur(t_emdb_b),
        fmt_ops(ops_per_sec(t_emdb_b, N))
    );

    // ═══ 2. Point Get 性能 ═══
    println!("\n─── 2. Point Get 性能 (随机 1000 次) ───");
    let keys: Vec<i64> = (0..1000).map(|i| (i * 1337 + 42) % N as i64).collect();

    // V1 Point Get
    let start = Instant::now();
    for &key in &keys {
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "v1".into(),
            data: json!({"filters": [{"field": "id", "op": "=", "value": key}]}),
            ..Default::default()
        };
        db_v1.execute(&req).unwrap();
    }
    let t_pg_v1 = start.elapsed();
    println!(
        "  pks-db V1:  {} ({}/op)",
        fmt_dur(t_pg_v1 / 1000),
        fmt_dur(t_pg_v1 / 1000)
    );

    // V2 Point Get
    let start = Instant::now();
    for &key in &keys {
        let req = DsqpRequest {
            operation: DsqpOperation::Select,
            table: "v2".into(),
            data: json!({"filters": [{"field": "id", "op": "=", "value": key}]}),
            ..Default::default()
        };
        db_v2.execute(&req).unwrap();
    }
    let t_pg_v2 = start.elapsed();
    println!(
        "  pks-db V2:  {} ({}/op)",
        fmt_dur(t_pg_v2 / 1000),
        fmt_dur(t_pg_v2 / 1000)
    );

    // emdb Point Get
    let start = Instant::now();
    for &key in &keys {
        let kv_key = format!("user:{key}");
        db_emdb.get(kv_key.as_bytes()).unwrap();
    }
    let t_pg_emdb = start.elapsed();
    println!(
        "  emdb:       {} ({}/op)",
        fmt_dur(t_pg_emdb / 1000),
        fmt_dur(t_pg_emdb / 1000)
    );

    // ═══ 3. Full Scan 性能 ═══
    println!("\n─── 3. Full Scan 性能 ({} 行) ───", N);

    let start = Instant::now();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "v1".into(),
        ..Default::default()
    };
    let resp = db_v1.execute(&req).unwrap();
    let t_fs_v1 = start.elapsed();
    println!(
        "  pks-db V1:  {} ({} rows)",
        fmt_dur(t_fs_v1),
        resp.data.len()
    );

    let start = Instant::now();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "v2".into(),
        ..Default::default()
    };
    let resp = db_v2.execute(&req).unwrap();
    let t_fs_v2 = start.elapsed();
    println!(
        "  pks-db V2:  {} ({} rows)",
        fmt_dur(t_fs_v2),
        resp.data.len()
    );

    let start = Instant::now();
    let rows = db_emdb.range_prefix(b"user").unwrap();
    let t_fs_emdb = start.elapsed();
    println!("  emdb:       {} ({} rows)", fmt_dur(t_fs_emdb), rows.len());

    // ═══ 4. Filtered Scan 性能 ═══
    println!("\n─── 4. Filtered Scan 性能 (age > 80, ~20% 命中) ───");

    let start = Instant::now();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "v2".into(),
        data: json!({"filters": [{"field": "age", "op": ">", "value": 80}]}),
        ..Default::default()
    };
    let resp = db_v2.execute(&req).unwrap();
    let t_filt_v2 = start.elapsed();
    println!(
        "  pks-db V2 (zone_map): {} ({} rows)",
        fmt_dur(t_filt_v2),
        resp.data.len()
    );

    let start = Instant::now();
    let rows = db_emdb.range_prefix(b"user").unwrap();
    let mut count = 0;
    for (_k, v) in &rows {
        if let Ok(val) = serde_json::from_slice::<serde_json::Value>(v) {
            if val["age"].as_i64().unwrap_or(0) > 80 {
                count += 1;
            }
        }
    }
    let t_filt_emdb = start.elapsed();
    println!(
        "  emdb (fullscan+filter): {} ({} rows)",
        fmt_dur(t_filt_emdb),
        count
    );

    // ═══ 5. Aggregate 性能 ═══
    println!("\n─── 5. Aggregate 性能 ───");

    let start = Instant::now();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "v2".into(),
        data: json!({"aggregate": {"op": "COUNT", "field": "*"}}),
        ..Default::default()
    };
    db_v2.execute(&req).unwrap();
    let t_count = start.elapsed();
    println!("  COUNT(*):   {}", fmt_dur(t_count));

    let start = Instant::now();
    let req = DsqpRequest {
        operation: DsqpOperation::Select,
        table: "v2".into(),
        data: json!({"aggregate": {"op": "SUM", "field": "age"}}),
        ..Default::default()
    };
    db_v2.execute(&req).unwrap();
    let t_sum = start.elapsed();
    println!("  SUM(age):   {}", fmt_dur(t_sum));

    // ═══ 6. 总结 ═══
    println!("\n═══════════════════════════════════════════════════════════════════");
    println!("  总结 (100 万行)");
    println!("═══════════════════════════════════════════════════════════════════");
    println!(
        "  写入: pks-db V2 {} vs emdb_single {} vs emdb_batch {}",
        fmt_dur(t_v2),
        fmt_dur(t_emdb_s),
        fmt_dur(t_emdb_b)
    );
    println!(
        "  V2 vs V1: {:.2}x",
        t_v1.as_secs_f64() / t_v2.as_secs_f64()
    );
    println!(
        "  V2 vs emdb_single: {:.2}x",
        t_emdb_s.as_secs_f64() / t_v2.as_secs_f64()
    );
    println!(
        "  V2 vs emdb_batch: {:.2}x",
        t_emdb_b.as_secs_f64() / t_v2.as_secs_f64()
    );
    println!(
        "  Point Get: V2 {} vs emdb {}",
        fmt_dur(t_pg_v2 / 1000),
        fmt_dur(t_pg_emdb / 1000)
    );
    println!(
        "  Full Scan: V2 {} vs emdb {}",
        fmt_dur(t_fs_v2),
        fmt_dur(t_fs_emdb)
    );
    println!(
        "  Filtered:  V2 {} vs emdb {}",
        fmt_dur(t_filt_v2),
        fmt_dur(t_filt_emdb)
    );
    println!("═══════════════════════════════════════════════════════════════════\n");
}
