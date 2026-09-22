//! plan42 A.7-R2：ephemeral GET 裸成本画像（无网络栈，直测引擎点查路径）。
//!
//! 三组：串行命中 / 串行未命中 / 8 线程并行命中（验 RwLock 双档读的并发化效果）。
//! 运行：cargo run -p pks-bitcask --example prof_ephemeral_get --release

use std::time::Instant;

use pks_bitcask::bitcask::engine::PksEngine;

const N: usize = 1_000_000;

fn mops(n: usize, d: std::time::Duration) -> f64 {
    n as f64 / d.as_secs_f64() / 1e6
}

fn main() {
    let e = PksEngine::open_ephemeral().unwrap();
    e.create_namespace("resp").unwrap();
    e.insert("resp", b"kk", b"value5").unwrap();

    // 串行命中（key 走 bench 同款 2 字节，避开 direct_index 8 字节路径）
    let t = Instant::now();
    let mut sink = 0usize;
    for _ in 0..N {
        if let Ok(Some(v)) = e.get("resp", b"kk") {
            sink += v.len();
        }
    }
    let d = t.elapsed();
    println!(
        "串行命中:  {:6.0} ns/op ({:5.2}M ops/s) sink={}",
        d.as_nanos() as f64 / N as f64,
        mops(N, d),
        sink
    );

    // 串行未命中
    let t = Instant::now();
    let mut sink = 0usize;
    for _ in 0..N {
        if let Ok(Some(_)) = e.get("resp", b"zz") {
            sink += 1;
        }
    }
    let d = t.elapsed();
    println!(
        "串行未命中: {:6.0} ns/op ({:5.2}M ops/s) sink={}",
        d.as_nanos() as f64 / N as f64,
        mops(N, d),
        sink
    );

    // 8 线程并行命中（RwLock 双档读应可并发切片）
    let per = N / 8;
    let t = Instant::now();
    let total = std::thread::scope(|s| {
        let handles: Vec<_> = (0..8)
            .map(|_| {
                s.spawn(|| {
                    let mut sink = 0usize;
                    for _ in 0..per {
                        if let Ok(Some(v)) = e.get("resp", b"kk") {
                            sink += v.len();
                        }
                    }
                    sink
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).sum::<usize>()
    });
    let d = t.elapsed();
    println!(
        "并行8命中:  {:6.0} ns/op-aggregate ({:5.2}M ops/s) sink={}",
        d.as_nanos() as f64 / N as f64,
        mops(N, d),
        total
    );

    // 二分法定位串行化点：未命中路径无 malloc（None 直接返回）。
    // 若并行未命中能近线性扩展而命中卡 1x → 凶手 = to_vec 堆锁；否则是锁/索引共享缓存行。
    // （注：A.10"刀5 get_into 对拍"曾在此处，get_into 未入主干 API——
    //   命中路径 malloc 摘除以其他形式验证，本探针保留 get 三组原样）
    for &threads in &[2usize, 8] {
        let per = N / threads;
        let t = Instant::now();
        let total = std::thread::scope(|s| {
            let handles: Vec<_> = (0..threads)
                .map(|_| {
                    s.spawn(|| {
                        let mut sink = 0usize;
                        for _ in 0..per {
                            if e.get("resp", b"zz").unwrap().is_some() {
                                sink += 1;
                            }
                        }
                        sink
                    })
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).sum::<usize>()
        });
        let d = t.elapsed();
        println!(
            "并行{threads}未命中: {:6.0} ns/op-agg ({:5.2}M ops/s) sink={}",
            d.as_nanos() as f64 / N as f64,
            mops(N, d),
            total
        );
    }

    let t = Instant::now();
    let mut sink = 0usize;
    for _ in 0..N {
        if let Ok(Some(v)) = e.get("resp", b"kk") {
            sink += v.len();
        }
    }
    let d = t.elapsed();
    println!(
        "get      命中: {:6.0} ns/op ({:5.2}M ops/s) sink={}",
        d.as_nanos() as f64 / N as f64,
        mops(N, d),
        sink
    );
}
