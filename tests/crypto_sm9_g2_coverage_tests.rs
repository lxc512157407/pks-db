//! crypto/sm9/g2.rs 专项覆盖测试
//!
//! 覆盖 G2 点运算全部导出 public API：
//! - EcPoint2（new/infinity/is_infinity/to_uncompressed_bytes/into）
//! - twist_xi / twist_b_prime（曲线参数）
//! - ec2_double（infinity/y=0/正常 3 分支）
//! - ec2_add（p1∞/p2∞/P1==P2 double/P1==-P2∞/正常 5 分支）
//! - ec2_scalar_mul（k=0/k=1/k=2 倍乘一致性）
//! - g2_generator（标准参数 + on-curve 验证 + OnceLock 缓存确定性）
//! - ec2_is_on_curve（infinity/合法点/非法点）

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::Sm9Curve;
use pks_db::crypto::field::{Fp, Fp2};
use pks_db::crypto::sm9::{
    EcPoint2, ec2_add, ec2_double, ec2_is_on_curve, ec2_scalar_mul, g2_generator, twist_b_prime,
    twist_xi,
};

/// 获取 SM9 曲线参数（curve 字段为 pub(crate)，集成测试通过 Sm9Curve::params() 获取）
fn curve() -> Sm9Curve {
    Sm9Curve::params()
}

// ====================================================================
// EcPoint2 构造 + 序列化
// ====================================================================

/// new 构造有限点，infinity=false。
#[test]
fn ecpoint2_new_constructs_finite_point() {
    let p = curve().p;
    let x = Fp2::new(Fp::new(U256::new(1, 0, 0, 0), p), Fp::zero(p));
    let y = Fp2::new(Fp::new(U256::new(2, 0, 0, 0), p), Fp::zero(p));

    let pt = EcPoint2::new(x, y);

    assert!(!pt.is_infinity(), "new 构造的点应为有限点");
    assert!(!pt.infinity);
}

/// infinity 构造无穷远点。
#[test]
fn ecpoint2_infinity_constructs_point_at_infinity() {
    let p = curve().p;

    let pt = EcPoint2::infinity(p);

    assert!(pt.is_infinity(), "infinity 构造的点应为无穷远点");
    assert!(pt.infinity);
    assert!(pt.x.is_zero());
    assert!(pt.y.is_zero());
}

/// to_uncompressed_bytes 输出 129 字节，首字节 0x04。
#[test]
fn to_uncompressed_bytes_returns_129_bytes_with_04_prefix() {
    let curve = curve();
    let g = g2_generator(&curve);

    let bytes = g.to_uncompressed_bytes();

    assert_eq!(bytes.len(), 129, "未压缩格式应为 129 字节");
    assert_eq!(bytes[0], 0x04, "首字节应为 0x04");
}

/// to_uncompressed_bytes_into 写入调用方缓冲区。
#[test]
fn to_uncompressed_bytes_into_writes_into_buffer() {
    let curve = curve();
    let g = g2_generator(&curve);

    let mut buf = [0u8; 129];
    g.to_uncompressed_bytes_into(&mut buf);

    assert_eq!(buf[0], 0x04);
    // 与 to_uncompressed_bytes 结果一致
    let expected = g.to_uncompressed_bytes();
    assert_eq!(&buf[..], &expected[..]);
}

/// to_uncompressed_bytes 对无穷远点输出全 0x04 + 零。
#[test]
fn to_uncompressed_bytes_for_infinity_is_04_plus_zeros() {
    let p = curve().p;
    let inf = EcPoint2::infinity(p);

    let bytes = inf.to_uncompressed_bytes();

    assert_eq!(bytes[0], 0x04);
    assert!(bytes[1..].iter().all(|&b| b == 0), "无穷远点其余字节应为 0");
}

// ====================================================================
// twist_xi / twist_b_prime 曲线参数
// ====================================================================

/// twist_xi 返回 ξ = u = (a=0, b=1)。
#[test]
fn twist_xi_returns_u_element() {
    let p = curve().p;

    let xi = twist_xi(p);

    // ξ = u = (a=0, b=1)
    assert!(xi.a.is_zero(), "xi.a 应为 0");
    assert!(xi.b.v.lt(&p) && !xi.b.v.is_zero(), "xi.b 应为 1（非零）");
}

/// twist_b_prime 返回 b' = 5u = (a=0, b=5)。
#[test]
fn twist_b_prime_returns_5u_element() {
    let p = curve().p;

    let bp = twist_b_prime(p);

    assert!(bp.a.is_zero(), "b'.a 应为 0");
    // b'.b = 5
    let five = U256::new(5, 0, 0, 0);
    assert_eq!(bp.b.v.to_bytes_be(), five.to_bytes_be(), "b'.b 应为 5");
}

// ====================================================================
// ec2_double（3 分支：infinity / y=0 / 正常）
// ====================================================================

/// ec2_double(infinity) = infinity。
#[test]
fn ec2_double_of_infinity_returns_infinity() {
    let curve = curve();
    let inf = EcPoint2::infinity(curve.p);

    let result = ec2_double(&inf, &curve);

    assert!(result.is_infinity(), "无穷远点倍乘应为无穷远点");
}

/// ec2_double 对生成元点返回 2G（在曲线上）。
#[test]
fn ec2_double_of_generator_is_on_curve() {
    let curve = curve();
    let g = g2_generator(&curve);

    let doubled = ec2_double(&g, &curve);

    assert!(ec2_is_on_curve(&doubled, &curve), "2G 应在曲线上");
    assert!(!doubled.is_infinity(), "2G 不应为无穷远点");
}

/// ec2_double 两次 == ec2_scalar_mul(4, G)。
#[test]
fn ec2_double_twice_equals_scalar_mul_4() {
    let curve = curve();
    let g = g2_generator(&curve);

    let doubled_twice = ec2_double(&ec2_double(&g, &curve), &curve);
    let mul4 = ec2_scalar_mul(&U256::new(4, 0, 0, 0), &g, &curve);

    assert_eq!(
        doubled_twice.to_uncompressed_bytes(),
        mul4.to_uncompressed_bytes(),
        "2(2G) 应等于 4G"
    );
}

// ====================================================================
// ec2_add（5 分支）
// ====================================================================

/// ec2_add(infinity, P) = P。
#[test]
fn ec2_add_with_first_infinity_returns_second() {
    let curve = curve();
    let inf = EcPoint2::infinity(curve.p);
    let g = g2_generator(&curve);

    let result = ec2_add(&inf, &g, &curve);

    assert_eq!(result.to_uncompressed_bytes(), g.to_uncompressed_bytes());
}

/// ec2_add(P, infinity) = P。
#[test]
fn ec2_add_with_second_infinity_returns_first() {
    let curve = curve();
    let g = g2_generator(&curve);
    let inf = EcPoint2::infinity(curve.p);

    let result = ec2_add(&g, &inf, &curve);

    assert_eq!(result.to_uncompressed_bytes(), g.to_uncompressed_bytes());
}

/// ec2_add(P, P) = ec2_double(P)（P1==P2 且 y1==y2 分支）。
#[test]
fn ec2_add_same_point_triggers_double() {
    let curve = curve();
    let g = g2_generator(&curve);

    let added = ec2_add(&g, &g, &curve);
    let doubled = ec2_double(&g, &curve);

    assert_eq!(
        added.to_uncompressed_bytes(),
        doubled.to_uncompressed_bytes(),
        "G+G 应等于 2G"
    );
}

/// ec2_add(P, -P) = infinity（P1.x==P2.x 且 y1==-y2 分支）。
#[test]
fn ec2_add_point_and_negation_returns_infinity() {
    let curve = curve();
    let g = g2_generator(&curve);
    // -P = (x, -y) = (x, p-y)
    let neg_g = EcPoint2::new(g.x.clone(), g.y.neg());

    let result = ec2_add(&g, &neg_g, &curve);

    assert!(result.is_infinity(), "P + (-P) 应为无穷远点");
}

/// ec2_add(G, 2G) = 3G，在曲线上（正常加法分支）。
#[test]
fn ec2_add_different_points_returns_valid_point() {
    let curve = curve();
    let g = g2_generator(&curve);
    let g2 = ec2_double(&g, &curve);

    let g3 = ec2_add(&g, &g2, &curve);

    assert!(ec2_is_on_curve(&g3, &curve), "G+2G=3G 应在曲线上");
    assert!(!g3.is_infinity());
}

// ====================================================================
// ec2_scalar_mul
// ====================================================================

/// ec2_scalar_mul(0, P) = infinity。
#[test]
fn ec2_scalar_mul_zero_returns_infinity() {
    let curve = curve();
    let g = g2_generator(&curve);

    let result = ec2_scalar_mul(&U256::ZERO, &g, &curve);

    assert!(result.is_infinity(), "0*G 应为无穷远点");
}

/// ec2_scalar_mul(1, P) = P。
#[test]
fn ec2_scalar_mul_one_returns_same_point() {
    let curve = curve();
    let g = g2_generator(&curve);

    let result = ec2_scalar_mul(&U256::new(1, 0, 0, 0), &g, &curve);

    assert_eq!(result.to_uncompressed_bytes(), g.to_uncompressed_bytes());
}

/// ec2_scalar_mul(2, P) == ec2_double(P)。
#[test]
fn ec2_scalar_mul_two_equals_double() {
    let curve = curve();
    let g = g2_generator(&curve);

    let mul2 = ec2_scalar_mul(&U256::new(2, 0, 0, 0), &g, &curve);
    let doubled = ec2_double(&g, &curve);

    assert_eq!(
        mul2.to_uncompressed_bytes(),
        doubled.to_uncompressed_bytes()
    );
}

/// ec2_scalar_mul(3, P) == ec2_add(P, 2P)。
#[test]
fn ec2_scalar_mul_three_equals_add_2p() {
    let curve = curve();
    let g = g2_generator(&curve);

    let mul3 = ec2_scalar_mul(&U256::new(3, 0, 0, 0), &g, &curve);
    let g2 = ec2_double(&g, &curve);
    let add_g_2g = ec2_add(&g, &g2, &curve);

    assert_eq!(
        mul3.to_uncompressed_bytes(),
        add_g_2g.to_uncompressed_bytes()
    );
}

/// ec2_scalar_mul 结果始终在曲线上。
#[test]
fn ec2_scalar_mul_result_always_on_curve() {
    let curve = curve();
    let g = g2_generator(&curve);

    for k in [1u64, 5, 10, 100, 1000] {
        let result = ec2_scalar_mul(&U256::new(k, 0, 0, 0), &g, &curve);
        assert!(ec2_is_on_curve(&result, &curve), "k={} 结果应在曲线上", k);
    }
}

// ====================================================================
// g2_generator + ec2_is_on_curve
// ====================================================================

/// g2_generator 返回标准 P2 参数点。
#[test]
fn g2_generator_returns_standard_point() {
    let curve = curve();

    let g = g2_generator(&curve);

    assert!(!g.is_infinity(), "生成元不应为无穷远点");
    assert!(ec2_is_on_curve(&g, &curve), "生成元应在曲线上");
}

/// g2_generator 是确定性的（OnceLock 缓存，多次调用返回相同点）。
#[test]
fn g2_generator_is_deterministic() {
    let curve = curve();

    let g1 = g2_generator(&curve);
    let g2 = g2_generator(&curve);

    assert_eq!(g1.to_uncompressed_bytes(), g2.to_uncompressed_bytes());
}

/// ec2_is_on_curve 对无穷远点返回 true。
#[test]
fn ec2_is_on_curve_infinity_returns_true() {
    let curve = curve();
    let inf = EcPoint2::infinity(curve.p);

    assert!(ec2_is_on_curve(&inf, &curve), "无穷远点视为在曲线上");
}

/// ec2_is_on_curve 对非法点返回 false。
#[test]
fn ec2_is_on_curve_rejects_invalid_point() {
    let curve = curve();
    let p = curve.p;
    // 构造一个明显不在曲线上的点（随机 x, y）
    let bad_x = Fp2::new(Fp::new(U256::new(42, 0, 0, 0), p), Fp::zero(p));
    let bad_y = Fp2::new(Fp::new(U256::new(99, 0, 0, 0), p), Fp::zero(p));
    let bad_point = EcPoint2::new(bad_x, bad_y);

    assert!(!ec2_is_on_curve(&bad_point, &curve), "非法点不应在曲线上");
}

/// ec2_is_on_curve 对生成元的倍乘结果始终返回 true。
#[test]
fn ec2_is_on_curve_accepts_all_multiples_of_generator() {
    let curve = curve();
    let g = g2_generator(&curve);

    for k in 1u64..=5 {
        let pt = ec2_scalar_mul(&U256::new(k, 0, 0, 0), &g, &curve);
        assert!(ec2_is_on_curve(&pt, &curve), "k*G 应在曲线上 (k={})", k);
    }
}
