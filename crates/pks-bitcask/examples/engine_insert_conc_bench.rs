//! 引擎级并发 insert 微基准（v7i 写路径竞争定位）
//!
//! 绕过 RESP/TCP：T 个线程 × M 条 insert 打同一 namespace，直接测引擎写
//! 路径的并发伸缩曲线（定位 region append / 索引 / 字段索引的串行点）。
//! 口径：ephemeral 内存模式、每线程独立 key 空间（bench:key:<t>:<i>）、
//! value 4B、每档线程数全新引擎实例（消除索引成长带来的不公平）。
//!
//! 运行：cargo run --release -p pks-bitcask --example engine_insert_conc_bench

use std::sync::Arc;
use std::time::Instant;

use pks_bitcask::bitcask::engine::PksEngine;

const PER_THREAD: usize = 200_000;

fn main() {
    println!("== 引擎并发 insert 微基准（ephemeral，{PER_THREAD} 条/线程）==");
    println!("{:>6} {:>12}", "线程", "ops/s");

    for &threads in &[1usize, 2, 4, 8] {
        let engine = Arc::new(PksEngine::open_ephemeral().unwrap());
        engine.create_namespace("bench").unwrap();

        let t = Instant::now();
        std::thread::scope(|s| {
            for tid in 0..threads {
                let engine = Arc::clone(&engine);
                s.spawn(move || {
                    for i in 0..PER_THREAD {
                        let key = format!("bench:key:{tid}:{i}");
                        engine.insert("bench", key.as_bytes(), b"vale").unwrap();
                    }
                });
            }
        });
        let ops = (PER_THREAD * threads) as f64 / t.elapsed().as_secs_f64();
        println!("{:>6} {:>12.0}", threads, ops);
    }
    println!("== 完成 ==");
}
