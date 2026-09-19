//! v6: 分项计时定位 open_memory 瓶颈（§11.98）
//! 目标：区分 RegionManager(64 shards) vs VLogManager(1 segment) vs 引擎装配成本

use std::time::Instant;

fn main() {
    let n: usize = std::env::args()
        .nth(1)
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(4);
    println!("== v6: 分项计时（{} 轮）==", n);
    for i in 0..n {
        // 1. RegionManager::open_memory —— 64 个 Journal shard
        let t = Instant::now();
        let regions = pks_bitcask::bitcask::region::RegionManager::open_memory()
            .expect("regions open");
        drop(regions);
        let d_regions = t.elapsed();

        // 2. VLogManager::open_memory —— 1 个 segment
        let t = Instant::now();
        let vlog = pks_bitcask::bitcask::VLogManager::open_memory()
            .expect("vlog open");
        drop(vlog);
        let d_vlog = t.elapsed();

        // 3. 全链 PksEngine::open_memory
        let t = Instant::now();
        let db = pks_engine::PksDb::open_memory().expect("engine open");
        drop(db);
        let d_full = t.elapsed();

        println!(
            "round {}: regions={:?} vlog={:?} full={:?}",
            i, d_regions, d_vlog, d_full
        );
    }
    println!("== v6 完成 ==");
}
