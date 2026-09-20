//! 双引擎批量插入对比测试
//!
//! 相同 API（StorageBackend::insert_many_binary）、相同 10万数据，
//! 唯一变量是引擎（Bitcask vs PAX），验证两个批量优化路径都生效。

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pax_backend::PaxBackend;
use pks_db::storage::pax_backend::TypedColumnSlice;
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};
use std::time::Instant;

const N: usize = 100_000;

/// 构造测试表 schema
fn make_entity() -> EntityDef {
    EntityDef {
        table_name: "bench".into(),
        cluster_by: None,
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
fn bench_batch_insert<B: StorageBackend>(
    db: &B,
    rows: &[(i64, Vec<CompactValue>)],
) -> std::time::Duration {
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
        assert_eq!(
            row.values[0],
            CompactValue::I64(key),
            "key={key} 的 id 应正确"
        );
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
        assert_eq!(
            row.values[0],
            CompactValue::I64(key),
            "key={key} 的 id 应正确"
        );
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

/// 纯 I64 单列 vs 三列对比——CompactValue vs Typed 公平比较
#[test]
fn pax_pure_i64_compare() {
    const N1M: usize = 1_000_000;

    let entity = EntityDef {
        table_name: "bench_i64".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "v1".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "v2".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let keys: Vec<i64> = (0..N1M as i64).collect();
    let col0: Vec<i64> = (0..N1M as i64).collect();
    let col1: Vec<i64> = (0..N1M as i64).map(|i| i * 2).collect();
    let col2: Vec<i64> = (0..N1M as i64).map(|i| i * 3).collect();

    let rows_cv: Vec<(i64, Vec<CompactValue>)> = keys
        .iter()
        .enumerate()
        .map(|(i, &k)| {
            (
                k,
                vec![
                    CompactValue::I64(col0[i]),
                    CompactValue::I64(col1[i]),
                    CompactValue::I64(col2[i]),
                ],
            )
        })
        .collect();
    let refs_cv: Vec<(i64, &[CompactValue])> =
        rows_cv.iter().map(|(k, v)| (*k, v.as_slice())).collect();

    let mut cv_times = Vec::new();
    let mut ty_times = Vec::new();
    for _ in 0..5 {
        // CompactValue 纯 I64
        let db1 = PaxBackend::new();
        db1.create_table(&entity).unwrap();
        let t = Instant::now();
        db1.insert_many_binary("bench_i64", &refs_cv).unwrap();
        cv_times.push(t.elapsed().as_secs_f64() * 1000.0);

        // Typed 纯 I64
        let db2 = PaxBackend::new();
        db2.create_table(&entity).unwrap();
        let t = Instant::now();
        db2.insert_many_typed(
            "bench_i64",
            &keys,
            &[
                TypedColumnSlice::I64(&col0),
                TypedColumnSlice::I64(&col1),
                TypedColumnSlice::I64(&col2),
            ],
        )
        .unwrap();
        ty_times.push(t.elapsed().as_secs_f64() * 1000.0);
    }

    let cv_med = cv_times.iter().cloned().sum::<f64>() / cv_times.len() as f64;
    let ty_med = ty_times.iter().cloned().sum::<f64>() / ty_times.len() as f64;
    println!("纯I64 CompactValue: {:.1}ms avg ({:?})", cv_med, cv_times);
    println!("纯I64 Typed:        {:.1}ms avg ({:?})", ty_med, ty_times);
    println!("差值: {:.1}ms", ty_med - cv_med);
}

/// PAX 百万行批量插入——真实压测规模
#[test]
fn pax_batch_insert_1m() {
    const N1M: usize = 1_000_000;

    let db = PaxBackend::new();
    db.create_table(&make_entity()).unwrap();

    // 测数据生成开销
    let t_gen = Instant::now();
    let rows: Vec<(i64, Vec<CompactValue>)> = (0..N1M as i64)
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
        .collect();
    let gen_ms = t_gen.elapsed().as_secs_f64() * 1000.0;

    let refs: Vec<(i64, &[CompactValue])> = rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();

    let start = Instant::now();
    db.insert_many_binary("bench", &refs).expect("批量插入失败");
    let elapsed = start.elapsed();

    // 正确性抽验
    for key in [0i64, 42, 99_999, 500_000, 999_999] {
        let row = db.get("bench", key).unwrap().expect("数据应存在");
        assert_eq!(
            row.values[0],
            CompactValue::I64(key),
            "key={key} 的 id 应正确"
        );
    }

    let ms = elapsed.as_millis();
    let rate = N1M as f64 / elapsed.as_secs_f64();
    println!("数据生成: {gen_ms:.1}ms | PAX 批量插入 {N1M} 行: {ms}ms  ({rate:.0} rows/s)");
    assert!(ms < 30_000, "百万行耗时 {ms}ms，疑似卡死");
}

/// PAX 百万行对比——CompactValue vs Typed，同一进程消除频率波动
#[test]
fn pax_batch_insert_1m_compare() {
    const N1M: usize = 1_000_000;

    // 数据生成
    let keys: Vec<i64> = (0..N1M as i64).collect();
    let col0: Vec<i64> = (0..N1M as i64).collect();
    let col1: Vec<String> = (0..N1M as i64).map(|i| format!("user_{i}")).collect();
    let col1_refs: Vec<&str> = col1.iter().map(|s| s.as_str()).collect();
    let col2: Vec<f64> = (0..N1M as i64).map(|i| i as f64 * 1.5).collect();

    // CompactValue 路径
    let rows: Vec<(i64, Vec<CompactValue>)> = (0..N1M as i64)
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
        .collect();
    let refs: Vec<(i64, &[CompactValue])> = rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();

    let mut cv_times = Vec::new();
    let mut ty_times = Vec::new();
    for _round in 0..5 {
        // CompactValue
        let db1 = PaxBackend::new();
        db1.create_table(&make_entity()).unwrap();
        let t = Instant::now();
        db1.insert_many_binary("bench", &refs).unwrap();
        cv_times.push(t.elapsed().as_secs_f64() * 1000.0);

        // Typed
        let db2 = PaxBackend::new();
        db2.create_table(&make_entity()).unwrap();
        let t = Instant::now();
        db2.insert_many_typed(
            "bench",
            &keys,
            &[
                TypedColumnSlice::I64(&col0),
                TypedColumnSlice::Str(&col1_refs),
                TypedColumnSlice::F64(&col2),
            ],
        )
        .unwrap();
        ty_times.push(t.elapsed().as_secs_f64() * 1000.0);
    }

    let cv_med = cv_times.iter().cloned().sum::<f64>() / cv_times.len() as f64;
    let ty_med = ty_times.iter().cloned().sum::<f64>() / ty_times.len() as f64;
    println!("CompactValue: {:.1}ms avg ({:?})", cv_med, cv_times);
    println!("Typed:        {:.1}ms avg ({:?})", ty_med, ty_times);
    println!("差值: {:.1}ms", ty_med - cv_med);
}
#[test]
fn pax_batch_insert_1m_typed() {
    const N1M: usize = 1_000_000;

    let db = PaxBackend::new();
    db.create_table(&make_entity()).unwrap();

    // 列式数据生成
    let t_gen = Instant::now();
    let keys: Vec<i64> = (0..N1M as i64).collect();
    let col0: Vec<i64> = (0..N1M as i64).collect();
    let col1: Vec<String> = (0..N1M as i64).map(|i| format!("user_{i}")).collect();
    let col1_refs: Vec<&str> = col1.iter().map(|s| s.as_str()).collect();
    let col2: Vec<f64> = (0..N1M as i64).map(|i| i as f64 * 1.5).collect();
    let gen_ms = t_gen.elapsed().as_secs_f64() * 1000.0;

    let start = Instant::now();
    db.insert_many_typed(
        "bench",
        &keys,
        &[
            TypedColumnSlice::I64(&col0),
            TypedColumnSlice::Str(&col1_refs),
            TypedColumnSlice::F64(&col2),
        ],
    )
    .expect("typed 插入失败");
    let elapsed = start.elapsed();

    // 正确性抽验
    for key in [0i64, 42, 99_999, 500_000, 999_999] {
        let row = db.get("bench", key).unwrap().expect("数据应存在");
        assert_eq!(
            row.values[0],
            CompactValue::I64(key),
            "key={key} 的 id 应正确"
        );
    }

    let ms = elapsed.as_millis();
    let rate = N1M as f64 / elapsed.as_secs_f64();
    println!("数据生成: {gen_ms:.1}ms | PAX typed 插入 {N1M} 行: {ms}ms  ({rate:.0} rows/s)");
    assert!(ms < 30_000, "百万行耗时 {ms}ms，疑似卡死");
}
