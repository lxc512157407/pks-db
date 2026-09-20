//! Batch insert 诊断测试：分段计时定位卡死点
//! 关键修正：使用 N 个不同的 key（而非反复覆盖 1000 个 key）

use std::time::Instant;

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};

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

fn make_data(start: i64, count: usize) -> Vec<(i64, Vec<CompactValue>)> {
    (start..start + count as i64)
        .map(|i| {
            (
                i,
                vec![
                    CompactValue::I64(i),
                    CompactValue::String(format!("user_{i}")),
                    CompactValue::F64(i as f64 * 1.1),
                ],
            )
        })
        .collect()
}

#[test]
fn diag_batch_grow() {
    let db = BitcaskBackend::open_memory().unwrap();
    db.create_table(&make_entity()).unwrap();

    // === 阶段 A: 单条 insert_binary 10万次（全部不同 key）===
    println!("准备 10 万条数据...");
    let data100k = make_data(0, 100_000);

    // 用前 1000 条做单条插入测试
    let t0 = Instant::now();
    for (key, values) in &data100k[..1000] {
        db.insert_binary("bench", *key, values).unwrap();
    }
    println!("[A1] insert_binary x1000 (不同key): {:?}", t0.elapsed());

    // 继续单条插入到 1 万
    let t1 = Instant::now();
    for (key, values) in &data100k[1000..10_000] {
        db.insert_binary("bench", *key, values).unwrap();
    }
    println!("[A2] insert_binary x9000 (累计1万key): {:?}", t1.elapsed());

    // 继续单条插入到 10 万
    let t2 = Instant::now();
    for (key, values) in &data100k[10_000..] {
        db.insert_binary("bench", *key, values).unwrap();
    }
    println!(
        "[A3] insert_binary x90000 (累计10万key): {:?}",
        t2.elapsed()
    );

    println!("[A] 单条总计: 10万条不同key");

    // === 阶段 B: 批量 insert_many_binary，新建 db，10万不同 key ===
    let db2 = BitcaskBackend::open_memory().unwrap();
    db2.create_table(&make_entity()).unwrap();

    // 先插入 1 万做基准
    let batch_10k = make_data(0, 10_000);
    let t3 = Instant::now();
    for chunk in batch_10k.chunks(1024) {
        let refs: Vec<(i64, &[CompactValue])> =
            chunk.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        db2.insert_many_binary("bench", &refs).unwrap();
    }
    println!("[B1] batch insert 1万 (累计): {:?}", t3.elapsed());

    // 继续到 5 万
    let batch_40k = make_data(10_000, 40_000);
    let t4 = Instant::now();
    for chunk in batch_40k.chunks(1024) {
        let refs: Vec<(i64, &[CompactValue])> =
            chunk.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        db2.insert_many_binary("bench", &refs).unwrap();
    }
    println!("[B2] batch insert 4万 (累计5万): {:?}", t4.elapsed());

    // 继续到 10 万
    let batch_50k = make_data(50_000, 50_000);
    let t5 = Instant::now();
    for chunk in batch_50k.chunks(1024) {
        let refs: Vec<(i64, &[CompactValue])> =
            chunk.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        db2.insert_many_binary("bench", &refs).unwrap();
    }
    println!("[B3] batch insert 5万 (累计10万): {:?}", t5.elapsed());

    println!("\n=== 验证 ===");
    let row = db2.get("bench", 0).unwrap();
    assert!(row.is_some(), "key 0 should exist");
    println!("get(0) OK");
}
