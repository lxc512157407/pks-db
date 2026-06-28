//! SM2 Jacobian vs 仿射 fallback 性能对比（plan21 Phase C 验证）。
//!
//! 运行：cargo test --release --test bench_jacobian -- --nocapture --ignored

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm2Curve;
use pks_db::crypto::ec_ct::scalar_mul_fixed_g_8bit_ct;
use pks_db::crypto::ec_ct::scalar_mul_fixed_g_8bit_ct_linear;
use pks_db::crypto::ec_ct::scalar_mul_jacobian_ct;
use pks_db::crypto::ec_jacobian::{
    scalar_mul_fixed_g, scalar_mul_fixed_g_ct, scalar_mul_jacobian, scalar_mul_shamir,
};
use pks_db::crypto::ec_rcb::scalar_mul_rcb;
use pks_db::crypto::hedged_nonce::generate_hedged_nonce;
use pks_db::crypto::safegcd::safegcd_modinv;
use pks_db::crypto::sm2::{Sm2KeyPair, Sm2Signature};
use std::time::Instant;

/// 典型 256 位标量（模拟签名/验签场景的真实输入）。
fn typical_scalar() -> U256 {
    U256::new(
        0x4839_B531_6D8C_E8BF,
        0xAFFE4A4F_1B15E5F0,
        0x1234ABCD_EF012345,
        0x67890ABC_DEF01234,
    )
}

#[test]
#[ignore]
fn bench_jacobian_vs_affine() {
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let k = typical_scalar();
    let iterations = 200u64;

    // 仿射 fallback（当前生产路径：256 次循环每次 inv）
    let start = Instant::now();
    for _ in 0..iterations {
        let _ = scalar_mul_rcb(&k, &g, curve.p, curve.b);
    }
    let affine_us = start.elapsed().as_micros() / iterations as u128;

    // Jacobian（新实现：循环内 0 次 inv，仅末尾 1 次）
    let start = Instant::now();
    for _ in 0..iterations {
        let _ = scalar_mul_jacobian(&k, &g, curve.p);
    }
    let jacobian_us = start.elapsed().as_micros() / iterations as u128;

    let speedup = affine_us as f64 / jacobian_us as f64;

    println!("\n========================================");
    println!("SM2 标量乘法对比 ({} 次迭代)", iterations);
    println!("========================================");
    println!("仿射 fallback: 平均 {} μs/op", affine_us);
    println!("Jacobian:      平均 {} μs/op", jacobian_us);
    println!("加速比:        {:.2}x", speedup);
    println!("========================================\n");

    // 安全检查：两种实现结果必须一致
    let r1 = scalar_mul_rcb(&k, &g, curve.p, curve.b);
    let r2 = scalar_mul_jacobian(&k, &g, curve.p);
    assert_eq!(r1, r2, "两种实现结果必须一致");
    println!("结果一致性验证通过");
}

/// R3 验证：固定基 G 4-bit 窗口表 vs Jacobian 朴素 binary vs 仿射 fallback。
#[test]
#[ignore]
fn bench_fixed_g_vs_jacobian() {
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let k = typical_scalar();
    let iterations = 200u64;

    // 仿射 fallback
    let start = Instant::now();
    for _ in 0..iterations {
        let _ = scalar_mul_rcb(&k, &g, curve.p, curve.b);
    }
    let affine_us = start.elapsed().as_micros() / iterations as u128;

    // Jacobian 朴素 binary
    let start = Instant::now();
    for _ in 0..iterations {
        let _ = scalar_mul_jacobian(&k, &g, curve.p);
    }
    let jacobian_us = start.elapsed().as_micros() / iterations as u128;

    // 固定基 G 4-bit 窗口表
    let start = Instant::now();
    for _ in 0..iterations {
        let _ = scalar_mul_fixed_g(&k);
    }
    let fixed_g_us = start.elapsed().as_micros() / iterations as u128;

    println!("\n========================================");
    println!("R3 固定基 G 对比 ({} 次迭代)", iterations);
    println!("========================================");
    println!("仿射 fallback:        {} μs/op", affine_us);
    println!("Jacobian 朴素 binary: {} μs/op", jacobian_us);
    println!("固定基 G 4-bit 窗口:  {} μs/op", fixed_g_us);
    println!(
        "固定基 vs 仿射:       {:.2}x",
        affine_us as f64 / fixed_g_us as f64
    );
    println!(
        "固定基 vs Jacobian:   {:.2}x",
        jacobian_us as f64 / fixed_g_us as f64
    );
    println!("========================================\n");

    // 正确性：三种实现结果必须一致
    let r_affine = scalar_mul_rcb(&k, &g, curve.p, curve.b);
    let r_jacobian = scalar_mul_jacobian(&k, &g, curve.p);
    let r_fixed = scalar_mul_fixed_g(&k);
    assert_eq!(r_affine, r_jacobian, "仿射 vs Jacobian 不一致");
    assert_eq!(r_jacobian, r_fixed, "Jacobian vs 固定基 G 不一致");
    println!("R3 三路结果一致性验证通过");
}

/// 验签路径对比：分开算 sG+tP+add vs Shamir's trick 一次完成。
#[test]
#[ignore]
fn bench_shamir_vs_separate() {
    let curve = Sm2Curve::params();
    let g = curve.generator();
    // 用 d*G 模拟一个公钥 P（测试性能，不测密码学正确性）
    let d = typical_scalar();
    let p = scalar_mul_rcb(&d, &g, curve.p, curve.b);
    let s = typical_scalar();
    let t = typical_scalar();
    let iterations = 200u64;

    // 分开算：sG(固定基) + tP(Jacobian) + 点加
    let start = Instant::now();
    for _ in 0..iterations {
        let sg = scalar_mul_fixed_g(&s);
        let tp = scalar_mul_jacobian(&t, &p, curve.p);
        let _ = curve.add(&sg, &tp);
    }
    let separate_us = start.elapsed().as_micros() / iterations as u128;

    // Shamir's trick：一次完成 sG+tP
    let start = Instant::now();
    for _ in 0..iterations {
        let _ = scalar_mul_shamir(&s, &t, &p);
    }
    let shamir_us = start.elapsed().as_micros() / iterations as u128;

    println!("\n========================================");
    println!("验签 sG+tP 对比 ({} 次迭代)", iterations);
    println!("========================================");
    println!("分开算 sG+tP+add: {} μs/op", separate_us);
    println!("Shamir's trick:   {} μs/op", shamir_us);
    println!(
        "Shamir 加速比:    {:.2}x",
        separate_us as f64 / shamir_us as f64
    );
    println!("========================================\n");

    // 正确性：两种方式结果必须一致
    let sg = scalar_mul_fixed_g(&s);
    let tp = scalar_mul_jacobian(&t, &p, curve.p);
    let separate = curve.add(&sg, &tp);
    let shamir = scalar_mul_shamir(&s, &t, &p);
    assert_eq!(separate, shamir, "分开算 vs Shamir 结果不一致");
    println!("Shamir 正确性验证通过");
}

/// R2 微基准：Solinas fast_reduce vs mod_reduce vs 2-CIOS roundtrip。
/// 精确对比三种约简方式的单次延迟（排除端到端噪声）。
#[test]
#[ignore]
fn bench_fp_reduce_methods() {
    use pks_db::crypto::big_int::U512;
    use pks_db::crypto::field::montgomery;
    use pks_db::crypto::field::sm2_fast_reduce;
    use std::hint::black_box;

    let p = U256::new(
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFF00000000,
        0xFFFFFFFFFFFFFFFF,
        0xFFFFFFFEFFFFFFFF,
    );
    // 典型乘积（两个 SM2 域元素的宽乘结果）
    let a = U256::new(
        0x4839_B531_6D8C_E8BF,
        0xAFFE4A4F_1B15E5F0,
        0x1234ABCD_EF012345,
        0x67890ABC_DEF01234,
    );
    let b = U256::new(
        0xDEAD_BEEF_CAFE_BABE,
        0xFEED_FACE_1234_5678,
        0x9ABC_DEF0_1357_9BDF,
        0x2468_ACE0_FDB9_7531,
    );
    let wide = black_box(a.mul_wide(&b));

    let iters = 5000u64;

    // 1) Solinas fast_reduce
    let start = Instant::now();
    for _ in 0..iters {
        let _ = black_box(sm2_fast_reduce(black_box(&wide)));
    }
    let solinas_ns = start.elapsed().as_nanos() / iters as u128;

    // 2) mod_reduce（256 次条件减法，v1 基线）
    let start = Instant::now();
    for _ in 0..iters {
        let _ = black_box(wide.mod_reduce(black_box(&p)));
    }
    let modreduce_ns = start.elapsed().as_nanos() / iters as u128;

    // 3) 2-CIOS roundtrip（v2 当前生产路径）
    let start = Instant::now();
    for _ in 0..iters {
        let lhs = montgomery::to_montgomery(black_box(&a), black_box(&p));
        let _ = black_box(montgomery::montgomery_mul_cios(
            black_box(&lhs),
            black_box(&b),
            black_box(&p),
        ));
    }
    let cios_ns = start.elapsed().as_nanos() / iters as u128;

    println!("\n========================================");
    println!("Fp 约简微基准 ({} 次迭代)", iters);
    println!("========================================");
    println!("Solinas fast_reduce: {} ns/op", solinas_ns);
    println!("mod_reduce (v1):     {} ns/op", modreduce_ns);
    println!("2-CIOS roundtrip:    {} ns/op", cios_ns);
    println!("----------------------------------------");
    println!(
        "Solinas/mod_reduce:  {:.2}x",
        modreduce_ns as f64 / solinas_ns as f64
    );
    println!(
        "Solinas/2-CIOS:      {:.2}x",
        cios_ns as f64 / solinas_ns as f64
    );
    println!("========================================\n");

    // 正确性：三者结果必须一致
    let r_solinas = sm2_fast_reduce(&wide);
    let r_modreduce = wide.mod_reduce(&p);
    let lhs = montgomery::to_montgomery(&a, &p);
    let r_cios = montgomery::montgomery_mul_cios(&lhs, &b, &p);
    assert_eq!(r_solinas, r_modreduce, "Solinas vs mod_reduce 不一致");
    assert_eq!(r_solinas, r_cios, "Solinas vs 2-CIOS 不一致");
    println!("三路结果一致性验证通过");
}

/// R4 验证：常量时间 Montgomery ladder（签名路径）vs 非常量时间 Jacobian vs 仿射 fallback。
///
/// 量化 R4 收益：签名路径从仿射 scalar_mul_rcb（256 次模逆）
/// 换为 Montgomery ladder（循环内 0 次模逆，仅末尾 1 次）。
#[test]
#[ignore]
fn bench_ct_ladder_vs_others() {
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let k = typical_scalar();
    let iterations = 200u64;

    // 仿射 fallback（R4 前的签名路径：256 次循环每次 inv）
    let start = Instant::now();
    for _ in 0..iterations {
        let _ = scalar_mul_rcb(&k, &g, curve.p, curve.b);
    }
    let affine_us = start.elapsed().as_micros() / iterations as u128;

    // 非常量时间 Jacobian（double-and-add，公开标量路径）
    let start = Instant::now();
    for _ in 0..iterations {
        let _ = scalar_mul_jacobian(&k, &g, curve.p);
    }
    let jacobian_us = start.elapsed().as_micros() / iterations as u128;

    // 常量时间 Montgomery ladder（R4 签名路径：每轮恒 add+double）
    let start = Instant::now();
    for _ in 0..iterations {
        let _ = scalar_mul_jacobian_ct(&k, &g, curve.p);
    }
    let ct_us = start.elapsed().as_micros() / iterations as u128;

    println!("\n========================================");
    println!("R4 常量时间 ladder 对比 ({} 次迭代)", iterations);
    println!("========================================");
    println!("仿射 fallback:        {} μs/op", affine_us);
    println!("Jacobian 非常量时间:  {} μs/op", jacobian_us);
    println!("Montgomery ladder CT: {} μs/op", ct_us);
    println!(
        "CT vs 仿射 加速比:    {:.2}x",
        affine_us as f64 / ct_us as f64
    );
    println!(
        "CT vs 非CT 开销:      {:.2}x",
        ct_us as f64 / jacobian_us as f64
    );
    println!("========================================\n");

    // 正确性：三者结果必须一致
    let r_affine = scalar_mul_rcb(&k, &g, curve.p, curve.b);
    let r_jacobian = scalar_mul_jacobian(&k, &g, curve.p);
    let r_ct = scalar_mul_jacobian_ct(&k, &g, curve.p);
    assert_eq!(r_affine, r_jacobian, "仿射 vs Jacobian 不一致");
    assert_eq!(r_jacobian, r_ct, "Jacobian vs CT ladder 不一致");
    println!("R4 三路结果一致性验证通过");
}

/// 算法层 CT comb 表 vs Montgomery ladder 对比（plan21 §6½ 算法层）。
///
/// 验证常量时间预计算表（scalar_mul_fixed_g_ct）相对 Montgomery ladder
/// （scalar_mul_jacobian_ct）的加速比，以及与非CT版（scalar_mul_fixed_g）
/// 的开销对比。同时验证三路结果一致。
#[test]
#[ignore]
fn bench_ct_comb_vs_ladder() {
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let k = typical_scalar();
    let iterations = 200u64;

    // 路径 1：Montgomery ladder（R4，无预计算）
    let start = Instant::now();
    for _ in 0..iterations {
        let _ = scalar_mul_jacobian_ct(&k, &g, curve.p);
    }
    let ladder_us = start.elapsed().as_micros() / iterations as u128;

    // 路径 2：CT comb 表（算法层，4-bit 窗口 + ct_select）
    let start = Instant::now();
    for _ in 0..iterations {
        let _ = scalar_mul_fixed_g_ct(&k);
    }
    let ct_comb_us = start.elapsed().as_micros() / iterations as u128;

    // 路径 3：非CT comb 表（对照，非常量时间，仅公开标量可用）
    let start = Instant::now();
    for _ in 0..iterations {
        let _ = scalar_mul_fixed_g(&k);
    }
    let nonct_comb_us = start.elapsed().as_micros() / iterations as u128;

    let speedup_vs_ladder = ladder_us as f64 / ct_comb_us as f64;
    let overhead_vs_nonct = ct_comb_us as f64 / nonct_comb_us as f64;

    println!("\n========================================");
    println!("CT comb 表 vs ladder ({} 次迭代)", iterations);
    println!("========================================");
    println!("Montgomery ladder (CT):   {} μs/op", ladder_us);
    println!("CT comb 表 (4-bit+ct_sel): {} μs/op", ct_comb_us);
    println!("非CT comb 表 (对照):      {} μs/op", nonct_comb_us);
    println!("----------------------------------------");
    println!("CT comb vs ladder 加速比: {:.2}x", speedup_vs_ladder);
    println!(
        "CT vs 非CT 开销:          {:.2}x (安全代价)",
        overhead_vs_nonct
    );
    println!("========================================\n");

    // 正确性：三路结果必须一致
    let r_ladder = scalar_mul_jacobian_ct(&k, &g, curve.p);
    let r_ct_comb = scalar_mul_fixed_g_ct(&k);
    let r_nonct = scalar_mul_fixed_g(&k);
    assert_eq!(r_ladder, r_ct_comb, "ladder vs CT comb 不一致");
    assert_eq!(r_ct_comb, r_nonct, "CT comb vs 非CT comb 不一致");
    println!("算法层三路结果一致性验证通过");
}

/// R4 端到端收益：完整 SM2 签名/验签 API 延迟（plan21 §6½ R4-6）。
///
/// 量化 R4（常量时间 ladder 接入 sign.rs）对完整签名路径的收益。
/// Baseline（R4 前，仿射 scalar_mul_rcb）：签名 ~2.775ms。
/// 预期 R4 后：签名降到 sub-ms 级。同时测验签做对照（验签走 Shamir，不受 R4 影响）。
#[test]
#[ignore]
fn bench_sm2_sign_end_to_end() {
    let keypair = Sm2KeyPair::generate().expect("生成密钥对失败");
    let message = b"pks-db R4 end-to-end sign benchmark payload";

    let iterations = 100u64;

    // 签名端到端延迟（含 hedged nonce + SM3 + kG + r/s 计算，单轮+重抽）
    let start = Instant::now();
    let mut last_sig = None;
    for _ in 0..iterations {
        let sig = Sm2Signature::sign(&keypair, message).expect("签名失败");
        last_sig = Some(sig);
    }
    let sign_us = start.elapsed().as_micros() / iterations as u128;

    // 验签端到端延迟（对照，走 Shamir's trick，不受 R4 影响）
    let sig = last_sig.expect("至少完成一次签名");
    let start = Instant::now();
    for _ in 0..iterations {
        assert!(
            Sm2Signature::verify(&keypair.public_key, message, &sig),
            "验签失败"
        );
    }
    let verify_us = start.elapsed().as_micros() / iterations as u128;

    println!("\n========================================");
    println!("R4 端到端 SM2 签名/验签 ({} 次迭代)", iterations);
    println!("========================================");
    println!(
        "签名 sign:    {} μs/op ({} ms)",
        sign_us,
        sign_us as f64 / 1000.0
    );
    println!(
        "验签 verify:  {} μs/op ({} ms)",
        verify_us,
        verify_us as f64 / 1000.0
    );
    println!("签名/验签比:  {:.2}x", sign_us as f64 / verify_us as f64);
    println!(
        "vs R4 前 baseline (2775 μs): 加速 {:.2}x",
        2775.0 / sign_us as f64
    );
    println!("========================================\n");

    // 正确性：最后一次签名必须能通过验签
    assert!(
        Sm2Signature::verify(&keypair.public_key, message, &sig),
        "R4 签名路径结果应通过验签"
    );
    println!("R4 端到端签名正确性验证通过");
}

/// 签名路径阶段分解 v2（严谨验证版，plan21 §6½）。
///
/// v1 测出 hedged≈0μs、scalar_mul_ct≈163μs、inv≈1μs，估算签名 ~328μs，
/// 但实测签名 1899μs，差 1571μs 未解释。v2 修正验证方法：
///
/// 1. 直接测 mul_mod 模 n（compute_r_s 内的瓶颈候选）
/// 2. 直接测 hedged nonce（1000 次迭代提高精度，排除整数除法四舍五入）
/// 3. **关键对照**：sign_deterministic（单轮无 hedged）vs sign（单轮+hedged）
///    - det = compute_za + compute_e + compute_r_s
///    - sign = compute_za + compute_e + hedged + compute_r_s
///    - sign - det = hedged（可反推 hedged nonce 真实耗时）
/// 4. 对账：分解之和必须接近整体
#[test]
#[ignore]
fn bench_sm2_sign_stage_breakdown() {
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let keypair = Sm2KeyPair::generate().expect("生成密钥对失败");
    let message = b"stage breakdown v2 payload";
    let d = &keypair.private_key;
    let id = b"1234567812345678";
    let k_fixed = typical_scalar();
    let iterations = 200u64;

    // ---- 1. mul_mod 模 n vs 模 p（验证 mul_mod 是否瓶颈） ----
    let a = typical_scalar();
    let b_scalar = typical_scalar();
    let start = Instant::now();
    for _ in 0..iterations {
        let _ = a.mul_mod(&b_scalar, &curve.n);
    }
    let mul_mod_n_us = start.elapsed().as_micros() / iterations as u128;

    let start = Instant::now();
    for _ in 0..iterations {
        let _ = a.mul_mod(&b_scalar, &curve.p);
    }
    let mul_mod_p_us = start.elapsed().as_micros() / iterations as u128;

    // ---- 2. hedged nonce（1000 次迭代，提高精度） ----
    let hedged_iter = 1000u64;
    let start = Instant::now();
    for _ in 0..hedged_iter {
        let _ = generate_hedged_nonce(d, message);
    }
    let hedged_us = start.elapsed().as_nanos() / hedged_iter as u128;

    // ---- 3. 关键对照：sign_deterministic vs sign ----
    let start = Instant::now();
    for _ in 0..iterations {
        let _ = Sm2Signature::sign_deterministic(&keypair, message, &k_fixed, id);
    }
    let det_us = start.elapsed().as_micros() / iterations as u128;

    let start = Instant::now();
    for _ in 0..iterations {
        let _ = Sm2Signature::sign(&keypair, message);
    }
    let sign_us = start.elapsed().as_micros() / iterations as u128;

    // ---- 4. scalar_mul_ct（对照，已知值） ----
    let start = Instant::now();
    for _ in 0..iterations {
        let _ = curve.scalar_mul_ct(&k_fixed, &g);
    }
    let kG_us = start.elapsed().as_micros() / iterations as u128;

    // ---- 4b. 关键验证：U256::inv_mod（Fermat）vs safegcd_modinv ----
    let one_plus_d = U256::ONE.add_mod(d, &curve.n);
    let start = Instant::now();
    for _ in 0..iterations {
        let _ = one_plus_d.inv_mod(&curve.n); // U256::inv_mod = Fermat pow_mod
    }
    let inv_fermat_us = start.elapsed().as_micros() / iterations as u128;

    let start = Instant::now();
    for _ in 0..iterations {
        let _ = safegcd_modinv(&one_plus_d, &curve.n);
    }
    let inv_safegcd_us = start.elapsed().as_micros() / iterations as u128;

    // ---- 对账分析 ----
    // det = compute_za + compute_e + compute_r_s
    // sign = compute_za + compute_e + 2×(hedged + compute_r_s)
    // sign - det = 2×hedged + compute_r_s
    // → compute_r_s ≈ sign - det - 2×hedged
    let hedged_us_f = hedged_us as f64 / 1000.0; // ns→μs
    let compute_r_s_estimated = sign_us as f64 - det_us as f64 - 2.0 * hedged_us_f;
    let fixed_overhead = det_us as f64 - compute_r_s_estimated; // compute_za + compute_e

    println!("\n========================================");
    println!("SM2 签名阶段分解 v2 ({} 次迭代)", iterations);
    println!("========================================");
    println!("[基础运算]");
    println!("  mul_mod 模 n:    {} μs/op", mul_mod_n_us);
    println!("  mul_mod 模 p:    {} μs/op (对照)", mul_mod_p_us);
    println!(
        "  hedged nonce:    {} ns/op ({:.3} μs)",
        hedged_us, hedged_us_f
    );
    println!("  scalar_mul_ct:   {} μs/op", kG_us);
    println!("  inv_mod Fermat:  {} μs/op ← 嫌疑瓶颈", inv_fermat_us);
    println!("  inv_mod safegcd: {} μs/op ← 对照", inv_safegcd_us);
    println!("[签名路径]");
    println!("  sign_deterministic (单轮): {} μs/op", det_us);
    println!("  sign (完整两轮 hedged):    {} μs/op", sign_us);
    println!("[对账反推]");
    println!(
        "  sign - det = {} μs (= 2×hedged + compute_r_s)",
        sign_us as i64 - det_us as i64
    );
    println!("  → compute_r_s ≈ {:.0} μs", compute_r_s_estimated);
    println!("  → 固定开销(za+e SM3) ≈ {:.0} μs", fixed_overhead);
    println!(
        "  → compute_r_s 构成：scalar_mul({}) + inv(1) + 2×mul_mod({}) + add/sub ≈ {} μs",
        kG_us,
        mul_mod_n_us,
        kG_us as i64 + 1 + 2 * mul_mod_n_us as i64
    );
    println!(
        "  → 实测 compute_r_s vs 理论 compute_r_s 差距: {:.0} μs",
        compute_r_s_estimated - (kG_us as f64 + 1.0 + 2.0 * mul_mod_n_us as f64)
    );
    println!("========================================\n");

    assert!(sign_us > det_us, "完整签名应比单轮慢");
    assert!(hedged_us > 0, "hedged nonce 耗时应 > 0");
}

/// kG 4-bit vs 8-bit CT comb 表直接对比（plan21 §6½ R7 诊断）。
///
/// 端到端签名 8-bit(89μs) 反而比 4-bit(87μs) 慢 2μs。
/// 本 bench 隔离 kG 部分，验证假设：ct_select_8bit 的 256 次 XOR 迭代
/// 开销 > 省下的 32 次点加收益。
#[test]
#[ignore]
fn bench_kg_4bit_vs_8bit() {
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let k = typical_scalar();
    let iterations = 1000u64;

    // warmup：触发所有 LazyLock 表初始化（4-bit 表 + 8-bit 表 256 项），
    // 避免 cold-start 拉高首次迭代耗时（首次初始化 ~5-10ms）。
    for _ in 0..10 {
        let _ = curve.scalar_mul_g_ct(&k);
        let _ = scalar_mul_fixed_g_8bit_ct(&k);
        let _ = scalar_mul_fixed_g_8bit_ct_linear(&k);
        let _ = curve.scalar_mul_ct(&k, &g);
    }

    // 4-bit CT comb（当前 sign.rs 用的，通过 scalar_mul_g_ct）
    let start = Instant::now();
    for _ in 0..iterations {
        let _ = curve.scalar_mul_g_ct(&k);
    }
    let kg_4bit_us = start.elapsed().as_micros() / iterations as u128;

    // 8-bit CT comb 二分树（R7 主实现）
    let start = Instant::now();
    for _ in 0..iterations {
        let _ = scalar_mul_fixed_g_8bit_ct(&k);
    }
    let kg_8bit_btree_us = start.elapsed().as_micros() / iterations as u128;

    // 8-bit CT comb 线性（R7 诊断对比）
    let start = Instant::now();
    for _ in 0..iterations {
        let _ = scalar_mul_fixed_g_8bit_ct_linear(&k);
    }
    let kg_8bit_linear_us = start.elapsed().as_micros() / iterations as u128;

    // 对照：Montgomery ladder（非固定基 CT，无预计算表）
    let start = Instant::now();
    for _ in 0..iterations {
        let _ = curve.scalar_mul_ct(&k, &g);
    }
    let kg_ladder_us = start.elapsed().as_micros() / iterations as u128;

    // 正确性验证：四种方法结果必须一致
    let r_4bit = curve.scalar_mul_g_ct(&k);
    let r_8bit = scalar_mul_fixed_g_8bit_ct(&k);
    let r_8bit_lin = scalar_mul_fixed_g_8bit_ct_linear(&k);
    assert_eq!(
        r_4bit.x.v, r_8bit.x.v,
        "4-bit 和 8-bit(二分树) kG 结果必须一致（x 坐标）"
    );
    assert_eq!(
        r_4bit.x.v, r_8bit_lin.x.v,
        "4-bit 和 8-bit(线性) kG 结果必须一致（x 坐标）"
    );

    println!("\n========================================");
    println!("kG CT 方案对比 ({} 次迭代)", iterations);
    println!("========================================");
    println!("4-bit CT comb:         {} μs/op", kg_4bit_us);
    println!("8-bit CT comb 二分树:  {} μs/op", kg_8bit_btree_us);
    println!("8-bit CT comb 线性:    {} μs/op", kg_8bit_linear_us);
    println!("Montgomery ladder:     {} μs/op (对照)", kg_ladder_us);
    println!("----------------------------------------");
    let best_8bit = kg_8bit_btree_us.min(kg_8bit_linear_us);
    let best_name = if kg_8bit_btree_us <= kg_8bit_linear_us {
        "二分树"
    } else {
        "线性"
    };
    println!(
        "最佳 8-bit({}) vs 4-bit: {:.2}x ({})",
        best_name,
        kg_4bit_us as f64 / best_8bit as f64,
        if best_8bit < kg_4bit_us {
            "8-bit 更快 ✓"
        } else {
            "4-bit 更快或持平 ✗"
        }
    );
    println!("========================================\n");
}

/// SM2 modmul/modsqr 单次耗时微基准（plan21 §6½ asm 层诊断）。
///
/// 目的：确定单次 modmul 耗时，对比理论极限。
/// - 当前实现：mul_wide 用 u128 算术（编译器可能生成 MUL 但不一定用 MULX）
/// - 理论极限：4-limb CIOS ≈ 7ns（Zen 5 @ 4.3GHz）
/// - OpenSSL asm：~10-15ns
#[test]
#[ignore]
fn bench_sm2_modmul_micro() {
    use pks_db::crypto::ec::Sm2Curve;
    use pks_db::crypto::field::Fp;

    let curve = Sm2Curve::params();
    let p = curve.p;
    let g = curve.generator();
    let a = g.x; // 曲线上的合法点坐标
    let b = g.y;

    // warmup
    for _ in 0..1000 {
        let _ = a.mul(&b);
        let _ = a.sqr();
    }

    let iterations = 100_000u64;

    // modmul（纳秒精度：as_nanos / iterations）
    let start = Instant::now();
    let mut acc = a;
    for _ in 0..iterations {
        acc = acc.mul(&b);
    }
    let mul_ns = start.elapsed().as_nanos() / iterations as u128;
    std::hint::black_box(&acc);

    // modsqr
    let start = Instant::now();
    let mut acc = a;
    for _ in 0..iterations {
        acc = acc.sqr();
    }
    let sqr_ns = start.elapsed().as_nanos() / iterations as u128;
    std::hint::black_box(&acc);

    // add（对照）
    let start = Instant::now();
    let mut acc = a;
    for _ in 0..iterations {
        acc = acc.add(&b);
    }
    let add_ns = start.elapsed().as_nanos() / iterations as u128;
    std::hint::black_box(&acc);

    println!("\n========================================");
    println!("SM2 单次域运算 ({} 次, Zen 5 @ 4.3GHz)", iterations);
    println!("========================================");
    println!("modmul: {} ns/op", mul_ns);
    println!("modsqr: {} ns/op", sqr_ns);
    println!("add   : {} ns/op", add_ns);
    println!("----------------------------------------");
    let theory_mul_ns = 7u128; // 4-limb CIOS Zen5 理论
    println!(
        "modmul vs 理论({}ns): {:.2}x 加速空间",
        theory_mul_ns,
        mul_ns as f64 / theory_mul_ns as f64
    );
    println!("========================================\n");
}

/// mul_wide vs sqr_wide 隔离对比（不含 Solinas reduction）。
///
/// 目的：定位 modsqr 比 modmul 慢的根因。
/// - mul_wide: 16 次 64×64 乘（u128 累加）
/// - sqr_wide: 10 次 64×64 乘（u128 累加，利用对称性）
/// 理论上 sqr_wide 应快 37.5%。
#[test]
#[ignore]
fn bench_mul_wide_vs_sqr_wide() {
    use pks_db::crypto::big_int::U256;

    let a = U256::new(
        0xDEADBEEFCAFEBABE,
        0x1234567890ABCDEF,
        0xFEDCBA0987654321,
        0x0123456789ABCDEF,
    );

    // warmup
    for _ in 0..1000 {
        let _ = a.mul_wide(&a);
        let _ = a.sqr_wide();
    }

    let iterations = 200_000u64;

    let start = Instant::now();
    let mut acc = a;
    for _ in 0..iterations {
        let w = a.mul_wide(&a);
        acc = U256::new(w.words[0], w.words[1], w.words[2], w.words[3]);
    }
    let mul_ns = start.elapsed().as_nanos() / iterations as u128;
    std::hint::black_box(&acc);

    let start = Instant::now();
    let mut acc = a;
    for _ in 0..iterations {
        let w = a.sqr_wide();
        acc = U256::new(w.words[0], w.words[1], w.words[2], w.words[3]);
    }
    let sqr_ns = start.elapsed().as_nanos() / iterations as u128;
    std::hint::black_box(&acc);

    println!("\n========================================");
    println!("mul_wide vs sqr_wide ({} 次)", iterations);
    println!("========================================");
    println!("mul_wide: {} ns/op (16 次 64×64)", mul_ns);
    println!("sqr_wide: {} ns/op (10 次 64×64)", sqr_ns);
    println!("----------------------------------------");
    println!(
        "sqr/mul 比: {:.2}（理论应 < 0.63）",
        sqr_ns as f64 / mul_ns as f64
    );
    println!("========================================\n");
}
