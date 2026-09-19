//! plan51 P1 入口直灌收益基准（release，--ignored 手动跑）。
//!
//! A/B：`insert_many_with_txn`（trait 默认=逐行 insert_with_txn，每行
//! get+单行 WAL+热区注册）vs `insert_many_binary`（批量：PaxBackend ≥8192
//! 直灌列存 / Bitcask L3 分批 journal）。1 万行自动提交单批。
//! 运行：`cargo test --release -p pks-storage --lib p1_insert_bench -- --ignored --nocapture`

use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_common::value::CompactValue;
use crate::pax_backend::PaxBackend;
use std::collections::HashMap;
use std::sync::Arc;

fn entity(name: &str) -> EntityDef {
    EntityDef {
        table_name: name.into(),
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

fn median(mut v: Vec<u128>) -> u128 {
    v.sort_unstable();
    v[v.len() / 2]
}

/// 两路径同规模对拍（各 10 轮取中位；每轮全新 backend 防热区状态泄漏）
#[test]
#[ignore = "plan51 release 基准（手动跑）"]
fn p1_insert_bench() {
    const N: usize = 10_000;

    let mk_hashmap_rows = |tbl: &str| -> Vec<(i64, HashMap<String, serde_json::Value>)> {
        (1..=N as i64)
            .map(|i| {
                let mut m = HashMap::new();
                m.insert("id".into(), serde_json::json!(i));
                m.insert("name".into(), serde_json::json!(format!("row-{i}")));
                m.insert("score".into(), serde_json::json!(i as f64 * 1.5));
                (i, m)
            })
            .collect::<_>()
    };
    let _ = entity("dummy");

    // ── A：老路径 insert_many_with_txn（逐行） ──
    let mut t_old = Vec::new();
    for round in 0..10 {
        let b = PaxBackend::new();
        let e = entity(&format!("p1a_{round}"));
        b.create_table(&e).unwrap();
        let rows = mk_hashmap_rows(&e.table_name);
        let t = std::time::Instant::now();
        b.insert_many_with_txn(&e.table_name, &rows, None).unwrap();
        t_old.push(t.elapsed().as_millis() as u128);
    }

    // ── B：新路径 insert_many_binary（批量直灌；≥8192 过 bulk 阈值） ──
    let mut t_new = Vec::new();
    for round in 0..10 {
        let b = PaxBackend::new();
        let e = entity(&format!("p1b_{round}"));
        b.create_table(&e).unwrap();
        let owned: Vec<(i64, Vec<CompactValue>)> = (1..=N as i64)
            .map(|i| {
                (
                    i,
                    vec![
                        CompactValue::I64(i),
                        CompactValue::from_json_value(serde_json::json!(format!("row-{i}"))),
                        CompactValue::F64(i as f64 * 1.5),
                    ],
                )
            })
            .collect();
        let refs: Vec<(i64, &[CompactValue])> =
            owned.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        let t = std::time::Instant::now();
        b.insert_many_binary(&e.table_name, &refs).unwrap();
        t_new.push(t.elapsed().as_millis() as u128);
    }

    let mo = median(t_old);
    let mn = median(t_new);
    println!(
        "P1 自动提交直灌(1万行/批,10轮中位): 老={mo}ms 新={mn}ms 提速={:.1}x",
        mo as f64 / mn.max(1) as f64
    );
    // 行数守恒（防"快是因为少写"）
    let b = Arc::new(PaxBackend::new());
    let _ = b;
}

/// 行数守恒：两路径各灌 1 万行后 scan 行数必须一致（防"快是因为少写"）
#[test]
fn p1_insert_bench_row_count_conservation() {
    const N: usize = 10_000;
    use crate::pax_backend::PaxBackend;
    use pks_common::storage_backend::StorageBackend;

    let b_old = PaxBackend::new();
    let e = entity("p1c_old");
    b_old.create_table(&e).unwrap();
    let rows: Vec<(i64, HashMap<String, serde_json::Value>)> = (1..=N as i64)
        .map(|i| {
            let mut m = HashMap::new();
            m.insert("id".into(), serde_json::json!(i));
            m.insert("name".into(), serde_json::json!(format!("r{i}")));
            m.insert("score".into(), serde_json::json!(i as f64));
            (i, m)
        })
        .collect();
    b_old.insert_many_with_txn("p1c_old", &rows, None).unwrap();

    let b_new = PaxBackend::new();
    let e2 = entity("p1c_new");
    b_new.create_table(&e2).unwrap();
    let owned: Vec<(i64, Vec<CompactValue>)> = (1..=N as i64)
        .map(|i| {
            (
                i,
                vec![
                    CompactValue::I64(i),
                    CompactValue::from_json_value(serde_json::json!(format!("r{i}"))),
                    CompactValue::F64(i as f64),
                ],
            )
        })
        .collect();
    let refs: Vec<(i64, &[CompactValue])> =
        owned.iter().map(|(k, v)| (*k, v.as_slice())).collect();
    b_new.insert_many_binary("p1c_new", &refs).unwrap();

    assert_eq!(
        b_old.scan("p1c_old").unwrap().len(),
        b_new.scan("p1c_new").unwrap().len(),
        "两路径行数守恒"
    );
}
