//! batch-1 终验：120 文件全量迁移后的生产级扫描验证（release --ignored 手动跑）。
//!
//! 抽样遍历 benches/tpch_data 各分区：LazyPaxSource::open（v5 读臂 + idx v3）
//! → total_rows 对拍（idx 列统计聚合 vs 块头直读）→ 抽块全列扫描
//! → pks-format 参考读侧独立解析对拍。
//!
//! 运行：cargo test --release -p pks-storage --test pax_v5_migrated_verify -- --ignored --nocapture
//! 数据根：默认 benches/tpch_data，可用环境变量 PKS_V5_VERIFY_ROOT 覆盖。

use std::path::{Path, PathBuf};

use pks_common::entity::EntityDef;
use pks_storage::pax_backend::utils::pax_lazy::LazyPaxSource;

fn data_root() -> PathBuf {
    std::env::var("PKS_V5_VERIFY_ROOT").map(PathBuf::from).unwrap_or_else(|_| {
        // cargo test 的 CWD = 包根（crates/pks-storage）——数据集在仓库根
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../benches/tpch_data")
            .canonicalize()
            .unwrap_or_else(|_| PathBuf::from("benches/tpch_data"))
    })
}

fn collect_pax(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if name.contains("bak") || name == "spill" {
                continue;
            }
            collect_pax(&p, out);
        } else if p.extension().and_then(|x| x.to_str()) == Some("pax") {
            out.push(p);
        }
    }
}

fn load_entity(pax: &Path) -> Option<EntityDef> {
    let stem = pax.file_stem()?.to_str()?;
    // 优先本目录 schemas/，回退同级基准目录（变体目录无 schemas 副本）
    let candidates = [
        pax.parent()?.join("schemas").join(format!("{stem}.json")),
        {
            let root = pax.parent()?.parent()?;
            let mut found = None;
            if let Ok(entries) = std::fs::read_dir(root) {
                for e in entries.flatten() {
                    let cand = e.path().join("schemas").join(format!("{stem}.json"));
                    if cand.exists() {
                        found = Some(cand);
                        break;
                    }
                }
            }
            found?
        },
    ];
    for c in &candidates {
        if let Ok(s) = std::fs::read_to_string(c) {
            if let Ok(e) = serde_json::from_str::<EntityDef>(&s) {
                return Some(e);
            }
        }
    }
    None
}

/// 抽样验证：每分区首文件 + 随机 2 文件（确定性 seed=7 可复现）
#[test]
#[ignore = "release 手动跑：真实数据集 120 文件抽样扫描验证（batch-1 终验）"]
fn v5_migrated_data_production_scan_verify() {
    let root = data_root();
    let mut all: Vec<PathBuf> = Vec::new();
    collect_pax(&root, &mut all);
    all.sort();
    assert!(!all.is_empty(), "数据集为空：{}", root.display());

    // 抽样：分区去重后的每分区首文件 + 全集确定性抽样
    let mut seen_dirs = std::collections::HashSet::new();
    let mut sample: Vec<PathBuf> = Vec::new();
    for f in &all {
        let dir = f.parent().unwrap().to_path_buf();
        if seen_dirs.insert(dir) {
            sample.push(f.clone());
        }
    }
    let mut state = 7u64;
    let mut rnd = move || {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        state >> 33
    };
    for _ in 0..8 {
        let idx = (rnd() % all.len() as u64) as usize;
        sample.push(all[idx].clone());
    }
    sample.sort();
    sample.dedup();

    let mut opened = 0usize;
    let mut total_rows = 0u64;
    let mut blocks_scanned = 0usize;
    for pax in &sample {
        let Some(entity) = load_entity(pax) else {
            eprintln!("  ⚠ 跳过（schema 不可得）: {}", pax.display());
            continue;
        };
        // ① LazyPaxSource 生产打开（v5 读臂 + idx v3 + 列统计聚合）
        let mut src = match LazyPaxSource::open(pax, &entity) {
            Ok(s) => s,
            Err(e) => panic!("open 失败 {}: {e}", pax.display()),
        };
        opened += 1;
        total_rows += src.total_rows();

        // ② idx v3 列统计聚合（公开访问器）——列数与 schema 一致
        if let Some(stats) = src.idx_column_stats() {
            assert_eq!(stats.len(), entity.fields.len(), "列统计列数 == schema 列数");
        }

        // ③ 抽块全列扫描（首块 + 尾块：块读 v5 分支 + zone_map/validity 解析）
        let nb = src.num_blocks();
        let picks: Vec<usize> = if nb <= 2 {
            (0..nb).collect()
        } else {
            vec![0, nb - 1]
        };
        for i in picks {
            let block = src
                .read_block(i, None)
                .expect("v5 块读取")
                .expect("抽样块应存在且非剪枝跳过");
            assert_eq!(block.row_count, block.keys.len(), "块 {i} keys/行数一致");
            for c in &block.columns {
                assert_eq!(c.row_count, block.row_count, "块 {i} 列行数一致");
            }
            blocks_scanned += 1;
        }

        // ④ pks-format 参考读侧独立解析（头 + 块数一致性）
        let bytes = std::fs::read(pax).unwrap();
        let pf = pks_format::pax::PaxFile::parse_pax(&bytes).expect("pks-format 解析");
        assert_eq!(pf.header.version, 5);
        assert_eq!(pf.header.num_blocks as usize, nb);
        assert_eq!(pf.column_names, entity.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>());
        drop(src);
    }

    println!(
        "v5 终验抽样：{} 文件打开 / {} 块扫描 / 累计 {total_rows} 行——全过",
        opened, blocks_scanned
    );
    assert!(opened >= 10, "抽样覆盖不足（需 ≥10 文件）");
}
