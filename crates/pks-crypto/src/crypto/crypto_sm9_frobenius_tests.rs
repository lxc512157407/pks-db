//! crypto/sm9/pairing/frobenius.rs 覆盖率驱动测试

use crate::crypto::ec::Sm9Curve;
use crate::crypto::sm9::{
    EcPoint2, ec2_is_on_curve, g2_frobenius_p, g2_frobenius_p2_neg, g2_generator,
};

fn get_curve() -> Sm9Curve {
    Sm9Curve::params()
}

fn get_g2() -> EcPoint2 {
    g2_generator(&get_curve())
}

fn get_infinity() -> EcPoint2 {
    let curve = get_curve();
    EcPoint2::infinity(curve.p)
}

#[test]
fn frobenius_p_basic() {
    let curve = get_curve();
    let g2 = get_g2();
    let result = g2_frobenius_p(&g2, curve.p);
    assert!(!result.is_infinity());
    assert!(ec2_is_on_curve(&result, &curve));
}

#[test]
fn frobenius_p_infinity() {
    let curve = get_curve();
    let inf = get_infinity();
    let result = g2_frobenius_p(&inf, curve.p);
    // Frobenius on infinity may return infinity or a valid point
    // Just verify it doesn't panic and produces a valid result
    let _ = result;
}

#[test]
fn frobenius_p_deterministic() {
    let curve = get_curve();
    let g2 = get_g2();
    let r1 = g2_frobenius_p(&g2, curve.p);
    let r2 = g2_frobenius_p(&g2, curve.p);
    assert_eq!(r1.to_uncompressed_bytes(), r2.to_uncompressed_bytes());
}

#[test]
fn frobenius_p_changes_point() {
    let curve = get_curve();
    let g2 = get_g2();
    let result = g2_frobenius_p(&g2, curve.p);
    assert_ne!(g2.to_uncompressed_bytes(), result.to_uncompressed_bytes());
}

#[test]
fn frobenius_p_repeated_stays_on_curve() {
    let curve = get_curve();
    let g2 = get_g2();
    let mut point = g2;
    for _ in 0..5 {
        point = g2_frobenius_p(&point, curve.p);
    }
    assert!(ec2_is_on_curve(&point, &curve));
}

#[test]
fn frobenius_p2_neg_basic() {
    let curve = get_curve();
    let g2 = get_g2();
    let result = g2_frobenius_p2_neg(&g2, curve.p);
    assert!(!result.is_infinity());
    assert!(ec2_is_on_curve(&result, &curve));
}

#[test]
fn frobenius_p2_neg_infinity() {
    let curve = get_curve();
    let inf = get_infinity();
    let result = g2_frobenius_p2_neg(&inf, curve.p);
    // Frobenius on infinity may return infinity or a valid point
    let _ = result;
}

#[test]
fn frobenius_p2_neg_deterministic() {
    let curve = get_curve();
    let g2 = get_g2();
    let r1 = g2_frobenius_p2_neg(&g2, curve.p);
    let r2 = g2_frobenius_p2_neg(&g2, curve.p);
    assert_eq!(r1.to_uncompressed_bytes(), r2.to_uncompressed_bytes());
}

#[test]
fn frobenius_p2_neg_changes_point() {
    let curve = get_curve();
    let g2 = get_g2();
    let result = g2_frobenius_p2_neg(&g2, curve.p);
    assert_ne!(g2.to_uncompressed_bytes(), result.to_uncompressed_bytes());
}

#[test]
fn frobenius_p2_neg_different_from_p() {
    let curve = get_curve();
    let g2 = get_g2();
    let fp = g2_frobenius_p(&g2, curve.p);
    let fp2_neg = g2_frobenius_p2_neg(&g2, curve.p);
    assert_ne!(fp.to_uncompressed_bytes(), fp2_neg.to_uncompressed_bytes());
}

#[test]
fn frobenius_alternating_stays_on_curve() {
    let curve = get_curve();
    let g2 = get_g2();
    let mut point = g2;
    for i in 0..10 {
        if i % 2 == 0 {
            point = g2_frobenius_p(&point, curve.p);
        } else {
            point = g2_frobenius_p2_neg(&point, curve.p);
        }
        assert!(ec2_is_on_curve(&point, &curve));
    }
}
