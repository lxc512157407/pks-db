//! 列写 vs 行写 交叉点 N 扫描
//!
//! 目标：找到"列写吞吐超过行写"的批量行数阈值 N（batch > N 时列写快，batch < N 时行写快）。
//! 三种 schema 覆盖类型构成对 N 的影响：
//!   1. 全简单列（数值/Bool，定长 memcpy）—— 22 个定长 TypedColumn 的典型代表
//!   2. 全变长列（String，Arrow VarLenBuffer + bloom + to_string）
//!   3. 混合列（10 数值 + 10 字符串，贴近真实业务）
//!
//! 单线程测量，排除多线程调度干扰 N 的判定。

use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::storage::bitcask_backend::BitcaskBackend;
use pks_db::storage::pax_backend::PaxTable;
use pks_db::storage::pks_backend::{CompactValue, StorageBackend};
use std::sync::Arc;
use std::time::Instant;

const TOTAL_ROWS: usize = 20_000;
const BATCH_SIZES: &[usize] = &[1, 4, 8, 16, 32, 64, 128, 256, 512, 1024, 2048, 4096, 8192];
const NUM_COLS: usize = 20;

// ── 三种 schema ──────────────────────────────────────────────

fn simple_entity(name: &str) -> EntityDef {
    let fields = (0..NUM_COLS).map(|i| {
        let ft = match i % 3 {
            0 => FieldType::I64,
            1 => FieldType::F64,
            _ => FieldType::Bool,
        };
        FieldDef {
            name: format!("c{i}"),
            field_type: ft,
            primary_key: i == 0,
            ..Default::default()
        }
    });
    EntityDef {
        table_name: name.into(),
        cluster_by: None,
        fields: fields.collect(),
        ..Default::default()
    }
}

fn varlen_entity(name: &str) -> EntityDef {
    let fields = (0..NUM_COLS).map(|i| FieldDef {
        name: format!("c{i}"),
        field_type: FieldType::String,
        primary_key: i == 0,
        ..Default::default()
    });
    EntityDef {
        table_name: name.into(),
        cluster_by: None,
        fields: fields.collect(),
        ..Default::default()
    }
}

fn mixed_entity(name: &str) -> EntityDef {
    let fields = (0..NUM_COLS).map(|i| {
        let ft = if i < 10 {
            match i % 2 {
                0 => FieldType::I64,
                _ => FieldType::F64,
            }
        } else {
            FieldType::String
        };
        FieldDef {
            name: format!("c{i}"),
            field_type: ft,
            primary_key: i == 0,
            ..Default::default()
        }
    });
    EntityDef {
        table_name: name.into(),
        cluster_by: None,
        fields: fields.collect(),
        ..Default::default()
    }
}

// ── 行生成（按 schema 类型）──────────────────────────────────

fn mk_simple(key: i64) -> Vec<CompactValue> {
    (0..NUM_COLS)
        .map(|i| match i % 3 {
            0 => CompactValue::I64(key.wrapping_add(i as i64)),
            1 => CompactValue::F64(key as f64 * 0.001 + i as f64),
            _ => CompactValue::Bool(key & 1 == 0),
        })
        .collect()
}

fn mk_varlen(key: i64) -> Vec<CompactValue> {
    (0..NUM_COLS)
        .map(|i| CompactValue::String(format!("v{key}_{i}_{}", key % 97)))
        .collect()
}

fn mk_mixed(key: i64) -> Vec<CompactValue> {
    (0..NUM_COLS)
        .map(|i| {
            if i < 10 {
                if i % 2 == 0 {
                    CompactValue::I64(key.wrapping_add(i as i64))
                } else {
                    CompactValue::F64(key as f64 * 0.01)
                }
            } else {
                CompactValue::String(format!("s{key}_{i}"))
            }
        })
        .collect()
}

// ── 测量函数 ─────────────────────────────────────────────────

fn bench_row_write(
    db: &BitcaskBackend,
    table: &str,
    mk: &dyn Fn(i64) -> Vec<CompactValue>,
    batch_size: usize,
    key_base: i64,
) -> f64 {
    let start = Instant::now();
    let mut produced = 0usize;
    let mut k = key_base;
    while produced < TOTAL_ROWS {
        let take = batch_size.min(TOTAL_ROWS - produced);
        let batch: Vec<(i64, Vec<CompactValue>)> = (0..take)
            .map(|_| {
                let key = k;
                k += 1;
                (key, mk(key))
            })
            .collect();
        let refs: Vec<(i64, &[CompactValue])> =
            batch.iter().map(|(k, v)| (*k, v.as_slice())).collect();
        StorageBackend::insert_many_binary(db, table, &refs).expect("行写失败");
        produced += take;
    }
    TOTAL_ROWS as f64 / start.elapsed().as_secs_f64()
}

fn bench_col_write(
    entity: &EntityDef,
    mk: &dyn Fn(i64) -> Vec<CompactValue>,
    batch_size: usize,
) -> f64 {
    let mut table = PaxTable::new(entity);
    let start = Instant::now();
    let mut produced = 0usize;
    let mut k = 0i64;
    while produced < TOTAL_ROWS {
        let take = batch_size.min(TOTAL_ROWS - produced);
        let batch: Vec<(i64, Vec<CompactValue>)> = (0..take)
            .map(|_| {
                let key = k;
                k += 1;
                (key, mk(key))
            })
            .collect();
        table.insert_compact_batch(batch);
        produced += take;
    }
    TOTAL_ROWS as f64 / start.elapsed().as_secs_f64()
}

// ── 单 schema 全扫描 ────────────────────────────────────────

fn run_schema(
    label: &str,
    entity: &EntityDef,
    mk: &dyn Fn(i64) -> Vec<CompactValue>,
    db: &BitcaskBackend,
    table: &str,
) {
    println!("\n========================================");
    println!("[{label}]  列数={NUM_COLS}, 总行={TOTAL_ROWS} (单线程)");
    println!("========================================");
    println!(
        "{:<10}{:>16}{:>16}{:>12}",
        "batch", "行写 ops/s", "列写 ops/s", "列写/行写"
    );
    println!("{:-<54}", "");

    let mut crossover_found = false;
    let mut prev_ratio_le_one = true; // 上一个比值是否 <= 1（行写更快区）
    let mut key_base = 0i64;

    for &bs in BATCH_SIZES {
        // 行写：key_base 递增避免 key 冲突
        let row_rate = bench_row_write(db, table, mk, bs, key_base);
        key_base += TOTAL_ROWS as i64;
        // 列写：每次新建 table，避免 key_index 累积影响
        let col_rate = bench_col_write(entity, mk, bs);
        let ratio = col_rate / row_rate;

        let mark = if ratio >= 1.0 {
            ">> 列写更快"
        } else {
            "<< 行写更快"
        };
        println!(
            "{:<10}{:>13.0}    {:>13.0}    {:>8.2}x  {mark}",
            bs, row_rate, col_rate, ratio
        );

        // 检测交叉点：从行写更快(<=1) 跨入列写更快(>1)
        if !crossover_found && prev_ratio_le_one && ratio > 1.0 {
            println!("  ★ 交叉点 N ≈ {bs} 行（列写开始超越行写）");
            crossover_found = true;
        }
        prev_ratio_le_one = ratio <= 1.0;
    }
    if !crossover_found {
        println!("  （本 schema 在扫描范围内列写始终不占优，N > 8192）");
    }
}

#[test]
fn find_crossover_n() {
    let cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(8);
    println!("\n############################################################");
    println!("# 列写 vs 行写 交叉点 N 扫描  (逻辑核数={cores}, 单线程测量)");
    println!("############################################################");

    // 共用一个内存行存 DB，key 全局唯一避免冲突
    let db = Arc::new(BitcaskBackend::open_memory().expect("open_memory 失败"));
    StorageBackend::create_table(&*db, &simple_entity("t_simple")).expect("建表失败");
    StorageBackend::create_table(&*db, &varlen_entity("t_varlen")).expect("建表失败");
    StorageBackend::create_table(&*db, &mixed_entity("t_mixed")).expect("建表失败");

    run_schema(
        "全简单列(I64/F64/Bool)",
        &simple_entity("t_simple"),
        &mk_simple,
        &db,
        "t_simple",
    );
    run_schema(
        "全变长列(String)",
        &varlen_entity("t_varlen"),
        &mk_varlen,
        &db,
        "t_varlen",
    );
    run_schema(
        "混合列(10数值+10字符串)",
        &mixed_entity("t_mixed"),
        &mk_mixed,
        &db,
        "t_mixed",
    );

    println!("\n############################################################\n");
}
