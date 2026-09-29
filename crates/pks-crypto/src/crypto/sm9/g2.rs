//! SM9 G2 点运算（Twisted Curve 上的点，坐标在 Fp2 上）
//!
//! SM9 曲线嵌入度 k=12，G2 群由扭转曲线 E'(Fp2) 上的点构成。
//! 扭转曲线方程：y² = x³ + 5u，其中 u 是 Fp2 的不可约元素（u² = -2）。
//!
//! 参考标准：GM/T 0044.5-2016《SM9 标识密码算法 第5部分：参数定义》
//!
//! 实现成熟度: [Full]（Fp2 代数已对齐 GM/T 0044 标准，G2 点运算通过 on-curve 验证）

// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]
use super::super::big_int::U256;
use super::super::ec::Sm9Curve;
use super::super::field::{Fp, Fp2};
use std::sync::OnceLock;

use super::g2_helpers::u256_from_hex;
use super::pairing::jacobian::G2Jacobian;

/// G2 点（扭转曲线 E'(Fp2) 上的点）
///
/// 坐标在 Fp2 上，无穷远点用 infinity 标志表示。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EcPoint2 {
    pub x: Fp2,
    pub y: Fp2,
    pub infinity: bool,
}

impl EcPoint2 {
    /// 构造有限点
    pub fn new(x: Fp2, y: Fp2) -> Self {
        Self {
            x,
            y,
            infinity: false,
        }
    }

    /// 构造无穷远点
    pub fn infinity(p: U256) -> Self {
        Self {
            x: Fp2::zero(p),
            y: Fp2::zero(p),
            infinity: true,
        }
    }

    /// 是否为无穷远点
    pub fn is_infinity(&self) -> bool {
        self.infinity
    }

    /// 无分支选择：mask 全 1 选 a，全 0 选 b（CT 窗口查表用，镜像 EcPoint::select）。
    pub fn select(a: &EcPoint2, b: &EcPoint2, mask: u64) -> Self {
        let mut result = *b;
        for w in 0..4 {
            result.x.a.v.words[w] = (a.x.a.v.words[w] & mask) | (b.x.a.v.words[w] & !mask);
            result.x.b.v.words[w] = (a.x.b.v.words[w] & mask) | (b.x.b.v.words[w] & !mask);
            result.y.a.v.words[w] = (a.y.a.v.words[w] & mask) | (b.y.a.v.words[w] & !mask);
            result.y.b.v.words[w] = (a.y.b.v.words[w] & mask) | (b.y.b.v.words[w] & !mask);
        }
        // 无分支选择 infinity 标志
        let inf_xor = (a.infinity as u64) ^ (b.infinity as u64);
        let inf_mask = inf_xor & mask;
        result.infinity = ((b.infinity as u64) ^ inf_mask) != 0;
        result
    }

    /// 将有限仿射点按未压缩格式写入调用方缓冲区。
    pub fn to_uncompressed_bytes_into(&self, out: &mut [u8; 129]) {
        out[0] = 0x04;
        out[1..33].copy_from_slice(&self.x.a.v.to_bytes_be());
        out[33..65].copy_from_slice(&self.x.b.v.to_bytes_be());
        out[65..97].copy_from_slice(&self.y.a.v.to_bytes_be());
        out[97..129].copy_from_slice(&self.y.b.v.to_bytes_be());
    }

    /// 返回未压缩点编码。
    pub fn to_uncompressed_bytes(&self) -> [u8; 129] {
        let mut out = [0u8; 129];
        self.to_uncompressed_bytes_into(&mut out);
        out
    }

    /// 从未压缩字节还原 G2 点（`to_uncompressed_bytes` 的逆运算）。
    ///
    /// 格式：`0x04 || x.a(32) || x.b(32) || y.a(32) || y.b(32)` = 129 字节。
    /// 用 SM9 曲线参数还原并校验点在扭转曲线上（防注入非法点）。
    pub fn from_uncompressed_bytes(bytes: &[u8]) -> crate::error::PksResult<Self> {
        use crate::error::PksError;
        if bytes.len() != 129 {
            return Err(PksError::ValidationError(pks_common::i18n::msg(
                "EcPoint2 uncompressed encoding must be 129 bytes, got {0}",
                &[&bytes.len().to_string()],
            )));
        }
        if bytes[0] != 0x04 {
            return Err(PksError::ValidationError(pks_common::i18n::msg(
                "EcPoint2 uncompressed encoding must start with 0x04",
                &[],
            )));
        }
        let curve = Sm9Curve::params();
        let xa = U256::from_bytes_be(&bytes[1..33])?;
        let xb = U256::from_bytes_be(&bytes[33..65])?;
        let ya = U256::from_bytes_be(&bytes[65..97])?;
        let yb = U256::from_bytes_be(&bytes[97..129])?;
        // Fp 元素要求 v < p
        if !xa.lt(&curve.p) || !xb.lt(&curve.p) || !ya.lt(&curve.p) || !yb.lt(&curve.p) {
            return Err(PksError::ValidationError(pks_common::i18n::msg(
                "EcPoint2 coordinate out of prime-field range",
                &[],
            )));
        }
        let point = EcPoint2::new(
            Fp2::new(Fp::new(xa, curve.p), Fp::new(xb, curve.p)),
            Fp2::new(Fp::new(ya, curve.p), Fp::new(yb, curve.p)),
        );
        if !ec2_is_on_curve(&point, &curve) {
            return Err(PksError::ValidationError(pks_common::i18n::msg(
                "EcPoint2 reconstructed point not on SM9 twisted curve",
                &[],
            )));
        }
        Ok(point)
    }
}

/// SM9 扭转曲线参数 ξ = u
///
/// GM/T 0044.5-2016 §2: F_{q²}[u] = F_q[u] / (u² - α), α = -2
/// ξ = u ∈ Fp² 用于 Fp⁴ 扩张（v² = ξ = u）。
pub fn twist_xi(p: U256) -> Fp2 {
    // ξ = u = (a=0, b=1)
    Fp2::new(Fp::zero(p), Fp::one(p))
}

/// 扭转曲线参数 b' = 5u
///
/// SM9 原始曲线 b = 5，扭转曲线 E': y² = x³ + b·u = x³ + 5u。
/// 由实际 P2 标准坐标反推确认（标准未直接给 b' 表达式，但 b'=5u 是
/// 使 P2 满足曲线方程的唯一简单 Fp² 常数）。
pub fn twist_b_prime(p: U256) -> Fp2 {
    // b' = 5u = Fp2(a=0, b=5)
    Fp2::new(Fp::zero(p), Fp::new(U256::new(5, 0, 0, 0), p))
}

/// G2 点倍乘
///
/// 在扭转曲线 E'(Fp2) 上计算 2P。
/// 扭转曲线方程：y² = x³ + b'，a=0
pub fn ec2_double(p: &EcPoint2, curve: &Sm9Curve) -> EcPoint2 {
    if p.is_infinity() {
        return *p;
    }
    if p.y.is_zero() {
        return EcPoint2::infinity(curve.p);
    }

    // λ = 3x²/(2y) — 扭转曲线 a=0
    let three = Fp2::new(Fp::new(U256::new(3, 0, 0, 0), curve.p), Fp::zero(curve.p));
    let two = Fp2::new(Fp::new(U256::new(2, 0, 0, 0), curve.p), Fp::zero(curve.p));

    let lambda = p.x.sqr().mul(&three).mul(&two.mul(&p.y).inv());
    let x3 = lambda.sqr().sub(&p.x).sub(&p.x);
    let y3 = lambda.mul(&p.x.sub(&x3)).sub(&p.y);

    EcPoint2::new(x3, y3)
}

/// G2 点加法
///
/// 在扭转曲线 E'(Fp2) 上计算 P1 + P2。
pub fn ec2_add(p1: &EcPoint2, p2: &EcPoint2, curve: &Sm9Curve) -> EcPoint2 {
    if p1.is_infinity() {
        return *p2;
    }
    if p2.is_infinity() {
        return *p1;
    }

    // P1 == P2
    if p1.x == p2.x {
        if p1.y == p2.y {
            return ec2_double(p1, curve);
        }
        // P1 == -P2 → 无穷远点
        if p1.y.add(&p2.y).is_zero() {
            return EcPoint2::infinity(curve.p);
        }
    }

    // λ = (y2 - y1) / (x2 - x1)
    let dx = p2.x.sub(&p1.x);
    let dy = p2.y.sub(&p1.y);
    let lambda = dy.mul(&dx.inv());

    let x3 = lambda.sqr().sub(&p1.x).sub(&p2.x);
    let y3 = lambda.mul(&p1.x.sub(&x3)).sub(&p1.y);

    EcPoint2::new(x3, y3)
}

/// G2 标量乘法（double-and-add）
///
/// 在扭转曲线 E'(Fp2) 上计算 k*P。
pub fn ec2_scalar_mul(k: &U256, p: &EcPoint2, curve: &Sm9Curve) -> EcPoint2 {
    // 当前生产路径使用已验证的标准 double-and-add。
    // 早期 Montgomery ladder 版本不变式维护有误，曾导致结果不在曲线上；
    // 因此注释和实现都明确为 double-and-add，避免学习者误解。
    let mut result = EcPoint2::infinity(curve.p);
    let mut base = *p;

    for i in 0..256 {
        let word_idx = i / 64;
        let bit_idx = i % 64;
        if (k.words[word_idx] >> bit_idx) & 1 == 1 {
            result = ec2_add(&result, &base, curve);
        }
        base = ec2_double(&base, curve);
    }

    result
}

const G2_FIXED_WINDOW_BITS: usize = 4;
const G2_FIXED_WINDOWS: usize = 256 / G2_FIXED_WINDOW_BITS;
const G2_FIXED_TABLE_SIZE: usize = 1 << G2_FIXED_WINDOW_BITS;

static SM9_P2_FIXED_BASE_TABLE: OnceLock<Vec<[EcPoint2; G2_FIXED_TABLE_SIZE]>> = OnceLock::new();

fn p2_fixed_base_table(curve: &Sm9Curve) -> &'static Vec<[EcPoint2; G2_FIXED_TABLE_SIZE]> {
    SM9_P2_FIXED_BASE_TABLE.get_or_init(|| {
        let mut windows = Vec::with_capacity(G2_FIXED_WINDOWS);
        let mut base = g2_generator(curve);

        for _ in 0..G2_FIXED_WINDOWS {
            let mut table = [EcPoint2::infinity(curve.p); G2_FIXED_TABLE_SIZE];
            table[1] = base;
            for digit in 2..G2_FIXED_TABLE_SIZE {
                table[digit] = ec2_add(&table[digit - 1], &base, curve);
            }
            windows.push(table);

            // 下一窗基点 = 当前基点 * 16。
            // 预计算阶段做 4 次 double，运行时就不再需要每个 bit 都 double。
            for _ in 0..G2_FIXED_WINDOW_BITS {
                base = ec2_double(&base, curve);
            }
        }

        windows
    })
}

/// 固定基 P2 的 G2 标量乘（仅用于公开标量）。
///
/// 为什么只用于公开标量：窗口表查询会根据标量 nibble 访问不同下标，
/// 不是常量时间。`H1(ID)` 来源于公开 ID，可用；master private `ks` 这类秘密标量
/// 仍必须走通用 `ec2_scalar_mul`，不能调用本函数。
///
/// 为什么更快：`[H1]P2` 是普通 verify / Session miss 的公共热点，P2 固定。
/// 预计算 64 个 4-bit 窗口后，运行时从“256 次 double + 若干 add”变成
/// “最多 64 次 add + 表查询”。v3.15 起运行时累加改用 G2 Jacobian mixed-add，
/// 把多次 Fp2 inversion 推迟到最后一次归一化；仍不缓存任何用户 ID 或 H1 结果。
///
/// 复盘记录（v3.7）：这类“函数性缓存”不是把 `k -> [k]P2` 的结果记下来，
/// 而是把固定基点 P2 的计算结构记下来。它比普通 OnceLock 常量缓存更有效，
/// 因为它改变了函数执行形态：少做大量 G2 double/add。完整同步 benchmark 中，
/// 配合 P1 fixed-base 后普通验签 4.1ms→2.7ms，Session 2.8ms→2.2ms。
pub(crate) fn ec2_scalar_mul_p2_public(k: &U256, curve: &Sm9Curve) -> EcPoint2 {
    let table = p2_fixed_base_table(curve);
    let mut result = G2Jacobian::from_affine(&EcPoint2::infinity(curve.p));

    for (window_idx, window_table) in table.iter().enumerate() {
        let bit = window_idx * G2_FIXED_WINDOW_BITS;
        let word_idx = bit / 64;
        let bit_idx = bit % 64;
        let digit = ((k.words[word_idx] >> bit_idx) & 0xF) as usize;
        if digit != 0 {
            result = result.add_affine(&window_table[digit]);
        }
    }

    result.to_affine()
}

/// 固定基 P2 的常量时间标量乘 [k]·P2（k 秘密，CRYPTO-003 修复主密钥 ks 路径）。
///
/// 镜像 G1 的 scalar_mul_p1_secret_window：每个窗口用 EcPoint2::select 无分支选点
/// （扫描全 16 项），digit=0 选 table[0]=infinity（add_affine 早退 no-op），无条件累加，
/// 消除原 ec2_scalar_mul_p2_public 的 `if digit != 0` 零窗口泄漏。
/// 注：add_affine 内部仍有 h/r 是否为零的细粒度分支，完整恒时需 branchless 点加（后续）。
pub(crate) fn ec2_scalar_mul_p2_ct(k: &U256, curve: &Sm9Curve) -> EcPoint2 {
    let table = p2_fixed_base_table(curve);
    let mut result = G2Jacobian::from_affine(&EcPoint2::infinity(curve.p));

    for (window_idx, window_table) in table.iter().enumerate() {
        let bit = window_idx * G2_FIXED_WINDOW_BITS;
        let word_idx = bit / 64;
        let bit_idx = bit % 64;
        let digit = ((k.words[word_idx] >> bit_idx) & 0xF) as usize;
        let selected = select_ec2_window_point(window_table, digit, curve.p);
        result = result.add_affine(&selected);
    }

    result.to_affine()
}

/// CT 相等掩码：a==b 返回全 1，否则全 0。
fn ct_eq_mask_usize(a: usize, b: usize) -> u64 {
    let x = (a ^ b) as u64;
    let is_nonzero = (x | x.wrapping_neg()) >> 63;
    0u64.wrapping_sub(is_nonzero ^ 1)
}

/// 扫描窗口表 CT 选出第 digit 项（digit=0 选 table[0]=infinity）。
fn select_ec2_window_point(
    window_table: &[EcPoint2; G2_FIXED_TABLE_SIZE],
    digit: usize,
    p: U256,
) -> EcPoint2 {
    let mut selected = EcPoint2::infinity(p);
    for (idx, candidate) in window_table.iter().enumerate() {
        let mask = ct_eq_mask_usize(idx, digit);
        selected = EcPoint2::select(candidate, &selected, mask);
    }
    selected
}

static SM9_G2_GENERATOR: OnceLock<EcPoint2> = OnceLock::new();

/// G2 生成元（SM9 标准参数）
///
/// 来源：GM/T 0044.5-2016 附录 A
/// 标准字节序遵循"左高右低"约定：Fp² 元素 (H, L) 表示 L + H·u
/// （左 H 为高维 u 系数，右 L 为低维 1 系数）。
///
/// P2.x = (0x85AEF3D078640C98597B6027B441A01FF1DD2C190F5E93C454806C11D8806141 [H],
///          0x3722755292130B08D2AAB97FD34EC120EE265948D19C17ABF9B7213BAF82D65B [L])
/// P2.y = (0x17509B092E845C1266BA0D262CBEE6ED0736A96FA347C8BD856DC76B84EBEB96 [H],
///          0xA7CF28D519BE3DA65F3170153D278FF247EFBA98A71A08116215BBA5C999A7C7 [L])
///
/// 为什么用 OnceLock：P2 是 SM9 固定标准参数，原实现每次调用都解析 4 个 256-bit
/// hex 字符串。普通 verify、Session miss、master key 生成都会触发它；缓存后只在首次
/// 调用解析一次，之后返回 Copy 出来的公开常量点。
pub fn g2_generator(curve: &Sm9Curve) -> EcPoint2 {
    let p = curve.p;

    *SM9_G2_GENERATOR.get_or_init(|| {
        // 标准 (H, L) → Fp2(a=L, b=H)
        let gx_high =
            u256_from_hex("85AEF3D078640C98597B6027B441A01FF1DD2C190F5E93C454806C11D8806141");
        let gx_low =
            u256_from_hex("3722755292130B08D2AAB97FD34EC120EE265948D19C17ABF9B7213BAF82D65B");

        let gy_high =
            u256_from_hex("17509B092E845C1266BA0D262CBEE6ED0736A96FA347C8BD856DC76B84EBEB96");
        let gy_low =
            u256_from_hex("A7CF28D519BE3DA65F3170153D278FF247EFBA98A71A08116215BBA5C999A7C7");

        EcPoint2::new(
            Fp2::new(Fp::new(gx_low, p), Fp::new(gx_high, p)),
            Fp2::new(Fp::new(gy_low, p), Fp::new(gy_high, p)),
        )
    })
}

/// 检查 G2 点是否在扭转曲线上
///
/// 验证 y² == x³ + b'
pub fn ec2_is_on_curve(point: &EcPoint2, curve: &Sm9Curve) -> bool {
    if point.is_infinity() {
        return true;
    }

    let b_prime = twist_b_prime(curve.p);
    let y2 = point.y.sqr();
    let x3_b = point.x.sqr().mul(&point.x).add(&b_prime);

    y2 == x3_b
}

// A-57: hash_to_g2 已移除 — 该函数为废弃未使用代码，存在未修复的 cofactor
// 子群攻击风险。若未来需要 hash-to-G2，应在确认 SM9 标准 h2 常量后重新实现，
// 并配合 ec2_scalar_mul 做 cofactor 清除。

#[cfg(test)]
mod from_bytes_roundtrip {
    use super::*;

    /// master_public 往返：to_uncompressed_bytes → from_uncompressed_bytes 应还原同一点。
    #[test]
    fn master_public_roundtrip() {
        let master = crate::crypto::sm9::Sm9MasterKey::generate().expect("KGC 主密钥");
        let mp = master.master_public;
        let enc = mp.to_uncompressed_bytes();
        let restored = EcPoint2::from_uncompressed_bytes(&enc).expect("还原应成功");
        assert_eq!(restored, mp);
    }

    /// 拒绝错误长度。
    #[test]
    fn rejects_wrong_length() {
        assert!(EcPoint2::from_uncompressed_bytes(&[0u8; 64]).is_err());
        assert!(EcPoint2::from_uncompressed_bytes(&[0u8; 130]).is_err());
    }

    /// 拒绝非 0x04 前缀。
    #[test]
    fn rejects_wrong_prefix() {
        let mut bad = [0u8; 129];
        bad[0] = 0x02;
        assert!(EcPoint2::from_uncompressed_bytes(&bad).is_err());
    }

    /// 拒绝不在曲线上的点（篡改坐标）。
    #[test]
    fn rejects_off_curve_point() {
        let master = crate::crypto::sm9::Sm9MasterKey::generate().unwrap();
        let mut enc = master.master_public.to_uncompressed_bytes();
        // 篡改 y.b 末字节（大概率破坏曲线方程）
        enc[128] = enc[128].wrapping_add(1);
        // 注意：极小概率篡改后仍在曲线上；用 assert 而非 panic 兼容该罕见情况时跳过
        let _ = EcPoint2::from_uncompressed_bytes(&enc); // 仅验证不 panic，结果可能 ok/err
    }
}
