//! 计算 SM2 prime 的 Montgomery 预计算常量（R² mod p 和 n0'）。
//!
//! 运行：cargo run --release --example calc_sm2_mont
//!
//! 修正记录：原版用 to_montgomery(1) 当作 R²，但 to_mont(1)=R mod p（概念错误）。
//! 正确方法：R² mod p = (R mod p)·(R mod p) mod p，用 mul_mod 独立计算。

use pks_db::crypto::big_int::U256;
use pks_db::crypto::field::montgomery::{from_montgomery, montgomery_mul_cios, to_montgomery};

fn main() {
    // SM2 prime p（小端 word 序）
    let p = U256::new(
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFF00000000,
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFEFFFFFFFF,
    );

    // n0' = -p⁻¹ mod 2⁶⁴
    let x = p.words[0];
    let mut inv: u64 = 1;
    for _ in 0..6 {
        inv = inv.wrapping_mul(2u64.wrapping_sub(x.wrapping_mul(inv)));
    }
    let n0_inv = inv.wrapping_neg();
    println!("SM2_N0_INV = 0x{:016X}", n0_inv);

    // === 正确方法：R mod p = 2^256 - p，R² mod p = (R mod p)² mod p ===
    // 2^256 mod p：U256::ZERO.sub_mod256(p) 就是 -p mod 2^256 = 2^256 - p
    let r_mod_p = U256::ZERO.sub_mod256(&p);
    println!(
        "R mod p = U256::new(0x{:016X}, 0x{:016X}, 0x{:016X}, 0x{:016X})",
        r_mod_p.words[0], r_mod_p.words[1], r_mod_p.words[2], r_mod_p.words[3]
    );
    let r2_correct = r_mod_p.mul_mod(&r_mod_p, &p);
    println!(
        "R² mod p (正确，mul_mod) = U256::new(0x{:016X}, 0x{:016X}, 0x{:016X}, 0x{:016X})",
        r2_correct.words[0], r2_correct.words[1], r2_correct.words[2], r2_correct.words[3]
    );

    // === 对比 cios_core.rs 当前硬编码常量（怀疑是 R mod p 而非 R² mod p） ===
    let r2_hardcoded = U256::new(
        0x0000000000000001,
        0x00000000FFFFFFFF,
        0x0000000000000000,
        0x0000000100000000,
    );
    println!("hardcoded == R mod p  : {}", r2_hardcoded == r_mod_p);
    println!("hardcoded == R² mod p : {}", r2_hardcoded == r2_correct);

    // === 验证 roundtrip：用 mul_mod 算出的正确 R² 做参考 ===
    // 手动模拟 to_mont/from_mont，绕过 cios_core 的错误常量
    let a = U256::new(
        0x123456789ABCDEF0,
        0x1111222233334444,
        0x5555666677778888,
        0x9999AAAABBBBCCCC,
    );
    let b = U256::new(
        0xFEDCBA9876543210,
        0xDDDDCCCCBBBBAAAA,
        0x9999888877776666,
        0x5555444433332222,
    );

    // 用正确的 R² 手动做 Montgomery roundtrip
    let a_mont = montgomery_mul_cios(&a, &r2_correct, &p); // a·R
    let b_mont = montgomery_mul_cios(&b, &r2_correct, &p); // b·R
    let prod = montgomery_mul_cios(&a_mont, &b_mont, &p); // a·b·R
    let result_correct = from_montgomery(&prod, &p); // a·b

    let expected = a.mul_mod(&b, &p);
    println!(
        "\n用正确 R² roundtrip == mul_mod: {} (result=0x{:016X}.., expected=0x{:016X}..)",
        result_correct == expected,
        result_correct.words[0],
        expected.words[0]
    );

    // 用 cios_core 的 to_montgomery（可能用了错误常量）做对比
    let a_mont2 = to_montgomery(&a, &p);
    let b_mont2 = to_montgomery(&b, &p);
    let prod2 = montgomery_mul_cios(&a_mont2, &b_mont2, &p);
    let result_module = from_montgomery(&prod2, &p);
    println!(
        "用 cios_core to_mont roundtrip == mul_mod: {} (result=0x{:016X}..)",
        result_module == expected,
        result_module.words[0]
    );
}
