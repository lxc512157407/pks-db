//! zone map 聚集度探针（BATCH-13）：量 SF=2 数据集各表过滤列的块级
//! zone map 分布，判定"块级剪枝接线"的收益上界。
//!
//! 用法：`cargo run --release -p pks-storage --example zm_cluster_probe -- <dataset_dir>`
//! 例：`... -- benches/tpch_data/2`
//!
//! 判据：对每列算全部块的 (max-min) 占全列值域的比例，以及模拟典型范围
//! 谓词（取全列 10%/90% 分位做区间）时可剪掉的块比例。聚集度高（剪枝率
//! >20%）才值得在 lazy 读路径接线 zone map 前置判定。

use std::collections::HashMap;
use std::path::PathBuf;

use pks_common::column_value::ColumnValue;
use pks_common::entity::EntityDef;
use pks_storage::pax_backend::utils::pax_lazy::LazyPaxSource;

/// 每列的聚集度统计
struct ColStat {
    name: String,
    blocks: usize,
    /// 全列（跨块合并）min/max
    gmin: Option<ColumnValue>,
    gmax: Option<ColumnValue>,
    /// 逐块 (min,max) 的跨度占全列值域的比例（仅可比值类型）
    spreads: Vec<f64>,
}

fn as_f64(v: &ColumnValue) -> Option<f64> {
    match v {
        ColumnValue::I64(x) => Some(*x as f64),
        ColumnValue::F64(x) => Some(*x),
        ColumnValue::I32(x) => Some(*x as f64),
        ColumnValue::Date(x) => Some(*x as f64),
        ColumnValue::Timestamp(x) => Some(*x as f64),
        ColumnValue::Decimal128(x, _) => Some(*x as f64),
        _ => None,
    }
}

fn main() {
    let dir = std::env::args().nth(1).unwrap_or_else(|| "benches/tpch_data/2".into());
    let dir = PathBuf::from(dir);
    println!("zone map 聚集度探针：{dir:?}\n");

    // 数据集内每表一个 .pax + schemas/<table>.json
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
            println!("  [{table}] 无 schema json，跳过");
            continue;
        };
        let entity: EntityDef = match serde_json::from_str(&schema_txt) {
            Ok(e) => e,
            Err(e) => {
                println!("  [{table}] schema 解析失败: {e}");
                continue;
            }
        };
        tables.push((table, path, entity));
    }
    tables.sort_by(|a, b| a.0.cmp(&b.0));

    // TPC-H 22 题实际出现的过滤列（剪枝收益只可能来自这些）
    let filter_cols: HashMap<&str, Vec<&str>> = [
        ("lineitem", vec!["l_shipdate", "l_receiptdate", "l_commitdate", "l_quantity", "l_discount", "l_extendedprice", "l_returnflag", "l_shipmode", "l_suppkey", "l_partkey", "l_orderkey"]),
        ("orders", vec!["o_orderdate", "o_orderkey", "o_custkey", "o_orderstatus", "o_orderpriority", "o_shippriority"]),
        ("customer", vec!["c_mktsegment", "c_custkey", "c_nationkey", "c_acctbal"]),
        ("part", vec!["p_brand", "p_type", "p_size", "p_partkey", "p_container", "p_mfgr", "p_name"]),
        ("partsupp", vec!["ps_partkey", "ps_suppkey", "ps_supplycost", "ps_availqty"]),
        ("supplier", vec!["s_nationkey", "s_suppkey", "s_acctbal", "s_name"]),
        ("nation", vec!["n_name", "n_nationkey", "n_regionkey"]),
        ("region", vec!["r_name", "r_regionkey"]),
    ]
    .into_iter()
    .collect();

    for (table, path, entity) in &tables {
        let src = match LazyPaxSource::open(path, entity) {
            Ok(s) => s,
            Err(e) => {
                println!("  [{table}] open 失败: {e}");
                continue;
            }
        };
        let nb = src.num_blocks();
        let cols: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
        let wanted = filter_cols.get(table.as_str()).cloned().unwrap_or_default();

        // 逐块读 zone map（全解码——探针一次性成本，生产路径不会这么做）
        let mut per_col: HashMap<usize, Vec<(ColumnValue, ColumnValue)>> = HashMap::new();
        for bi in 0..nb {
            let Ok(Some(block)) = src.read_block(bi, None) else { continue };
            for (ci, col) in block.columns.iter().enumerate() {
                let zm = col
                    .zone_map
                    .as_ref()
                    .map(|z| (z.min.clone(), z.max.clone()))
                    .unwrap_or((ColumnValue::Null, ColumnValue::Null));
                per_col.entry(ci).or_default().push(zm);
            }
        }

        println!("[{table}] {nb} 块 × {} 列", cols.len());
        for (ci, cname) in cols.iter().enumerate() {
            if !wanted.contains(&cname.as_str()) {
                continue;
            }
            let Some(zms) = per_col.get(&ci) else { continue };
            if zms.is_empty() {
                continue;
            }
            // 全列 min/max + 逐块跨度
            let vals: Vec<(f64, f64)> = zms
                .iter()
                .filter_map(|(lo, hi)| Some((as_f64(lo)?, as_f64(hi)?)))
                .collect();
            if vals.is_empty() {
                println!("  {cname}: zone map 无可比值类型（字符串/二进制）——逐块 spread 跳过");
                continue;
            }
            let gmin = vals.iter().map(|v| v.0).fold(f64::INFINITY, f64::min);
            let gmax = vals.iter().map(|v| v.1).fold(f64::NEG_INFINITY, f64::max);
            let span = (gmax - gmin).max(1e-9);
            let spreads: Vec<f64> = vals.iter().map(|(lo, hi)| (hi - lo) / span).collect();
            let avg_spread = spreads.iter().sum::<f64>() / spreads.len() as f64;
            let max_spread = spreads.iter().cloned().fold(0.0, f64::max);
            let min_spread = spreads.iter().cloned().fold(1.0, f64::min);

            // 模拟典型范围谓词：取全列 [10% 分位, 90% 分位] 区间，数可剪块数
            let mut sorted_lo: Vec<f64> = vals.iter().map(|v| v.0).collect();
            sorted_lo.sort_by(|a, b| a.partial_cmp(b).unwrap());
            let q10 = sorted_lo[(sorted_lo.len() as f64 * 0.10) as usize % sorted_lo.len()];
            let q90 = sorted_lo[(sorted_lo.len() as f64 * 0.90) as usize % sorted_lo.len()];
            let prunable = vals
                .iter()
                .filter(|(lo, hi)| *hi < q10 || *lo > q90)
                .count();
            let prune_pct = prunable as f64 / vals.len() as f64 * 100.0;

            println!(
                "  {cname}: 块跨度 avg {:.1}% / max {:.1}% / min {:.1}%；模拟 10-90 分位范围谓词可剪 {prunable}/{} 块 ({prune_pct:.1}%)",
                avg_spread * 100.0,
                max_spread * 100.0,
                min_spread * 100.0,
                vals.len()
            );
        }
        println!();
    }
    println!("判据：剪枝率 >20% 才值得 lazy 路径接线 zone map 前置判定。");
}
