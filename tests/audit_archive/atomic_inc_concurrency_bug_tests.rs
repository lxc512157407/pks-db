//! $inc 原子操作并发bug验证测试
//!
//! Bug: update_atomic_with_txn_impl 的 Read-Modify-Write 不是原子的
//! 即使是 $inc 操作，在并发下也会丢失更新

use pks_db::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;
use std::collections::HashMap;
use std::sync::Arc;
use std::thread;

/// 验证 $inc 原子操作在并发下是否真的原子
#[test]
fn bug_inc_atomicity_concurrent() {
    let db = Arc::new(PksDb::open_memory().expect("创建DB失败"));

    let entity = EntityDef {
        table_name: "counter".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "count".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    // 初始值
    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "counter".to_string(),
        data: json!({"id": 1, "count": 0}),
        ..Default::default()
    })
    .expect("初始插入失败");

    let num_threads = 10;
    let incs_per_thread = 100;
    let mut handles = vec![];

    // 每个线程用 $inc 原子操作增加 100 次
    for _ in 0..num_threads {
        let db_clone = db.clone();
        handles.push(thread::spawn(move || {
            for _ in 0..incs_per_thread {
                // 使用 $inc 原子操作
                let _ = db_clone.execute(&DsqpRequest {
                    operation: DsqpOperation::Update,
                    table: "counter".to_string(),
                    data: json!({"count": {"$inc": 1}}),
                    filters: HashMap::from([("id".to_string(), json!(1))]),
                    ..Default::default()
                });
            }
        }));
    }

    for handle in handles {
        handle.join().unwrap();
    }

    // 查询最终值
    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "counter".to_string(),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("查询失败");

    let final_count: f64 = resp
        .data
        .first()
        .and_then(|row| row.get("count"))
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);

    let expected = (num_threads * incs_per_thread) as f64;
    println!("$inc 并发测试: 期望 {}, 实际 {}", expected, final_count);

    // 如果 $inc 是原子的，final_count 应该等于 expected
    if final_count < expected {
        println!(
            "BUG确认: $inc 原子操作丢失了 {} 次更新！",
            expected - final_count
        );
    }

    // 这是真实bug：$inc 不原子，丢失更新
    assert_eq!(
        final_count,
        expected,
        "BUG: $inc 应该是原子的，期望 {} 实际 {}（丢失 {} 次更新）",
        expected,
        final_count,
        expected - final_count
    );
}

/// 验证 $inc 在串行下正常工作（对照测试）
#[test]
fn inc_serial_works() {
    let db = PksDb::open_memory().expect("创建DB失败");

    let entity = EntityDef {
        table_name: "counter".to_string(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "count".to_string(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    db.create_table(entity).expect("创建表失败");

    db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: "counter".to_string(),
        data: json!({"id": 1, "count": 0}),
        ..Default::default()
    })
    .expect("初始插入失败");

    // 串行 $inc 1000 次
    for _ in 0..1000 {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Update,
            table: "counter".to_string(),
            data: json!({"count": {"$inc": 1}}),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("更新失败");
    }

    let resp = db
        .execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: "counter".to_string(),
            filters: HashMap::from([("id".to_string(), json!(1))]),
            ..Default::default()
        })
        .expect("查询失败");

    let final_count: f64 = resp
        .data
        .first()
        .and_then(|row| row.get("count"))
        .and_then(|v| v.as_f64())
        .unwrap_or(0.0);

    assert_eq!(final_count, 1000.0, "串行 $inc 应该正常工作");
}
