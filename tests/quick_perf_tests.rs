use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};
use serde_json::json;
use std::collections::HashMap;
use std::time::Instant;

fn create_test_table(db: &BitcaskBackend) {
    db.create_table(&EntityDef {
        table_name: "bench".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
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
                name: "name".to_string(),
                field_type: FieldType::String,
                primary_key: false,
                nullable: false,
                sensitive: false,

                default: None,
                indexed: false,
                zone_map: false,
                ..Default::default()
            },
            FieldDef {
                name: "score".to_string(),
                field_type: FieldType::F64,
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
    })
    .unwrap();
}

#[test]
#[ignore = "性能基准：cargo test --release --test quick_perf_test -- --ignored，详见 bench.md"]
fn test_performance_comparison() {
    let row_count = 10_000;

    println!("\n=== PKS-DB 性能对比测试 (10,000 条数据) ===");
    println!();

    println!("【1/2】JSON 插入性能测试...");
    let db1 = BitcaskBackend::open_memory().unwrap();
    create_test_table(&db1);
    let start = Instant::now();
    for i in 0..row_count {
        let values = HashMap::from([
            ("id".into(), json!(i as i64)),
            ("name".into(), json!(format!("user_{}", i))),
            ("score".into(), json!((i % 100) as f64)),
        ]);
        db1.insert("bench", i as i64, values).unwrap();
    }
    let json_time = start.elapsed();
    let json_rate = row_count as f64 / json_time.as_secs_f64();

    println!("【2/2】二进制插入性能测试...");
    let db2 = BitcaskBackend::open_memory().unwrap();
    create_test_table(&db2);
    let start = Instant::now();
    for i in 0..row_count {
        let values = vec![
            CompactValue::I64(i as i64),
            CompactValue::String(format!("user_{}", i)),
            CompactValue::F64((i % 100) as f64),
        ];
        db2.insert_binary("bench", i as i64, &values).unwrap();
    }
    let binary_time = start.elapsed();
    let binary_rate = row_count as f64 / binary_time.as_secs_f64();

    println!();
    println!("╔══════════════════════════════════════════════════╗");
    println!("║              PKS-DB 二进制性能对比               ║");
    println!("╠══════════════════════════════════════════════════╣");
    println!(
        "║  测试数据量: {} 条                            ║",
        row_count
    );
    println!("╚══════════════════════════════════════════════════╝");
    println!();
    println!("╔══════════════════════════════════════════════════╗");
    println!("║                    插入性能                      ║");
    println!("╠══════════════════════════════════════════════════╣");
    println!("║  方式        耗时        吞吐量         提升比例  ║");
    println!("╠══════════════════════════════════════════════════╣");
    println!(
        "║  JSON插入   {:<10}  {:>10.0} 条/秒    -        ║",
        format!("{:.2?}", json_time),
        json_rate
    );
    println!(
        "║  二进制插入 {:<10}  {:>10.0} 条/秒    × {:.2}   ║",
        format!("{:.2?}", binary_time),
        binary_rate,
        binary_rate / json_rate
    );
    println!("╚══════════════════════════════════════════════════╝");

    assert!(binary_rate > json_rate, "二进制插入应该比JSON插入快");
}
