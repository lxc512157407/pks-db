//! Value 路径 throughput bench
//!
//! 测 PaxTable::insert_row（HashMap<String, Value>）的性能。
//! 走 flush_buffer → build_block_from_values（新路径，无 enum 中转）。

use pks_db::entity::{EntityDef, FieldDef, FieldType, NamespaceMode};
use pks_db::storage::pax_backend::PaxTable;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::time::Instant;

fn make_entity() -> EntityDef {
    let mut fields = Vec::with_capacity(20);
    for i in 0..10 {
        fields.push(FieldDef {
            name: format!("i{i}"),
            field_type: FieldType::I64,
            primary_key: i == 0,
            ..Default::default()
        });
    }
    for i in 0..10 {
        fields.push(FieldDef {
            name: format!("f{i}"),
            field_type: FieldType::F64,
            primary_key: false,
            ..Default::default()
        });
    }
    EntityDef {
        table_name: "bench".into(),
        cluster_by: None,
        fields,
        relations: HashMap::new(),
        mode: NamespaceMode::Region,
            checks: std::collections::HashMap::new(),
        foreign_keys: std::collections::HashMap::new(),
        indexes: std::collections::HashMap::new(),
}
}

fn make_row(seq: i64) -> HashMap<String, Value> {
    let h = (seq as u64).wrapping_mul(0x9E3779B97F4A7C15) as i64;
    let mut m = HashMap::with_capacity(20);
    for i in 0..10 {
        m.insert(format!("i{i}"), json!(h ^ seq));
    }
    for i in 0..10 {
        m.insert(format!("f{i}"), json!(h as f64 * 0.001));
    }
    m
}

#[test]
fn bench_value_path_throughput() {
    let entity = make_entity();
    let sep = "=".repeat(60);

    for &total_rows in &[100_000, 1_000_000] {
        let mut table = PaxTable::new(&entity);

        let start = Instant::now();
        for seq in 0..total_rows as i64 {
            let values = make_row(seq);
            table.insert_row(seq, values);
        }
        // 确保 buffer 全部 flush
        table.flush_buffer();
        let elapsed = start.elapsed();
        let ops = total_rows as f64 / elapsed.as_secs_f64();

        println!("\n{sep}");
        println!("Value 路径 (insert_row → flush_buffer → build_block_from_values)");
        println!("  {total_rows} 行: {ops:.0} ops/s  ({elapsed:.2?})");
        println!("  blocks: {}", table.blocks.len());
        println!("{sep}");
    }

    // ── 纯构建：build_block_from_values（Vec<Value> index 访问，无 hash）──
    let field_names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
    let field_types: Vec<FieldType> = entity.fields.iter().map(|f| f.field_type.clone()).collect();

    for &batch_size in &[1024, 10_240, 102_400] {
        // 构造 Vec<Value>（按 schema 字段顺序）
        let rows: Vec<(i64, Vec<Value>)> = (0..batch_size)
            .map(|seq| {
                let hm = make_row(seq);
                let vec: Vec<Value> = field_names
                    .iter()
                    .map(|fname| hm.get(fname).cloned().unwrap_or(Value::Null))
                    .collect();
                (seq, vec)
            })
            .collect();

        let start = Instant::now();
        for chunk in rows.chunks(1024) {
            let _ = PaxTable::build_block_from_values(chunk, &field_names, &field_types);
        }
        let elapsed = start.elapsed();
        let per_block_us = elapsed.as_secs_f64() / (batch_size as f64 / 1024.0) * 1e6;
        let rows_per_s = batch_size as f64 / elapsed.as_secs_f64();
        println!(
            "\n  batch={batch_size}: {elapsed:.2?}  → {rows_per_s:.0} rows/s  ({per_block_us:.0} µs/block)"
        );
    }
}
