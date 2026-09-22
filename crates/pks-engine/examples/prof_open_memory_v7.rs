//! v7: 拆固定成本 vs 边际成本（§11.101）
//! v6 复测显示 8 shards 仍 2.26s（预期 0.56s），存在 ~2s 固定成本。
//! 假设：①进程首次文件 IO/映射初始化 ②moka Cache::new 后台线程 ③Defender 批扫描
//! 手段：逐次计时 Journal::open_memory / VLogManager::open_memory / tempfile，
//! 区分首调成本与边际成本。

use std::time::Instant;

fn main() {
    println!("== v7: 首调 vs 边际拆解 ==");

    // 1. Journal 逐次计时：首次 vs 边际
    println!("-- Journal::open_memory 逐次（10 次）--");
    for i in 0..10 {
        let t = Instant::now();
        let j = pks_bitcask::bitcask::journal::Journal::open_memory().expect("journal");
        let d = t.elapsed();
        drop(j);
        println!("  journal[{i}] = {d:?}");
    }

    // 2. VLogManager 逐次计时：首次 vs 边际（内部含 VLogSegment + moka Cache::new(1024)）
    println!("-- VLogManager::open_memory 逐次（5 次）--");
    for i in 0..5 {
        let t = Instant::now();
        let v = pks_bitcask::bitcask::VLogManager::open_memory().expect("vlog");
        let d = t.elapsed();
        drop(v);
        println!("  vlogmgr[{i}] = {d:?}");
    }

    // 3. 纯 tempfile 对照（无 mmap）：隔离"创建文件"与"mmap"成本
    println!("-- tempfile::tempfile() 逐次（10 次）--");
    for i in 0..10 {
        let t = Instant::now();
        let f = tempfile::tempfile().expect("tempfile");
        let d = t.elapsed();
        drop(f);
        println!("  tempfile[{i}] = {d:?}");
    }

    // 4. 对照汇总：Journal 链 = tempfile + CreateFile + metadata + mmap；
    //    Journal 计时(1) - tempfile 计时(3) ≈ CreateFile/metadata/mmap 净成本
    println!("== v7 完成 ==");
}
