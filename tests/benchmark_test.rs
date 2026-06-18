use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, BufWriter, Write};
use std::path::Path;
use std::time::Instant;

#[derive(Serialize, Deserialize)]
struct TestRecord {
    key: i64,
    id: i64,
    name: String,
    score: f64,
}

fn create_test_table(db: &BitcaskBackend) {
    db.create_table(&EntityDef {
        table_name: "bench".into(),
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

fn generate_test_data(row_count: usize, data_path: &str) {
    let path = Path::new(data_path);
    if path.exists() {
        println!("数据文件已存在，跳过生成...");
        return;
    }

    println!("正在并行生成 {} 条测试数据...", row_count);
    let start = Instant::now();

    let num_threads = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(8);
    let chunk_size = (row_count + num_threads - 1) / num_threads;

    let records: Vec<TestRecord> = std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(num_threads);

        for t in 0..num_threads {
            let start_idx = t * chunk_size;
            let end_idx = ((t + 1) * chunk_size).min(row_count);

            handles.push(s.spawn(move || {
                let mut local = Vec::with_capacity(end_idx - start_idx);
                for i in start_idx..end_idx {
                    local.push(TestRecord {
                        key: i as i64,
                        id: i as i64,
                        name: format!("user_{}", i),
                        score: (i % 100) as f64,
                    });
                }
                local
            }));
        }

        let mut result = Vec::with_capacity(row_count);
        for h in handles {
            result.extend(h.join().unwrap());
        }
        result
    });

    let file = File::create(path).unwrap();
    let mut writer = BufWriter::new(file);
    for record in records {
        serde_json::to_writer(&mut writer, &record).unwrap();
        writer.write_all(b"\n").unwrap();
    }
    writer.flush().unwrap();

    println!("数据生成完成，耗时: {:?}", start.elapsed());
}

fn load_test_data(data_path: &str) -> Vec<TestRecord> {
    println!("正在加载测试数据...");
    let start = Instant::now();

    let file = File::open(data_path).unwrap();
    let reader = BufReader::new(file);

    let records: Vec<TestRecord> = serde_json::Deserializer::from_reader(reader)
        .into_iter()
        .map(|r| r.unwrap())
        .collect();

    println!(
        "数据加载完成，共 {} 条，耗时: {:?}",
        records.len(),
        start.elapsed()
    );
    records
}

fn bench_pks_db_insert_json(records: &[TestRecord]) -> (std::time::Duration, f64) {
    let db = BitcaskBackend::open_memory().unwrap();
    create_test_table(&db);

    let start = Instant::now();
    for record in records {
        let values = HashMap::from([
            ("id".into(), json!(record.id)),
            ("name".into(), json!(&record.name)),
            ("score".into(), json!(record.score)),
        ]);
        db.insert("bench", record.key, values).unwrap();
    }
    let duration = start.elapsed();
    let rate = records.len() as f64 / duration.as_secs_f64();
    (duration, rate)
}

fn bench_pks_db_insert_binary(records: &[TestRecord]) -> (std::time::Duration, f64) {
    let db = BitcaskBackend::open_memory().unwrap();
    create_test_table(&db);

    let start = Instant::now();
    for record in records {
        let values = vec![
            CompactValue::I64(record.id),
            CompactValue::String(record.name.clone()),
            CompactValue::F64(record.score),
        ];
        db.insert_binary("bench", record.key, &values).unwrap();
    }
    let duration = start.elapsed();
    let rate = records.len() as f64 / duration.as_secs_f64();
    (duration, rate)
}

fn bench_pks_db_insert_binary_batch(
    records: &[TestRecord],
    batch_size: usize,
) -> (std::time::Duration, f64) {
    let db = BitcaskBackend::open_memory().unwrap();
    create_test_table(&db);

    let start = Instant::now();
    let mut buffer = Vec::with_capacity(batch_size);

    for record in records {
        let values = vec![
            CompactValue::I64(record.id),
            CompactValue::String(record.name.clone()),
            CompactValue::F64(record.score),
        ];
        buffer.push((record.key, values));

        if buffer.len() >= batch_size {
            let rows: Vec<_> = buffer.iter().map(|(k, v)| (*k, v.as_slice())).collect();
            db.insert_many_binary("bench", &rows).unwrap();
            buffer.clear();
        }
    }

    if !buffer.is_empty() {
        let rows: Vec<_> = buffer.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        db.insert_many_binary("bench", &rows).unwrap();
    }

    let duration = start.elapsed();
    let rate = records.len() as f64 / duration.as_secs_f64();
    (duration, rate)
}

fn bench_pks_db_queries(
    records: &[TestRecord],
) -> (
    std::time::Duration,
    std::time::Duration,
    std::time::Duration,
) {
    let db = BitcaskBackend::open_memory().unwrap();
    create_test_table(&db);

    for record in records {
        let values = vec![
            CompactValue::I64(record.id),
            CompactValue::String(record.name.clone()),
            CompactValue::F64(record.score),
        ];
        db.insert_binary("bench", record.key, &values).unwrap();
    }

    let mid_key = records.len() as i64 / 2;

    let start = Instant::now();
    for _ in 0..10000 {
        let _ = db.get("bench", mid_key);
    }
    let query_point = start.elapsed();

    let start = Instant::now();
    let _ = db.scan("bench");
    let query_scan = start.elapsed();

    let start = Instant::now();
    let half = records.len() / 2;
    for i in (half - 10000)..(half + 10000) {
        let _ = db.get("bench", i as i64);
    }
    let query_range = start.elapsed();

    (query_point, query_scan, query_range)
}

fn bench_pks_db_hot_query(records: &[TestRecord]) -> (std::time::Duration, f64) {
    let db = BitcaskBackend::open_memory().unwrap();
    create_test_table(&db);

    for record in records {
        let values = vec![
            CompactValue::I64(record.id),
            CompactValue::String(record.name.clone()),
            CompactValue::F64(record.score),
        ];
        db.insert_binary("bench", record.key, &values).unwrap();
    }

    let start = Instant::now();
    let hot_keys = [100, 200, 300, 400, 500];
    for i in 0..200_000 {
        let key = hot_keys[(i % 5) as usize];
        let _ = db.get("bench", key as i64);
    }
    let duration = start.elapsed();
    let rate = 200_000.0 / duration.as_secs_f64();
    (duration, rate)
}

#[test]
fn test_pks_db_benchmark_10w() {
    let row_count = 100_000;
    let data_path = "test_data_10w.json";

    generate_test_data(row_count, data_path);
    let records = load_test_data(data_path);

    println!("\n=== PKS-DB 性能测试 (100,000 条数据) ===");
    println!("");

    println!("【1/5】JSON 插入性能测试...");
    let (json_time, json_rate) = bench_pks_db_insert_json(&records);

    println!("【2/5】二进制单条插入性能测试...");
    let (binary_time, binary_rate) = bench_pks_db_insert_binary(&records);

    println!("【3/5】二进制批量插入性能测试...");
    let (batch_time, batch_rate) = bench_pks_db_insert_binary_batch(&records, 1024);

    println!("【4/5】查询性能测试...");
    let (query_point, query_scan, query_range) = bench_pks_db_queries(&records);

    println!("【5/5】热点查询性能测试...");
    let (hot_time, hot_rate) = bench_pks_db_hot_query(&records);

    println!("");
    println!("╔════════════════════════════════════════════════════════════╗");
    println!("║              PKS-DB 全流程二进制性能报告                   ║");
    println!("╠════════════════════════════════════════════════════════════╣");
    println!("║  测试数据量: 100,000 条                                  ║");
    println!("╚════════════════════════════════════════════════════════════╝");
    println!("");
    println!("╔════════════════════════════════════════════════════════════╗");
    println!("║                    插入性能对比                            ║");
    println!("╠════════════════════════════════════════════════════════════╣");
    println!("║  方式           耗时          吞吐量          提升比例      ║");
    println!("╠════════════════════════════════════════════════════════════╣");
    println!(
        "║  JSON插入      {:<10}  {:>12.2} 条/秒     -            ║",
        format!("{:.2?}", json_time),
        json_rate
    );
    println!(
        "║  二进制单条    {:<10}  {:>12.2} 条/秒     × {:.2}       ║",
        format!("{:.2?}", binary_time),
        binary_rate,
        binary_rate / json_rate
    );
    println!(
        "║  二进制批量    {:<10}  {:>12.2} 条/秒     × {:.2}       ║",
        format!("{:.2?}", batch_time),
        batch_rate,
        batch_rate / json_rate
    );
    println!("╚════════════════════════════════════════════════════════════╝");
    println!("");
    println!("╔════════════════════════════════════════════════════════════╗");
    println!("║                    查询性能                                ║");
    println!("╠════════════════════════════════════════════════════════════╣");
    println!(
        "║  点查询 (10000次)  : {:<10}  ≈ {:.2} µs/次            ║",
        format!("{:.2?}", query_point),
        query_point.as_nanos() as f64 / 10000.0 / 1000.0
    );
    println!(
        "║  全表扫描          : {:<10}                             ║",
        format!("{:.2?}", query_scan)
    );
    println!(
        "║  范围查询 (20000条): {:<10}  ≈ {:.2} µs/次            ║",
        format!("{:.2?}", query_range),
        query_range.as_nanos() as f64 / 20000.0 / 1000.0
    );
    println!("╚════════════════════════════════════════════════════════════╝");
    println!("");
    println!("╔════════════════════════════════════════════════════════════╗");
    println!("║                    热点查询性能                            ║");
    println!("╠════════════════════════════════════════════════════════════╣");
    println!("║  查询次数       : 200,000 次 (5个热点key循环)            ║");
    println!(
        "║  总耗时         : {:<10}                                 ║",
        format!("{:.2?}", hot_time)
    );
    println!(
        "║  吞吐量         : {:>12.2} 条/秒                         ║",
        hot_rate
    );
    println!("╚════════════════════════════════════════════════════════════╝");

    assert!(binary_rate > json_rate, "二进制插入应该比JSON插入快");
    assert!(batch_rate > binary_rate, "批量插入应该比单条插入快");
}
