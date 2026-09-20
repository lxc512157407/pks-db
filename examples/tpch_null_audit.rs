//! plan44 追查探针 v2：8 表全 bitcask 复刻（2026-09-20，BATCH-8 8-🔴-3 定位）。
//!
//! 背景：TPCH_DIFF SF=10 全表批 5000（bitcask 热区+水位 rotate）时崩
//! customer.c_custkey / partsupp.ps_pk 主键 null（r1/r3 随表漂移）；
//! 7 表 bulk 直写 + lineitem bitcask 则 22/22 全绿（r6）。→ null 由
//! bitcask→rotate→V2 解码链产生，且是多表共存的状态性缺陷。
//! 本探针按 bench 同顺序（nation→region→supplier→customer→part→
//! partsupp→orders→lineitem）、同列数、同批 5000 全走 bitcask 复刻，
//! 插完做 lineitem 全列扫描（复刻转换税探针时序）再逐表回读校验。
//!
//! 用法：cargo run --example tpch_null_audit --features sql-full -- [sf乘数] [批大小=5000]
//! 返回码：0 = 全链干净；3 = 抓到 null（含首例定位）。

use pks_common::storage_backend::ChunkColumn;
use pks_common::value::CompactValue;
use pks_db::auth::{scope_principal, Principal};
use pks_db::engine::PksDbBuilder;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::json;

/// 表清单：(表名, 行数, 列 schema)。列数与 bench DIFF_TABLE_STREAMS 对齐：
/// nation 4 / region 3 / supplier 7 / customer 8 / part 9 / partsupp 5 /
/// orders 9 / lineitem 16。第 1 列一律主键 I64，其余混排 I64/String/Decimal，
/// 与真实生成器的类型面等价（null 机制与具体列名无关）。
fn table_specs(sf: u64) -> Vec<(&'static str, u64, Vec<FieldType>)> {
    let t = |k: usize| match k % 3 {
        0 => FieldType::I64,
        1 => FieldType::String,
        _ => FieldType::Decimal { precision: 15, scale: 2 },
    };
    let cols = |n: usize| (0..n).map(|i| if i == 0 { FieldType::I64 } else { t(i) }).collect();
    vec![
        ("nation", 25, cols(4)),
        ("region", 5, cols(3)),
        ("supplier", 100_000 * sf, cols(7)),
        ("customer", 15_000 * sf, cols(8)),
        ("part", 20_000 * sf, cols(9)),
        ("partsupp", 80_000 * sf, cols(5)),
        ("orders", 150_000 * sf, cols(9)),
        ("lineitem", 600_000 * sf, cols(16)),
    ]
}

fn entity_for(name: &str, types: &[FieldType]) -> EntityDef {
    let fields = types
        .iter()
        .enumerate()
        .map(|(i, ft)| FieldDef {
            name: format!("c{i}"),
            field_type: ft.clone(),
            primary_key: i == 0,
            nullable: false,
            ..Default::default()
        })
        .collect();
    EntityDef { table_name: name.into(), fields, ..Default::default() }
}

/// 与真实生成器同构的行值：主键 = 行号，数值列 = 行号取模族，
/// 字符串列 = 定长模式串（长度与 TPC-H 文本列同量级）。
fn row_value(i: i64, types: &[FieldType]) -> serde_json::Value {
    let mut m = serde_json::Map::with_capacity(types.len());
    for (ci, ft) in types.iter().enumerate() {
        let v = match ft {
            FieldType::I64 => json!(if ci == 0 { i } else { i % 9973 }),
            FieldType::String => json!(format!("val_{i:012}x{}", ci)),
            FieldType::Decimal { .. } => json!(format!("{}.{}", 1000 + i % 90000, i % 100)),
            _ => json!(i),
        };
        m.insert(format!("c{ci}"), v);
    }
    serde_json::Value::Object(m)
}

fn main() {
    let sf: u64 = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(10);
    // 批大小第 2 参（8-🔴-3 切分实验）：默认 5000 与 bench 一致（<8192 走 bitcask
    // 热区+水位 rotate）；传 ≥8192 切换 bulk_insert_columnar 直写 pax 形态对照。
    let batch_size: usize = std::env::args()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .unwrap_or(5_000);
    let specs = table_specs(sf);
    let total: u64 = specs.iter().map(|(_, n, _)| *n).sum();

    println!("▶ 8 表 bitcask 复刻（SF 乘数={sf}，总行数 {total}，批 {batch_size}）");
    let db = PksDbBuilder::memory().with_engine("pax").build().expect("build pax memory db");
    for (name, _, types) in &specs {
        db.create_table(entity_for(name, types)).expect("create table");
    }

    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    rt.block_on(scope_principal(
        Some(Principal::super_admin("null-audit")),
        async {
            for (name, n, types) in &specs {
                if *n == 0 { continue; }
                let mut batch: Vec<serde_json::Value> = Vec::with_capacity(batch_size);
                for i in 0..*n as i64 {
                    batch.push(row_value(i, types));
                    if batch.len() >= batch_size {
                        insert(&db, name, &batch);
                        batch.clear();
                    }
                }
                if !batch.is_empty() { insert(&db, name, &batch); }
                println!("  ✓ {name} {n} 行 Insert 完成");
            }
        },
    ));

    // 复刻转换税探针时序：lineitem 全列扫描 + 转 Arrow（消费型，drop 前腾空）
    {
        let names: Vec<String> = specs[7].2.iter().enumerate().map(|(i, _)| format!("c{i}")).collect();
        let chunks = db.storage().scan_columns("lineitem", &names).expect("lineitem scan");
        let got: usize = chunks.iter().map(|c| c.num_rows()).sum();
        let want = specs[7].1 as usize;
        println!("  转换探针：lineitem 回读 {got}/{want} 行");
        if got != want {
            println!("⚠️ lineitem 行数异常：回读 {got} / 预期 {want}（差 {:+}）", got as isize - want as isize);
        }
    }

    // 逐表全列回读审计：①主键 null ②null 位图与 values 长度错配 ③真实 null 计数 ④重复 key
    let mut bad: Vec<String> = Vec::new();
    for (name, want, types) in &specs {
        let names: Vec<String> = types.iter().enumerate().map(|(i, _)| format!("c{i}")).collect();
        let chunks = db.storage().scan_columns(name, &names).expect("scan_columns");
        let mut got = 0usize;
        // ④ 重复 key 诊断：全表 key 计数，重复区间抽样（定位被双注册的行号段）
        let mut key_seen: std::collections::HashMap<i64, usize> = std::collections::HashMap::new();
        let mut chunk_rows: Vec<usize> = Vec::new();
        for ch in chunks.iter() {
            chunk_rows.push(ch.num_rows());
            for k in &ch.keys {
                *key_seen.entry(*k).or_insert(0) += 1;
            }
        }
        let dup_total: usize = key_seen.values().filter(|&&c| c > 1).map(|&c| c - 1).sum();
        // r4 判别：紧接第二次全列 scan——若重复大降 = 热区 stale 被异步清理
        // （真 pax×热区）；不变 = pax 双块活（注册路径漏防护）。末位块行数特征
        // 另打（热区 from_rows 行数无 4096 对齐特征）。
        let mut dup2_total = 0usize;
        if dup_total > 0 {
            let chunks2 = db.storage().scan_columns(name, &names).expect("scan_columns #2");
            let mut seen2: std::collections::HashMap<i64, usize> = std::collections::HashMap::new();
            for ch in chunks2.iter() { for k in &ch.keys { *seen2.entry(*k).or_insert(0) += 1; } }
            dup2_total = seen2.values().filter(|&&c| c > 1).map(|&c| c - 1).sum();
        }
        if dup_total > 0 {
            let mut dups: Vec<i64> = key_seen.iter().filter(|&(_, &c)| c > 1).map(|(k, _)| *k).collect();
            dups.sort_unstable();
            let span = format!("min={} max={}", dups[0], dups[dups.len() - 1]);
            // 区间分布：把重复 key 按 5000 行批分桶，列出重复量前 5 的批段
            let mut buckets: std::collections::HashMap<i64, usize> = std::collections::HashMap::new();
            for k in &dups { *buckets.entry(k / 5000).or_insert(0) += 1; }
            let mut top: Vec<(i64, usize)> = buckets.into_iter().collect();
            top.sort_unstable_by(|a, b| b.1.cmp(&a.1));
            let top_fmt = top.iter().take(5).map(|(b, c)| format!("批{}×{}", b, c)).collect::<Vec<_>>().join(",");
            // 重复定位三分类（8-🔴-3 残余竞态诊断）：scan_columns 输出 = pax chunks
            // + 热区 chunk（恒追加在末位，热区空则无）。按重复 key 所在 chunk 序号分类：
            //   pax×pax = pax 两块双活（防护漏盖的注册路径）
            //   pax×热区 = 热区 stale 行未清理 + pax 活行未被 hot_keys 剔除（剔除机制失效）
            //   热区内 = 热区自身同 key 多版本（bitcask 层问题）
            let n_chunks = chunks.len();
            let last = n_chunks.wrapping_sub(1);
            let mut key_chunks: std::collections::HashMap<i64, Vec<usize>> = std::collections::HashMap::new();
            for (ci, ch) in chunks.iter().enumerate() {
                for k in &ch.keys { key_chunks.entry(*k).or_default().push(ci); }
            }
            let (mut c_pax_pax, mut c_pax_hot, mut c_hot_multi) = (0usize, 0usize, 0usize);
            for k in &dups {
                let cs = &key_chunks[k];
                let pax_cnt = cs.iter().filter(|&&c| c != last).count();
                if pax_cnt >= 2 { c_pax_pax += 1; }
                else if cs.contains(&last) && pax_cnt >= 1 { c_pax_hot += 1; }
                else if cs.iter().filter(|&&c| c == last).count() >= 2 { c_hot_multi += 1; }
            }
            let sample: Vec<String> = dups.iter().take(3)
                .map(|k| format!("key{k}@{:?}", key_chunks[k])).collect();
            bad.push(format!("{name}: 重复 key {dup_total} 个（{span}；首块行数={:?}；末位块行数={:?}；二扫重复={dup2_total}；重复集中段 {top_fmt}）\n    定位: pax内部双活={c_pax_pax} pax×热区={c_pax_hot} 热区内自重={c_hot_multi} 总chunk={n_chunks} 样本[{}]（末位chunk=热区追加）", chunk_rows.first().unwrap_or(&0), chunk_rows.last().unwrap_or(&0), sample.join(" ")));
        }
        for (ci_label, ch) in chunks.iter().enumerate() {
            got += ch.num_rows();
            for (col_i, col) in ch.columns.iter().enumerate() {
                let (null_idx, mask_len, val_len, kind): (Vec<usize>, usize, usize, &str) = match col {
                    ChunkColumn::I64 { values, nulls } => (
                        nulls.iter().enumerate().filter(|(_, n)| **n).map(|(i, _)| i).collect(),
                        nulls.len(), values.len(), "I64"),
                    ChunkColumn::VarStr { offsets, nulls, .. } => (
                        nulls.iter().enumerate().filter(|(_, n)| **n).map(|(i, _)| i).collect(),
                        nulls.len(), offsets.len().saturating_sub(1), "VarStr"),
                    ChunkColumn::Decimal128 { values, nulls, .. } => (
                        nulls.iter().enumerate().filter(|(_, n)| **n).map(|(i, _)| i).collect(),
                        nulls.len(), values.len(), "Dec128"),
                    ChunkColumn::Compact(vals) => (
                        vals.iter().enumerate().filter(|(_, v)| matches!(v, CompactValue::Null)).map(|(i, _)| i).collect(),
                        vals.len(), vals.len(), "Compact"),
                    _ => (Vec::new(), 0, 0, "其他"),
                };
                if mask_len != val_len && kind != "Compact" {
                    bad.push(format!("{name}: 块#{ci_label} {kind} 列c{col_i} 长度错配 mask={mask_len} values={val_len}"));
                }
                if !null_idx.is_empty() {
                    let first = null_idx[0];
                    bad.push(format!("{name}: 块#{ci_label} {kind} 列c{col_i} null×{} 首例行{first}", null_idx.len()));
                }
            }
        }
        if got != *want as usize {
            bad.push(format!("{name}: 行数 {got} ≠ 预期 {want}（差 {:+}）", got as isize - *want as isize));
        }
    }

    if bad.is_empty() {
        println!("★ 8 表全 bitcask 复刻全链 0 null 0 错配 —— 不复现（与 r1 差异变量 = 真实生成器数据/真实列名）");
        std::process::exit(0);
    }
    for b in &bad[..bad.len().min(16)] { println!("⚠️ {b}"); }
    if bad.len() > 16 { println!("⚠️ ……共 {} 条", bad.len()); }
    println!("★ 抓到污染（SF 乘数={sf}）");
    std::process::exit(3);
}

fn insert(db: &pks_db::engine::PksDb, table: &str, batch: &[serde_json::Value]) {
    let resp = db.execute(&DsqpRequest {
        operation: DsqpOperation::Insert,
        table: table.into(),
        data: json!(batch),
        ..Default::default()
    }).expect("insert 失败");
    assert_eq!(resp.status, "success", "insert 被拒: {:?}", resp.error);
}
