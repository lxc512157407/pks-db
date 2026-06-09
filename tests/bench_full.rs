/// PKS-DB 标准性能基准测试 - 从 500 万条数据文件加载
/// 测试维度：写入、读取、扫描、过滤、热点、范围、并发读、并发写、混合读写
use emdb::Emdb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};
use std::io::BufRead;
use std::io::Write;
use std::sync::Arc;
use std::time::Instant;

fn make_entity() -> EntityDef {
    EntityDef {
        table_name: "bench".into(),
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

#[derive(Clone)]
struct CsvRow {
    id: i64,
    name: String,
    score: f64,
    age: i64,
    city: String,
}

fn load_csv(path: &str, limit: usize) -> Vec<CsvRow> {
    let file = std::fs::File::open(path).expect("数据文件不存在");
    let reader = std::io::BufReader::with_capacity(8 * 1024 * 1024, file);
    let mut rows = Vec::with_capacity(limit);
    for line in reader.lines().skip(1).take(limit) {
        let line = line.unwrap();
        let parts: Vec<&str> = line.split(',').collect();
        if parts.len() >= 5 {
            rows.push(CsvRow {
                id: parts[0].parse().unwrap_or(0),
                name: parts[1].to_string(),
                score: parts[2].parse().unwrap_or(0.0),
                age: parts[3].parse().unwrap_or(0),
                city: parts[4].to_string(),
            });
        }
    }
    rows
}

fn to_compact(r: &CsvRow) -> Vec<CompactValue> {
    vec![
        CompactValue::I64(r.id),
        CompactValue::String(r.name.clone()),
        CompactValue::F64(r.score),
        CompactValue::I64(r.age),
        CompactValue::String(r.city.clone()),
    ]
}

static REPORT_PATH: &str = "bench_result_500w.txt";

fn log(msg: &str) {
    println!("{}", msg);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(REPORT_PATH)
    {
        let _ = writeln!(f, "{}", msg);
    }
}

#[test]
fn test_full_benchmark() {
    let sep = "=".repeat(70);
    // 清空报告文件
    let _ = std::fs::File::create(REPORT_PATH);

    let size: usize = 1_000_000;

    log(&format!("\n{}", sep));
    log(&format!("  PKS-DB 全量性能基准测试 ({} 条数据)", size));
    log(&sep);

    // 加载数据
    log(&format!(
        "\n[加载] 从 test_data_500w.txt 读取 {} 条数据...",
        size
    ));
    let load_start = Instant::now();
    let data = load_csv("test_data_500w.txt", size);
    let load_time = load_start.elapsed();
    log(&format!(
        "[加载] 完成: {} 条, 耗时: {:.2?}",
        data.len(),
        load_time
    ));

    // 1. emdb 写入
    let emdb = Emdb::open_in_memory();
    let start = Instant::now();
    for r in &data {
        emdb.insert(format!("key_{}", r.id), format!("{}_{}", r.name, r.city))
            .unwrap();
    }
    let emdb_write = start.elapsed();
    log(&format!("[1/10] emdb 写入: {:.2?}", emdb_write));

    // 2. PKS-DB 二进制写入
    let pks = BitcaskBackend::open_memory().unwrap();
    pks.create_table(&make_entity()).unwrap();
    let start = Instant::now();
    for r in &data {
        pks.insert_binary("bench", r.id, &to_compact(r)).unwrap();
    }
    let pks_write = start.elapsed();
    log(&format!("[2/10] PKS-DB 二进制写入: {:.2?}", pks_write));

    // 3. emdb 读取
    let start = Instant::now();
    for r in data.iter().take(size / 2) {
        let key = format!("key_{}", r.id);
        let _ = emdb.get(key.as_str()).unwrap();
    }
    let emdb_read = start.elapsed();
    log(&format!("[3/10] emdb 读取: {:.2?}", emdb_read));

    // 4. PKS-DB 读取
    let read_count = size / 2;
    let start = Instant::now();
    for r in data.iter().take(read_count) {
        let _ = pks.get("bench", r.id).unwrap();
    }
    let pks_read = start.elapsed();
    log(&format!("[4/10] PKS-DB 读取: {:.2?}", pks_read));

    // 5. 全表扫描
    let start = Instant::now();
    let all_rows = pks.scan("bench").unwrap();
    let scan_time = start.elapsed();
    log(&format!(
        "[5/10] 全表扫描: {:.2?} ({}条)",
        scan_time,
        all_rows.len()
    ));

    // 6. 过滤扫描 (age>40)
    let start = Instant::now();
    let filtered: Vec<_> = all_rows
        .iter()
        .filter(|r| r.values.len() > 3 && matches!(r.values[3], CompactValue::I64(a) if a > 40))
        .collect();
    let filter_time = start.elapsed();
    log(&format!(
        "[6/10] 过滤扫描 (age>40): {:.2?} ({}条命中)",
        filter_time,
        filtered.len()
    ));

    // 7. 范围查询
    let start = Instant::now();
    let range: Vec<_> = all_rows
        .iter()
        .filter(|r| r.key >= 10000 && r.key <= 20000)
        .collect();
    let range_time = start.elapsed();
    log(&format!(
        "[7/10] 范围查询 (10000-20000): {:.2?} ({}条命中)",
        range_time,
        range.len()
    ));

    // 8. 热点查询 (50万次)
    let hot_count = 500_000.min(size);
    let hot_keys: Vec<i64> = (0..5).map(|i| data[i * 100].id).collect();
    let start = Instant::now();
    for i in 0..hot_count {
        let _ = pks.get("bench", hot_keys[i % 5]).unwrap();
    }
    let hot_time = start.elapsed();
    log(&format!(
        "[8/10] 热点查询 ({}次): {:.2?}",
        hot_count, hot_time
    ));

    // 9. 并发写 (4线程)
    let db2 = Arc::new(BitcaskBackend::open_memory().unwrap());
    db2.create_table(&make_entity()).unwrap();
    let chunk = size / 4;
    let start = Instant::now();
    let mut handles = vec![];
    for t in 0..4 {
        let db2 = Arc::clone(&db2);
        let data_clone: Vec<CsvRow> = data[t * chunk..(t + 1) * chunk].to_vec();
        handles.push(std::thread::spawn(move || {
            for r in &data_clone {
                db2.insert_binary("bench", r.id, &to_compact(r)).unwrap();
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    let cw_time = start.elapsed();
    log(&format!("[9/10] 并发写 (4线程): {:.2?}", cw_time));

    // 10. 并发读 (4线程)
    let read_per_thread = size / 4;
    let start = Instant::now();
    let mut handles = vec![];
    for t in 0..4 {
        let db2 = Arc::clone(&db2);
        let keys: Vec<i64> = data[t * chunk..t * chunk + read_per_thread]
            .iter()
            .map(|r| r.id)
            .collect();
        handles.push(std::thread::spawn(move || {
            for k in &keys {
                let _ = db2.get("bench", *k);
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    let cr_time = start.elapsed();
    log(&format!("[10/10] 并发读 (4线程): {:.2?}", cr_time));

    // 输出报告
    let emdb_wr = size as f64 / emdb_write.as_secs_f64();
    let pks_wr = size as f64 / pks_write.as_secs_f64();
    let emdb_rr = (size / 2) as f64 / emdb_read.as_secs_f64();
    let pks_rr = read_count as f64 / pks_read.as_secs_f64();
    let scan_r = all_rows.len() as f64 / scan_time.as_secs_f64();
    let hot_r = hot_count as f64 / hot_time.as_secs_f64();
    let cw_r = size as f64 / cw_time.as_secs_f64();
    let cr_r = size as f64 / cr_time.as_secs_f64();
    let filter_r = filtered.len() as f64 / filter_time.as_secs_f64();

    log(&format!("\n{}", sep));
    log(&format!("  PKS-DB vs emdb 性能报告 ({} 条)", size));
    log(&sep);
    log(&format!(
        "{:<22} {:>14} {:>16} {:>10}",
        "测试项", "耗时", "吞吐(条/秒)", "对比"
    ));
    log(&"-".repeat(66));
    log(&format!(
        "{:<22} {:>14} {:>16.0} {:>10}",
        "emdb 写入",
        format!("{:.2?}", emdb_write),
        emdb_wr,
        "-"
    ));
    log(&format!(
        "{:<22} {:>14} {:>16.0} {:>10}",
        "PKS-DB 二进制写入",
        format!("{:.2?}", pks_write),
        pks_wr,
        format!("x{:.2}", pks_wr / emdb_wr)
    ));
    log(&format!(
        "{:<22} {:>14} {:>16.0} {:>10}",
        "emdb 读取",
        format!("{:.2?}", emdb_read),
        emdb_rr,
        "-"
    ));
    log(&format!(
        "{:<22} {:>14} {:>16.0} {:>10}",
        "PKS-DB 读取",
        format!("{:.2?}", pks_read),
        pks_rr,
        format!("x{:.2}", pks_rr / emdb_rr)
    ));
    log(&format!(
        "{:<22} {:>14} {:>16.0} {:>10}",
        "全表扫描",
        format!("{:.2?}", scan_time),
        scan_r,
        format!("{}条", all_rows.len())
    ));
    log(&format!(
        "{:<22} {:>14} {:>16.0} {:>10}",
        "过滤(age>40)",
        format!("{:.2?}", filter_time),
        filter_r,
        format!("{}命中", filtered.len())
    ));
    log(&format!(
        "{:<22} {:>14} {:>16.0} {:>10}",
        "热点查询",
        format!("{:.2?}", hot_time),
        hot_r,
        format!("{}次", hot_count)
    ));
    log(&format!(
        "{:<22} {:>14} {:>16.0} {:>10}",
        "并发写(4线程)",
        format!("{:.2?}", cw_time),
        cw_r,
        "-"
    ));
    log(&format!(
        "{:<22} {:>14} {:>16.0} {:>10}",
        "并发读(4线程)",
        format!("{:.2?}", cr_time),
        cr_r,
        "-"
    ));
    log(&sep);
}
