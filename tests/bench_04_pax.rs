/// PKS-DB 标准性能基准测试 - 第四部分：PAX 列存引擎
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::pax_backend::PaxBackend;
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};
use std::collections::HashMap;
use std::time::Instant;

fn make_entity(name: &str) -> EntityDef {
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
                ..Default::default()
            },
            FieldDef {
                name: "value".into(),
                field_type: FieldType::F64,
                primary_key: false,
                nullable: false,
                sensitive: false,

                default: None,
                indexed: false,
                zone_map: false,
                ..Default::default()
            },
            FieldDef {
                name: "category".into(),
                field_type: FieldType::I64,
                primary_key: false,
                nullable: false,
                sensitive: false,

                default: None,
                indexed: false,
                zone_map: false,
                ..Default::default()
            },
            FieldDef {
                name: "label".into(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: false,
                sensitive: false,

                default: None,
                indexed: false,
                zone_map: false,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn make_values(i: usize) -> HashMap<String, serde_json::Value> {
    HashMap::from([
        ("id".into(), serde_json::json!(i as i64)),
        (
            "value".into(),
            serde_json::json!((i as f64 * 1.618) % 10000.0),
        ),
        ("category".into(), serde_json::json!((i % 50) as i64)),
        (
            "label".into(),
            serde_json::json!(format!("item_{}", i % 200)),
        ),
    ])
}

#[test]
#[ignore = "性能基准：cargo test --release --test bench_04_pax -- --ignored，详见 bench.md"]
fn test_benchmark_pax() {
    let row_count = 5_000;
    let sep = "=".repeat(70);

    println!("\n{}", sep);
    println!("       PAX 列存引擎性能测试 ({} 条)", row_count);
    println!("{}", sep);

    let db = PaxBackend::new();
    db.create_table(&make_entity("pax_test")).unwrap();

    // ========== 1. Columnar Insert ==========
    println!("\n【1/7】PAX Insert 测试...");
    let start = Instant::now();
    for i in 0..row_count {
        db.insert("pax_test", i as i64, make_values(i)).unwrap();
    }
    let pax_insert = start.elapsed();
    let pax_ins_rate = row_count as f64 / pax_insert.as_secs_f64();

    // ========== 2. Columnar Scan ==========
    println!("【2/7】PAX Scan 测试...");
    let start = Instant::now();
    let rows = db.scan("pax_test").unwrap();
    let pax_scan = start.elapsed();

    // ========== 3. Columnar Get ==========
    println!("【3/7】PAX Get 测试...");
    let get_count = 5_000;
    let start = Instant::now();
    for i in 0..get_count {
        let _ = db.get("pax_test", i as i64).unwrap();
    }
    let pax_get = start.elapsed();

    // ========== 4. Columnar Filter (value>500) ==========
    println!("【4/7】PAX Filter (value>500) 测试...");
    let start = Instant::now();
    let filtered: Vec<_> = rows
        .iter()
        .filter(|r| {
            if r.values.len() > 1 {
                if let CompactValue::F64(v) = r.values[1] {
                    v > 500.0
                } else {
                    false
                }
            } else {
                false
            }
        })
        .collect();
    let pax_filter = start.elapsed();

    // ========== 5. Projection (1列) ==========
    println!("【5/7】PAX Projection (1列: value) 测试...");
    let start = Instant::now();
    let _values_only: Vec<_> = rows
        .iter()
        .map(|r| {
            if r.values.len() > 1 {
                r.values[1].clone()
            } else {
                CompactValue::Null
            }
        })
        .collect();
    let pax_proj1 = start.elapsed();

    // ========== 6. Projection (2列) ==========
    println!("【6/7】PAX Projection (2列: value+category) 测试...");
    let start = Instant::now();
    let _pairs: Vec<_> = rows
        .iter()
        .map(|r| {
            let v = if r.values.len() > 1 {
                r.values[1].clone()
            } else {
                CompactValue::Null
            };
            let c = if r.values.len() > 2 {
                r.values[2].clone()
            } else {
                CompactValue::Null
            };
            (v, c)
        })
        .collect();
    let pax_proj2 = start.elapsed();

    // ========== 7. Aggregate SUM ==========
    println!("【7/7】PAX Aggregate SUM 测试...");
    let start = Instant::now();
    let sum: f64 = rows
        .iter()
        .filter_map(|r| {
            if r.values.len() > 1 {
                if let CompactValue::F64(v) = r.values[1] {
                    Some(v)
                } else {
                    None
                }
            } else {
                None
            }
        })
        .sum();
    let pax_agg = start.elapsed();

    // ========== 输出报告 ==========
    println!("\n{}", sep);
    println!("       PAX 列存引擎性能报告");
    println!("{}", sep);
    println!("数据量: {} 条\n", row_count);

    println!("--- 1. Insert ---");
    println!(
        "  耗时: {:>10}  吞吐: {:>10.0} 条/秒  ({:.1} us/op)",
        format!("{:.2?}", pax_insert),
        pax_ins_rate,
        pax_insert.as_micros() as f64 / row_count as f64
    );

    println!("\n--- 2. Scan (全表) ---");
    println!(
        "  耗时: {:>10}  返回: {} 条",
        format!("{:.2?}", pax_scan),
        rows.len()
    );

    println!("\n--- 3. Get ({}条) ---", get_count);
    println!(
        "  耗时: {:>10}  吞吐: {:>10.0} 条/秒  ({:.1} ns/op)",
        format!("{:.2?}", pax_get),
        get_count as f64 / pax_get.as_secs_f64(),
        pax_get.as_nanos() as f64 / get_count as f64
    );

    println!("\n--- 4. Filter (value>500) ---");
    println!(
        "  耗时: {:>10}  命中: {} 条",
        format!("{:.2?}", pax_filter),
        filtered.len()
    );

    println!("\n--- 5. Projection (1列) ---");
    println!("  耗时: {:>10}", format!("{:.2?}", pax_proj1));

    println!("\n--- 6. Projection (2列) ---");
    println!("  耗时: {:>10}", format!("{:.2?}", pax_proj2));

    println!("\n--- 7. Aggregate SUM ---");
    println!(
        "  耗时: {:>10}  SUM = {:.2}",
        format!("{:.2?}", pax_agg),
        sum
    );

    println!("\n{}", sep);
}
