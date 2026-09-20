//! 500 万行批量写入压测：PAX vs Bitcask（同尺度对比）
//!
//! 与 bench_csv_100m_stress.rs 同等数据规模（500万行 × 20列），
//! 用生成数据替代 CSV 文件依赖，双引擎同参数对比。
//! 批量大小 5 万（与 CSV 压测一致），衡量纯写入吞吐。

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pax_backend::PaxBackend;
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};
use std::time::Instant;

const TOTAL_ROWS: usize = 5_000_000;
const BATCH_SIZE: usize = 50_000;
const NUM_COLS: usize = 20;

/// 构造 20 列 schema（与 bench_csv_100m_stress 一致）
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
        table_name: "data5m".into(),
        cluster_by: None,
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

/// 生成一批数据（BATCH_SIZE 行 × 20 列），确定性伪随机（每次相同种子）
fn gen_batch(offset: usize) -> Vec<(i64, Vec<CompactValue>)> {
    let mut rows = Vec::with_capacity(BATCH_SIZE);
    for i in 0..BATCH_SIZE {
        let seq = (offset + i) as i64;
        // 确定性"伪随机"：用简单哈希避免 pattern 单调（影响编码检测）
        let h = (seq as u64).wrapping_mul(0x9E3779B97F4A7C15) as i64;
        rows.push((
            seq,
            vec![
                CompactValue::I64(seq),                            // id
                CompactValue::I64(h ^ 0xA5A5),                     // user_id
                CompactValue::I64(h >> 8 & 0x7F),                  // age (0-127)
                CompactValue::F64((h as f64) * 0.001),             // score
                CompactValue::F64(((h >> 16) as f64) * 0.01),      // price
                CompactValue::I64(h & 0xFFFF),                     // balance
                CompactValue::I64(h >> 4 & 0x3FF),                 // quantity
                CompactValue::F64(((h >> 12) as f64) * 0.1),       // rating
                CompactValue::I64(h >> 20 & 0xFFFFF),              // weight
                CompactValue::Bool(h & 1 == 0),                    // is_active
                CompactValue::Bool(h & 2 == 0),                    // is_vip
                CompactValue::String(format!("status_{}", h % 5)), // status (5 种)
                CompactValue::String(format!("user_{seq}")),       // name
                CompactValue::String(format!("u{}@m.io", seq)),    // email
                CompactValue::String(format!("city_{}", h % 50)),  // city (50 种)
                CompactValue::String(format!("CT_{}", h % 10)),    // country
                CompactValue::String(format!("cat_{}", h % 8)),    // category
                CompactValue::String(format!("dev_{}", h % 3)),    // device
                CompactValue::String(format!("2024-{:02}-{:02}", h % 12 + 1, h % 28 + 1)), // date
                CompactValue::String(format!("sig_{:x}", h)),      // signature
            ],
        ));
    }
    rows
}

/// 通用压测函数——对任意 StorageBackend 跑相同逻辑
fn bench_5m_insert<B: StorageBackend>(db: &B, label: &str) {
    db.create_table(&make_entity()).expect("建表失败");

    let start = Instant::now();
    let mut milestone = 1_000_000usize;
    let mut total = 0usize;

    for offset in (0..TOTAL_ROWS).step_by(BATCH_SIZE) {
        let batch = gen_batch(offset);
        let refs: Vec<(i64, &[CompactValue])> =
            batch.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        db.insert_many_binary("data5m", &refs)
            .expect("批量插入失败");
        total += batch.len();

        if total >= milestone {
            let elapsed = start.elapsed().as_secs_f64();
            let rate = total as f64 / elapsed;
            println!("  [{label}] 进度 {total:>10} 行 | {elapsed:>6.1}s | {rate:>12.0} ops/s");
            milestone += 1_000_000;
        }
    }

    let elapsed = start.elapsed();
    let rate = total as f64 / elapsed.as_secs_f64();

    // 抽查数据完整性
    for key in [0i64, 42, 999_999, 4_999_999] {
        let row = db.get("data5m", key).expect("查询不应出错");
        assert!(row.is_some(), "key={key} 应存在");
        let row = row.unwrap();
        assert_eq!(row.values[0], CompactValue::I64(key), "id 字段应正确");
    }

    println!("========================================");
    println!("{label}  {TOTAL_ROWS} 行 × {NUM_COLS} 列  批量大小 {BATCH_SIZE}");
    println!("  总耗时: {:.2}s", elapsed.as_secs_f64());
    println!("  吞吐:   {rate:.0} ops/s");
    println!("========================================");
}

/// PAX 500万行批量写入压测（单线程）
#[test]
fn pax_5m_batch_insert_stress() {
    let db = PaxBackend::new();
    bench_5m_insert(&db, "PAX");
}

/// Bitcask 500万行批量写入压测（单线程，对照组）
#[test]
fn bitcask_5m_batch_insert_stress() {
    let db = BitcaskBackend::open_memory().expect("创建内存引擎失败");
    bench_5m_insert(&db, "Bitcask");
}

// ========================================================================
// 多线程并发压测（32 核真实并发，衡量 shared-nothing 扩展性）
// ========================================================================

const NUM_THREADS: usize = 16; // 留一半核给 OS + rayon 内部线程池

/// 多线程并发批量写入压测
/// N 个线程各自独立批量写入不相交的 key 区间（无逻辑冲突），
/// 测量存储引擎的多核扩展性：
///   - bitcask：shared-nothing region，应近线性扩展
///   - pax：全局写锁，应被锁争用拖累
fn bench_5m_concurrent_insert<B: StorageBackend>(db: &B, label: &str) {
    db.create_table(&make_entity()).expect("建表失败");

    let rows_per_thread = TOTAL_ROWS / NUM_THREADS;
    let start = Instant::now();

    let total: usize = std::thread::scope(|s| {
        let handles: Vec<_> = (0..NUM_THREADS)
            .map(|tid| {
                s.spawn(move || -> usize {
                    let mut local_total = 0usize;
                    for offset in (0..rows_per_thread).step_by(BATCH_SIZE) {
                        let global_offset = tid * rows_per_thread + offset;
                        let batch = gen_batch(global_offset);
                        let refs: Vec<(i64, &[CompactValue])> =
                            batch.iter().map(|(k, v)| (*k, v.as_slice())).collect();
                        db.insert_many_binary("data5m", &refs)
                            .expect("批量插入失败");
                        local_total += batch.len();
                    }
                    local_total
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).sum()
    });
    let elapsed = start.elapsed();
    let rate = total as f64 / elapsed.as_secs_f64();

    // 抽查数据完整性（各线程区间边界）
    for key in [0i64, 42, 312_500, 625_000, 4_999_999] {
        let row = db.get("data5m", key).expect("查询不应出错");
        assert!(row.is_some(), "key={key} 应存在");
    }

    println!("========================================");
    println!("{label}  并发 {NUM_THREADS} 线程  {total} 行 × {NUM_COLS} 列  批量 {BATCH_SIZE}");
    println!("  总耗时: {:.2}s", elapsed.as_secs_f64());
    println!("  吞吐:   {rate:.0} ops/s");
    println!("  扩展比: {:.1}x (vs 单线程)", rate / 122_444.0);
    println!("========================================");
}

/// PAX 500万行多线程并发写入压测
#[test]
fn pax_5m_concurrent_insert_stress() {
    let db = PaxBackend::new();
    bench_5m_concurrent_insert(&db, "PAX");
}

/// Bitcask 500万行多线程并发写入压测
#[test]
fn bitcask_5m_concurrent_insert_stress() {
    let db = BitcaskBackend::open_memory().expect("创建内存引擎失败");
    bench_5m_concurrent_insert(&db, "Bitcask");
}
