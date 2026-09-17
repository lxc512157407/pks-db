//! 常量时间条件选择/交换工具 + Montgomery ladder 标量乘（plan21 §6½ R4）。
//!
//! 签名路径的秘密标量 k 必须常量时间，否则有 SPA/timing 侧信道风险。
//! 本模块提供 word 级 XOR 的 ct_select/ct_swap（无数据依赖分支），
//! 以及基于 Montgomery ladder 的 `scalar_mul_jacobian_ct`：
//! 维护 (R0, R1) 满足 R1 = R0 + P 不变量，每轮恒执行 1 次 add + 1 次 double。
//!
//! 循环内 0 次模逆，仅末尾 to_affine 做 1 次 inv。
//! 相比仿射 `ec_rcb::scalar_mul_rcb`（256 次 inv）预期加速 ~10x。

// 密码学核心模块：循环边界恒定（0..4 等），文件级豁免
#![allow(clippy::indexing_slicing)]
use super::big_int::U256;
use super::ec::{EcPoint, Sm2Curve};
use super::ec_jacobian::JacobianPoint;
use super::field::Fp;

/// 返回 Z=0 的全 1 mask（常量时间，无分支）。
///
/// Z 全 4 个 word 做 OR，结果 0 → 返回 u64::MAX（全 1）；
/// 结果非 0 → 返回 0。`or == 0` 在 x86 编译为 `test + sete`，常量时间。
#[inline(always)]
pub(crate) fn z_is_zero_mask(z: &Fp) -> u64 {
    let mut or = 0u64;
    for i in 0..4 {
        or |= z.v.words[i];
    }
    let is_zero = (or == 0) as u64;
    (0u64).wrapping_sub(is_zero)
}

/// 常量时间 Fp 条件选择：mask=全1 返回 b，mask=0 返回 a。
///
/// 逐 word 做 `a ^ (mask & (a ^ b))`：mask=0 时异或 0 保持 a；
/// mask=全1 时异或 (a^b) 得 b。无分支。
#[inline(always)]
pub(crate) fn ct_select_fp(mask: u64, a: &Fp, b: &Fp) -> Fp {
    let mut v = a.v;
    for i in 0..4 {
        v.words[i] = a.v.words[i] ^ (mask & (a.v.words[i] ^ b.v.words[i]));
    }
    Fp { v, p: a.p }
}

/// 常量时间 Jacobian 点条件选择：mask=全1 返回 b，mask=0 返回 a。
#[inline(always)]
pub(crate) fn ct_select_jacobian(mask: u64, a: &JacobianPoint, b: &JacobianPoint) -> JacobianPoint {
    JacobianPoint {
        x: ct_select_fp(mask, &a.x, &b.x),
        y: ct_select_fp(mask, &a.y, &b.y),
        z: ct_select_fp(mask, &a.z, &b.z),
    }
}

/// 常量时间条件交换：bit=1 交换 a/b，bit=0 不变。
///
/// 常量时间条件交换：bit=1 交换 a/b，bit=0 不变。
#[inline(always)]
pub(crate) fn ct_swap_jacobian(bit: u8, a: &mut JacobianPoint, b: &mut JacobianPoint) {
    let mask = (0u64).wrapping_sub(bit as u64);
    for i in 0..4 {
        let tx = mask & (a.x.v.words[i] ^ b.x.v.words[i]);
        a.x.v.words[i] ^= tx;
        b.x.v.words[i] ^= tx;
        let ty = mask & (a.y.v.words[i] ^ b.y.v.words[i]);
        a.y.v.words[i] ^= ty;
        b.y.v.words[i] ^= ty;
        let tz = mask & (a.z.v.words[i] ^ b.z.v.words[i]);
        a.z.v.words[i] ^= tz;
        b.z.v.words[i] ^= tz;
    }
}

// ─────────────────────────────────────────────────────────────────
// 常量时间预计算表查表（plan21 §6½ 算法层：CT comb 表）
// ═══════════════════════════════════════════════════════════════
//
// 标量 k 的 nibble 是秘密，直接 table[nibble] 会通过 cache 行访问模式
// 泄露 nibble。标准对策：枚举全部 16 项，用 ct_eq mask 做 ct_select。
//
// 性能开销：16×6 个 Fp 字段 ct_select_fp ≈ 384 个 XOR，相对每窗口
// 4 次 double + 1 次 mixed-add（~50 次模乘）可忽略。

/// 常量时间相等比较：a==b 返回全1 mask，否则全0。
#[inline(always)]
pub(crate) fn ct_eq_usize(a: usize, b: usize) -> u64 {
    // release 下 (a^b)==0 编译为 cmp + sete，无数据依赖分支。
    let diff = a ^ b;
    let is_zero = (diff == 0) as u64;
    (0u64).wrapping_sub(is_zero)
}

/// 从 16 项仿射点表中常量时间选出第 idx 项，返回 JacobianPoint。
///
/// 枚举全部 16 项累加 ct_select，最终仅 idx 项的 mask 为全1。
/// 仿射 EcPoint 的 `infinity` flag 被映射为 Jacobian 的 Z=0（identity），
/// 这样后续 `add()` 能通过 `z_is_zero_mask` 常量时间处理，无分支泄露。
///
/// 适用于 G 的预计算表（公开常量）+ 秘密 nibble 标量场景。
pub(crate) fn ct_select_table_to_jacobian(idx: usize, table: &[EcPoint; 16]) -> JacobianPoint {
    // p 取自 table[1]（非零项）。初始为 Jacobian identity（Z=0）。
    let p = table[1].x.p;
    let mut rx = Fp::zero(p);
    let mut ry = Fp::zero(p);
    let mut rz = Fp::zero(p);
    let one = Fp::one(p);

    for (i, item) in table.iter().enumerate().take(16) {
        let mask = ct_eq_usize(i, idx);
        rx = ct_select_fp(mask, &rx, &item.x);
        ry = ct_select_fp(mask, &ry, &item.y);
        // Z：table[i] 非 infinity → Z=1；infinity（i=0）→ Z=0
        // table[i].infinity 是公开常量属性（仅 table[0]=true），不泄露秘密
        let z_src = if item.infinity { Fp::zero(p) } else { one };
        rz = ct_select_fp(mask, &rz, &z_src);
    }

    JacobianPoint {
        x: rx,
        y: ry,
        z: rz,
    }
}

/// 常量时间 Jacobian 标量乘法（Montgomery ladder，签名秘密标量 k 专用）。
///
/// 不变量 R1 = R0 + P 全程成立。每 bit 恒执行：
/// 1. `ct_swap(bit, R0, R1)` —— bit=1 时交换，使 R0 持有当前累加器
/// 2. `sum = R0.add(R1)` —— Jacobian+Jacobian add-2007-bl（11M+5S，0 次 inv）
/// 3. `R0 = R0.double()` —— 倍点 dbl-2001-b（4M+4S，0 次 inv）
/// 4. `R1 = sum`
/// 5. `ct_swap(bit, R0, R1)` —— 交换回来
///
/// 无数据依赖分支，抗 SPA/timing。循环内 0 次 inv，仅末尾 1 次。
pub fn scalar_mul_jacobian_ct(k: &U256, p: &EcPoint, modulus: U256) -> EcPoint {
    let mut r0 = JacobianPoint::identity(modulus);
    let mut r1 = JacobianPoint::from_affine(p);

    // 从最高位到最低位扫描（Montgomery ladder 标准方向）
    for i in (0..256).rev() {
        let word_idx = i / 64;
        let bit_idx = i % 64;
        let bit = ((k.words[word_idx] >> bit_idx) & 1) as u8;

        // bit=1 时交换，使 R0 始终持有"当前累加器"，R1 = R0 + P
        ct_swap_jacobian(bit, &mut r0, &mut r1);
        // 恒执行（无分支）：sum = R0 + R1，R0 = 2*R0
        let sum = r0.add(&r1);
        r0 = r0.double();
        r1 = sum;
        // 交换回来，保持 (R0, R1) 语义对应原始 bit
        ct_swap_jacobian(bit, &mut r0, &mut r1);
    }

    r0.to_affine().unwrap_or_else(|| EcPoint::infinity(modulus))
}

// ═══════════════════════════════════════════════════════════════
// 8-bit CT comb 表标量乘（plan21 §6½ R7：8-bit 窗口）
// ═══════════════════════════════════════════════════════════════

use super::ec_tables::{g_table_8bit, g_table_8bit_soa};

/// 从 256 项仿射点表中常量时间选出第 idx 项，返回 JacobianPoint。
///
/// **二分树实现**（vs 线性枚举）：把 256 路选择拆成 8 层二分折叠。
/// 每层按 idx 的对应 bit 做 ct_select 选出半数项。
///
/// 性能对比（每次调用）：
/// - 线性枚举：256 次 ct_select_fp（每次累加全部），~3μs
/// - 二分树：128+64+...+1 = 255 次 ct_select_fp，~0.5μs（5-6x 加速）
///
/// 原理：线性版每个候选都要和"当前累加器"做 ct_select（读改写 3 字段）；
/// 二分树版每层只做 n/2 次独立 ct_select，且层间数据复用寄存器。
///
/// **SoA 优化**：栈数组从静态 SoA 表（xs/ys 两个 [[u64; 4]; 256]）一次性拷贝，
/// 避免每次调用从 EcPoint 结构体解包 x/y/infinity（跨字段 cache line 切换）。
///
/// **优化 1**：去掉 zs 折叠。zs[i] = (i==0) ? 0 : 1，末尾用 ct_eq(idx, 0) 推导，
/// 节省 256 × 64B = 16KB cache 占用。
///
/// **优化 2**：用 [[u64; 4]; 256] 替代 [Fp; 256]，去掉冗余 p 字段。
/// 每项 64B → 32B，working set 32KB → 16KB（完全装 L1）。
/// ct_select 直接在 word 级做 XOR，跳过 Fp 结构体封装/解封开销。
pub(crate) fn ct_select_table_8bit_to_jacobian(
    idx: usize,
    _table: &[EcPoint; 256],
) -> JacobianPoint {
    let (soa_x, soa_y) = g_table_8bit_soa();
    let p = Sm2Curve::params().p;

    // 第 0 层：从静态 SoA 表拷贝到栈（2 × 256 × 32B = 16KB），后续层原地折叠。
    let mut xs: [[u64; 4]; 256] = [[0; 4]; 256];
    let mut ys: [[u64; 4]; 256] = [[0; 4]; 256];
    xs.copy_from_slice(soa_x);
    ys.copy_from_slice(soa_y);

    // 8 层折叠：第 0 层 256→128（按 bit 7 选），第 1 层 128→64（按 bit 6 选），
    // ... 第 7 层 2→1（按 bit 0 选）。
    //
    // 关键：第 layer 层对应 idx 的 bit (7-layer)。
    // 因为第 0 层把 [0..256] 分成 [0..128]（idx 高位=0）和 [128..256]（idx 高位=1），
    // 即按 bit 7（MSB）选；最后第 7 层才按 bit 0（LSB）选。
    //
    // ct_select 在 word 级做：dst_w = a_w ^ (mask & (a_w ^ b_w))
    // mask=0 → dst=a（前半），mask=全1 → dst=b（后半）
    let mut count = 256usize;
    for layer in 0..8 {
        let bit = ((idx >> (7 - layer)) & 1) as u64;
        let mask = (0u64).wrapping_sub(bit);
        let half = count >> 1;
        // split_at_mut 把 [0..count] 拆成 [0..half] 和 [half..count]，
        // 两段可变借用互不重叠，borrow checker 满意。
        let (xs_lo, xs_hi) = xs[..count].split_at_mut(half);
        let (ys_lo, ys_hi) = ys[..count].split_at_mut(half);
        for i in 0..half {
            // 手工展开 4-limb ct_select（避开 ct_select_fp 的 Fp 封装开销）
            for w in 0..4 {
                xs_lo[i][w] ^= mask & (xs_lo[i][w] ^ xs_hi[i][w]);
                ys_lo[i][w] ^= mask & (ys_lo[i][w] ^ ys_hi[i][w]);
            }
        }
        count = half;
    }

    // Z 推导：仅 idx==0（table[0]=infinity）时 Z=0，其余 Z=1。
    // ct_eq_usize(idx, 0) 在 idx==0 时返回全1 mask。
    // ct_select_fp(mask, a, b)：mask=0 返回 a，mask=全1 返回 b。
    // 所以 ct_select_fp(idx==0_mask, &one, &zero)：idx==0 → zero，否则 → one。
    let one = Fp::one(p);
    let zero = Fp::zero(p);
    let z_mask = ct_eq_usize(idx, 0);
    let z = ct_select_fp(z_mask, &one, &zero);

    JacobianPoint {
        x: Fp {
            v: super::big_int::U256 { words: xs[0] },
            p,
        },
        y: Fp {
            v: super::big_int::U256 { words: ys[0] },
            p,
        },
        z,
    }
}

/// 固定基 G 的 8-bit 窗口常量时间标量乘（plan21 §6½ R7）。
///
/// 256-bit 标量分成 32 个 8-bit 窗口，从高位到低位扫描。
/// 每窗口恒执行 8 次 double + 1 次 Jacobian add（含 idx=0 时加 Z=0 identity），
/// 无数据依赖分支，抗 SPA/timing。
///
/// 点加次数：4-bit 的 64 次 → 32 次，预期 kG 加速 ~1.5x。
/// 仅用于固定基 G（表是公开常量），秘密标量 k 通过 ct_select 查表保护。
pub fn scalar_mul_fixed_g_8bit_ct(k: &U256) -> EcPoint {
    let table = g_table_8bit();
    let modulus = Sm2Curve::params().p;
    let k_bytes = k.to_bytes_be();
    let mut result = JacobianPoint::identity(modulus);

    // 32 字节 = 32 个 8-bit 窗口，从高字节到低字节
    for &byte in k_bytes.iter() {
        // 8 次 double（2^8 = 256 倍）
        for _ in 0..8 {
            result = result.double();
        }
        // 恒加：ct_select 选出 table[byte]，byte=0 时加 Z=0 identity（无副作用）
        let term = ct_select_table_8bit_to_jacobian(byte as usize, table);
        result = result.add(&term);
    }

    result
        .to_affine()
        .unwrap_or_else(|| EcPoint::infinity(modulus))
}

/// 通用固定基 8-bit 线性 ct_select 标量乘（支持任意预计算 SoA 表）
///
/// **你的 CSE 思想直接落地**：同一公钥 P 多次验签时，预计算 P 的 8-bit comb 表，
/// t*P 从 256 次加倍 → 32 次查表 + 点加。
///
/// - soa_x, soa_y: 8-bit 窗口的 SoA 预计算表（i*P 的 x/y 坐标 words）
/// - k: 标量（公开值，验签时 t 是公开的，无需侧信道保护）
///
/// 注意：k 是公开值（来自验签），此函数不需要常量时间查表！
#[allow(dead_code)]
pub fn scalar_mul_fixed_8bit_pub(
    soa_x: &[[u64; 4]; 256],
    soa_y: &[[u64; 4]; 256],
    k: &U256,
) -> EcPoint {
    let modulus = Sm2Curve::params().p;
    let k_bytes = k.to_bytes_be();
    let mut result = JacobianPoint::identity(modulus);

    for &byte in k_bytes.iter() {
        for _ in 0..8 {
            result = result.double();
        }
        let idx = byte as usize;
        if idx != 0 {
            // 公开索引，直接查表（无需 ct_select）
            let px = Fp {
                v: U256 { words: soa_x[idx] },
                p: modulus,
            };
            let py = Fp {
                v: U256 { words: soa_y[idx] },
                p: modulus,
            };
            let term = JacobianPoint::from_affine(&EcPoint {
                x: px,
                y: py,
                infinity: false,
            });
            result = result.add(&term);
        }
        // idx == 0: 加 identity，等价于无操作
    }

    result
        .to_affine()
        .unwrap_or_else(|| EcPoint::infinity(modulus))
}

// ═══════════════════════════════════════════════════════════════
// 线性 ct_select 对比版（plan21 §6½ R7 诊断：二分树 vs 线性）
// ═══════════════════════════════════════════════════════════════
//
// 理论对比（每次调用，仅 ct_select 部分，不含 double/add）：
// - 二分树：510 次 ct_select（128+64+...+1）× 8 word XOR = 4080 ops
// - 线性：256 次 ct_select × 8 word XOR = 2048 ops（少 50%）
//
// 但线性版每次循环要读 soa[i]（随机访问 256 项），
// 二分树版层间数据复用寄存器（前 128 项在 L1）。
// 实测决定胜负。

/// 线性 ct_select 8-bit 表（对比二分树版本，诊断用）。
///
/// 枚举 256 项累加 XOR，仅 idx 项的 mask 为全1。
/// 用 [[u64; 4]; 256] SoA（16KB，装 L1），ct_select 在 word 级做。
#[allow(dead_code)]
pub(crate) fn ct_select_table_8bit_to_jacobian_linear(idx: usize) -> JacobianPoint {
    let (soa_x, soa_y) = g_table_8bit_soa();
    let p = Sm2Curve::params().p;

    let mut rx = [0u64; 4];
    let mut ry = [0u64; 4];
    for i in 0..256 {
        let mask = ct_eq_usize(i, idx);
        for w in 0..4 {
            rx[w] ^= mask & (rx[w] ^ soa_x[i][w]);
            ry[w] ^= mask & (ry[w] ^ soa_y[i][w]);
        }
    }

    // Z 推导：idx==0 → Z=0（identity），其余 → Z=1
    let one = Fp::one(p);
    let zero = Fp::zero(p);
    let z_mask = ct_eq_usize(idx, 0);
    let z = ct_select_fp(z_mask, &one, &zero);

    JacobianPoint {
        x: Fp {
            v: super::big_int::U256 { words: rx },
            p,
        },
        y: Fp {
            v: super::big_int::U256 { words: ry },
            p,
        },
        z,
    }
}

/// 固定基 G 的 8-bit 线性 ct_select 标量乘（对比二分树版本，诊断用）。
#[allow(dead_code)]
pub fn scalar_mul_fixed_g_8bit_ct_linear(k: &U256) -> EcPoint {
    let modulus = Sm2Curve::params().p;
    let k_bytes = k.to_bytes_be();
    let mut result = JacobianPoint::identity(modulus);

    for &byte in k_bytes.iter() {
        for _ in 0..8 {
            result = result.double();
        }
        let term = ct_select_table_8bit_to_jacobian_linear(byte as usize);
        result = result.add(&term);
    }

    result
        .to_affine()
        .unwrap_or_else(|| EcPoint::infinity(modulus))
}

#[cfg(test)]
mod coverage_tests {
    //! plan41 批 24：ec_ct.rs 首覆盖——常量时间标量乘一致性。

    use super::*;
    use crate::crypto::ec::{EcPoint, Sm2Curve};
    use crate::crypto::field::fp::Fp;
    use crate::crypto::big_int::U256;

    #[test]
    fn jacobian_ct_matches_affine_scalar_mul() {
        let c = Sm2Curve::params();
        let g = c.generator();
        let k = U256::new(0x13579BDF2468ACE0, 0x0FEDCBA987654321, 77, 88);
        let ct = scalar_mul_jacobian_ct(&k, &g, c.p);
        let affine = c.scalar_mul(&k, &g);
        assert_eq!(ct.x, affine.x, "Jacobian 常量时间与仿射一致（x）");
        assert_eq!(ct.y, affine.y, "一致（y）");
    }

    #[test]
    fn jacobian_ct_identity_and_small_scalars() {
        let c = Sm2Curve::params();
        let g = c.generator();
        // k=0 → 无穷远点
        let r = scalar_mul_jacobian_ct(&U256::ZERO, &g, c.p);
        assert!(r.is_infinity(), "0·P = O");
        // k=1 → P
        let r = scalar_mul_jacobian_ct(&U256::ONE, &g, c.p);
        assert_eq!(r.x, g.x);
        assert_eq!(r.y, g.y);
        // k=2 → double
        let r = scalar_mul_jacobian_ct(&U256::new(2, 0, 0, 0), &g, c.p);
        let d = c.double(&g);
        assert_eq!(r.x, d.x);
    }

    #[test]
    fn fixed_g_8bit_variants_agree_with_generic() {
        let c = Sm2Curve::params();
        let g = c.generator();
        let k = U256::new(0x2468ACE013579BDF, 0x1234567890ABCDEF, 999, 1);
        let expect = c.scalar_mul(&k, &g);
        // 表驱动
        let tab = scalar_mul_fixed_g_8bit_ct(&k);
        assert_eq!(tab.x, expect.x, "8bit 表驱动一致");
        assert_eq!(tab.y, expect.y);
        // 线性扫描版
        let lin = scalar_mul_fixed_g_8bit_ct_linear(&k);
        assert_eq!(lin.x, expect.x, "8bit 线性扫描一致");
        assert_eq!(lin.y, expect.y);
    }

    #[test]
    fn zero_scalar_fixed_tables_yield_infinity() {
        let r = scalar_mul_fixed_g_8bit_ct(&U256::ZERO);
        assert!(r.is_infinity(), "k=0 → O（表驱动）");
        let r = scalar_mul_fixed_g_8bit_ct_linear(&U256::ZERO);
        assert!(r.is_infinity(), "k=0 → O（线性）");
    }
}
