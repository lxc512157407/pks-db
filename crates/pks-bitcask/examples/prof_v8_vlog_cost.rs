//! v8: 拆 VLogManager::open 成本（§11.101 续）
//! v6 显示 tmp- 前缀改名后 regions 11ms 但 vlog 仍 640ms。
//! 链：路径构造 + VLogSegment::open + Cache::new(1024)。
//! 嫌疑：moka Cache 后台线程启动慢。

use std::time::Instant;

fn main() {
    println!("== v8: 拆 VLogManager 成本 == ");
    // 1. Cache::new(1024) 单独计时
    println!("-- moka Cache::new(1024) x5 --");
    for i in 0..5 {
        let t = Instant::now();
        let _cache = moka::sync::Cache::<u64, u64>::new(1024);
        let d = t.elapsed();
        println!("  cache[{i}] = {d:?}");
    }

    // 2. VLogManager::open_memory 全链
    println!("-- VLogManager::open_memory x5 --");
    for i in 0..5 {
        let t = Instant::now();
        let v = pks_bitcask::bitcask::VLogManager::open_memory().expect("v");
        let d = t.elapsed();
        drop(v);
        println!("  vlog[{i}] = {d:?}");
    }

    println!("== v8 完成 ==");
}
