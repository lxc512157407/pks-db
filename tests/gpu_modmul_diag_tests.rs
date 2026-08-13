#![allow(clippy::needless_range_loop)]
//! 诊断 GPU shader mod_mul + jac_double 完整算法的 Rust 移植版.
//! 1. mod_mul 对比 Fp::mul — 确认 256-bit 运算正确
//! 2. 完整 4-bit window 标量乘对比 CPU — 确认 EC 公式正确

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::{EcPoint, Sm2Curve};
use pks_db::crypto::field::Fp;

const P: [u32; 8] = [
    0xFFFFFFFF, 0xFFFFFFFF, 0x00000000, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFE,
];
const A: [u32; 8] = [
    0xFFFFFFFC, 0xFFFFFFFF, 0x00000000, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFF, 0xFFFFFFFE,
];

fn mul32(a: u32, b: u32) -> (u32, u32) {
    let a_lo = a & 0xFFFF;
    let a_hi = a >> 16;
    let b_lo = b & 0xFFFF;
    let b_hi = b >> 16;
    let p0 = a_lo.wrapping_mul(b_lo);
    let p1 = a_lo.wrapping_mul(b_hi);
    let p2 = a_hi.wrapping_mul(b_lo);
    let p3 = a_hi.wrapping_mul(b_hi);
    let mid = p1.wrapping_add(p0 >> 16);
    let mid2 = mid.wrapping_add(p2);
    let p3 = if mid2 < mid {
        p3.wrapping_add(0x10000)
    } else {
        p3
    };
    let lo = (mid2 << 16) | (p0 & 0xFFFF);
    let hi = p3.wrapping_add(mid2 >> 16);
    (hi, lo)
}

type U256a = [u32; 8];

fn u256_add(a: &U256a, b: &U256a) -> (U256a, u32) {
    let mut r = [0u32; 8];
    let mut c = 0u32;
    for i in 0..8 {
        let (s1, o1) = a[i].overflowing_add(c);
        let (s2, o2) = s1.overflowing_add(b[i]);
        r[i] = s2;
        c = (o1 as u32) + (o2 as u32);
    }
    (r, c)
}

fn u256_sub(a: &U256a, b: &U256a) -> (U256a, u32) {
    let mut r = [0u32; 8];
    let mut borrow = 0u32;
    for i in 0..8 {
        let (t1, _) = a[i].overflowing_sub(borrow);
        let (t2, _) = t1.overflowing_sub(b[i]);
        r[i] = t2;
        borrow = ((a[i] < borrow) || (t1 < b[i])) as u32;
    }
    (r, borrow)
}

fn u256_gte(a: &U256a, b: &U256a) -> bool {
    for i in (0..8).rev() {
        if a[i] != b[i] {
            return a[i] > b[i];
        }
    }
    true
}

fn u256_is_zero(a: &U256a) -> bool {
    a.iter().all(|&x| x == 0)
}

fn mod_add(a: &U256a, b: &U256a) -> U256a {
    let (r, c) = u256_add(a, b);
    if c != 0 || u256_gte(&r, &P) {
        let (s, _) = u256_sub(&r, &P);
        s
    } else {
        r
    }
}

fn mod_sub(a: &U256a, b: &U256a) -> U256a {
    let (r, borrow) = u256_sub(a, b);
    if borrow != 0 {
        let (s, _) = u256_add(&r, &P);
        s
    } else {
        r
    }
}

fn gpu_mod_mul(a: &U256a, b: &U256a) -> U256a {
    let mut p = [0u32; 16];
    for i in 0..8 {
        let mut carry = 0u32;
        for j in 0..8 {
            let (hi, lo) = mul32(a[i], b[j]);
            let sum = lo.wrapping_add(carry);
            let c1 = (sum < lo) as u32;
            let sum2 = sum.wrapping_add(p[i + j]);
            let c2 = (sum2 < sum) as u32;
            p[i + j] = sum2;
            carry = hi.wrapping_add(c1).wrapping_add(c2);
        }
        p[i + 8] = carry;
    }
    let mut r = [0u32; 8];
    for wi in (0..16).rev() {
        let wv = p[wi];
        for bi in (0..32).rev() {
            let bit = (wv >> bi) & 1;
            let cy = r[7] >> 31;
            for k in (1..8).rev() {
                r[k] = (r[k] << 1) | (r[k - 1] >> 31);
            }
            r[0] = (r[0] << 1) | bit;
            if cy != 0 {
                let (s, _) = u256_sub(&r, &P);
                r = s;
                if u256_gte(&r, &P) {
                    let (s, _) = u256_sub(&r, &P);
                    r = s;
                }
            } else if u256_gte(&r, &P) {
                let (s, _) = u256_sub(&r, &P);
                r = s;
            }
        }
    }
    r
}

fn gpu_mod_inv(a: &U256a) -> U256a {
    // a^(P-2) mod P
    let mut e = P;
    // e = P - 2
    e[0] = e[0].wrapping_sub(2);
    let mut b = *a;
    let mut s: U256a = [1, 0, 0, 0, 0, 0, 0, 0];
    for w in 0..8 {
        for bit in 0..32 {
            if (e[w] & (1 << bit)) != 0 {
                s = gpu_mod_mul(&s, &b);
            }
            b = gpu_mod_mul(&b, &b);
        }
    }
    s
}

// GPU shader 的 jac_double（dbl-1998-cmo-2），完全照搬 shader 公式
fn gpu_jac_double(x: &U256a, y: &U256a, z: &U256a) -> (U256a, U256a, U256a, bool) {
    if u256_is_zero(y) {
        return ([0; 8], [0; 8], [0; 8], true);
    }
    // S = 4*X*Y^2
    let y2 = gpu_mod_mul(y, y);
    let mut s = gpu_mod_mul(x, &y2);
    s = mod_add(&s, &s); // 2*X*Y^2
    s = mod_add(&s, &s); // 4*X*Y^2

    // M = 3*X^2 + a*Z^4
    let x2 = gpu_mod_mul(x, x);
    let mut m = mod_add(&x2, &x2);
    m = mod_add(&m, &x2); // 3*X^2
    let z2 = gpu_mod_mul(z, z);
    let z4 = gpu_mod_mul(&z2, &z2);
    let az4 = gpu_mod_mul(&A, &z4);
    m = mod_add(&m, &az4);

    // RX = M^2 - 2*S
    let m2 = gpu_mod_mul(&m, &m);
    let s2 = mod_add(&s, &s);
    let rx = mod_sub(&m2, &s2);

    // RY = M*(S - RX) - 8*Y^4
    let d = mod_sub(&s, &rx);
    let md = gpu_mod_mul(&m, &d);
    let y4 = gpu_mod_mul(&y2, &y2);
    let mut y8 = mod_add(&y4, &y4);
    y8 = mod_add(&y8, &y8);
    y8 = mod_add(&y8, &y8);
    let ry = mod_sub(&md, &y8);

    // RZ = 2*Y*Z
    let yz = gpu_mod_mul(y, z);
    let rz = mod_add(&yz, &yz);

    (rx, ry, rz, false)
}

// GPU shader 的 jac_add_affine（madd-2007-bl）
fn gpu_jac_add_affine(
    x1: &U256a,
    y1: &U256a,
    z1: &U256a,
    inf1: bool,
    x2: &U256a,
    y2: &U256a,
    inf2: bool,
) -> (U256a, U256a, U256a, bool) {
    if inf1 {
        return (*x2, *y2, [1, 0, 0, 0, 0, 0, 0, 0], inf2);
    }
    if inf2 {
        return (*x1, *y1, *z1, false);
    }
    let z12 = gpu_mod_mul(z1, z1);
    let z13 = gpu_mod_mul(&z12, z1);
    let u2 = gpu_mod_mul(x2, &z12);
    let s2 = gpu_mod_mul(y2, &z13);
    let h = mod_sub(&u2, x1);
    if u256_is_zero(&h) {
        let r = mod_sub(&s2, y1);
        if u256_is_zero(&r) {
            return gpu_jac_double(x1, y1, z1);
        }
        return ([0; 8], [0; 8], [0; 8], true);
    }
    let r = mod_sub(&s2, y1);
    let h2 = gpu_mod_mul(&h, &h);
    let h3 = gpu_mod_mul(&h2, &h);
    let u1h = gpu_mod_mul(x1, &h2);
    let r2 = gpu_mod_mul(&r, &r);
    let u1h2 = mod_add(&u1h, &u1h);
    let mut rx = mod_sub(&r2, &h3);
    rx = mod_sub(&rx, &u1h2);
    let d = mod_sub(&u1h, &rx);
    let rd = gpu_mod_mul(&r, &d);
    let yh3 = gpu_mod_mul(y1, &h3);
    let ry = mod_sub(&rd, &yh3);
    let rz = gpu_mod_mul(&h, z1);
    (rx, ry, rz, false)
}

// GPU shader 的 build_table（仿射点加）
fn gpu_build_table(px: &U256a, py: &U256a) -> ([U256a; 16], [U256a; 16], [bool; 16]) {
    let mut tx = [[0u32; 8]; 16];
    let mut ty = [[0u32; 8]; 16];
    let mut tinf = [false; 16];
    tinf[0] = true;
    tx[1] = *px;
    ty[1] = *py;
    for i in 2..16 {
        let (ax, ay, ainf) = (tx[i - 1], ty[i - 1], tinf[i - 1]);
        if ainf {
            tx[i] = *px;
            ty[i] = *py;
            tinf[i] = false;
            continue;
        }
        // 简化: 用 mod_inv 做仿射点加（和 shader 一样）
        if ax == *px {
            let ys = mod_add(&ay, py);
            if u256_is_zero(&ys) {
                tinf[i] = true;
                continue;
            }
            // double
            let x2 = gpu_mod_mul(&ax, &ax);
            let t3 = mod_add(&mod_add(&x2, &x2), &x2);
            let n = mod_add(&t3, &A);
            let ty2 = mod_add(&ay, &ay);
            let iv = gpu_mod_inv(&ty2);
            let l = gpu_mod_mul(&n, &iv);
            let l2 = gpu_mod_mul(&l, &l);
            let tx2 = mod_add(&ax, &ax);
            let rx = mod_sub(&l2, &tx2);
            let dx = mod_sub(&ax, &rx);
            let pr = gpu_mod_mul(&l, &dx);
            let ry = mod_sub(&pr, &ay);
            tx[i] = rx;
            ty[i] = ry;
        } else {
            let dy = mod_sub(py, &ay);
            let dxx = mod_sub(px, &ax);
            let di = gpu_mod_inv(&dxx);
            let la = gpu_mod_mul(&dy, &di);
            let la2 = gpu_mod_mul(&la, &la);
            let sx = mod_add(&ax, px);
            let rx = mod_sub(&la2, &sx);
            let dd = mod_sub(&ax, &rx);
            let pp = gpu_mod_mul(&la, &dd);
            let ry = mod_sub(&pp, &ay);
            tx[i] = rx;
            ty[i] = ry;
        }
    }
    (tx, ty, tinf)
}

fn get_nibble(k: &U256a, pos: u32) -> u32 {
    let bit_start = pos * 4;
    let word_idx = (bit_start / 32) as usize;
    let bit_offset = bit_start % 32;
    let w = k[word_idx];
    let mut nibble = (w >> bit_offset) & 0xF;
    if bit_offset > 28 {
        let bits_in_word = 32 - bit_offset;
        let needed = 4 - bits_in_word;
        let nw = k[word_idx + 1];
        nibble |= (nw & ((1 << needed) - 1)) << bits_in_word;
    }
    nibble
}

// GPU 完整标量乘（4-bit window），返回 affine 结果
fn gpu_scalar_mul(k: &U256a, px: &U256a, py: &U256a) -> (U256a, U256a, bool) {
    let (tbl_x, tbl_y, tbl_inf) = gpu_build_table(px, py);

    let mut highest: i32 = -1;
    for i in (0..64).rev() {
        let nib = get_nibble(k, i as u32);
        if nib != 0 {
            highest = i;
            break;
        }
    }

    let mut rx = [0u32; 8];
    let mut ry = [0u32; 8];
    let mut rz = [0u32; 8];
    let mut inf = true;

    for i in (0..=highest).rev() {
        for _ in 0..4 {
            let (nx, ny, nz, ninf) = gpu_jac_double(&rx, &ry, &rz);
            rx = nx;
            ry = ny;
            rz = nz;
            inf = ninf;
        }
        let nib = get_nibble(k, i as u32);
        if nib != 0 {
            let (nx, ny, nz, ninf) = gpu_jac_add_affine(
                &rx,
                &ry,
                &rz,
                inf,
                &tbl_x[nib as usize],
                &tbl_y[nib as usize],
                tbl_inf[nib as usize],
            );
            rx = nx;
            ry = ny;
            rz = nz;
            inf = ninf;
        }
    }

    if inf {
        return ([0; 8], [0; 8], true);
    }

    // to affine
    let z2 = gpu_mod_mul(&rz, &rz);
    let z3 = gpu_mod_mul(&z2, &rz);
    let iz2 = gpu_mod_inv(&z2);
    let iz3 = gpu_mod_inv(&z3);
    let ax = gpu_mod_mul(&rx, &iz2);
    let ay = gpu_mod_mul(&ry, &iz3);
    (ax, ay, false)
}

#[allow(dead_code)]
fn from_be_u32(x: u32) -> U256a {
    let mut a = [0u32; 8];
    a[0] = x;
    a
}

#[test]
fn gpu_mod_mul_matches_fp() {
    let modulus = U256::from_u32_slice(&P).unwrap();
    let cases = vec![
        ([1u32, 0, 0, 0, 0, 0, 0, 0], [1u32, 0, 0, 0, 0, 0, 0, 0]),
        ([0xFFFFFFFF; 8], [0xFFFFFFFF; 8]),
    ];
    for (a, b) in cases {
        let gpu = gpu_mod_mul(&a, &b);
        let a_fp = Fp::new(U256::from_u32_slice(&a).unwrap(), modulus);
        let b_fp = Fp::new(U256::from_u32_slice(&b).unwrap(), modulus);
        let correct = a_fp.mul(&b_fp);
        let mut tmp = [0u32; 8];
        let _ = correct.v.to_u32_slice(&mut tmp);
        assert_eq!(gpu, tmp, "mod_mul mismatch for a={:08x?} b={:08x?}", a, b);
    }
}

#[test]
fn gpu_sim_scalar_mul_2pow252() {
    let curve = Sm2Curve::params();
    let gx: U256a = {
        let mut a = [0u32; 8];
        let _ = curve.gx.to_u32_slice(&mut a);
        a
    };
    let gy: U256a = {
        let mut a = [0u32; 8];
        let _ = curve.gy.to_u32_slice(&mut a);
        a
    };

    // s = 2^252
    let s: U256a = {
        let mut b = [0u8; 32];
        b[0] = 0x80; // bit 252 = highest bit of byte[0] in big-endian = bit 252
        let u = U256::from_bytes_be(&b).unwrap();
        let mut a = [0u32; 8];
        let _ = u.to_u32_slice(&mut a);
        a
    };

    // GPU 模拟
    let (gx_r, gy_r, inf_r) = gpu_scalar_mul(&s, &gx, &gy);

    // CPU 参考
    let g_point = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));
    let s_u = U256::from_u32_slice(&s).unwrap();
    let cpu_result = curve.scalar_mul(&s_u, &g_point);

    if cpu_result.is_infinity() {
        assert!(inf_r, "CPU inf but GPU not");
    } else {
        let mut cpu_x = [0u32; 8];
        let mut cpu_y = [0u32; 8];
        let _ = cpu_result.x.v.to_u32_slice(&mut cpu_x);
        let _ = cpu_result.y.v.to_u32_slice(&mut cpu_y);
        assert_eq!(gx_r, cpu_x, "GPU sim x mismatch for s=2^252");
        assert_eq!(gy_r, cpu_y, "GPU sim y mismatch for s=2^252");
    }
}

#[test]
fn gpu_sim_scalar_mul_n_minus_1() {
    let curve = Sm2Curve::params();
    let gx: U256a = {
        let mut a = [0u32; 8];
        let _ = curve.gx.to_u32_slice(&mut a);
        a
    };
    let gy: U256a = {
        let mut a = [0u32; 8];
        let _ = curve.gy.to_u32_slice(&mut a);
        a
    };

    let s: U256a = {
        let n_minus_1 = curve.n.sub_mod(&U256::ONE, &curve.n);
        let mut a = [0u32; 8];
        let _ = n_minus_1.to_u32_slice(&mut a);
        a
    };

    let (gx_r, gy_r, _inf_r) = gpu_scalar_mul(&s, &gx, &gy);

    let g_point = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));
    let s_u = U256::from_u32_slice(&s).unwrap();
    let cpu_result = curve.scalar_mul(&s_u, &g_point);

    let mut cpu_x = [0u32; 8];
    let mut cpu_y = [0u32; 8];
    let _ = cpu_result.x.v.to_u32_slice(&mut cpu_x);
    let _ = cpu_result.y.v.to_u32_slice(&mut cpu_y);
    assert_eq!(gx_r, cpu_x, "GPU sim x mismatch for s=n-1");
    assert_eq!(gy_r, cpu_y, "GPU sim y mismatch for s=n-1");
}
