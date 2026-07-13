//! 国密算法全链路性能基准测试（SM2/SM3/SM4/SM9）
//!
//! 用法: cargo run --release --bin sm_crypto_benchmark [iterations]
//!
//! 输出: sm_crypto_bench_result.txt
//! 两部分: [单次延迟] 逐次计时取中位数; [批量吞吐] N 次总时间算 ops/sec 或 MB/s

#[path = "sm_crypto_bench/batch.rs"]
mod batch;
#[path = "sm_crypto_bench/single.rs"]
mod single;
#[path = "sm_crypto_bench/utils.rs"]
mod utils;

use std::io::Write;
use utils::BENCH_BUILD_TAG;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let iters: u32 = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(100);

    let out_path = "sm_crypto_bench_result.txt";
    let mut f = std::fs::File::create(out_path).expect("can't create output file");

    macro_rules! p {
        ($($arg:tt)*) => {{
            let _ = writeln!(f, $($arg)*);
            let _ = f.flush();
        }};
    }

    p!("=== PKS-DB 国密算法全链路基准（SM2/SM3/SM4/SM9）===");
    p!("BENCH_BUILD_TAG: {}", BENCH_BUILD_TAG);
    p!(
        "arch: {} | os: {}",
        std::env::consts::ARCH,
        std::env::consts::OS
    );
    p!("iters: {}", iters);
    p!("");

    // ════════════════════════════════════════════════════════════
    // PART 1: 单次延迟（SM2 → SM3 → SM4 → SM9）
    // ════════════════════════════════════════════════════════════
    p!("--- SM2 单次延迟 ---");
    single::bench_sm2_single(iters, &mut f);
    p!("");
    p!("--- SM3 单次延迟 ---");
    single::bench_sm3_single(iters, &mut f);
    p!("");
    p!("--- SM4 单次延迟 ---");
    single::bench_sm4_single(iters, &mut f);
    p!("");
    p!("--- SM9 单次延迟 ---");
    single::bench_sm9_single(iters, &mut f);

    // ════════════════════════════════════════════════════════════
    // PART 2: 批量吞吐（SM2 → SM3 → SM4 → SM9）
    // ════════════════════════════════════════════════════════════
    p!("");
    p!("--- SM2 批量吞吐 ---");
    batch::bench_sm2_batch(iters, &mut f);
    p!("");
    p!("--- SM3 批量吞吐 ---");
    batch::bench_sm3_batch(iters, &mut f);
    p!("");
    p!("--- SM4 批量吞吐 ---");
    batch::bench_sm4_batch(iters, &mut f);
    p!("");
    p!("--- SM9 批量吞吐 ---");
    batch::bench_sm9_batch(iters, &mut f);

    p!("");
    p!("Done.");
    drop(f);
    eprintln!("Done. See {}", out_path);
}
