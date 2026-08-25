#![cfg(feature = "crypto-gm")]
//! SM2 GPU kernel KAT 测试
//!
//! 验证 `batch_sm2_scalar_mul`（GPU/CPU 自动路由）与 CPU 参考实现
//! `curve.scalar_mul` 结果完全一致。修复 shader `mod_mul` 约简 bug 后的回归保障。
//!
//! 覆盖：标量 1/2/3/n-1/大随机数，基点 G 与任意点 P。

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::{EcPoint, Sm2Curve};
use pks_db::crypto::field::Fp;
use pks_db::crypto::sm2::Sm2KeyPair;
use pks_db::storage::gpu::batch_sm2_scalar_mul;

/// U256 -> [u32; 8]（little-endian，GPU shader 兼容格式）
fn to_arr(v: &U256) -> [u32; 8] {
    let mut a = [0u32; 8];
    let _ = v.to_u32_slice(&mut a);
    a
}

/// [u32; 8] -> U256
fn from_arr(a: &[u32]) -> U256 {
    U256::from_u32_slice(a).expect("u32 slice 转 U256 应成功")
}

/// 大端字节构造 U256
fn from_be_u32(x: u32) -> U256 {
    let mut b = [0u8; 32];
    b[28..32].copy_from_slice(&x.to_be_bytes());
    U256::from_bytes_be(&b).expect("大端构造应成功")
}

/// 比较批量 GPU 结果与 CPU 逐个参考值
fn assert_batch_matches_cpu(
    scalars: &[U256],
    base: &EcPoint,
    result_x: &[u32],
    result_y: &[u32],
    result_inf: &[u32],
    curve: &Sm2Curve,
) {
    let mut errs = Vec::new();
    for (i, s) in scalars.iter().enumerate() {
        let ref_p = curve.scalar_mul(s, base);
        let gpu_x = from_arr(&result_x[i * 8..i * 8 + 8]);
        let gpu_y = from_arr(&result_y[i * 8..i * 8 + 8]);
        let gpu_inf = result_inf[i];

        if gpu_inf != 0u32 {
            errs.push(format!("i={}: inf={}", i, gpu_inf));
        }
        if ref_p.x.v != gpu_x {
            errs.push(format!(
                "i={} s={}\n  cpu_x={}\n  gpu_x={}",
                i,
                s.to_hex(),
                ref_p.x.v.to_hex(),
                gpu_x.to_hex()
            ));
        }
        if ref_p.y.v != gpu_y {
            errs.push(format!(
                "i={} s={}\n  cpu_y={}\n  gpu_y={}",
                i,
                s.to_hex(),
                ref_p.y.v.to_hex(),
                gpu_y.to_hex()
            ));
        }
    }
    assert!(errs.is_empty(), "不匹配项:\n{}", errs.join("\n"));
}

/// GPU kernel：多个标量 × 基点 G，结果应与 CPU curve.scalar_mul 一致。
#[test]
fn gpu_kernel_smul_g_matches_cpu() {
    // Arrange
    let curve = Sm2Curve::params();
    let g_point = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));
    let scalars = vec![
        from_be_u32(15),         // s=0xF: table[15], 0 次 double — 隔离 table
        from_be_u32(0xFF),       // s=255: 8 double, 2 add — table[15]x2
        from_be_u32(0xFFFF),     // s=65535: 16 double, 4 add
        from_be_u32(0xFFFFFFFF), // s=~4亿: 32 double, 8 add
        U256::from_bytes_be(&{
            let mut b = [0u8; 32];
            b[16..32].copy_from_slice(&[0xFF; 16]);
            b
        })
        .expect(""),
        // s=2^128-1: 64 double, 16 add — 隔离 128-bit 阈值
        {
            // s=2^128: 128 double, 1 add — 纯 doubling 压力测试
            let mut b = [0u8; 32];
            b[15] = 1;
            U256::from_bytes_be(&b).expect("")
        },
        {
            // s=2^192: 192 double, 1 add
            let mut b = [0u8; 32];
            b[23] = 1;
            U256::from_bytes_be(&b).expect("")
        },
        {
            // s=2^252: 252 double, 1 add（nibble[63]=8→table[8]）
            let mut b = [0u8; 32];
            b[0] = 0x80;
            U256::from_bytes_be(&b).expect("")
        },
        U256::ONE,
        from_be_u32(2),
        from_be_u32(3),
        curve.n.sub_mod(&U256::ONE, &curve.n), // n - 1
        from_be_u32(0x12345),
        U256::from_bytes_be(&[0xAB; 32]).expect("大数构造"),
    ];
    let mut flat = Vec::new();
    for s in &scalars {
        flat.extend_from_slice(&to_arr(s));
    }
    let gx = to_arr(&curve.gx);
    let gy = to_arr(&curve.gy);

    // Act
    let result = batch_sm2_scalar_mul(&flat, &gx, &gy);

    // Assert
    assert_batch_matches_cpu(
        &scalars,
        &g_point,
        &result.result_x,
        &result.result_y,
        &result.result_inf,
        &curve,
    );
}

/// GPU kernel：多个标量 × 任意点 P（公钥），结果应与 CPU 一致。
#[test]
fn gpu_kernel_smul_p_matches_cpu() {
    // Arrange
    let curve = Sm2Curve::params();
    let kp = Sm2KeyPair::generate().expect("生成应成功");
    let p_point = kp.public_key;
    let scalars = vec![
        U256::ONE,
        from_be_u32(7),
        curve.n.sub_mod(&U256::ONE, &curve.n),
        U256::from_bytes_be(&[0x5C; 32]).expect("大数构造"),
    ];
    let mut flat = Vec::new();
    for s in &scalars {
        flat.extend_from_slice(&to_arr(s));
    }
    let px = to_arr(&p_point.x.v);
    let py = to_arr(&p_point.y.v);

    // Act
    let result = batch_sm2_scalar_mul(&flat, &px, &py);

    // Assert
    assert_batch_matches_cpu(
        &scalars,
        &p_point,
        &result.result_x,
        &result.result_y,
        &result.result_inf,
        &curve,
    );
}

/// GPU kernel：标量 2·G 应等于 G+G（点加），验证小标量边界。
#[test]
fn gpu_kernel_scalar_two_equals_double_g() {
    // Arrange
    let curve = Sm2Curve::params();
    let g_point = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));
    let double_g = curve.add(&g_point, &g_point); // G + G = 2G
    let s = from_be_u32(2);
    let flat = to_arr(&s).to_vec();
    let gx = to_arr(&curve.gx);
    let gy = to_arr(&curve.gy);

    // Act
    let result = batch_sm2_scalar_mul(&flat, &gx, &gy);

    // Assert — 2·G 应等于点加结果
    assert_eq!(result.result_inf[0], 0u32, "2·G 不应为无穷远");
    let gpu_x = from_arr(&result.result_x[..8]);
    let gpu_y = from_arr(&result.result_y[..8]);
    assert_eq!(double_g.x.v, gpu_x, "2·G x 应等于 G+G");
    assert_eq!(double_g.y.v, gpu_y, "2·G y 应等于 G+G");
}
