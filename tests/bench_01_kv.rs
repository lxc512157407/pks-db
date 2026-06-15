/// PKS-DB 标准性能基准测试 - 第一部分：基础 KV 性能
/// 与 emdb 全面对比
use emdb::Emdb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};
use std::collections::HashMap;
use std::time::Instant;

fn make_table_def(name: &str) -> EntityDef {
    EntityDef {
        table_name: name.into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                sensitive: false,
                default: None,
                indexed: true,
                zone_map: false,
            },
            FieldDef {
                name: "name".into(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: false,
                sensitive: false,
                default: None,
                indexed: false,
                zone_map: false,
            },
            FieldDef {
                name: "score".into(),
                field_type: FieldType::F64,
                primary_key: false,
                nullable: false,
                sensitive: false,
                default: None,
                indexed: false,
                zone_map: false,
            },
            FieldDef {
                name: "age".into(),
                field_type: FieldType::I64,
                primary_key: false,
                nullable: false,
                sensitive: false,
                default: None,
                indexed: false,
                zone_map: false,
            },
            FieldDef {
                name: "city".into(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: false,
                sensitive: false,
                default: None,
                indexed: false,
                zone_map: false,
            },
        ],
        ..Default::default()
    }
}

fn make_binary_values(i: usize) -> Vec<CompactValue> {
    vec![
        CompactValue::I64(i as i64),
        CompactValue::String(format!("user_{}", i)),
        CompactValue::F64((i as f64 * 3.14159) % 1000.0),
        CompactValue::I64((i % 80) as i64 + 18),
        CompactValue::String(format!("city_{}", i % 500)),
    ]
}

fn make_json_values(i: usize) -> HashMap<String, serde_json::Value> {
    HashMap::from([
        ("id".into(), serde_json::json!(i as i64)),
        ("name".into(), serde_json::json!(format!("user_{}", i))),
        (
            "score".into(),
            serde_json::json!((i as f64 * 3.14159) % 1000.0),
        ),
        ("age".into(), serde_json::json!((i % 80) as i64 + 18)),
        (
            "city".into(),
            serde_json::json!(format!("city_{}", i % 500)),
        ),
    ])
}

#[test]
fn test_benchmark_kv_basic() {
    let row_count = 100_000;
    let sep = "=".repeat(70);
    println!("\n{}", sep);
    println!("PKS-DB vs emdb 基础 KV 性能对比 ({} 条数据)", row_count);
    println!("{}", sep);

    // ========== 1. 单条 Insert ==========
    println!("\n【1/8】单条 Insert 测试...");

    // emdb
    let db = Emdb::open_in_memory();
    let start = Instant::now();
    for i in 0..row_count {
        db.insert(format!("key_{}", i), format!("user_{}", i))
            .unwrap();
    }
    let emdb_insert = start.elapsed();

    // PKS-DB 二进制
    let db = BitcaskBackend::open_memory().unwrap();
    db.create_table(&make_table_def("t")).unwrap();
    let start = Instant::now();
    for i in 0..row_count {
        db.insert_binary("t", i as i64, &make_binary_values(i))
            .unwrap();
    }
    let pks_insert = start.elapsed();

    // ========== 2. 批量 Insert 100条/批 ==========
    println!("【2/8】批量 Insert (100条/批) 测试...");
    let batch_size = 100;
    let batch_count = 10_000;

    let db = BitcaskBackend::open_memory().unwrap();
    db.create_table(&make_table_def("t2")).unwrap();
    let start = Instant::now();
    for b in 0..batch_count {
        let mut rows = Vec::with_capacity(batch_size);
        for i in 0..batch_size {
            let idx = b * batch_size + i;
            rows.push((idx as i64, make_json_values(idx)));
        }
        db.insert_many("t2", &rows).unwrap();
    }
    let pks_batch100 = start.elapsed();

    // ========== 3. 批量 Insert 1000条/批 ==========
    println!("【3/8】批量 Insert (1000条/批) 测试...");
    let batch_size = 1000;
    let batch_count = 1_000;

    let db = BitcaskBackend::open_memory().unwrap();
    db.create_table(&make_table_def("t3")).unwrap();
    let start = Instant::now();
    for b in 0..batch_count {
        let mut rows = Vec::with_capacity(batch_size);
        for i in 0..batch_size {
            let idx = b * batch_size + i;
            rows.push((idx as i64, make_json_values(idx)));
        }
        db.insert_many("t3", &rows).unwrap();
    }
    let pks_batch1000 = start.elapsed();

    // ========== 4. Point Get ==========
    println!("【4/8】Point Get 测试...");

    // emdb
    let db = Emdb::open_in_memory();
    for i in 0..50_000 {
        db.insert(format!("key_{}", i), format!("val_{}", i))
            .unwrap();
    }
    let start = Instant::now();
    for i in 0..50_000 {
        let _ = db.get(format!("key_{}", i)).unwrap();
    }
    let emdb_get = start.elapsed();

    // PKS-DB
    let db = BitcaskBackend::open_memory().unwrap();
    db.create_table(&make_table_def("t4")).unwrap();
    for i in 0..50_000 {
        db.insert_binary("t4", i as i64, &make_binary_values(i))
            .unwrap();
    }
    let start = Instant::now();
    for i in 0..50_000 {
        let _ = db.get("t4", i as i64).unwrap();
    }
    let pks_get = start.elapsed();

    // ========== 5. Full Scan ==========
    println!("【5/8】Full Scan 测试...");
    let scan_count = 50_000;

    let db = BitcaskBackend::open_memory().unwrap();
    db.create_table(&make_table_def("t5")).unwrap();
    for i in 0..scan_count {
        db.insert_binary("t5", i as i64, &make_binary_values(i))
            .unwrap();
    }
    let start = Instant::now();
    let rows = db.scan("t5").unwrap();
    let pks_scan = start.elapsed();

    // ========== 6. Filtered Scan (age>40) ==========
    println!("【6/8】Filtered Scan (age>40) 测试...");
    let start = Instant::now();
    let filtered: Vec<_> = rows
        .iter()
        .filter(|r| {
            if r.values.len() > 3 {
                if let CompactValue::I64(age) = r.values[3] {
                    age > 40
                } else {
                    false
                }
            } else {
                false
            }
        })
        .collect();
    let pks_filter_scan = start.elapsed();

    // ========== 7. 热点查询 ==========
    println!("【7/8】热点查询测试 (20万次)...");
    let hot_keys = [100i64, 200, 300, 400, 500];
    let hot_count = 200_000;
    let start = Instant::now();
    for i in 0..hot_count {
        let _ = db.get("t5", hot_keys[i % 5]).unwrap();
    }
    let pks_hot = start.elapsed();

    // ========== 8. 范围查询 ==========
    println!("【8/8】范围查询测试...");
    let start = Instant::now();
    let range_rows: Vec<_> = rows
        .iter()
        .filter(|r| r.key >= 10000 && r.key <= 20000)
        .collect();
    let pks_range = start.elapsed();

    // ========== 输出报告 ==========
    let emdb_ins_rate = row_count as f64 / emdb_insert.as_secs_f64();
    let pks_ins_rate = row_count as f64 / pks_insert.as_secs_f64();
    let emdb_get_rate = 50_000 as f64 / emdb_get.as_secs_f64();
    let pks_get_rate = 50_000 as f64 / pks_get.as_secs_f64();
    let pks_scan_rate = scan_count as f64 / pks_scan.as_secs_f64();
    let pks_hot_rate = hot_count as f64 / pks_hot.as_secs_f64();

    println!("\n{}", sep);
    println!("       PKS-DB vs emdb 基础 KV 性能报告");
    println!("{}", sep);
    println!("测试数据量: {} 条", row_count);
    println!("");

    println!("--- 1. 单条 Insert ---");
    println!(
        "  emdb:       {:>10}  {:>12.0} 条/秒",
        format!("{:.2?}", emdb_insert),
        emdb_ins_rate
    );
    println!(
        "  PKS-DB:     {:>10}  {:>12.0} 条/秒  (x{:.2})",
        format!("{:.2?}", pks_insert),
        pks_ins_rate,
        pks_ins_rate / emdb_ins_rate
    );

    println!(
        "\n--- 2. 批量 Insert (100条/批, {}总行) ---",
        batch_count * 100
    );
    println!(
        "  PKS-DB:     {:>10}  {:>12.0} 条/秒",
        format!("{:.2?}", pks_batch100),
        (batch_count * 100) as f64 / pks_batch100.as_secs_f64()
    );

    println!(
        "\n--- 3. 批量 Insert (1000条/批, {}总行) ---",
        batch_count * 1000
    );
    println!(
        "  PKS-DB:     {:>10}  {:>12.0} 条/秒",
        format!("{:.2?}", pks_batch1000),
        (batch_count * 1000) as f64 / pks_batch1000.as_secs_f64()
    );

    println!("\n--- 4. Point Get ({}条) ---", 50_000);
    println!(
        "  emdb:       {:>10}  {:>12.0} 条/秒",
        format!("{:.2?}", emdb_get),
        emdb_get_rate
    );
    println!(
        "  PKS-DB:     {:>10}  {:>12.0} 条/秒  (x{:.2})",
        format!("{:.2?}", pks_get),
        pks_get_rate,
        pks_get_rate / emdb_get_rate
    );

    println!("\n--- 5. Full Scan ({}条) ---", scan_count);
    println!(
        "  PKS-DB:     {:>10}  {}条结果  {:>12.0} 条/秒",
        format!("{:.2?}", pks_scan),
        rows.len(),
        pks_scan_rate
    );

    println!("\n--- 6. Filtered Scan (age>40) ---");
    println!(
        "  PKS-DB:     {:>10}  {}条命中",
        format!("{:.2?}", pks_filter_scan),
        filtered.len()
    );

    println!("\n--- 7. 热点查询 ({}次) ---", hot_count);
    println!(
        "  PKS-DB:     {:>10}  {:>12.0} 条/秒",
        format!("{:.2?}", pks_hot),
        pks_hot_rate
    );

    println!("\n--- 8. 范围查询 (key 10000-20000) ---");
    println!(
        "  PKS-DB:     {:>10}  {}条命中",
        format!("{:.2?}", pks_range),
        range_rows.len()
    );

    println!("\n{}", sep);
}
