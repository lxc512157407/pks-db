// ─────────────────────────────────────────────────────────────────
// ec_ct.rs 常量时间原语 + 标量乘多实现对拍（395 行低覆盖补齐）
// ─────────────────────────────────────────────────────────────────

use crate::crypto::big_int::U256;
use crate::crypto::ec::{EcPoint, Sm2Curve};
use crate::crypto::ec_ct::{
    ct_eq_usize, ct_select_fp, ct_select_jacobian, ct_select_table_to_jacobian, ct_swap_jacobian,
    scalar_mul_fixed_g_8bit_ct, scalar_mul_jacobian_ct, z_is_zero_mask,
};
use crate::crypto::ec_jacobian::{scalar_mul_fixed_g, scalar_mul_fixed_g_ct, JacobianPoint};
use crate::crypto::field::Fp;

fn curve() -> Sm2Curve {
    Sm2Curve::params()
}

fn small(n: u64) -> U256 {
    U256::new(n, 0, 0, 0)
}

/// z_is_zero_mask：z=0 → 全 1，z≠0 → 0
#[test]
fn z_zero_mask_semantics() {
    let c = curve();
    let zero = Fp::zero(c.p);
    let one = Fp::new(small(1), c.p);
    assert_eq!(z_is_zero_mask(&zero), u64::MAX, "z=0 → 全 1 掩码");
    assert_eq!(z_is_zero_mask(&one), 0, "z≠0 → 0 掩码");
}

/// ct_select_fp：mask 全 1 选 a / 0 选 b（两分支值域内验证）
#[test]
fn ct_select_fp_branches() {
    let c = curve();
    let a = Fp::new(small(11), c.p);
    let b = Fp::new(small(22), c.p);
    // ⚠️ 语义陷阱：ct_select 与 EcPoint::select 相反——mask=全1 返回 b，0 返回 a
    assert_eq!(ct_select_fp(u64::MAX, &a, &b), b, "mask=1 → b");
    assert_eq!(ct_select_fp(0, &a, &b), a, "mask=0 → a");
}

/// ct_select_jacobian：无穷远与有限点互选
#[test]
fn ct_select_jacobian_branches() {
    let c = curve();
    let g = c.generator();
    let inf = JacobianPoint::identity(c.p);

    let picked_inf = ct_select_jacobian(u64::MAX, &JacobianPoint::from_affine(&g), &inf);
    assert!(picked_inf.is_identity(), "mask=1 → b（无穷远）");
    let picked_g = ct_select_jacobian(0, &JacobianPoint::from_affine(&g), &inf);
    assert!(!picked_g.is_identity(), "mask=0 → a（有限点）");
}

/// ct_swap_jacobian：bit=1 交换 / bit=0 保持
#[test]
fn ct_swap_semantics() {
    let c = curve();
    let g1 = JacobianPoint::from_affine(&c.generator());
    let g2 = JacobianPoint::from_affine(&c.double(&c.generator()));

    let (mut a, mut b) = (g1.clone(), g2.clone());
    ct_swap_jacobian(0, &mut a, &mut b);
    assert!(!a.is_identity() && !b.is_identity());
    assert_eq!(a.to_affine(), Some(c.generator()), "bit=0 不交换");

    let (mut a, mut b) = (g1.clone(), g2.clone());
    ct_swap_jacobian(1, &mut a, &mut b);
    assert_eq!(a.to_affine(), Some(c.double(&c.generator())), "bit=1 交换后 a=2G");
    assert_eq!(b.to_affine(), Some(c.generator()), "bit=1 交换后 b=G");
}

/// ct_eq_usize：相等全 1 / 不等 0
#[test]
fn ct_eq_usize_semantics() {
    assert_eq!(ct_eq_usize(5, 5), u64::MAX);
    assert_eq!(ct_eq_usize(5, 6), 0);
}

/// ct_select_table_to_jacobian：idx 查表命中表项（含 0 号无穷远）
#[test]
fn table_select_hits_entry() {
    let c = curve();
    let g = c.generator();
    let mut table = [EcPoint::infinity(c.p); 16];
    table[1] = g;
    table[7] = c.double(&c.double(&c.double(&g))); // 8G…实际 3 倍点不对，直接用 double 链
    table[7] = {
        let mut acc = g;
        for _ in 0..6 {
            acc = c.add(&acc, &g);
        }
        acc
    }; // 7G

    let j0 = ct_select_table_to_jacobian(0, &table);
    assert!(j0.is_identity(), "表 0 号是无穷远");
    let j1 = ct_select_table_to_jacobian(1, &table).to_affine().expect("1G 有限");
    assert_eq!(j1, g, "表 1 号 = G");
    let j7 = ct_select_table_to_jacobian(7, &table).to_affine().expect("7G 有限");
    assert_eq!(j7, table[7], "表 7 号命中");
}

/// scalar_mul_jacobian_ct：0/1/5 小标量与参考一致 + on-curve
#[test]
fn jacobian_ct_small_scalars() {
    let c = curve();
    let g = c.generator();
    let p = c.p;

    assert!(scalar_mul_jacobian_ct(&small(0), &g, p).is_infinity(), "0·G = ∞");
    assert_eq!(scalar_mul_jacobian_ct(&small(1), &g, p), g, "1·G = G");
    let g5 = scalar_mul_jacobian_ct(&small(5), &g, p);
    assert_eq!(g5, c.add(&c.double(&c.double(&g)), &g), "5·G 一致");
    assert!(c.is_on_curve(&g5));
}

/// 三路 CT 实现等价：jacobian_ct / fixed_g_ct / fixed_g（非固定基点用 jacobian_ct 对拍 jacobian 平凡实现）
#[test]
fn ct_implementations_agree_on_g() {
    let c = curve();
    for k in [small(0xDEADBEEF), small(0xFFFF_FFFF_FFFF_FFFE), small(12345)] {
        let via_8bit = scalar_mul_fixed_g_8bit_ct(&k);
        let via_4bit = scalar_mul_fixed_g_ct(&k);
        let via_plain = scalar_mul_fixed_g(&k);
        assert_eq!(via_8bit, via_4bit, "8bit vs 4bit at {:?}", k.words);
        assert_eq!(via_8bit, via_plain, "8bit vs plain at {:?}", k.words);
        assert!(c.is_on_curve(&via_8bit));
    }
}
