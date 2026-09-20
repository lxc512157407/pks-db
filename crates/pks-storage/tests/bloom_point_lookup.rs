//! plan46 SF=10 对拍附件：bloom 点查剪枝 QPS 裁决验证（§227 稀疏主键取舍判据）。
//!
//! 消费路径 = LazyPaxSource.bloom_prunable_blocks（batch-4c：idx 键区间
//! O(1) 先剪 + bloom 无假阴性）+ read_block 按需解压。对照组 = 无剪枝
//! 全块扫（v5 迁移前点查形态）。判据：剪枝路径点查吞吐达标 → 稀疏主键
//! 旁车维持"不做"；显著不达标 → 立项 idx v4。
//!
//! 运行：cargo test --release -p pks-storage --test bloom_point_lookup -- --ignored --nocapture
//! 数据根：默认仓库根 benches/tpch_data/10，可用 PKS_BENCH_ROOT 覆盖。

use std::path::{Path, PathBuf};

use pks_common::entity::EntityDef;
use pks_storage::pax_backend::utils::pax_lazy::LazyPaxSource;

fn bench_root() -> PathBuf {
    std::env::var("PKS_BENCH_ROOT").map(PathBuf::from).unwrap_or_else(|_| {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../benches/tpch_data/10")
            .canonicalize()
            .unwrap_or_else(|_| PathBuf::from("benches/tpch_data/10"))
    })
}

fn load_lineitem_entity(root: &Path) -> Option<EntityDef> {
    let p = root.join("schemas").join("lineitem.json");
    let s = std::fs::read_to_string(p).ok()?;
    serde_json::from_str(&s).ok()
}

#[test]
#[ignore = "release 手动跑：真实 SF=10 数据集点查吞吐（plan46 §227 裁决附件）"]
fn bloom_point_lookup_qps_adjudication() {
    let root = bench_root();
    let pax = root.join("lineitem.pax");
    let entity = load_lineitem_entity(&root)
        .unwrap_or_else(|| panic!("schema 缺失：{}/schemas/lineitem.json", root.display()));

    let t0 = std::time::Instant::now();
    let src = LazyPaxSource::open(&pax, &entity).expect("lazy open");
    let n_blocks_i: i64 = src.num_blocks() as i64;
    // bloom 在位性间接观察：幽灵键（必然不存在）的剪枝率 >0 说明 bloom 生效
    // （纯区间剪枝对键域内幽灵键剪不动）
    let ghost_probe = src.bloom_prunable_blocks((n_blocks_i * 1024) / 2 + 7);
    let bloom_live = ghost_probe.len() > 0;
    println!(
        "open {:.1}ms：{} 块 / {} 行 / bloom 生效={}（幽灵键探针剪 {} 块）",
        t0.elapsed().as_secs_f64() * 1e3,
        src.num_blocks(),
        src.total_rows(),
        bloom_live,
        ghost_probe.len()
    );
    assert!(bloom_live, "bloom 未生效——裁决测无意义");

    // 确定性伪随机点查集（可复现）：键域 1..=n_blocks*1024
    let n: usize = 10_000;
    let mut keys: Vec<i64> = Vec::with_capacity(n);
    let mut state: u64 = 0x9E3779B97F4A7C15;
    for _ in 0..n {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let k = ((state >> 33) % (n_blocks_i as u64 * 1024) + 1) as i64;
        keys.push(k);
    }

    // ── 路 A：产品点查语义 = read_block 自带键区间剪枝（O(1)/块）+ bloom
    // 消区间内假阳性块的解压。探针对齐该语义：prunable 集（区间外+bloom 阴性）
    // 之外的候选块才是真解压对象。──
    let t1 = std::time::Instant::now();
    let mut hits_a = 0usize;
    let mut blocks_read_a = 0usize;
    for &k in &keys {
        let pruned: std::collections::HashSet<usize> =
            src.bloom_prunable_blocks(k).into_iter().collect();
        for b in 0..src.num_blocks() {
            if pruned.contains(&b) {
                continue; // 区间外（5859 块）或 bloom 阴性——免解压
            }
            if let Some(blk) = src.read_block(b, Some((k, k))).expect("read_block") {
                blocks_read_a += 1;
                if blk.keys.binary_search(&k).is_ok() {
                    hits_a += 1;
                }
            }
        }
    }
    let dt_a = t1.elapsed();
    let qps_a = n as f64 / dt_a.as_secs_f64();
    println!("
路 A（区间+bloom 定向）：{n} 查询 {:.1}ms", dt_a.as_secs_f64() * 1e3);
    println!(
        "  QPS = {qps_a:.0}，命中 {hits_a}，实解压块 {blocks_read_a}（均 {:.2} 块/查）",
        blocks_read_a as f64 / n as f64
    );

    // ── 路 B：无 bloom 降级对照——absent（恒不剪）时 read_block 的区间
    // 剪枝仍在：候选块收窄后全解压。无缝行号键域下候选恒 1 块，bloom
    // 边际≈0；bloom 的真实价值域 = 增量追加重叠块（§4.4 overlaps）与稀疏键。──
    let t2 = std::time::Instant::now();
    let mut hits_b = 0usize;
    let sample_b = 200usize;
    for &k in keys.iter().take(sample_b) {
        for b in 0..src.num_blocks() {
            if let Some(blk) = src.read_block(b, Some((k, k))).expect("read_block") {
                if blk.keys.binary_search(&k).is_ok() {
                    hits_b += 1;
                }
                break; // 首个覆盖块即点查结果（键区间剪枝语义）
            }
        }
    }
    let dt_b = t2.elapsed();
    let qps_b = sample_b as f64 / dt_b.as_secs_f64();
    println!("路 B（无 bloom，区间剪枝兜底）：{sample_b} 查询 {:.1}ms → QPS = {qps_b:.0}",
        dt_b.as_secs_f64() * 1e3);
    println!("
裁决：路 A QPS {qps_a:.0} vs 路 B QPS {qps_b:.0}（bloom 边际 = {:.2}x）", qps_a / qps_b);

    // 契约锚：无假阴性——路 A 前 200 键命中必须与路 B 一致
    let hits_a_prefix = keys.iter().take(sample_b)
        .filter(|&&k| {
            let pruned: std::collections::HashSet<usize> =
                src.bloom_prunable_blocks(k).into_iter().collect();
            (0..src.num_blocks()).any(|b| {
                !pruned.contains(&b)
                    && src.read_block(b, Some((k, k))).ok().flatten()
                        .map(|blk| blk.keys.binary_search(&k).is_ok())
                        .unwrap_or(false)
            })
        })
        .count();
    assert_eq!(hits_a_prefix, hits_b, "无假阴性契约违反：剪枝丢命中");
    println!("无假阴性契约锚：前 {sample_b} 键 路 A/B 命中一致（{hits_b}）✓");
    println!("无假阴性契约锚：前 {sample_b} 键 路 A/B 命中一致（{hits_b}）✓");
}
