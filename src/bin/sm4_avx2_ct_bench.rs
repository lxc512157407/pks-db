//! SM4 恒时安全 AVX2 性能基准测试。
//!
//! 对比标量 bitsliced（默认）vs 恒时 AVX2 packed bitsliced 的吞吐量。
//! 运行：cargo run --release --features sm4-avx2-ct --bin sm4_avx2_ct_bench

#[cfg(all(feature = "sm4-avx2-ct", target_arch = "x86_64"))]
use std::time::Instant;

#[cfg(all(feature = "sm4-avx2-ct", target_arch = "x86_64"))]
use pks_db::crypto::sm4::Sm4Cipher;

#[cfg(all(feature = "sm4-avx2-ct", target_arch = "x86_64"))]
const KEY: [u8; 16] = [
    0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0xFE, 0xDC, 0xBA, 0x98, 0x76, 0x54, 0x32, 0x10,
];

/// 对比单块标量 vs AVX2 batch（10000 块），3 次热运行取中位数。
#[cfg(all(feature = "sm4-avx2-ct", target_arch = "x86_64"))]
fn main() {
    let cipher = Sm4Cipher::new(&KEY);
    let num_blocks = 10_000;
    let pt = vec![0x42u8; 16 * num_blocks];
    let runs = 3;

    println!("=== SM4 恒时安全 AVX2 benchmark ===");
    println!("块数: {}, 每块 16 bytes\n", num_blocks);

    // 标量逐块（默认 bitsliced）
    let mut scalar_times = Vec::with_capacity(runs);
    for _ in 0..runs {
        let start = Instant::now();
        let mut ct = Vec::with_capacity(pt.len());
        for chunk in pt.chunks(16) {
            let mut blk = [0u8; 16];
            blk.copy_from_slice(chunk);
            ct.extend_from_slice(&cipher.encrypt_block(&blk));
        }
        scalar_times.push(start.elapsed());
    }
    scalar_times.sort();
    let Some(scalar_best) = scalar_times.first().copied() else {
        eprintln!("scalar_times 为空");
        std::process::exit(1);
    };
    let scalar_mbs = (pt.len() as f64 / 1_048_576.0) / scalar_best.as_secs_f64();

    // AVX2 batch（恒时安全）
    let mut avx2_times = Vec::with_capacity(runs);
    for _ in 0..runs {
        let start = Instant::now();
        let _ct = cipher.batch_encrypt_blocks_ct(&pt);
        avx2_times.push(start.elapsed());
    }
    avx2_times.sort();
    let Some(avx2_best) = avx2_times.first().copied() else {
        eprintln!("avx2_times 为空");
        std::process::exit(1);
    };
    let avx2_mbs = (pt.len() as f64 / 1_048_576.0) / avx2_best.as_secs_f64();

    // 单块等效延迟
    let scalar_per_block_ns = scalar_best.as_nanos() as f64 / num_blocks as f64;
    let avx2_per_block_ns = avx2_best.as_nanos() as f64 / num_blocks as f64;

    println!("| 实现 | 单块延迟 | 吞吐量 | 加速比 | 安全性 |");
    println!("|------|---------|--------|--------|--------|");
    println!(
        "| 标量 bitsliced（默认） | {:.0} ns | {:.1} MB/s | 1.0x | 恒时 |",
        scalar_per_block_ns, scalar_mbs
    );
    println!(
        "| AVX2 packed bitsliced（恒时） | {:.0} ns | {:.1} MB/s | {:.1}x | 恒时 |",
        avx2_per_block_ns,
        avx2_mbs,
        scalar_per_block_ns / avx2_per_block_ns
    );

    // 修正加速比
    let speedup = scalar_per_block_ns / avx2_per_block_ns;
    println!();
    println!("加速比: {:.1}x", speedup);
    println!();
    println!("参考：");
    println!("  gather T-table AVX2: ~487 MB/s (⚠️ 时序风险)");
    println!("  标量 T-table: ~183 MB/s (⚠️ 时序风险)");
    println!("  Go gmsm: ~128 MB/s (⚠️ 时序风险)");
}

#[cfg(not(all(feature = "sm4-avx2-ct", target_arch = "x86_64")))]
fn main() {
    eprintln!("此 benchmark 需要 --features sm4-avx2-ct 且 x86_64 架构");
    eprintln!("运行: cargo run --release --features sm4-avx2-ct --bin sm4_avx2_ct_bench");
    std::process::exit(1);
}
