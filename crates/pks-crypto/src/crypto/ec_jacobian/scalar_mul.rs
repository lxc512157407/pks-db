//! 标量乘族（自 ec_jacobian.rs 1:1 下沉）：通用/固定 G/常数时间/Shamir。

//! SM2 Jacobian 射影坐标运算（plan21 Phase C）。
//!
//! 核心动机：当前 `ec_rcb::scalar_mul_rcb` 走仿射 fallback，256 次循环
//! 每次点加/倍点都调 `Fp::inv()`（safegcd），共 ~256 次模逆。
//! 真正的 Jacobian mixed-add 在循环内 **0 次模逆**，仅末尾 `to_affine` 做 1 次。
//! 预期 SM2 标量乘加速 5-10x。
//!
//! 公式来源：EFD (Explicit-Formulas Database)
//! https://hyperelliptic.org/EFD/g1p/auto-shortw-jacobian-3.html
//!
//! SM2 曲线 y² = x³ - 3x + b，a ≡ -3 (mod p)，倍点用 a=-3 特化公式。

// 密码学核心模块：循环边界恒定（0..4 等），文件级豁免
#![allow(clippy::indexing_slicing)]
use std::sync::LazyLock;

use super::super::big_int::U256;
use super::super::ec::{EcPoint, Sm2Curve};
use super::super::ec_ct::{ct_select_jacobian, ct_select_table_to_jacobian, z_is_zero_mask};
use super::super::field::Fp;
use super::point_ops::JacobianPoint;

/// Jacobian 坐标标量乘法：k * P。
///
/// double-and-add，从高位到低位扫描标量 k。
/// 循环内全程 Jacobian 坐标（0 次模逆），仅末尾 `to_affine` 做 1 次 inv。
///
/// **注意**：当前为非常量时间实现（含数据依赖分支）。
/// 适用于公开标量（验签 s、密钥生成）。秘密标量（签名 k）待接入常量时间版本。
pub fn scalar_mul_jacobian(k: &U256, p: &EcPoint, modulus: U256) -> EcPoint {
    let mut result = JacobianPoint::identity(modulus);
    let addend = *p;

    // 从最高位向最低位扫描
    for i in (0..256).rev() {
        let word_idx = i / 64;
        let bit_idx = i % 64;
        // 先倍点
        result = result.double();
        // 若该位为 1，做混合加法
        if ((k.words[word_idx] >> bit_idx) & 1) == 1 {
            result = result.add_affine(&addend);
        }
    }

    result
        .to_affine()
        .unwrap_or_else(|| EcPoint::infinity(modulus))
}

// ═══════════════════════════════════════════════════════════════
// R3：固定基 G 4-bit 窗口表（plan21 §6½ R3）
// ═══════════════════════════════════════════════════════════════

/// 固定基 G 的 4-bit 窗口预计算表：table[i] = i*G（i=0..16，仿射坐标）。
///
/// SM2 生成元 G 是标准常量，预计算其 0~15 倍数后，标量乘从
/// 256D+128A（朴素 binary）降为 256D+64A（4-bit 窗口，非零窗口减半点加）。
/// 表用仿射坐标存储，运行时走 Jacobian mixed-add（8M+3S，0 次模逆）。
///
/// **安全**：仅用于公开标量。G 是公开常量，预计算无侧信道风险。
static SM2_G_TABLE_4BIT: LazyLock<[EcPoint; 16]> = LazyLock::new(|| {
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let p = curve.p;
    let mut table = [EcPoint::infinity(p); 16];
    table[1] = g;
    // 用 Jacobian 累加初始化：table[i] = i*G（i=2..15），每步 mixed-add + 末尾 1 次 inv
    let mut acc = JacobianPoint::from_affine(&g);
    for entry in table.iter_mut().skip(2) {
        acc = acc.add_affine(&g);
        *entry = acc.to_affine().unwrap_or_else(|| EcPoint::infinity(p));
    }
    table
});

/// 固定基 G 的 4-bit 窗口标量乘法（plan21 §6½ R3）。
///
/// 将 256-bit 标量分成 64 个 4-bit 窗口，从高位到低位扫描，
/// 每窗口 4 次 double + 条件 mixed-add。点加次数从 ~128 降为 ~64。
///
/// **注意**：非常量时间（数据依赖分支），仅用于公开标量（验签 s、密钥生成 d）。
pub fn scalar_mul_fixed_g(k: &U256) -> EcPoint {
    let p = Sm2Curve::params().p;
    let k_bytes = k.to_bytes_be();
    let mut result = JacobianPoint::identity(p);

    // 32 字节 × 2 nibble = 64 个 4-bit 窗口，从高字节到低字节
    for &byte in k_bytes.iter() {
        // 高 nibble
        let hi = ((byte >> 4) & 0xF) as usize;
        result = result.double();
        result = result.double();
        result = result.double();
        result = result.double();
        if hi != 0 {
            result = result.add_affine(&SM2_G_TABLE_4BIT[hi]);
        }
        // 低 nibble
        let lo = (byte & 0xF) as usize;
        result = result.double();
        result = result.double();
        result = result.double();
        result = result.double();
        if lo != 0 {
            result = result.add_affine(&SM2_G_TABLE_4BIT[lo]);
        }
    }

    result.to_affine().unwrap_or_else(|| EcPoint::infinity(p))
}

/// 固定基 G 的 4-bit 窗口标量乘法（**常量时间**，plan21 §6½ 算法层 CT comb 表）。
///
/// 与 `scalar_mul_fixed_g` 使用同一张 `SM2_G_TABLE_4BIT` 预计算表（公开常量），
/// 但用 `ct_select_table_to_jacobian` 替代 `if nibble != 0` 分支：
/// - 每窗口恒执行 4 次 double + 1 次 Jacobian add（含 nibble=0 时加 Z=0 identity）
/// - 查表走枚举 16 项 + ct_select，infinity 映射为 Z=0，无 cache/分支泄露
///
/// **安全**：可用于秘密标量 k（签名路径）。G 是公开常量，预计算无侧信道风险。
///
/// 注意：用 `add`（Jacobian+Jacobian，11M+5S）而非 `add_affine`（mixed-add，8M+3S），
/// 因为 add 内部有 ct_select 处理 Z=0，而 add_affine 不处理 other.infinity。
/// 性能：相比 Montgomery ladder（256D+256A），降到 256D+64A，仍预期快 ~1.5-2x。
pub fn scalar_mul_fixed_g_ct(k: &U256) -> EcPoint {
    let p = Sm2Curve::params().p;
    let k_bytes = k.to_bytes_be();
    let mut result = JacobianPoint::identity(p);

    // 32 字节 × 2 nibble = 64 个 4-bit 窗口，从高到低扫描
    for &byte in k_bytes.iter() {
        // 高 nibble：4 次 double + 恒加 ct_select 出的 Jacobian 点
        let hi = ((byte >> 4) & 0xF) as usize;
        result = result.double();
        result = result.double();
        result = result.double();
        result = result.double();
        let pt_hi = ct_select_table_to_jacobian(hi, &SM2_G_TABLE_4BIT);
        result = result.add(&pt_hi);

        // 低 nibble
        let lo = (byte & 0xF) as usize;
        result = result.double();
        result = result.double();
        result = result.double();
        result = result.double();
        let pt_lo = ct_select_table_to_jacobian(lo, &SM2_G_TABLE_4BIT);
        result = result.add(&pt_lo);
    }

    result.to_affine().unwrap_or_else(|| EcPoint::infinity(p))
}

/// 双基多标量乘 s·G + t·P（Shamir's trick，plan21 验签加速）。
///
/// s、t 均用 binary 表示，共享 256 次 double 循环。
/// 比分开算 `scalar_mul_pub_g(s) + scalar_mul_pub(t, P)` 再做一次点加快约 1.5x
/// （省 256 次 double，点加次数不变）。
///
/// **位序**：s/t 均按 binary 从高位到低位逐位处理，每次 1 次 double 后按位条件累加。
/// s 加 G（固定基仿射点），t 加 P（公钥仿射点）。
///
/// **安全警告**：非常量时间（数据依赖分支），仅用于公开标量。
/// SM2 验签中 s、t 均来自签名（公开），适用此函数。
pub fn scalar_mul_shamir(s: &U256, t: &U256, p: &EcPoint) -> EcPoint {
    let modulus = Sm2Curve::params().p;
    let s_bytes = s.to_bytes_be();
    let t_bytes = t.to_bytes_be();
    let g = Sm2Curve::params().generator();
    let mut result = JacobianPoint::identity(modulus);

    // 逐位同时扫描（big-endian，高位先处理），共享 256 次 double
    for i in 0..32 {
        let s_byte = s_bytes[i];
        let t_byte = t_bytes[i];
        for shift in (0..8).rev() {
            result = result.double();
            // s 的当前位：非 0 则累加 G
            if (s_byte >> shift) & 1 == 1 {
                result = result.add_affine(&g);
            }
            // t 的当前位：非 0 则累加 P
            if (t_byte >> shift) & 1 == 1 {
                result = result.add_affine(p);
            }
        }
    }

    result
        .to_affine()
        .unwrap_or_else(|| EcPoint::infinity(modulus))
}
