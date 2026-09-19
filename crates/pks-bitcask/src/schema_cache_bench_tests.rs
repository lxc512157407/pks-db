//! plan51 §5.2 SchemaCache 收益基准（release，--ignored 手动跑）。
//!
//! A/B：老路径 `get_field_names`（每次调用全量克隆字段名）vs 新路径
//! `cached_field_names`（Arc 复用）。10 列 schema、30 万次调用，
//! 直接度量"schema 查询税"消除量。运行：
//! `cargo test --release -p pks-bitcask --lib schema_cache_bench -- --ignored --nocapture`

use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;

fn wide_entity(name: &str, cols: usize) -> EntityDef {
    EntityDef {
        table_name: name.into(),
        fields: (0..cols)
            .map(|i| FieldDef {
                name: format!("col_{i:02}"),
                field_type: if i % 3 == 0 {
                    FieldType::I64
                } else if i % 3 == 1 {
                    FieldType::String
                } else {
                    FieldType::F64
                },
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

fn median(mut v: Vec<u128>) -> u128 {
    v.sort_unstable();
    v[v.len() / 2]
}

#[test]
#[ignore = "plan51 release 基准（手动跑）"]
fn schema_cache_bench() {
    let b = crate::bitcask_backend::BitcaskBackend::open_memory().unwrap();
    b.create_table(&wide_entity("scb", 10)).unwrap();

    // 老路径：每次全量克隆（原 insert/get/scan 每请求 ≥2 次的税）
    for _ in 0..3 {
        let graph = b.entity_graph_arc();
        for _ in 0..10_000 {
            // 老路径等价内联（utils 私有；与 get_field_names 逐行同语义）
            let cloned: std::sync::Arc<Vec<String>> = std::sync::Arc::new(
                pks_common::entity::registry::get_entity(&graph, "scb")
                    .map(|e| e.fields.iter().map(|f| f.name.clone()).collect())
                    .unwrap_or_default(),
            );
            std::hint::black_box(cloned);
        }
    }
    let mut t_old = Vec::new();
    for _ in 0..30 {
        let t = std::time::Instant::now();
        let graph = b.entity_graph_arc();
        for _ in 0..10_000 {
            // 老路径等价内联（utils 私有；与 get_field_names 逐行同语义）
            let cloned: std::sync::Arc<Vec<String>> = std::sync::Arc::new(
                pks_common::entity::registry::get_entity(&graph, "scb")
                    .map(|e| e.fields.iter().map(|f| f.name.clone()).collect())
                    .unwrap_or_default(),
            );
            std::hint::black_box(cloned);
        }
        t_old.push(t.elapsed().as_micros());
    }

    // 新路径：缓存命中 Arc clone
    for _ in 0..3 {
        for _ in 0..10_000 {
            std::hint::black_box(b.cached_field_names("scb"));
        }
    }
    let mut t_new = Vec::new();
    for _ in 0..30 {
        let t = std::time::Instant::now();
        for _ in 0..10_000 {
            std::hint::black_box(b.cached_field_names("scb"));
        }
        t_new.push(t.elapsed().as_micros());
    }

    let mo = median(t_old);
    let mn = median(t_new);
    println!(
        "schema查询税(10列,1万次/组,30组中位): 老={mo}µs ({:.0}ns/次) 新={mn}µs ({:.0}ns/次) 提速={:.1}x",
        mo as f64 * 100.0,
        mn as f64 * 100.0,
        mo as f64 / mn.max(1) as f64
    );
}
