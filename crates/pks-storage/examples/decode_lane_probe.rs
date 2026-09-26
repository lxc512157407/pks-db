//! 逐车道解码成本剖析（BATCH-13）：量 FORBP/VAR/DICT/FSST 各车道的解码 CPU
//! 占比，定位 S1b 向量化的主攻车道。
//!
//! 用法：`cargo run --release -p pks-storage --example decode_lane_probe -- <dataset_dir>`
//! 建议配 `PKS_BLOCK_CACHE_MB=0`（缓存关闭，避免命中污染计时）。
//!
//! 方法：用读路径逐车道计时仪表（v5_lane_decode_snapshot）——对目标表反复
//! 全量读块，逐车道 decode ns 差值 ÷ 重复次数 = 各车道单遍解码成本分布。

use std::path::PathBuf;

use pks_common::entity::EntityDef;
use pks_storage::pax_backend::utils::pax_lazy::LazyPaxSource;
use pks_storage::pax_backend::utils::v5_lane_decode_snapshot;

const REPEAT: u32 = 20;

fn main() {
    let dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "benches/tpch_data/2".into());
    let dir = PathBuf::from(dir);
    println!("逐车道解码成本剖析：{dir:?}（全表读 {REPEAT} 遍）\n");

    let schemas = dir.join("schemas");
    let mut tables: Vec<(String, PathBuf, EntityDef)> = Vec::new();
    for entry in std::fs::read_dir(&dir).expect("read dataset dir") {
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("pax") {
            continue;
        }
        let table = path.file_stem().unwrap().to_string_lossy().to_string();
        let schema_path = schemas.join(format!("{table}.json"));
        let Ok(schema_txt) = std::fs::read_to_string(&schema_path) else {
            continue;
        };
        let Ok(entity) = serde_json::from_str::<EntityDef>(&schema_txt) else {
            continue;
        };
        tables.push((table, path, entity));
    }
    tables.sort_by(|a, b| a.0.cmp(&b.0));

    // 全表合计（跨表）
    let mut total_ns: u64 = 0;
    let mut per_lane_total: std::collections::HashMap<&'static str, u64> =
        std::collections::HashMap::new();
    let mut per_lane_calls: std::collections::HashMap<&'static str, u64> =
        std::collections::HashMap::new();

    for (table, path, entity) in &tables {
        let src = LazyPaxSource::open(path, entity).expect("open pax");
        let nb = src.num_blocks();

        // 预热一遍（页错误 + 首次分配）
        for bi in 0..nb {
            let _ = src.read_block(bi, None);
        }

        let snap0 = v5_lane_decode_snapshot();
        let t0 = std::time::Instant::now();
        for _ in 0..REPEAT {
            for bi in 0..nb {
                let _ = src.read_block(bi, None);
            }
        }
        let wall = t0.elapsed();
        let snap1 = v5_lane_decode_snapshot();

        let mut table_ns: u64 = 0;
        let mut rows: Vec<(&str, u64, u64, f64)> = Vec::new();
        for ((name, c0, n0), (_, c1, n1)) in snap0.iter().zip(snap1.iter()) {
            let d_ns = n1 - n0;
            let d_calls = c1 - c0;
            if d_ns == 0 {
                continue;
            }
            table_ns += d_ns;
            *per_lane_total.entry(name).or_default() += d_ns;
            *per_lane_calls.entry(name).or_default() += d_calls;
            rows.push((name, d_calls, d_ns, 0.0));
        }
        for r in &mut rows {
            r.3 = r.2 as f64 / table_ns as f64 * 100.0;
        }
        rows.sort_by(|a, b| b.2.cmp(&a.2));
        total_ns += table_ns;
        println!(
            "[{table}] {nb} 块 × {REPEAT} 遍：decode CPU 合计 {:.1}ms（墙钟 {:.1}ms，并行度 {:.1}x）",
            table_ns as f64 / 1e6,
            wall.as_secs_f64() * 1000.0,
            table_ns as f64 / 1e6 / (wall.as_secs_f64() * 1000.0)
        );
        for (name, calls, ns, share) in &rows {
            println!(
                "    {:<10} {:>8} 帧 {:>9.1}ms {:>6.1}%  ({:.1}us/帧)",
                name,
                calls,
                *ns as f64 / 1e6,
                share,
                *ns as f64 / *calls as f64 / 1000.0
            );
        }
        println!();
    }

    println!("═══ 全表合计 decode CPU 分布（S1b 排刀依据）═══");
    let mut all: Vec<(&&str, &u64)> = per_lane_total.iter().collect();
    all.sort_by(|a, b| b.1.cmp(a.1));
    for (name, ns) in all {
        let calls = per_lane_calls.get(name).copied().unwrap_or(0);
        println!(
            "  {:<10} {:>9.1}ms {:>6.1}%  ({} 帧, {:.1}us/帧)",
            name,
            *ns as f64 / 1e6,
            *ns as f64 / total_ns as f64 * 100.0,
            calls,
            *ns as f64 / calls.max(1) as f64 / 1000.0
        );
    }
    println!("\n判据：占比最高车道 = S1b 向量化主攻方向。");
    // 二十七期：v5 VAR 四段分布（offsets varint / validity / zstd / 构造）
    let seg = pks_storage::pax_backend::utils::v5_var_seg_snapshot();
    println!(
        "[v5 VAR 四段] offsets: {:.1}ms | validity: {:.1}ms | zstd: {:.1}ms | build: {:.1}ms",
        seg[0] as f64 / 1e6, seg[1] as f64 / 1e6, seg[2] as f64 / 1e6, seg[3] as f64 / 1e6
    );
}
