//! 1 亿 CSV 流式批量插入压力测试
//!
//! 数据源：data_100m.txt（14.7 GB，~1.02 亿行，20 列）
//! 策略：流式读取 + 分批插入（每批 5 万行），避免一次性加载爆内存
//! 先跑 500 万行观察趋势，评估全量可行性

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};
use std::io::{BufRead, BufReader};
use std::fs::File;
use std::time::Instant;

const CSV_PATH: &str = "F:\\datachain\\pks-db\\data_100m.txt";
const BATCH_SIZE: usize = 50_000;
/// 先测 500 万行
const TARGET_ROWS: usize = 5_000_000;

/// CSV 表头 20 列 → EntityDef
fn make_entity() -> EntityDef {
    // 列顺序与 CSV 一一对应
    let fields = vec![
        ("id", FieldType::I64, true),
        ("user_id", FieldType::I64, false),
        ("age", FieldType::I64, false),
        ("score", FieldType::F64, false),
        ("price", FieldType::F64, false),
        ("balance", FieldType::I64, false),
        ("quantity", FieldType::I64, false),
        ("rating", FieldType::F64, false),
        ("weight", FieldType::I64, false),
        ("is_active", FieldType::Bool, false),
        ("is_vip", FieldType::Bool, false),
        ("status", FieldType::String, false),
        ("name", FieldType::String, false),
        ("email", FieldType::String, false),
        ("city", FieldType::String, false),
        ("country", FieldType::String, false),
        ("category", FieldType::String, false),
        ("device", FieldType::String, false),
        ("created_date", FieldType::String, false),
        ("signature", FieldType::String, false),
    ];
    EntityDef {
        table_name: "data100m".into(),
        fields: fields
            .into_iter()
            .map(|(name, ft, pk)| FieldDef {
                name: name.into(),
                field_type: ft,
                primary_key: pk,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

/// 解析一行 CSV → (key, CompactValue[])
fn parse_csv_line(line: &str) -> Option<(i64, Vec<CompactValue>)> {
    let parts: Vec<&str> = line.split(',').collect();
    if parts.len() < 20 {
        return None;
    }
    // 容错解析：parse 失败用 Null 填充，不 panic
    let id = parts[0].parse().ok()?;
    let vals = vec![
        CompactValue::I64(parts[0].parse().unwrap_or(0)),
        CompactValue::I64(parts[1].parse().unwrap_or(0)),
        CompactValue::I64(parts[2].parse().unwrap_or(0)),
        CompactValue::F64(parts[3].parse().unwrap_or(0.0)),
        CompactValue::F64(parts[4].parse().unwrap_or(0.0)),
        CompactValue::I64(parts[5].parse().unwrap_or(0)),
        CompactValue::I64(parts[6].parse().unwrap_or(0)),
        CompactValue::F64(parts[7].parse().unwrap_or(0.0)),
        CompactValue::I64(parts[8].parse().unwrap_or(0)),
        CompactValue::Bool(parts[9] == "true"),
        CompactValue::Bool(parts[10] == "true"),
        CompactValue::String(parts[11].to_string()),
        CompactValue::String(parts[12].to_string()),
        CompactValue::String(parts[13].to_string()),
        CompactValue::String(parts[14].to_string()),
        CompactValue::String(parts[15].to_string()),
        CompactValue::String(parts[16].to_string()),
        CompactValue::String(parts[17].to_string()),
        CompactValue::String(parts[18].to_string()),
        CompactValue::String(parts[19].to_string()),
    ];
    Some((id, vals))
}

/// 内存模式 500 万行流式批量插入压测
#[test]
fn csv_5m_batch_insert_stress_memory() {
    let file = File::open(CSV_PATH).expect("无法打开 CSV 文件");
    let reader = BufReader::with_capacity(8 * 1024 * 1024, file); // 8MB read buffer
    let mut lines = reader.lines();

    // 跳过表头
    let _header = lines.next().expect("CSV 至少有表头").expect("读表头失败");

    let db = BitcaskBackend::open_memory().expect("创建内存引擎失败");
    db.create_table(&make_entity()).expect("建表失败");

    let mut batch: Vec<(i64, Vec<CompactValue>)> = Vec::with_capacity(BATCH_SIZE);
    let mut total = 0usize;
    let start = Instant::now();
    let mut milestone = 1_000_000usize;

    for line in lines {
        if total >= TARGET_ROWS {
            break;
        }
        let line = line.expect("读行失败");
        if let Some((key, values)) = parse_csv_line(&line) {
            batch.push((key, values));
        }

        if batch.len() >= BATCH_SIZE {
            let refs: Vec<(i64, &[CompactValue])> =
                batch.iter().map(|(k, v)| (*k, v.as_slice())).collect();
            db.insert_many_binary("data100m", &refs)
                .expect("批量插入失败");
            total += batch.len();
            batch.clear();

            if total >= milestone {
                let elapsed = start.elapsed().as_secs_f64();
                let rate = total as f64 / elapsed;
                println!(
                    "  进度 {total:>10} 行 | {elapsed:>6.1}s | {rate:>12.0} ops/s"
                );
                milestone += 1_000_000;
            }
        }
    }

    // 插入剩余
    if !batch.is_empty() {
        let refs: Vec<(i64, &[CompactValue])> =
            batch.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        db.insert_many_binary("data100m", &refs)
            .expect("尾部批量插入失败");
        total += batch.len();
    }

    let elapsed = start.elapsed();
    let rate = total as f64 / elapsed.as_secs_f64();

    // 验证数据完整性——抽查
    for key in [1i64, 100, 999_999, 5_000_000] {
        let row = db.get("data100m", key).expect("查询不应出错");
        assert!(row.is_some(), "key={key} 应存在");
        let row = row.unwrap();
        assert_eq!(row.values[0], CompactValue::I64(key), "id 字段应正确");
    }

    println!("========================================");
    println!("内存模式 {total} 行 CSV 流式批量插入完成");
    println!("  总耗时: {:.2}s", elapsed.as_secs_f64());
    println!("  吞吐:   {rate:.0} ops/s");
    println!("  外推 1 亿行: {:.0}s ({:.1} 分钟)",
        100_000_000.0 / rate,
        100_000_000.0 / rate / 60.0
    );
    println!("========================================");
}
