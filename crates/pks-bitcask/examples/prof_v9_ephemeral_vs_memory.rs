//! v9: ephemeral vs memory vs file 三模式打开延迟对比（Plan 42 M4 验收探针）
//!
//! Plan 42 验收口径：open_ephemeral 全链 < 1ms（10 轮均值）。
//! 对照组：open_memory（tmp- 文件，§11.102 优化后 ~40ms）。

use std::time::Instant;

fn bench<F: FnMut()>(name: &str, rounds: usize, mut f: F) {
    let mut samples = Vec::with_capacity(rounds);
    for _ in 0..rounds {
        let t = Instant::now();
        f();
        samples.push(t.elapsed());
    }
    let avg_us = samples.iter().map(|d| d.as_micros()).sum::<u128>() as f64 / rounds as f64;
    let last = samples.last().unwrap();
    println!("{name:<24} avg={avg_us:>10.1}µs  last={last:?}");
}

fn main() {
    println!("== v9: 三模式打开延迟（Plan 42 验收）==");

    // Journal 层
    bench("Journal::open_ephemeral", 10, || {
        drop(pks_bitcask::bitcask::journal::Journal::open_ephemeral().unwrap());
    });
    bench("Journal::open_memory", 10, || {
        drop(pks_bitcask::bitcask::journal::Journal::open_memory().unwrap());
    });

    // VLog 层
    bench("VLogManager::open_ephemeral", 10, || {
        drop(pks_bitcask::bitcask::VLogManager::open_ephemeral().unwrap());
    });
    bench("VLogManager::open_memory", 10, || {
        drop(pks_bitcask::bitcask::VLogManager::open_memory().unwrap());
    });

    // Region 层
    bench("RegionManager::open_ephemeral", 10, || {
        drop(pks_bitcask::bitcask::region::RegionManager::open_ephemeral().unwrap());
    });
    bench("RegionManager::open_memory", 10, || {
        drop(pks_bitcask::bitcask::region::RegionManager::open_memory().unwrap());
    });

    // 引擎全链
    bench("PksEngine::open_ephemeral", 10, || {
        drop(pks_bitcask::bitcask::engine::PksEngine::open_ephemeral().unwrap());
    });
    bench("PksEngine::open_memory", 10, || {
        drop(pks_bitcask::bitcask::engine::PksEngine::open_memory().unwrap());
    });

    // Backend 层（含 GC worker + MVCC 装配）
    bench("BitcaskBackend::open_ephemeral", 10, || {
        drop(pks_bitcask::bitcask_backend::BitcaskBackend::open_ephemeral().unwrap());
    });
    bench("BitcaskBackend::open_memory", 10, || {
        drop(pks_bitcask::bitcask_backend::BitcaskBackend::open_memory().unwrap());
    });

    println!("== v9 完成 ==");
}
