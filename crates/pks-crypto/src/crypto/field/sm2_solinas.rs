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

// 密码学核心模块：数组索引边界恒定（0..8, 0..4 等），clippy indexing_slicing 警告不影响安全性
#![allow(clippy::indexing_slicing)]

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

    // 进位传播 + 折叠（3 轮 carry_and_fold + 1 轮 carry_only，常量时间）
    carry_and_fold(&mut r);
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

    // 常量时间条件减 p（3+1 轮折叠后 result < 3p，最多 2 次）
    // borrow=0 → result >= p → 提交 diff；borrow=1 → 保留原值
    let mut words = result.words;
    for _ in 0..2 {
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

// ═══════════════════════════════════════════════════════════════
// 融合模乘 / 专用平方（Phase 1 宽乘 + Phase 2 Solinas 约简）
// ═══════════════════════════════════════════════════════════════

/// Solinas 约简：[u64; 8] 宽乘积 → 256-bit mod SM2_P（Phase 2 公共逻辑）。
///
/// 被 `sm2_modmul_fused_impl`（通用模乘）和 `sm2_modsqr_fused_impl`（专用平方）
/// 共享。铁律 22：提取公共约简逻辑消除重复。
#[inline(always)]
fn solinas_reduce_wide(wide: [u64; 8]) -> U256 {
    // 拆分为 16 个 32-bit 块（小端序）
    let mut limbs = [0u64; 16];
    for i in 0..8 {
        limbs[2 * i] = wide[i] & 0xFFFFFFFF;
        limbs[2 * i + 1] = wide[i] >> 32;
    }

    // 一次矩阵折叠（与 sm2_fast_reduce 相同的系数矩阵）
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
    carry_and_fold(&mut r);
    carry_only(&mut r);

    let result = U256::new(
        r[0] as u64 | ((r[1] as u64) << 32),
        r[2] as u64 | ((r[3] as u64) << 32),
        r[4] as u64 | ((r[5] as u64) << 32),
        r[6] as u64 | ((r[7] as u64) << 32),
    );

    // 常量时间条件减 p（3+1 轮折叠后 result < 3p，最多 2 次）
    let mut words = result.words;
    for _ in 0..2 {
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

/// SM2 融合模乘：256×256→512 宽乘 + Solinas 约简，单函数内联。
///
/// 将 mul_wide 和 sm2_fast_reduce 合并到一个函数体，消除 U512（64 字节）
/// 跨函数边界的栈传递。编译器可将宽乘结果 [u64; 8] 保持在线寄存器中。
#[inline(always)]
pub(crate) fn sm2_modmul_fused_impl(a: &U256, b: &U256) -> U256 {
    // ── Phase 1: schoolbook 256×256 → [u64; 8]（内联，无 U512 封装）──
    // 16 次 64-bit 乘法（4×4 全矩阵）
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

    // ── Phase 2: Solinas 约简 ──
    solinas_reduce_wide(wide)
}

/// SM2 专用平方模乘：a² mod p（10 次乘法，vs 模乘的 16 次）。
///
/// 利用平方对称性 a[i]·a[j] = a[j]·a[i]：
/// - 对角线项 a[i]²：4 次（直接加 1 次）
/// - 交叉项 a[i]·a[j] (i<j)：6 次（加 2 次实现 ×2）
///   - 总计 10 次 64-bit 乘法，比通用模乘省 37.5%。
///
/// 进位安全性：每次 (prod + wide[pos] + carry) 的总和 < 2^128-1，
/// 与 mul 的 schoolbook 循环相同的数学界限，不会 u128 溢出。
#[inline(always)]
pub(crate) fn sm2_modsqr_fused_impl(a: &U256) -> U256 {
    let aw = a.words;
    let mut wide = [0u64; 8];

    // ── Phase 1: 专用平方（上三角 schoolbook）──
    // 外循环 i=0..3，内循环 j=i..3
    // i==j（对角线）：加 1 次 a[i]²
    // i<j（交叉项）：加 2 次 a[i]*a[j]，利用 a[i]*a[j]=a[j]*a[i] 对称性
    for i in 0..4 {
        let mut carry: u128 = 0;

        // 对角线 j=i：a[i]² 加到 wide[2i]
        let prod = (aw[i] as u128) * (aw[i] as u128);
        let sum = (wide[2 * i] as u128) + prod + carry;
        wide[2 * i] = sum as u64;
        carry = sum >> 64;

        // 上三角 j>i：a[i]*a[j] 加两次（×2）到 wide[i+j]
        // 进位修正（CRYPTO-005）：第一次加的进位 carry1 是 position i+j 的溢出，
        // 必须传播到 i+j+1，不能加回 i+j。第二次加只引入 prod，
        // 两次的进位累加后传给下一位置。
        for j in (i + 1)..4 {
            let prod = (aw[i] as u128) * (aw[j] as u128);
            // 第一次加 prod（含来自前一位置的进位）
            let sum = (wide[i + j] as u128) + prod + carry;
            wide[i + j] = sum as u64;
            let carry1 = sum >> 64;
            // 第二次加 prod（实现 ×2），两次进位累加传给下一位置
            let sum = (wide[i + j] as u128) + prod;
            wide[i + j] = sum as u64;
            carry = carry1 + (sum >> 64);
        }

        // 剩余进位传播到高位（固定迭代，消除数据依赖的变时间循环）
        //
        // 🔴-2 修复（09-crypto 审计）：原 `while carry != 0 && pos < 8` 的循环边界依赖
        // carry，而 carry 派生自 `aw[i]*aw[i] + 前位进位`（64位乘法+加法溢出不可忽略），
        // 因此循环迭代次数（0~4，取决于 secret 相关的中间点坐标）泄漏 scalar 位信息。
        // 改用固定 for 循环无条件传播 carry=0 的情况（sum = wide[pos] + 0 = wide[pos]），
        // 迭代次数恒为 4-i（仅依赖循环变量 i，与秘密输入无关）。
        //
        // 反证尝试（均失败）：
        //  - carry 几乎总为 0，循环不执行？❌ 64位乘加溢出概率不可忽略。
        //  - SM2 曲线阶为素数，子群无小阶因子，carry 不携带 scalar 信息？❌ carry 依赖
        //    的是**中间点坐标**（field element），是 scalar 的函数。
        //  - ct_swap 保证中间点不可观测所以时间泄漏无关？⚠️ ct_swap 防寄存器/cache 层面
        //    的值泄漏，但 while carry 的循环次数差仍可通过计时测出（power/timing 侧信道）。
        // 固定迭代传播 carry（常量时间要求，见上方审计备注）；pos 仅作 wide 索引属刻意
        #[allow(clippy::needless_range_loop)]
        for pos in i + 4..8 {
            let sum = (wide[pos] as u128) + carry;
            wide[pos] = sum as u64;
            carry = sum >> 64;
        }
    }

    // ── Phase 2: Solinas 约简（与模乘共享）──
    solinas_reduce_wide(wide)
}
