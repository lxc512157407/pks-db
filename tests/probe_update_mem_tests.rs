//! update 路径内存增长最小探针（三组对照隔离增长源）
//!
//! 背景：churn 浸泡中档（600s，5188 轮）内存 755MB→7703MB 超线性增长且
//! 库存恒 2500——疑 update 相引入无界结构。三组对照：
//! A 纯 update 循环（同 key 改 val，唯一值恒定）
//! B update 轮转 key（每 key 只改一次——对齐浸泡画像）
//! C 无 update 对照（只插删，复现 60s 快验斜率是否本底）
//! SOAK_UPDATE_PROBE=A/B/C 选择，60s 默认。

use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_common::value::CompactValue;
use pks_storage::pax_backend::PaxBackend;
use std::collections::HashMap;
use std::time::Instant;

fn mem_mb() -> u64 {
    let out = std::process::Command::new("tasklist").args([
        "/FI", &format!("PID eq {}", std::process::id()), "/FO", "CSV", "/NH"]).output();
    match out {
        Ok(o) => {
            let s = String::from_utf8_lossy(&o.stdout);
            for line in s.lines() {
                let cols: Vec<&str> = line.split("\",\"").collect();
                if cols.len() >= 5 {
                    let k: String = cols[4].trim_end_matches('"').chars()
                        .filter(|c| c.is_ascii_digit()).collect();
                    if let Ok(kb) = k.parse::<u64>() { return kb / 1024; }
                }
            }
            0
        }
        Err(_) => 0,
    }
}

#[test]
fn probe_update_memory_growth() {
    let mode = std::env::var("SOAK_UPDATE_PROBE").unwrap_or_else(|_| "A".into());
    let dur_secs: u64 = std::env::var("SOAK_DURATION_SECS")
        .ok().and_then(|v| v.parse().ok()).unwrap_or(60);
    let deadline = Instant::now() + std::time::Duration::from_secs(dur_secs);

    let backend = PaxBackend::new();
    let entity = EntityDef {
        table_name: "t1".into(),
        cluster_by: None,
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "val".into(), field_type: FieldType::String, primary_key: false, ..Default::default() },
        ],
        ..Default::default()
    };
    backend.create_table(&entity).unwrap();

    // 种子 1000 行（一次落块， thereafter 库存不动）
    let seeds: Vec<(i64, Vec<CompactValue>)> = (1..=1000).map(|k| {
        (k, vec![CompactValue::I64(k),
            CompactValue::String(format!("v{k}-{}", "x".repeat(64)))])
    }).collect();
    let refs: Vec<(i64, &[CompactValue])> = seeds.iter().map(|(k, v)| (*k, v.as_slice())).collect();
    backend.insert_many_binary("t1", &refs).unwrap();

    let mut key_cursor: i64 = 0;
    let mut updates: u64 = 0;
    let start = Instant::now();
    let mut prev_mem = mem_mb();
    let t0 = prev_mem;
    println!("[probe-{mode}] t=0s mem={t0}MB（种子后）");

    while Instant::now() < deadline {
        match mode.as_str() {
            "A" => {
                // 同 key 反复改（唯一值恒定：val 只在 v1/v2 间摆动）
                let v = if updates % 2 == 0 { "v1" } else { "v2" };
                let mut m: HashMap<String, serde_json::Value> = HashMap::new();
                m.insert("val".to_string(), serde_json::json!(format!("{v}-{}", "x".repeat(64))));
                backend.update("t1", 1, m).unwrap();
            }
            "B" => {
                // 轮转 key：每 key 只改一次，唯一值随轮数线性增（对齐浸泡画像）
                let k = 1 + (key_cursor % 1000);
                let mut m: HashMap<String, serde_json::Value> = HashMap::new();
                m.insert("val".to_string(), serde_json::json!(format!("u{key_cursor}-{}", "y".repeat(64))));
                backend.update("t1", k, m).unwrap();
                key_cursor += 1;
            }
            "C" => {
                // 无 update 对照：插 1000 + 删 1000（churn 快验形态，引擎直测）
                let base = 1_000_000i64 + updates as i64 * 1000;
                let rows: Vec<(i64, Vec<CompactValue>)> = (0..1000i64).map(|i| {
                    (base + i, vec![CompactValue::I64(base + i),
                        CompactValue::String(format!("v{i}-{}", "x".repeat(64)))])
                }).collect();
                let refs: Vec<(i64, &[CompactValue])> = rows.iter().map(|(k, v)| (*k, v.as_slice())).collect();
                backend.insert_many_binary("t1", &refs).unwrap();
                for i in 0..1000i64 {
                    let _ = backend.delete("t1", base - 1_000_000 + i + (updates.saturating_sub(1) as i64) * 1000);
                }
            }
            _ => panic!("SOAK_UPDATE_PROBE 只支持 A/B/C"),
        }
        updates += 1;
        if updates % 2000 == 0 {
            let m = mem_mb();
            let dt = start.elapsed().as_secs_f32();
            let delta = m.saturating_sub(prev_mem);
            let slope = delta as f64 / ((dt / 8.0).max(0.001) as f64);
            println!("[probe-{mode}] t={dt:.0}s updates={updates} mem={m}MB delta={delta}/2000ops slope={slope:.2}MB/s");
            prev_mem = m;
        }
    }
    println!("[probe-{mode}] DONE updates={updates} mem {t0}MB -> {}MB", mem_mb());
}
