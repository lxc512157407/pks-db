//! 双引擎批量插入对比测试
//!
//! 相同 API（StorageBackend::insert_many_binary）、相同 10万数据，
//! 唯一变量是引擎（Bitcask vs PAX），验证两个批量优化路径都生效。

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::pax_backend::PaxBackend;
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};
use std::time::Instant;

const N: usize = 100_000;

/// 构造测试表 schema
fn make_entity() -> EntityDef {
    EntityDef {
        table_name: "bench".into(),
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
                name: "score".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 构造 10万行 CompactValue 数据
fn make_rows() -> Vec<(i64, Vec<CompactValue>)> {
    (0..N as i64)
        .map(|i| {
            (
                i,
                vec![
                    CompactValue::I64(i),
                    CompactValue::String(format!("user_{i}")),
                    CompactValue::F64(i as f64 * 1.5),
                ],
            )
        })
        .collect()
}

/// 通用批量插入测试——对任意 StorageBackend 跑相同逻辑
fn bench_batch_insert<B: StorageBackend>(db: &B, rows: &[(i64, Vec<CompactValue>)]) -> std::time::Duration {
    let refs: Vec<(i64, &[CompactValue])> = rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
    let start = Instant::now();
    db.insert_many_binary("bench", &refs).expect("批量插入失败");
    start.elapsed()
}

/// PAX 批量插入 10万行在合理时间内完成（不卡死）
#[test]
fn pax_batch_insert_100k_completes_fast() {
    let db = PaxBackend::new();
    db.create_table(&make_entity()).unwrap();

    let rows = make_rows();
    let elapsed = bench_batch_insert(&db, &rows);

    // 验证数据正确性：抽点查几个 key
    for key in [0, 42, 999, 50_000, 99_999] {
        let row = db.get("bench", key).unwrap().expect("数据应存在");
        assert_eq!(row.values[0], CompactValue::I64(key), "key={key} 的 id 应正确");
    }

    let ms = elapsed.as_millis();
    let rate = N as f64 / elapsed.as_secs_f64();
    println!("PAX    批量插入 {N} 行: {ms}ms  ({rate:.0} ops/s)");
    // 不卡死的基本断言：10万行应在 10 秒内
    assert!(ms < 10_000, "PAX 批量插入 10万行耗时 {ms}ms，疑似卡死");
}

/// Bitcask 批量插入 10万行（对照组）
#[test]
fn bitcask_batch_insert_100k_completes_fast() {
    let db = BitcaskBackend::open_memory().unwrap();
    db.create_table(&make_entity()).unwrap();

    let rows = make_rows();
    let elapsed = bench_batch_insert(&db, &rows);

    // 验证数据正确性
    for key in [0, 42, 999, 50_000, 99_999] {
        let row = db.get("bench", key).unwrap().expect("数据应存在");
        assert_eq!(row.values[0], CompactValue::I64(key), "key={key} 的 id 应正确");
    }

    let ms = elapsed.as_millis();
    let rate = N as f64 / elapsed.as_secs_f64();
    println!("Bitcask 批量插入 {N} 行: {ms}ms  ({rate:.0} ops/s)");
    assert!(ms < 10_000, "Bitcask 批量插入 10万行耗时 {ms}ms，疑似卡死");
}

/// PAX vs Bitcask 批量插入对比——PAX 不应比 Bitcask 慢 3 倍以上
#[test]
fn pax_vs_bitcask_batch_insert_ratio() {
    let entity = make_entity();
    let rows = make_rows();

    // PAX
    let pax = PaxBackend::new();
    pax.create_table(&entity).unwrap();
    let pax_time = bench_batch_insert(&pax, &rows);

    // Bitcask
    let bitcask = BitcaskBackend::open_memory().unwrap();
    bitcask.create_table(&entity).unwrap();
    let bitcask_time = bench_batch_insert(&bitcask, &rows);

    let pax_ms = pax_time.as_millis();
    let bc_ms = bitcask_time.as_millis();
    let ratio = pax_time.as_secs_f64() / bitcask_time.as_secs_f64();

    println!("PAX {pax_ms}ms  vs  Bitcask {bc_ms}ms  (ratio {ratio:.2}x)");

    // PAX 做了行→列转置 + Bloom + ZoneMap，比纯行式 Bitcask 慢是正常的
    // 但不应慢超过 3 倍（否则批量旋转没生效，退化成逐条）
    assert!(
        ratio < 3.0,
        "PAX 比 Bitcask 慢 {ratio:.2}x，疑似退化成逐条插入"
    );
}
