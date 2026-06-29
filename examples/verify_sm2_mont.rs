//! 验证 SM2 Montgomery roundtrip 与 mul_mod 在大量随机输入下一致。
//!
//! 运行：cargo run --release --example verify_sm2_mont

use pks_db::crypto::big_int::U256;
use pks_db::crypto::field::montgomery::{from_montgomery, montgomery_mul_cios, to_montgomery};

fn main() {
    // 从 ec.rs 的 from_bytes_be 构造 SM2 p，确保和生产线一致
    let p_hex = "FFFFFFFEFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFFF00000000FFFFFFFFFFFFFFFF";
    let p_bytes: Vec<u8> = (0..p_hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&p_hex[i..i + 2], 16).unwrap())
        .collect();
    let p_from_bytes = U256::from_bytes_be(&p_bytes).expect("p 无效");

    // 我硬编码的 SM2_P（在 fp.rs 和 cios_core.rs 中使用）
    let p_hardcoded = U256::new(
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFF00000000,
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFEFFFFFFFF,
    );

    println!(
        "p_from_bytes == p_hardcoded: {}",
        p_from_bytes == p_hardcoded
    );
    println!(
        "p_from_bytes.words = [0x{:016X}, 0x{:016X}, 0x{:016X}, 0x{:016X}]",
        p_from_bytes.words[0], p_from_bytes.words[1], p_from_bytes.words[2], p_from_bytes.words[3]
    );
    println!(
        "p_hardcoded.words  = [0x{:016X}, 0x{:016X}, 0x{:016X}, 0x{:016X}]",
        p_hardcoded.words[0], p_hardcoded.words[1], p_hardcoded.words[2], p_hardcoded.words[3]
    );

    // 大规模差分测试：10000 组随机输入
    let mut failures = 0;
    let mut rng_state: u64 = 0x1234567890ABCDEF;
    for i in 0..10000u64 {
        // 简单 LCG 生成随机值
        rng_state = rng_state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let a = U256::new(
            rng_state,
            rng_state.wrapping_mul(3),
            rng_state.wrapping_mul(5),
            rng_state % p_hardcoded.words[3],
        );
        rng_state = rng_state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let b = U256::new(
            rng_state,
            rng_state.wrapping_mul(7),
            rng_state.wrapping_mul(11),
            rng_state % p_hardcoded.words[3],
        );

        // Montgomery roundtrip
        let lhs = to_montgomery(&a, &p_hardcoded);
        let rhs = to_montgomery(&b, &p_hardcoded);
        let prod = montgomery_mul_cios(&lhs, &rhs, &p_hardcoded);
        let mont_result = from_montgomery(&prod, &p_hardcoded);

        // 参考：mul_mod
        let ref_result = a.mul_mod(&b, &p_hardcoded);

        if mont_result != ref_result {
            failures += 1;
            if failures <= 3 {
                println!(
                    "  失败 #{}: a=0x{:016X}{:016X}{:016X}{:016X}",
                    i, a.words[3], a.words[2], a.words[1], a.words[0]
                );
                println!(
                    "           mont=0x{:016X}{:016X}{:016X}{:016X}",
                    mont_result.words[3],
                    mont_result.words[2],
                    mont_result.words[1],
                    mont_result.words[0]
                );
                println!(
                    "           ref =0x{:016X}{:016X}{:016X}{:016X}",
                    ref_result.words[3],
                    ref_result.words[2],
                    ref_result.words[1],
                    ref_result.words[0]
                );
            }
        }
    }
    println!("\n10000 组差分测试：{} 失败", failures);
}
