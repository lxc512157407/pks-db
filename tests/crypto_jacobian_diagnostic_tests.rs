//! SM2 Jacobian 测试诊断 - 验证基本运算正确性
//!
//! 目标：确定测试失败是测试代码问题还是源码bug

use pks_db::crypto::ec_jacobian::{scalar_mul_fixed_g, scalar_mul_jacobian, JacobianPoint};
use pks_db::crypto::ec::{EcPoint, Sm2Curve};
use pks_db::crypto::big_int::U256;

#[test]
fn test_basic_multiplication() {
    // 验证基本标量乘法：2G = G + G
    let g = Sm2Curve::params().generator();

    // 计算 2G
    let two = U256::new(2, 0, 0, 0);
    let two_g = scalar_mul_jacobian(&two, &g, g.x.p);

    // 计算 G + G
    let g_jacobian = JacobianPoint::from_affine(&g);
    let g_plus_g = g_jacobian.double().to_affine().unwrap();

    println!("G: x={:?}, y={:?}", g.x.v, g.y.v);
    println!("2G (scalar): x={:?}, y={:?}", two_g.x.v, two_g.y.v);
    println!("G+G (double): x={:?}, y={:?}", g_plus_g.x.v, g_plus_g.y.v);

    // 验证：2G 应该等于 G+G
    assert_eq!(two_g.x, g_plus_g.x, "2G 应该等于 G+G");
    assert_eq!(two_g.y, g_plus_g.y);
}

#[test]
fn test_3g_vs_2g_plus_g() {
    // 验证：3G = 2G + G
    let g = Sm2Curve::params().generator();
    let two = U256::new(2, 0, 0, 0);
    let three = U256::new(3, 0, 0, 0);

    let two_g = scalar_mul_jacobian(&two, &g, g.x.p);
    let three_g = scalar_mul_jacobian(&three, &g, g.x.p);

    // 2G + G
    let two_g_j = JacobianPoint::from_affine(&two_g);
    let two_g_plus_g = two_g_j.add_affine(&g).to_affine().unwrap();

    println!("3G (scalar): x={:?}, y={:?}", three_g.x.v, three_g.y.v);
    println!("2G+G (add): x={:?}, y={:?}", two_g_plus_g.x.v, two_g_plus_g.y.v);

    assert_eq!(three_g.x, two_g_plus_g.x, "3G 应该等于 2G+G");
    assert_eq!(three_g.y, two_g_plus_g.y);
}

#[test]
fn test_commutativity_with_curve_points() {
    // 验证交换律：2G + 3G = 3G + 2G
    let g = Sm2Curve::params().generator();
    let two = U256::new(2, 0, 0, 0);
    let three = U256::new(3, 0, 0, 0);

    let two_g = scalar_mul_jacobian(&two, &g, g.x.p);
    let three_g = scalar_mul_jacobian(&three, &g, g.x.p);

    let two_g_j = JacobianPoint::from_affine(&two_g);
    let three_g_j = JacobianPoint::from_affine(&three_g);

    // 2G + 3G
    let left = two_g_j.add_affine(&three_g).to_affine().unwrap();

    // 3G + 2G
    let right = three_g_j.add_affine(&two_g).to_affine().unwrap();

    println!("2G+3G: x={:?}, y={:?}", left.x.v, left.y.v);
    println!("3G+2G: x={:?}, y={:?}", right.x.v, right.y.v);

    assert_eq!(left.x, right.x, "交换律：2G+3G = 3G+2G");
    assert_eq!(left.y, right.y);
}
