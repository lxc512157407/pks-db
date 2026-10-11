//! plan61 §四.3：向量×OLTP 同表写放大实测（2026-10-11，全 docs 首份数据）。
//!
//! 核心卖点是"一张表里业务列+向量列一起写一起查"（原生 vs pgvector 外挂），
//! 但该卖点此前**没有任何实测数字**（plan61 §四.3 登记"全 docs 无数据"）。
//! 本 bench 回答一个问题：**同一张表加一个向量列，OLTP 写吞吐掉多少？**
//!
//! 三臂同口径（同 PaxBackend::insert 产品路径、同 WAL、同线程数）：
//! - A 纯标量表：id + i64 + string（3 列基线）；
//! - B 同表 + `$vector`（dim=1536，嵌入模型常用维）——每行带 1536×f32；
//! - C 同表 + `$vector`（dim=64，轻量嵌入）——维度敏感性。
//!
//! `$vector` 是 AI 原生系统列（VECTOR_SYSTEM_PREFIX，value.rs），随行 insert
//! 走 system_values sidecar 耐久（vector-durability.md §6.2），不进 schema
//! 位置数组——这正是"原生向量列"的产品路径，非人造锁口径。
//!
//! 报告：写放大倍数 = B/C 吞吐 ÷ A 吞吐（<1 即掉速），单行字节附注。
//!
//! 复现：`PKS_VEC_AMP_BENCH=1 PKS_VEC_AMP_REPORT=<绝对路径>.md cargo test
//! -p pks-storage --test vector_oltp_write_amplification -- --nocapture`
//! （测试 cwd 是 crate 目录，REPORT 须用绝对路径——相对路径 NotFound 实锤）。

use pks_common::entity::{EntityDef, FieldDef, FieldType};
use pks_common::storage_backend::StorageBackend;
use pks_storage::pax_backend::PaxBackend;
use std::collections::HashMap;
use std::time::Instant;

const WRITERS: usize = 4;
const OPS_PER_THREAD: usize = 2_000;
const DIM_HEAVY: usize = 1536; // 嵌入模型常用维（text-embedding 类）
const DIM_LIGHT: usize = 64; // 轻量嵌入 / 图片缩略
const ITERS: usize = 3;

fn entity() -> EntityDef {
    EntityDef {
        table_name: "vec_oltp".into(),
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "v".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "s".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn backend() -> (PaxBackend, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let b = PaxBackend::new_with_wal(dir.path()).unwrap();
    b.create_table(&entity()).unwrap();
    (b, dir)
}

fn row(k: i64, dim: Option<usize>, fill: f32) -> HashMap<String, serde_json::Value> {
    let mut m = HashMap::new();
    m.insert("id".to_string(), serde_json::json!(k));
    m.insert("v".to_string(), serde_json::json!(k));
    m.insert("s".to_string(), serde_json::json!("payload-str"));
    if let Some(d) = dim {
        // $vector 系统列：JSON 数组 → CompactValue::Vector（f32 LE）。
        // 值有变化性（非全同行）防任何按值缓存虚高。
        let seed = k as f32 * fill;
        let vec: Vec<f32> = (0..d).map(|i| seed + i as f32 * 0.25).collect();
        m.insert(
            pks_common::value::VECTOR_SYSTEM_PREFIX.to_string(),
            serde_json::json!(vec),
        );
    }
    m
}

/// 单轮：w 线程各写 OPS_PER_THREAD 行（真实 insert 产品路径）。
/// 返回总耗时 ms。
fn one_round(dim: Option<usize>, fill: f32) -> u128 {
    let (b, _d) = backend();
    let b = std::sync::Arc::new(b);
    let t0 = Instant::now();
    let handles: Vec<_> = (0..WRITERS)
        .map(|t| {
            let b = std::sync::Arc::clone(&b);
            std::thread::spawn(move || {
                for i in 0..OPS_PER_THREAD {
                    let k = (t * OPS_PER_THREAD + i) as i64;
                    b.insert("vec_oltp", k, row(k, dim, fill)).unwrap();
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
    t0.elapsed().as_millis()
}

fn median(v: &[u128]) -> u128 {
    let mut s = v.to_vec();
    s.sort_unstable();
    s[s.len() / 2]
}

/// 非测试模式门：默认 `cargo test` 会跑本文件；用 env 显式开启防常规
/// 回归拖慢（2 万行 × 3 臂 × 3 轮 ≈ 十秒级）。
#[test]
fn vector_oltp_write_amplification() {
    if std::env::var("PKS_VEC_AMP_BENCH").is_err() {
        eprintln!("[vec-amp] 跳过（设 PKS_VEC_AMP_BENCH=1 开启）");
        return;
    }
    let a_all: Vec<u128> = (0..ITERS).map(|i| one_round(None, i as f32)).collect();
    let b_all: Vec<u128> = (0..ITERS).map(|i| one_round(Some(DIM_HEAVY), i as f32)).collect();
    let c_all: Vec<u128> = (0..ITERS).map(|i| one_round(Some(DIM_LIGHT), i as f32)).collect();
    let (a, b_, c) = (median(&a_all), median(&b_all), median(&c_all));
    let total = WRITERS * OPS_PER_THREAD;
    let tput = |ms: u128| total as f64 * 1000.0 / ms as f64;
    let amp_heavy = tput(b_) / tput(a);
    let amp_light = tput(c) / tput(a);
    let bytes_heavy = DIM_HEAVY * 4;
    let bytes_light = DIM_LIGHT * 4;

    let report = format!(
        "# 向量×OLTP 同表写放大实测（plan61 §四.3 销账，2026-10-11）\n\n\
        ## 问题\n同一张表加 `$vector` 向量列，OLTP 写吞吐掉多少？（核心卖点首份数字）\n\n\
        ## 口径\n- 路径：`PaxBackend::insert` 产品路径（bitcask 热区 + WAL，sort_cold_flush 默认 ON）\n\
        - 同表三臂：A 纯标量(3 列) / B +`$vector`(dim={DIM_HEAVY}) / C +`$vector`(dim={DIM_LIGHT})\n\
        - 并发：{WRITERS} 写线程 × {OPS_PER_THREAD} 行/线程，中位数 {ITERS} 轮\n\
        - `$vector` 走 system_values sidecar 随行耐久（vector-durability.md §6.2，非人造锁口径）\n\n\
        ## 结果\n\n\
        | 臂 | 中位耗时 ms | 写吞吐 rows/s | 相对 A |\n|---|---|---|---|\n\
        | A 纯标量 | {a} | {t0:.0} | 1.00x |\n\
        | B dim={DIM_HEAVY}(+{bytes_heavy}B/行) | {b_} | {t1:.0} | {amp_heavy:.2}x |\n\
        | C dim={DIM_LIGHT}(+{bytes_light}B/行) | {c} | {t2:.0} | {amp_light:.2}x |\n\n\
        ## 判读\n- 写放大倍数 = 加向量列后吞吐/基线；dim=1536 每行向量净荷 {bytes_heavy}B ≈ 标量行(约 40B)的 38 倍——\
        吞吐降幅远小于字节比即为架构有效（热区吸纳 + 顺序耐久）。\n\
        - 本表为 PaxBackend 直驱口径；含 HNSW 索引构建的端到端（INSERT 触发索引维护）是另一次账，见 plan49 Task 3。\n",
        t0 = tput(a),
        t1 = tput(b_),
        t2 = tput(c),
    );
    println!("{report}");
    if let Ok(path) = std::env::var("PKS_VEC_AMP_REPORT") {
        std::fs::write(&path, &report).unwrap();
        eprintln!("[vec-amp] 报告落 {path}");
    }
}
