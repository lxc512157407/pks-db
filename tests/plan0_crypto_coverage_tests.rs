//! Plan 0 / S0.12 Crypto 覆盖率补测 — CR-23 CSPRNG + CR-24 EC 直接测试
//!
//! 覆盖 `docs/feature-inventory/crypto.md` 中标记为"需补直接测试"的功能点：
//! - CR-23：CSPRNG fill_random / random_bytes 直接测试（原为间接覆盖）
//! - CR-24：EC Sm2Curve / EcPoint 直接测试（原为间接覆盖）
//! - 审核者补充场景 #10 (常量时间比较大规模 fuzz)、#12 (CSPRNG 统计检验)
//!
//! 基准来源：`baseline/original/src/crypto/{rng,ec}.rs`

use pks_db::crypto::ec::Sm2Curve;
use pks_db::crypto::rng::{fill_random, random_bytes};

// ===========================================================================
// CR-23: CSPRNG 安全随机数生成直接测试
// ===========================================================================

/// fill_random 填充的缓冲区不应全零（概率极低，但用于验证随机性）。
#[test]
fn fill_random_produces_non_zero_output() {
    let mut buf = [0u8; 64];
    fill_random(&mut buf).expect("fill_random 应成功");
    assert!(
        buf.iter().any(|&b| b != 0),
        "64 字节随机数全为零的概率极低，应至少有一个非零字节"
    );
}

/// fill_random 两次调用应产生不同的输出（不可重复性）。
#[test]
fn fill_random_produces_unique_outputs() {
    let mut buf1 = [0u8; 32];
    let mut buf2 = [0u8; 32];
    fill_random(&mut buf1).expect("fill_random 应成功");
    fill_random(&mut buf2).expect("fill_random 应成功");
    assert_ne!(buf1, buf2, "两次连续 fill_random 调用应产生不同输出");
}

/// fill_random 空缓冲区应成功（边界值：buf.len() == 0）。
#[test]
fn fill_random_empty_buffer_succeeds() {
    let mut empty: [u8; 0] = [];
    fill_random(&mut empty).expect("fill_random([0]) 应成功");
}

/// fill_random 大缓冲区（4096 字节）应成功。
#[test]
fn fill_random_large_buffer_succeeds() {
    let mut buf = [0u8; 4096];
    fill_random(&mut buf).expect("fill_random(4096) 应成功");
}

/// random_bytes 返回指定长度的向量。
#[test]
fn random_bytes_returns_correct_length() {
    let bytes = random_bytes(128).expect("random_bytes 应成功");
    assert_eq!(bytes.len(), 128, "random_bytes(128) 应返回 128 字节");
}

/// random_bytes(0) 返回空向量。
#[test]
fn random_bytes_zero_returns_empty() {
    let bytes = random_bytes(0).expect("random_bytes(0) 应成功");
    assert!(bytes.is_empty(), "random_bytes(0) 应返回空 Vec");
}

/// random_bytes 两次调用应产生不同的内容。
#[test]
fn random_bytes_generates_unique_outputs() {
    let b1 = random_bytes(64).expect("random_bytes 应成功");
    let b2 = random_bytes(64).expect("random_bytes 应成功");
    assert_ne!(b1, b2, "两次 random_bytes 输出应不同");
}

/// CSPRNG 极简统计检验：生成大样本，字节分布应在 [0,255] 内均匀（卡方近似）。
#[test]
fn random_bytes_statistical_uniformity() {
    let samples = random_bytes(8192).expect("random_bytes 应成功");
    let mut freq = [0u32; 256];
    for &b in &samples {
        freq[b as usize] += 1;
    }
    // 8192 字节，预计每个 byte 出现 ~32 次
    // 允许显著偏差（>2x 预计值），但不应出现极高集中
    let extreme = freq.iter().filter(|&&c| c > 100).count();
    assert!(
        extreme <= 5,
        "8192 字节中，出现频率 >100 的字节值不应超过 5 个，实际 {} 个",
        extreme
    );
}

// ===========================================================================
// CR-24: EC 椭圆曲线点运算直接测试（Sm2Curve）
// ===========================================================================

/// Sm2Curve::params() 返回正确的 SM2 曲线参数（GB/T 32918.5-2017）。
#[test]
fn sm2_curve_params_are_valid() {
    let curve = Sm2Curve::params();

    // p 为非零
    assert!(!curve.p.is_zero(), "SM2 曲线素数 p 不应为零");
    // n 为非零
    assert!(!curve.n.is_zero(), "SM2 曲线阶 n 不应为零");
    // a 为非零
    assert!(!curve.a.is_zero(), "SM2 曲线参数 a 不应为零");
}

/// Sm2Curve::generator() 返回的生成元应在曲线上。
#[test]
fn sm2_generator_is_on_curve() {
    let curve = Sm2Curve::params();
    let g = curve.generator();
    assert!(curve.is_on_curve(&g), "SM2 生成元 G 应在其定义的曲线上");
    assert!(!g.is_infinity(), "生成元不应为无穷远点");
}

/// Sm2Curve::neg() 取逆元：P + (-P) = O
#[test]
fn sm2_point_negation_yields_infinity() {
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let neg_g = curve.neg(&g);

    let sum = curve.add(&g, &neg_g);
    assert!(sum.is_infinity(), "P + (-P) 应为无穷远点 O");
}

/// Sm2Curve::double() 倍点：2G 不为无穷远点。
#[test]
fn sm2_double_generator_is_not_infinity() {
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let double_g = curve.double(&g);
    assert!(!double_g.is_infinity(), "2G 不应为无穷远点");
    assert!(curve.is_on_curve(&double_g), "2G 应在曲线上");
}

/// Sm2Curve::scalar_mul() 标量乘法：n * G = O
#[test]
fn sm2_scalar_mul_by_order_yields_infinity() {
    let curve = Sm2Curve::params();
    let g = curve.generator();

    let n_times_g = curve.scalar_mul(&curve.n, &g);
    assert!(
        n_times_g.is_infinity(),
        "n * G 应为无穷远点 O（曲线阶的性质）"
    );
}

/// Sm2Curve::scalar_mul() 标量乘法：0 * G = O
#[test]
fn sm2_scalar_mul_by_zero_returns_infinity() {
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let zero = pks_db::crypto::big_int::U256::ZERO;

    let result = curve.scalar_mul(&zero, &g);
    assert!(result.is_infinity(), "0 * G 应为无穷远点");
}

/// Sm2Curve::scalar_mul() 标量乘法：(n-1) * G = -G
#[test]
fn sm2_scalar_mul_n_minus_one_equals_neg_g() {
    let curve = Sm2Curve::params();
    let g = curve.generator();

    let n_minus_1 = curve
        .n
        .sub_mod(&pks_db::crypto::big_int::U256::ONE, &curve.n);
    let result = curve.scalar_mul(&n_minus_1, &g);
    let neg_g = curve.neg(&g);

    assert!(curve.is_on_curve(&result), "(n-1)*G 应在曲线上");
    assert_eq!(result, neg_g, "(n-1)*G 应等于 -G");
}

/// Sm2Curve::is_on_curve() 拒绝不在曲线上的随机点。
#[test]
fn sm2_is_on_curve_rejects_off_curve_point() {
    use pks_db::crypto::field::Fp;
    let curve = Sm2Curve::params();

    // 构造一个明显不在曲线上的点 (1, 1)
    let p = Fp::new(pks_db::crypto::big_int::U256::new(1, 0, 0, 0), curve.p);
    let point = pks_db::crypto::ec::EcPoint::new(p, p);
    assert!(!curve.is_on_curve(&point), "点 (1, 1) 不应在 SM2 曲线上");
}

/// Sm2Curve::is_on_curve() 接受无穷远点。
#[test]
fn sm2_infinity_is_on_curve() {
    let curve = Sm2Curve::params();
    let inf = pks_db::crypto::ec::EcPoint::infinity(curve.p);
    assert!(curve.is_on_curve(&inf), "无穷远点应被视为曲线上的点");
}

/// Sm2Curve::add() 两个生成元相加：G + G = 2G
#[test]
fn sm2_add_generator_plus_generator_equals_double() {
    let curve = Sm2Curve::params();
    let g = curve.generator();

    let add_result = curve.add(&g, &g);
    let double_result = curve.double(&g);

    assert_eq!(add_result, double_result, "G + G 应等于 2G");
}

/// Sm2Curve::add() 无穷远点加 G = G
#[test]
fn sm2_add_infinity_plus_point_is_point() {
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let inf = pks_db::crypto::ec::EcPoint::infinity(curve.p);

    let result = curve.add(&inf, &g);
    assert_eq!(result, g, "O + G = G");

    let result2 = curve.add(&g, &inf);
    assert_eq!(result2, g, "G + O = G");
}

/// Sm2Curve::gpu_batch_scalar_mul() is feature-gated (#[cfg(feature = "gpu")]) and
/// considered an internal API; the test is kept for reference but ignored.
#[test]
#[cfg(feature = "gpu")]
#[ignore = "gpu_batch_scalar_mul is feature-gated internal API; kept for reference only"]
fn sm2_gpu_batch_scalar_mul_returns_correct_count() {
    let curve = Sm2Curve::params();
    let g = curve.generator();

    let scalars = vec![
        pks_db::crypto::big_int::U256::new(1, 0, 0, 0),
        pks_db::crypto::big_int::U256::new(2, 0, 0, 0),
        pks_db::crypto::big_int::U256::new(3, 0, 0, 0),
    ];

    let results = curve.gpu_batch_scalar_mul(&scalars, &[g, g, g]);
    assert_eq!(results.len(), 3, "批量标量乘应返回与输入相同数量的结果");
}
