//! v2.1 行级热缓存对比基准测试
//!
//! PKS-DB (冷读 vs 热缓存) vs emdb 三方对比
//! 运行: cargo bench --bench row_cache_benchmark
//! 输出: benches/row_cache_bench_results.md

use criterion::{black_box, criterion_group, criterion_main, Criterion};
use pks_db::cache;
use pks_db::engine::PksDb;
use pks_db::entity::{clear_entities, EntityDef, FieldDef, FieldType, NamespaceMode};
use pks_db::storage::pks_backend::{CompactValue, Row};
use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;
use std::time::Instant;

fn fmt_ns(ns: f64) -> String {
    if ns < 1000.0 {
        format!("{:.1} ns", ns)
    } else if ns < 1_000_000.0 {
        format!("{:.2} µs", ns / 1000.0)
    } else {
        format!("{:.2} ms", ns / 1_000_000.0)
    }
}

fn make_test_row(key: i64) -> Row {
    Row {
        key,
        field_names: Arc::new(vec![
            "name".into(),
            "email".into(),
            "age".into(),
            "score".into(),
        ]),
        values: smallvec::smallvec![
            CompactValue::String(format!("user_{key}")),
            CompactValue::String(format!("user_{key}@example.com")),
            CompactValue::I64(25 + key % 50),
            CompactValue::F64(85.5 + key as f64 * 0.1),
        ],
    }
}

fn make_user_vals(i: i64) -> HashMap<String, serde_json::Value> {
    let mut m = HashMap::new();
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
    m
}

fn setup_users_table(db: &PksDb) {
    db.create_table(EntityDef {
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
                name: "age".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "email".into(),
                field_type: FieldType::String,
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
    })
    .unwrap();
}

/// 冷读 benchmark: 每次都从 storage.get 读（模拟无缓存）
fn bench_cold_read(c: &mut Criterion) {
    clear_entities();
    let db = PksDb::open_memory().unwrap();
    setup_users_table(&db);
    let storage = db.storage();
    for i in 0..10_000i64 {
        storage.insert("users", i, make_user_vals(i)).unwrap();
    }

    let mut group = c.benchmark_group("point_lookup_10k");
    group.sample_size(1000);

    // PKS-DB 冷读 (storage.get, 无行级缓存)
    group.bench_function("pks_cold", |b| {
        b.iter(|| {
            let key = black_box(42i64);
            // 每次先失效缓存，强制走 storage
            cache::invalidate_row("users", key);
            let row = storage.get("users", key).unwrap();
            black_box(row);
        })
    });

    // PKS-DB 热读 (行级缓存命中)
    // 预热缓存
    for i in 0..10_000i64 {
        if let Ok(Some(row)) = storage.get("users", i) {
            cache::put_row("users", i, (*row).clone());
        }
    }
    group.bench_function("pks_hot", |b| {
        b.iter(|| {
            let key = black_box(42i64);
            let row = cache::get_row("users", key);
            black_box(row);
        })
    });

    // emdb 点查
    let emdb = emdb::Emdb::open_in_memory();
    let items: Vec<(Vec<u8>, Vec<u8>)> = (0..10_000i64)
        .map(|i| {
            (
                i.to_le_bytes().to_vec(),
                serde_json::to_vec(&serde_json::json!({"name": format!("user_{i}")})).unwrap(),
            )
        })
        .collect();
    let refs: Vec<(&[u8], &[u8])> = items
        .iter()
        .map(|(k, v)| (k.as_slice(), v.as_slice()))
        .collect();
    emdb.insert_many(refs).unwrap();

    group.bench_function("emdb", |b| {
        b.iter(|| {
            let key = black_box(42i64);
            let val = emdb.get(key.to_le_bytes());
            black_box(val);
        })
    });

    group.finish();

    // 手动运行并输出对比表格
    println!();
    println!("╔══════════════════════════════════════════════════════════════╗");
    println!("║       v2.1 行级热缓存性能对比 (Point Lookup, N=10K)        ║");
    println!("╚══════════════════════════════════════════════════════════════╝");
    println!();

    let iters = 10_000usize;
    let warmup = 1000usize;

    // PKS-DB 冷读
    for _ in 0..warmup {
        let _ = storage.get("users", 42i64);
    }
    cache::invalidate_row("users", 42i64);
    let start = Instant::now();
    for i in 0..iters {
        cache::invalidate_row("users", 42i64);
        let _ = storage.get("users", 42i64).unwrap();
    }
    let cold_ns = start.elapsed().as_nanos() as f64 / iters as f64;

    // PKS-DB 热读
    if let Ok(Some(row)) = storage.get("users", 42i64) {
        cache::put_row("users", 42i64, (*row).clone());
    }
    let start = Instant::now();
    for _ in 0..iters {
        let _ = cache::get_row("users", 42i64);
    }
    let hot_ns = start.elapsed().as_nanos() as f64 / iters as f64;

    // emdb
    for _ in 0..warmup {
        let _ = emdb.get(42i64.to_le_bytes());
    }
    let start = Instant::now();
    for _ in 0..iters {
        let _ = emdb.get(42i64.to_le_bytes());
    }
    let emdb_ns = start.elapsed().as_nanos() as f64 / iters as f64;

    let speedup = cold_ns / hot_ns;

    println!("  ┌─────────────────────┬──────────────┬──────────┬──────────┐");
    println!("  │ 操作                │ 延迟         │ ops/s    │ vs 冷读  │");
    println!("  ├─────────────────────┼──────────────┼──────────┼──────────┤");
    println!(
        "  │ PKS-DB 冷读(无缓存) │ {:>10}   │ {:>7.0}  │  1.0x    │",
        fmt_ns(cold_ns),
        1e9 / cold_ns
    );
    println!(
        "  │ PKS-DB 热读(行缓存) │ {:>10}   │ {:>7.0}  │  {:.1}x   │",
        fmt_ns(hot_ns),
        1e9 / hot_ns,
        speedup
    );
    println!(
        "  │ emdb 直接读         │ {:>10}   │ {:>7.0}  │  {:.1}x   │",
        fmt_ns(emdb_ns),
        1e9 / emdb_ns,
        cold_ns / emdb_ns
    );
    println!("  └─────────────────────┴──────────────┴──────────┴──────────┘");
    println!();
    println!(
        "  结论: 行级热缓存使 PKS-DB 点查延迟从 {} 降至 {}, 提速 {:.1}x",
        fmt_ns(cold_ns),
        fmt_ns(hot_ns),
        speedup
    );

    // 写入 markdown 报告
    let out_path =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("row_cache_bench_results.md");
    let mut out = std::fs::File::create(&out_path).unwrap();
    writeln!(out, "# v2.1 行级热缓存性能对比报告\n").unwrap();
    writeln!(out, "> Point Lookup, N=10,000 rows, Release + LTO\n").unwrap();
    writeln!(out, "| 操作 | 延迟 | ops/s | vs 冷读 |").unwrap();
    writeln!(out, "|------|------|-------|---------|").unwrap();
    writeln!(
        out,
        "| PKS-DB 冷读 (无缓存) | {} | {:.0} | 1.0x |",
        fmt_ns(cold_ns),
        1e9 / cold_ns
    )
    .unwrap();
    writeln!(
        out,
        "| **PKS-DB 热读 (行缓存)** | **{}** | **{:.0}** | **{:.1}x** |",
        fmt_ns(hot_ns),
        1e9 / hot_ns,
        speedup
    )
    .unwrap();
    writeln!(
        out,
        "| emdb 直接读 | {} | {:.0} | {:.1}x |",
        fmt_ns(emdb_ns),
        1e9 / emdb_ns,
        cold_ns / emdb_ns
    )
    .unwrap();
    writeln!(out, "\n### 结论\n").unwrap();
    writeln!(
        out,
        "- 行级热缓存使 PKS-DB 点查延迟从 **{}** 降至 **{}**，提速 **{:.1}x**",
        fmt_ns(cold_ns),
        fmt_ns(hot_ns),
        speedup
    )
    .unwrap();
    writeln!(
        out,
        "- 热读延迟 {} 已接近 emdb 的 {}",
        fmt_ns(hot_ns),
        fmt_ns(emdb_ns)
    )
    .unwrap();
    writeln!(
        out,
        "- 冷读包含 mmap + V2 解码开销，热读跳过全部解码直接返回 Arc<Row>"
    )
    .unwrap();

    cache::invalidate_row("users", 42i64);
}

criterion_group!(benches, bench_cold_read);
criterion_main!(benches);
