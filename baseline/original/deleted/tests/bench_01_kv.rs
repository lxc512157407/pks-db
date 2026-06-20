/// PKS-DB 鏍囧噯鎬ц兘鍩哄噯娴嬭瘯 - 绗竴閮ㄥ垎锛氬熀纭€ KV 鎬ц兘
/// 涓?emdb 鍏ㄩ潰瀵规瘮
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
    println!("PKS-DB vs emdb 鍩虹 KV 鎬ц兘瀵规瘮 ({} 鏉℃暟鎹?", row_count);
    println!("{}", sep);

    // ========== 1. 鍗曟潯 Insert ==========
    println!("\n銆?/8銆戝崟鏉?Insert 娴嬭瘯...");

    // emdb
    let db = Emdb::open_in_memory();
    let start = Instant::now();
    for i in 0..row_count {
        db.insert(format!("key_{}", i), format!("user_{}", i))
            .unwrap();
    }
    let emdb_insert = start.elapsed();

    // PKS-DB 浜岃繘鍒?    let db = BitcaskBackend::open_memory().unwrap();
    db.create_table(&make_table_def("t")).unwrap();
    let start = Instant::now();
    for i in 0..row_count {
        db.insert_binary("t", i as i64, &make_binary_values(i))
            .unwrap();
    }
    let pks_insert = start.elapsed();

    // ========== 2. 鎵归噺 Insert 100鏉?鎵?==========
    println!("銆?/8銆戞壒閲?Insert (100鏉?鎵? 娴嬭瘯...");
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

    // ========== 3. 鎵归噺 Insert 1000鏉?鎵?==========
    println!("銆?/8銆戞壒閲?Insert (1000鏉?鎵? 娴嬭瘯...");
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
    println!("銆?/8銆慞oint Get 娴嬭瘯...");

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
    println!("銆?/8銆慒ull Scan 娴嬭瘯...");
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
    println!("銆?/8銆慒iltered Scan (age>40) 娴嬭瘯...");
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

    // ========== 7. 鐑偣鏌ヨ ==========
    println!("銆?/8銆戠儹鐐规煡璇㈡祴璇?(20涓囨)...");
    let hot_keys = [100i64, 200, 300, 400, 500];
    let hot_count = 200_000;
    let start = Instant::now();
    for i in 0..hot_count {
        let _ = db.get("t5", hot_keys[i % 5]).unwrap();
    }
    let pks_hot = start.elapsed();

    // ========== 8. 鑼冨洿鏌ヨ ==========
    println!("銆?/8銆戣寖鍥存煡璇㈡祴璇?..");
    let start = Instant::now();
    let range_rows: Vec<_> = rows
        .iter()
        .filter(|r| r.key >= 10000 && r.key <= 20000)
        .collect();
    let pks_range = start.elapsed();

    // ========== 杈撳嚭鎶ュ憡 ==========
    let emdb_ins_rate = row_count as f64 / emdb_insert.as_secs_f64();
    let pks_ins_rate = row_count as f64 / pks_insert.as_secs_f64();
    let emdb_get_rate = 50_000 as f64 / emdb_get.as_secs_f64();
    let pks_get_rate = 50_000 as f64 / pks_get.as_secs_f64();
    let pks_scan_rate = scan_count as f64 / pks_scan.as_secs_f64();
    let pks_hot_rate = hot_count as f64 / pks_hot.as_secs_f64();

    println!("\n{}", sep);
    println!("       PKS-DB vs emdb 鍩虹 KV 鎬ц兘鎶ュ憡");
    println!("{}", sep);
    println!("娴嬭瘯鏁版嵁閲? {} 鏉?, row_count);
    println!("");

    println!("--- 1. 鍗曟潯 Insert ---");
    println!(
        "  emdb:       {:>10}  {:>12.0} 鏉?绉?,
        format!("{:.2?}", emdb_insert),
        emdb_ins_rate
    );
    println!(
        "  PKS-DB:     {:>10}  {:>12.0} 鏉?绉? (x{:.2})",
        format!("{:.2?}", pks_insert),
        pks_ins_rate,
        pks_ins_rate / emdb_ins_rate
    );

    println!(
        "\n--- 2. 鎵归噺 Insert (100鏉?鎵? {}鎬昏) ---",
        batch_count * 100
    );
    println!(
        "  PKS-DB:     {:>10}  {:>12.0} 鏉?绉?,
        format!("{:.2?}", pks_batch100),
        (batch_count * 100) as f64 / pks_batch100.as_secs_f64()
    );

    println!(
        "\n--- 3. 鎵归噺 Insert (1000鏉?鎵? {}鎬昏) ---",
        batch_count * 1000
    );
    println!(
        "  PKS-DB:     {:>10}  {:>12.0} 鏉?绉?,
        format!("{:.2?}", pks_batch1000),
        (batch_count * 1000) as f64 / pks_batch1000.as_secs_f64()
    );

    println!("\n--- 4. Point Get ({}鏉? ---", 50_000);
    println!(
        "  emdb:       {:>10}  {:>12.0} 鏉?绉?,
        format!("{:.2?}", emdb_get),
        emdb_get_rate
    );
    println!(
        "  PKS-DB:     {:>10}  {:>12.0} 鏉?绉? (x{:.2})",
        format!("{:.2?}", pks_get),
        pks_get_rate,
        pks_get_rate / emdb_get_rate
    );

    println!("\n--- 5. Full Scan ({}鏉? ---", scan_count);
    println!(
        "  PKS-DB:     {:>10}  {}鏉＄粨鏋? {:>12.0} 鏉?绉?,
        format!("{:.2?}", pks_scan),
        rows.len(),
        pks_scan_rate
    );

    println!("\n--- 6. Filtered Scan (age>40) ---");
    println!(
        "  PKS-DB:     {:>10}  {}鏉″懡涓?,
        format!("{:.2?}", pks_filter_scan),
        filtered.len()
    );

    println!("\n--- 7. 鐑偣鏌ヨ ({}娆? ---", hot_count);
    println!(
        "  PKS-DB:     {:>10}  {:>12.0} 鏉?绉?,
        format!("{:.2?}", pks_hot),
        pks_hot_rate
    );

    println!("\n--- 8. 鑼冨洿鏌ヨ (key 10000-20000) ---");
    println!(
        "  PKS-DB:     {:>10}  {}鏉″懡涓?,
        format!("{:.2?}", pks_range),
        range_rows.len()
    );

    println!("\n{}", sep);
}
