//! Windows 定时器粒度对 WAL 攒批窗口的影响测量。
//!
//! 背景：WAL 单线程同步写实测 18.3ms/op，其中裸 fsync 地板仅 0.9ms。
//! 攒批路径上有两处 `recv_timeout(1ms)` 级等待（group_commit_batch.rs
//! 的主循环 + collect_batch 窗口），若每次 1ms 超时实际被 Windows
//! 默认定时器粒度（15.6ms）取整，单线程延迟 = 15.6 + fsync ≈ 17ms，
//! 与实测吻合。本实验直接测量 crossbeam recv_timeout(1ms) 的真实醒转耗时。

use std::time::{Duration, Instant};

#[test]
fn recv_timeout_granularity_windows() {
    let (_tx, rx) = crossbeam_channel::bounded::<u8>(16);
    const N: usize = 100;
    let mut total = Duration::ZERO;
    let mut worst = Duration::ZERO;
    for _ in 0..N {
        let t = Instant::now();
        // 空 channel 上等 1ms —— 应 ~1ms 醒，若被时钟粒度取整则 ~15.6ms
        let _ = rx.recv_timeout(Duration::from_millis(1));
        let d = t.elapsed();
        total += d;
        if d > worst {
            worst = d;
        }
    }
    println!(
        "[granularity] recv_timeout(1ms) × {N}: avg {:.2} ms, worst {:.2} ms (空通道纯超时)",
        total.as_secs_f64() * 1000.0 / N as f64,
        worst.as_secs_f64() * 1000.0
    );

    // 对照：std mpsc recv_timeout 同场景（实现路径不同）
    let (_stx, srx) = std::sync::mpsc::channel::<u8>();
    let mut total2 = Duration::ZERO;
    for _ in 0..N {
        let t = Instant::now();
        let _ = srx.recv_timeout(Duration::from_millis(1));
        total2 += t.elapsed();
    }
    println!(
        "[granularity] std mpsc recv_timeout(1ms) × {N}: avg {:.2} ms",
        total2.as_secs_f64() * 1000.0 / N as f64
    );

    // 对照：thread sleep(1ms)（SleepEx 受同一时钟粒度影响）
    let mut total3 = Duration::ZERO;
    for _ in 0..N {
        let t = Instant::now();
        std::thread::sleep(Duration::from_millis(1));
        total3 += t.elapsed();
    }
    println!(
        "[granularity] thread::sleep(1ms) × {N}: avg {:.2} ms",
        total3.as_secs_f64() * 1000.0 / N as f64
    );
}
