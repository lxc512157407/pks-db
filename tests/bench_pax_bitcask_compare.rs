//! PaxBackend 改造前后对比基准（10万行 × 20列）
//!
//! 对比：
//! - PaxBackend（bitcask 热区写入 + 旋转）
//! - BitcaskBackend（纯行存基线）

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pax_backend::PaxBackend;
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};
use std::time::Instant;

const TOTAL_ROWS: usize = 100_000;
const BATCH_SIZE: usize = 5_000;

fn make_entity() -> EntityDef {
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
        table_name: "bench".into(),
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

fn gen_batch(offset: usize) -> Vec<(i64, Vec<CompactValue>)> {
    let mut rows = Vec::with_capacity(BATCH_SIZE);
    for i in 0..BATCH_SIZE {
        let seq = (offset + i) as i64;
        let h = (seq as u64).wrapping_mul(0x9E3779B97F4A7C15) as i64;
        rows.push((
            seq,
            vec![
                CompactValue::I64(seq),
                CompactValue::I64(h ^ 0xA5A5),
                CompactValue::I64(((h >> 8) & 0x7F) as i64),
                CompactValue::F64((h as f64) * 0.001),
                CompactValue::F64(((h >> 16) as f64) * 0.01),
                CompactValue::I64(h & 0xFFFF),
                CompactValue::I64(((h >> 4) & 0x3FF) as i64),
                CompactValue::F64(((h >> 12) as f64) * 0.1),
                CompactValue::I64(((h >> 20) & 0xFFFFF) as i64),
                CompactValue::Bool(h & 1 == 0),
                CompactValue::Bool(h & 2 == 0),
                CompactValue::String(format!("status_{}", h % 5)),
                CompactValue::String(format!("user_{seq}")),
                CompactValue::String(format!("u{}@m.io", seq)),
                CompactValue::String(format!("city_{}", h % 50)),
                CompactValue::String(format!("CT_{}", h % 10)),
                CompactValue::String(format!("cat_{}", h % 8)),
                CompactValue::String(format!("dev_{}", h % 3)),
                CompactValue::String(format!("2024-{:02}-{:02}", h % 12 + 1, h % 28 + 1)),
                CompactValue::String(format!("sig_{:x}", h)),
            ],
        ));
    }
    rows
}

fn bench_insert<B: StorageBackend>(db: &B, label: &str) -> f64 {
    db.create_table(&make_entity()).expect("建表失败");

    let start = Instant::now();
    for offset in (0..TOTAL_ROWS).step_by(BATCH_SIZE) {
        let batch = gen_batch(offset);
        let refs: Vec<(i64, &[CompactValue])> =
            batch.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        db.insert_many_binary("bench", &refs).expect("批量插入失败");
    }
    let elapsed = start.elapsed();
    let rate = TOTAL_ROWS as f64 / elapsed.as_secs_f64();

    // 抽查数据完整性
    for key in [0i64, 42, 99_999] {
        let row = db.get("bench", key).expect("查询不应出错");
        assert!(row.is_some(), "key={key} 应存在");
    }

    println!(
        "[{label}] {TOTAL_ROWS} 行 × 20 列  batch={BATCH_SIZE}  →  {:.3}s  {rate:.0} ops/s",
        elapsed.as_secs_f64()
    );
    rate
}

fn bench_get<B: StorageBackend>(db: &B, label: &str) {
    let start = Instant::now();
    for key in 0..10_000i64 {
        let _ = db.get("bench", key).expect("查询失败");
    }
    let elapsed = start.elapsed();
    let ns_per_op = elapsed.as_nanos() as f64 / 10_000.0;
    println!(
        "[{label}] get 10K 次  →  {:.3}s  {ns_per_op:.0} ns/op",
        elapsed.as_secs_f64()
    );
}

fn bench_scan<B: StorageBackend>(db: &B, label: &str) {
    let start = Instant::now();
    let rows = db.scan("bench").expect("扫描失败");
    let elapsed = start.elapsed();
    println!(
        "[{label}] scan 全表 {} 行  →  {:.3}s",
        rows.len(),
        elapsed.as_secs_f64()
    );
}

#[test]
fn bench_pax_vs_bitcask_compare() {
    println!("\n========================================");
    println!("PaxBackend(bitcask热区) vs BitcaskBackend");
    println!("========================================\n");

    // --- 写入吞吐 ---
    println!("--- 写入吞吐 ---");
    let pax_db = PaxBackend::new();
    let pax_rate = bench_insert(&pax_db, "PAX+bitcask ");

    let bc_db = BitcaskBackend::open_memory().unwrap();
    let bc_rate = bench_insert(&bc_db, "Bitcask    ");

    println!("\n  PAX/Bitcask 写入比: {:.2}x", pax_rate / bc_rate);

    // --- 点查 ---
    println!("\n--- 点查 ---");
    bench_get(&pax_db, "PAX+bitcask ");
    bench_get(&bc_db, "Bitcask    ");

    // --- 全表扫描 ---
    println!("\n--- 全表扫描 ---");
    bench_scan(&pax_db, "PAX+bitcask ");
    bench_scan(&bc_db, "Bitcask    ");

    // --- 旋转测试 ---
    println!("\n--- 旋转（bitcask热区 → pax列存）---");
    let start = Instant::now();
    let rotated = pax_db.rotate_hot_to_cold("bench").expect("旋转失败");
    let elapsed = start.elapsed();
    println!(
        "  旋转 {rotated} 行  →  {:.3}s",
        elapsed.as_secs_f64()
    );

    // 旋转后 pax 应仍可查
    let row = pax_db.get("bench", 42).expect("查询失败");
    assert!(row.is_some(), "旋转后 key=42 应存在");

    println!("\n========================================\n");
}
