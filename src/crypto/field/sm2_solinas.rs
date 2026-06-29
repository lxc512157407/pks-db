//! SM2 素数特化快速模约简（Solinas 式，plan21 R2）
//!
//! SM2 素数 p = 2^256 - 2^224 - 2^96 + 2^64 - 1 的稀疏形式可用
//! Solinas 式快速约简——零乘法，仅移位+加减。
//!
//! 数学原理：因为 2^256 ≡ 2^224 + 2^96 - 2^64 + 1 (mod p)，
//! 设 β = 2^32，则 β^8 ≡ β^7 + β^3 - β^2 + 1 (mod p)。
//! 对 512-bit 乘积按 32-bit 分块 a[0..15]，利用预推导的系数矩阵
//! 将高位 a[8..15] 一次折叠到低位 a[0..7]，再进位传播 + 条件减 p。
//! 相比通用 mod_reduce 的 256 次条件减法，仅需一次矩阵折叠 + 进位传播。

use crate::crypto::big_int::{U256, U512};

/// SM2 素数 p（小端 64-bit 字）
const SM2_P_WORDS: [u64; 4] = [
    0xFFFFFFFFFFFFFFFF,
    0xFFFFFFFF00000000,
    0xFFFFFFFFFFFFFFFF,
    0xFFFFFFFEFFFFFFFF,
];

/// 单轮进位传播 + 进位折叠（合并以减少函数调用开销）
///
/// 先将 r[0..7] 归约到 [0, 2^32)（进位传给 r[8]），
/// 再用 β^8 ≡ β^7 + β^3 - β^2 + 1 把 r[8] 折叠回 r[0..7]。
///
/// 优化（plan21 Solinas）：`r[i] &= 0xFFFFFFFF` 等价于 `r[i] -= (r[i] >> 32) << 32`，
/// 对正负 i64 都成立（位运算清除高 32 位 = 减去高位 × 2^32），省 1 op/iteration。
#[inline(always)]
fn carry_and_fold(r: &mut [i64; 9]) {
    // 进位传播：r[i] 归约到 [0, 2^32)，商传给 r[i+1]
    for i in 0..8 {
        let q = r[i] >> 32;
        r[i] &= 0xFFFFFFFF;
        r[i + 1] += q;
    }
    // 进位折叠：carry·β^8 ≡ carry·(β^7 + β^3 - β^2 + β^0)
    let c = r[8];
    r[0] += c;
    r[2] -= c;
    r[3] += c;
    r[7] += c;
    r[8] = 0;
}

/// 纯进位传播（末轮，不再折叠）
#[inline(always)]
fn carry_only(r: &mut [i64; 9]) {
    for i in 0..8 {
        let q = r[i] >> 32;
        r[i] &= 0xFFFFFFFF;
        r[i + 1] += q;
    }
}

/// SM2 快速约简：512-bit 乘积 → 256-bit mod SM2_P
///
/// 利用 SM2 素数的 Solinas 稀疏形式，一次 32-bit 矩阵折叠 + 2 次进位折叠。
/// 零乘法（仅移位+加减），比通用 mod_reduce（256 次条件减）快 3-5x。
///
/// 系数矩阵推导：β^k (k=8..15) 展开为 β^0..β^7 的线性组合，
/// 递推关系 β^k = β^(k-1) + β^(k-5) - β^(k-6) + β^(k-8)。
///
/// 常量时间：折叠和进位传播均为固定循环，条件减用 mask，无数据依赖分支。
pub fn sm2_fast_reduce(c: &U512) -> U256 {
    // 提取 16 个 32-bit 块（小端序，a[0] 最低）
    // 用 u64 存储 32-bit 值，无需 cast 到 i128
    let mut a = [0u64; 16];
    for i in 0..8 {
        a[2 * i] = c.words[i] & 0xFFFFFFFF;
        a[2 * i + 1] = c.words[i] >> 32;
    }

    // 一次矩阵折叠：r[i] = a[i] + Σ a[k]·f(k)[i]
    // 用 i64 存储以处理负数项（r[2] 有减法）。
    // 数据范围：r[i] 最大 ~14×(2^32-1) ≈ 2^36，i64（±2^63）余量 2^27 倍，安全。
    let mut r = [0i64; 9];
    r[0] = a[0] as i64
        + a[8] as i64
        + a[9] as i64
        + a[10] as i64
        + a[11] as i64
        + a[12] as i64
        + 2 * a[13] as i64
        + 2 * a[14] as i64
        + 2 * a[15] as i64;
    r[1] = a[1] as i64
        + a[9] as i64
        + a[10] as i64
        + a[11] as i64
        + a[12] as i64
        + a[13] as i64
        + 2 * a[14] as i64
        + 2 * a[15] as i64;
    r[2] = a[2] as i64 - a[8] as i64 - a[9] as i64 - a[13] as i64 - a[14] as i64;
    r[3] = a[3] as i64
        + a[8] as i64
        + a[11] as i64
        + a[12] as i64
        + 2 * a[13] as i64
        + a[14] as i64
        + a[15] as i64;
    r[4] =
        a[4] as i64 + a[9] as i64 + a[12] as i64 + a[13] as i64 + 2 * a[14] as i64 + a[15] as i64;
    r[5] = a[5] as i64 + a[10] as i64 + a[13] as i64 + a[14] as i64 + 2 * a[15] as i64;
    r[6] = a[6] as i64 + a[11] as i64 + a[14] as i64 + a[15] as i64;
    r[7] = a[7] as i64
        + a[8] as i64
        + a[9] as i64
        + a[10] as i64
        + a[11] as i64
        + 2 * a[12] as i64
        + 2 * a[13] as i64
        + 2 * a[14] as i64
        + 3 * a[15] as i64;

    // 进位传播 + 折叠（2 轮 carry_and_fold + 1 轮 carry_only，常量时间）
    // 实验：原 3+1 轮，试减为 2+1 轮（plan21 Solinas 优化实验）
    carry_and_fold(&mut r);
    carry_and_fold(&mut r);
    carry_only(&mut r);

    // 组装 256-bit 结果（r[0..8] 每个 ∈ [0, 2^32)）
    let result = U256::new(
        r[0] as u64 | ((r[1] as u64) << 32),
        r[2] as u64 | ((r[3] as u64) << 32),
        r[4] as u64 | ((r[5] as u64) << 32),
        r[6] as u64 | ((r[7] as u64) << 32),
    );

    // 常量时间条件减 p（2+1 轮折叠后 result < 2p，最多 1 次）
    // 实验：原 2 次（result < 3p），试减为 1 次（plan21 Solinas 优化实验）
    // borrow=0 → result >= p → 提交 diff；borrow=1 → 保留原值
    let mut words = result.words;
    for _ in 0..1 {
        let mut diff = [0u64; 4];
        let mut borrow = 0u64;
        for i in 0..4 {
            let (d1, b1) = words[i].overflowing_sub(SM2_P_WORDS[i]);
            let (d2, b2) = d1.overflowing_sub(borrow);
            diff[i] = d2;
            borrow = (b1 as u64) | (b2 as u64);
        }
        // borrow=0 → mask=全1（选 diff）；borrow=1 → mask=0（保留 words）
        let mask = 0u64.wrapping_sub(1 - borrow);
        for i in 0..4 {
            words[i] = (diff[i] & mask) | (words[i] & !mask);
        }
    }

    U256::new(words[0], words[1], words[2], words[3])
}

/// SM2 融合模乘：256×256→512 宽乘 + Solinas 约简，单函数内联。
///
/// 将 mul_wide 和 sm2_fast_reduce 合并到一个函数体，消除 U512（64 字节）
/// 跨函数边界的栈传递。编译器可将宽乘结果 [u64; 8] 保持在线寄存器中。
///
/// 实验动机（plan21 Solinas 深度优化）：modmul=20ns，mul_wide≈5ns、reduce≈15ns。
/// LTO=true 下编译器虽可内联，但 U512 结构体的隐式指针返回约定可能阻碍寄存器分配。
#[inline(always)]
pub(crate) fn sm2_modmul_fused_impl(a: &U256, b: &U256) -> U256 {
    // ── Phase 1: schoolbook 256×256 → [u64; 8]（内联，无 U512 封装）──
    let aw = a.words;
    let bw = b.words;
    let mut wide = [0u64; 8];
    for i in 0..4 {
        let mut carry: u128 = 0;
        for j in 0..4 {
            let prod = (aw[i] as u128) * (bw[j] as u128) + (wide[i + j] as u128) + carry;
            wide[i + j] = prod as u64;
            carry = prod >> 64;
        }
        wide[i + 4] = carry as u64;
    }

    // ── Phase 2: Solinas 约简（从 [u64; 8] 直接折叠，无 U512 中间体）──
    let mut limbs = [0u64; 16];
    for i in 0..8 {
        limbs[2 * i] = wide[i] & 0xFFFFFFFF;
        limbs[2 * i + 1] = wide[i] >> 32;
    }

    let mut r = [0i64; 9];
    r[0] = limbs[0] as i64
        + limbs[8] as i64
        + limbs[9] as i64
        + limbs[10] as i64
        + limbs[11] as i64
        + limbs[12] as i64
        + 2 * limbs[13] as i64
        + 2 * limbs[14] as i64
        + 2 * limbs[15] as i64;
    r[1] = limbs[1] as i64
        + limbs[9] as i64
        + limbs[10] as i64
        + limbs[11] as i64
        + limbs[12] as i64
        + limbs[13] as i64
        + 2 * limbs[14] as i64
        + 2 * limbs[15] as i64;
    r[2] =
        limbs[2] as i64 - limbs[8] as i64 - limbs[9] as i64 - limbs[13] as i64 - limbs[14] as i64;
    r[3] = limbs[3] as i64
        + limbs[8] as i64
        + limbs[11] as i64
        + limbs[12] as i64
        + 2 * limbs[13] as i64
        + limbs[14] as i64
        + limbs[15] as i64;
    r[4] = limbs[4] as i64
        + limbs[9] as i64
        + limbs[12] as i64
        + limbs[13] as i64
        + 2 * limbs[14] as i64
        + limbs[15] as i64;
    r[5] = limbs[5] as i64
        + limbs[10] as i64
        + limbs[13] as i64
        + limbs[14] as i64
        + 2 * limbs[15] as i64;
    r[6] = limbs[6] as i64 + limbs[11] as i64 + limbs[14] as i64 + limbs[15] as i64;
    r[7] = limbs[7] as i64
        + limbs[8] as i64
        + limbs[9] as i64
        + limbs[10] as i64
        + limbs[11] as i64
        + 2 * limbs[12] as i64
        + 2 * limbs[13] as i64
        + 2 * limbs[14] as i64
        + 3 * limbs[15] as i64;

    carry_and_fold(&mut r);
    carry_and_fold(&mut r);
    carry_only(&mut r);

    let result = U256::new(
        r[0] as u64 | ((r[1] as u64) << 32),
        r[2] as u64 | ((r[3] as u64) << 32),
        r[4] as u64 | ((r[5] as u64) << 32),
        r[6] as u64 | ((r[7] as u64) << 32),
    );

    let mut words = result.words;
    {
        let mut diff = [0u64; 4];
        let mut borrow = 0u64;
        for i in 0..4 {
            let (d1, b1) = words[i].overflowing_sub(SM2_P_WORDS[i]);
            let (d2, b2) = d1.overflowing_sub(borrow);
            diff[i] = d2;
            borrow = (b1 as u64) | (b2 as u64);
        }
        let mask = 0u64.wrapping_sub(1 - borrow);
        for i in 0..4 {
            words[i] = (diff[i] & mask) | (words[i] & !mask);
        }
    }

    U256::new(words[0], words[1], words[2], words[3])
}
