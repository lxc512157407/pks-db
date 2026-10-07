//! Montgomery CIOS 乘法核心实现（不含 benchmark）
//!
//! 默认路径只保留 Word-by-Word/CIOS Rust 基线；MSVC BMI2/ADX inline asm
// 隔离在 `cios_bmi2` 子模块中，避免寄存器压力风险污染主实现。
//!
//! 拆分自 cios.rs（Plan 21 Phase 1，铁律 2：核心逻辑 ≤400 行）。

// CIOS 内核：O/I 为 const generic（调用点仅 0/1/2/3），t 长 8、x/p 长 4，
// O+3 ≤ 6、I+4 ≤ 7 恒在界内——编译期已证明安全的密码学热核索引，
// 逐处改 get() 会破坏 add_mul_limb 的内联数据流（gmsm 对齐），文件级豁免。
#![allow(clippy::indexing_slicing)]

use crate::crypto::big_int::U256;

// 🔴-2 安全说明（09-crypto 审计）：`cios_block_msvc` 汇编路径 triple-gated，
// 三重门控保证生产构建零接触：
//   1. `feature = "manual-bench"`：Cargo feature，默认关闭（Cargo.toml
//      `[features] default = [...]` 不含 manual-bench）。用户必须显式
//      `--features manual-bench` 才编译进二进制。
//   2. `target_arch = "x86_64"` + `target_env = "msvc"`：仅 MSVC 工具链
//      启用（inline asm 语法 `asm!` 当前仅支持 MSVC；GNU/Clang 走
//      `cios_bmi2.rs` 的 `std::arch::x86_64`  intrinsics，不经过本模块）。
//   3. 运行时 `is_x86_feature_detected!("bmi2")`：`montgomery_mul_cios_asm_experiment`
//      和 `montgomery_mul_cios_blocked_experiment` 在入口处再检测 BMI2，
//      不支持时直接走 Rust 基线（不抛 panic、不 UB）。
//
// 结果：release + 非 MSVC + 无 BMI2 CPU + 未开 manual-bench 五种组合
// 均不进入汇编路径，生产构建零风险。asm 路径仅用于 Phase 3D benchmark
// 实验测量，不作为 `Fp::mul()` 默认路径（见 `montgomery_mul_cios`）。
#[cfg(all(feature = "manual-bench", target_arch = "x86_64", target_env = "msvc"))]
#[path = "cios_block_msvc.rs"]
pub(crate) mod cios_block_msvc;

// ═══════════════════════════════════════════════════════════════
// 模逆辅助
// ═══════════════════════════════════════════════════════════════

fn inv_mod_2_64_odd(x: u64) -> u64 {
    let mut inv = 1u64;
    for _ in 0..6 {
        inv = inv.wrapping_mul(2u64.wrapping_sub(x.wrapping_mul(inv)));
    }
    inv
}

/// const 版本，用于编译期预计算 SM9 常量
const fn inv_mod_2_64_odd_const(x: u64) -> u64 {
    let mut inv = 1u64;
    let mut i = 0;
    while i < 6 {
        inv = inv.wrapping_mul(2u64.wrapping_sub(x.wrapping_mul(inv)));
        i += 1;
    }
    inv
}

pub(super) fn montgomery_n0_inv(p: &U256) -> u64 {
    inv_mod_2_64_odd(p.words[0]).wrapping_neg()
}

// ═══════════════════════════════════════════════════════════════
// SM9 预计算常量（编译期算出，消除运行时重复计算）
// ═══════════════════════════════════════════════════════════════

const SM9_P_WORDS: [u64; 4] = [
    0xE56F9B27E351457D,
    0x21F2934B1A7AEEDB,
    0xD603AB4FF58EC745,
    0xB640000002A3A6F1,
];

/// SM9 的 Montgomery 常数 n0' = -p⁻¹ mod 2⁶⁴
const SM9_N0_INV: u64 = inv_mod_2_64_odd_const(SM9_P_WORDS[0]).wrapping_neg();

/// SM9 的 R² mod p（与 fp.rs::SM9_MONT_R2 一致）
const SM9_MONT_R2: U256 = U256::new(
    0x27DEA312B417E2D2,
    0x88F8105FAE1A5D3F,
    0xE479B522D6706E7B,
    0x2EA795A656F62FBD,
);

/// 判断 p 是否为 SM9 素数（走预计算快速路径）
#[inline(always)]
fn is_sm9_p(p: &U256) -> bool {
    p.words == SM9_P_WORDS
}

// ═══════════════════════════════════════════════════════════════
// SM2 预计算常量（plan21 Phase A，编译期算出）
// ═══════════════════════════════════════════════════════════════

const SM2_P_WORDS: [u64; 4] = [
    0xFFFFFFFFFFFFFFFF,
    0xFFFFFFFF00000000,
    0xFFFFFFFFFFFFFFFF,
    0xFFFFFFFEFFFFFFFF,
];

/// SM2 的 Montgomery 常数 n0' = -p⁻¹ mod 2⁶⁴
/// p.words[0] = 0xFFFF...FFFF，inv_mod_2_64(0xFFFF...FFFF) = 0xFFFF...FFFF，
/// neg 后为 1。
const SM2_N0_INV: u64 = inv_mod_2_64_odd_const(SM2_P_WORDS[0]).wrapping_neg();

/// SM2 的 R² mod p（由 calc_sm2_mont example 用 mul_mod 独立计算并验证）
///
/// 历史踩坑：原值误用 R mod p（calc 用 to_mont(1) 当作 R²，但 to_mont(1)=R mod p），
/// 导致 10000/10000 差分测试全失败。正确值 = (R mod p)² mod p。
const SM2_MONT_R2: U256 = U256::new(
    0x0000000200000003,
    0x00000002FFFFFFFF,
    0x0000000100000001,
    0x0000000400000002,
);

/// 判断 p 是否为 SM2 素数（走预计算快速路径）
#[inline(always)]
fn is_sm2_p(p: &U256) -> bool {
    p.words == SM2_P_WORDS
}

// ═══════════════════════════════════════════════════════════════
// CIOS 核心原语
// ═══════════════════════════════════════════════════════════════

#[inline(always)]
fn add_mul_limb(acc_limb: &mut u64, x: u64, y: u64, carry: u64) -> u64 {
    // 对齐 gmsm `addMulVVW` 数据流：Mul64 后分两次 Add64 吸收进位。
    // 这样让 Rust 基线和后续 ADCX/ADOX 汇编化共享同一条语义路径。
    let product = (x as u128) * (y as u128);
    let lo = product as u64;
    let hi = (product >> 64) as u64;

    let (sum0, c0) = lo.overflowing_add(*acc_limb);
    let (sum1, c1) = sum0.overflowing_add(carry);
    *acc_limb = sum1;

    hi.wrapping_add(c0 as u64).wrapping_add(c1 as u64)
}

#[inline(always)]
fn add_mul_vvw_4_at<const O: usize>(t: &mut [u64; 8], x: &[u64; 4], y: u64) -> u64 {
    let c0 = add_mul_limb(&mut t[O], x[0], y, 0);
    let c1 = add_mul_limb(&mut t[O + 1], x[1], y, c0);
    let c2 = add_mul_limb(&mut t[O + 2], x[2], y, c1);
    add_mul_limb(&mut t[O + 3], x[3], y, c2)
}

#[inline(always)]
fn montgomery_wbw_round<const I: usize>(
    t: &mut [u64; 8],
    a: &[u64; 4],
    b_limb: u64,
    p: &[u64; 4],
    n0_inv: u64,
    carry: &mut u64,
) {
    let c1 = add_mul_vvw_4_at::<I>(t, a, b_limb);
    let m = t[I].wrapping_mul(n0_inv);
    let c2 = add_mul_vvw_4_at::<I>(t, p, m);
    let (sum, c) = add64_with_carry(c1, c2, *carry);
    t[I + 4] = sum;
    *carry = c;
}

pub(super) fn add64_with_carry(a: u64, b: u64, carry: u64) -> (u64, u64) {
    let (s1, c1) = a.overflowing_add(b);
    let (s2, c2) = s1.overflowing_add(carry);
    (s2, (c1 as u64) | (c2 as u64))
}

pub(super) fn subtract_p_with_head(x: [u64; 4], head: u64, p: &U256) -> U256 {
    let mut diff = [0u64; 4];
    let mut borrow = 0u64;
    for i in 0..4 {
        let (d1, b1) = x
            .get(i)
            .copied()
            .unwrap_or(0)
            .overflowing_sub(p.words.get(i).copied().unwrap_or(0));
        let (d2, b2) = d1.overflowing_sub(borrow);
        if let Some(slot) = diff.get_mut(i) {
            *slot = d2;
        }
        borrow = (b1 as u64) | (b2 as u64);
    }

    // REDC 输出可能携带 1-bit head。此时即使低 256 位小于 p，真实值也是
    // head·2^256 + x，必须减 p。gmsm 的 gfpCarry 用 `borrow &^ head`
    // 做同样判断，这里保持一致，避免边界值在 Fp6/Fp12 中间态才暴露错误。
    //
    // CRYPTO-008 修复：常量时间选择。keep_x = (borrow & !head) != 0 时真实值已 < p 返回 x，
    // 否则返回 diff（约减后）。borrow/head 均为公开模约简中间值；用 select_words mask 选择消除分支。
    let keep_x = (borrow & !head) != 0;
    let mask = 0u64.wrapping_sub(keep_x as u64); // keep_x → 全 1 选 x，否则 0 选 diff
    let selected = U256::select_words(&x, &diff, mask);
    U256::new(selected[0], selected[1], selected[2], selected[3])
}

fn montgomery_r_mod_p(p: &U256) -> U256 {
    U256::ZERO.sub_mod256(p)
}

fn montgomery_r2_mod_p(p: &U256) -> U256 {
    let r = montgomery_r_mod_p(p);
    r.mul_mod(&r, p)
}

// ═══════════════════════════════════════════════════════════════
// CIOS 主路径
// ═══════════════════════════════════════════════════════════════

/// Montgomery CIOS 乘法：返回 a·b·R⁻¹ mod p。
///
/// 输入 `a` 和 `b` 应已在 Montgomery 域内；该函数作为 Phase 3A 独立基线，
/// 暂不替换 `Fp::mul()` 默认路径。
///
/// 踩坑记录：Montgomery 域值和普通域值长得都是 `U256`，但语义完全不同。
/// 如果把普通域 `x` 直接传给本函数，会得到 `x·y·R⁻¹` 而不是 `x·y`。
#[doc(hidden)]
#[inline]
pub fn montgomery_mul_cios_rust_baseline(a: &U256, b: &U256, p: &U256) -> U256 {
    // Word-by-Word Montgomery：每一轮 a×b[i] 后，立刻取当前低 limb
    // `T[i]` 计算 `m = T[i]·n0' mod 2^64`，再加上 `m·p` 消掉低 limb。
    // 这避免先完整算 512-bit 再另做约简，是后续汇编化的稳定语义基线。
    //
    // SM9/SM2 快速路径：用编译期预计算的 n0_inv，省去每次 6× wrapping_mul 循环。
    let n0_inv = if is_sm9_p(p) {
        SM9_N0_INV
    } else if is_sm2_p(p) {
        SM2_N0_INV
    } else {
        montgomery_n0_inv(p)
    };
    let mut t = [0u64; 8];
    let mut carry = 0u64;

    montgomery_wbw_round::<0>(&mut t, &a.words, b.words[0], &p.words, n0_inv, &mut carry);
    montgomery_wbw_round::<1>(&mut t, &a.words, b.words[1], &p.words, n0_inv, &mut carry);
    montgomery_wbw_round::<2>(&mut t, &a.words, b.words[2], &p.words, n0_inv, &mut carry);
    montgomery_wbw_round::<3>(&mut t, &a.words, b.words[3], &p.words, n0_inv, &mut carry);

    subtract_p_with_head([t[4], t[5], t[6], t[7]], carry, p)
}

/// Phase 3D 汇编实验路由：当前指向分段版（blocked）。
///
/// 历史：原指向整块 4-round fused asm（`cios_msvc`），但该路径模板语法在 Rust
/// asm! 下无法编译、寄存器压力过大致使收益为负，已弃用。现统一改走分段版，
/// 让既有 benchmark 自动测量新的 blocked 路径。
///
/// 该函数不替换默认 `Fp::mul()` 热路径，只用于 benchmark 和后续接入复评。
pub fn montgomery_mul_cios_asm_experiment(a: &U256, b: &U256, p: &U256) -> U256 {
    #[cfg(all(feature = "manual-bench", target_arch = "x86_64", target_env = "msvc"))]
    {
        if std::arch::is_x86_feature_detected!("bmi2") {
            let n0_inv = montgomery_n0_inv(p);
            // SAFETY: `montgomery_mul_cios_msvc_blocked_unchecked` 要求 BMI2（mulx），
            // 进入此分支前已通过 `is_x86_feature_detected!("bmi2")` 运行时检测；且本路径
            // 仅在 `feature = "manual-bench" + x86_64 + msvc` 下编译。`a`/`b`/`p` 为合法
            // `U256`，`n0_inv = montgomery_n0_inv(p)` 为对应模数的 Montgomery 因子，满足
            // 该 unsafe fn 的 # Safety 约定。
            let (x, head) = unsafe {
                cios_block_msvc::montgomery_mul_cios_msvc_blocked_unchecked(a, b, p, n0_inv)
            };
            return subtract_p_with_head(x, head, p);
        }
    }

    #[allow(unreachable_code)]
    montgomery_mul_cios_rust_baseline(a, b, p)
}

/// Phase 3D 分段实验路由：只汇编化 4-limb 乘加链原语，m 计算/carry 合并保持 Rust。
///
/// 用于逐段 benchmark，判断「寄存器压力」与「乘加链 asm 收益」哪个是主因。
pub fn montgomery_mul_cios_blocked_experiment(a: &U256, b: &U256, p: &U256) -> U256 {
    #[cfg(all(feature = "manual-bench", target_arch = "x86_64", target_env = "msvc"))]
    {
        if std::arch::is_x86_feature_detected!("bmi2") {
            let n0_inv = montgomery_n0_inv(p);
            // SAFETY: `montgomery_mul_cios_msvc_blocked_unchecked` 要求 BMI2（mulx），
            // 进入此分支前已通过 `is_x86_feature_detected!("bmi2")` 运行时检测；且本路径
            // 仅在 `feature = "manual-bench" + x86_64 + msvc` 下编译。`a`/`b`/`p` 为合法
            // `U256`，`n0_inv = montgomery_n0_inv(p)` 为对应模数的 Montgomery 因子，满足
            // 该 unsafe fn 的 # Safety 约定。
            let (x, head) = unsafe {
                cios_block_msvc::montgomery_mul_cios_msvc_blocked_unchecked(a, b, p, n0_inv)
            };
            return subtract_p_with_head(x, head, p);
        }
    }

    #[allow(unreachable_code)]
    montgomery_mul_cios_rust_baseline(a, b, p)
}

pub fn montgomery_mul_cios(a: &U256, b: &U256, p: &U256) -> U256 {
    #[cfg(all(feature = "manual-bench", target_arch = "x86_64", target_env = "msvc"))]
    {
        montgomery_mul_cios_asm_experiment(a, b, p)
    }

    #[cfg(not(all(feature = "manual-bench", target_arch = "x86_64", target_env = "msvc")))]
    {
        montgomery_mul_cios_rust_baseline(a, b, p)
    }
}

/// 转入 Montgomery 域：x → xR mod p。
pub fn to_montgomery(x: &U256, p: &U256) -> U256 {
    // SM9/SM2 快速路径：用编译期预计算的 R²，省去 montgomery_r2_mod_p 的大数平方
    let r2 = if is_sm9_p(p) {
        SM9_MONT_R2
    } else if is_sm2_p(p) {
        SM2_MONT_R2
    } else {
        montgomery_r2_mod_p(p)
    };
    montgomery_mul_cios(x, &r2, p)
}

/// 转出 Montgomery 域：xR → x mod p。
pub fn from_montgomery(x: &U256, p: &U256) -> U256 {
    montgomery_mul_cios(x, &U256::ONE, p)
}

/// Montgomery 域平方：a²R⁻¹ mod p。
pub fn montgomery_sqr_cios(a: &U256, p: &U256) -> U256 {
    montgomery_mul_cios(a, a, p)
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use crate::crypto::big_int::U256;

    /// 小素数 p = 2^61 - 1（Mersenne），R = 2^256
    fn p61() -> U256 {
        U256::from_bytes_be(&((1u64 << 61) - 1).to_be_bytes()).expect("p")
    }

    fn u(x: u64) -> U256 {
        U256::from_bytes_be(&x.to_be_bytes()).expect("u64")
    }

    /// 三实现一致性：baseline / blocked_experiment / asm_experiment 同输入同结果
    #[test]
    fn cios_three_impls_agree() {
        let p = p61();
        for (a, b) in [(u(12345), u(6789)), (u(0), u(99)), (u(1), u(1)), ((&u(2)).mul_mod(&u(30), &p), u(7))] {
            let r1 = montgomery_mul_cios_rust_baseline(&a, &b, &p);
            let r2 = montgomery_mul_cios_blocked_experiment(&a, &b, &p);
            let r3 = montgomery_mul_cios_asm_experiment(&a, &b, &p);
            assert_eq!(r1, r2, "blocked 与 baseline 一致");
            assert_eq!(r1, r3, "asm 路由与 baseline 一致");
            // 域契约：mul_cios(a,b)=abR⁻¹；roundtrip 形式 mul_cios(to(a),b)=ab mod p
            let roundtrip = montgomery_mul_cios(&to_montgomery(&a, &p), &b, &p);
            assert_eq!(roundtrip, a.mul_mod(&b, &p), "roundtrip = a*b mod p");
        }
    }

    /// Montgomery 域往返：to → mul(1) → from 还原原值
    #[test]
    fn montgomery_roundtrip_domain() {
        let p = p61();
        let x = u(987654321);
        let mr = to_montgomery(&x, &p);
        let back = from_montgomery(&mr, &p);
        assert_eq!(back, x, "入域出域往返还原");
    }

    /// to_montgomery 语义：xR mod p
    #[test]
    fn to_montgomery_is_x_times_r() {
        let p = p61();
        let x = u(42);
        // R mod p = 2^256 mod (2^61-1) = 2^(256 mod 61) = 2^12（周期性）
        // 用 mul_mod 基准直接验证
        let expected = x.mul_mod(&to_montgomery(&U256::ONE, &p), &p);
        assert_eq!(to_montgomery(&x, &p), expected);
    }

    /// sqr：a²R⁻¹，Montgomery 域内自乘
    #[test]
    fn montgomery_sqr_matches_mul() {
        let p = p61();
        let a = u(555);
        assert_eq!(montgomery_sqr_cios(&a, &p), montgomery_mul_cios(&a, &a, &p));
        // 域一致性：sqr(入域(a)) = 入域(a² mod p)
        let ma = to_montgomery(&a, &p);
        let sq = montgomery_sqr_cios(&ma, &p);
        assert_eq!(from_montgomery(&sq, &p), a.mul_mod(&a, &p));
    }

    /// SM2 素数快速路径：预计算常量与通用路径一致
    #[test]
    fn sm2_fast_path_matches_generic() {
        // SM2 p（GB/T 32918.5-2017）
        let p_bytes: [u8; 32] = [
            0xFF, 0xFF, 0xFE, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
            0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0x00, 0x00,
            0xFF, 0xFF, 0xFF, 0xFF,
        ];
        let p = U256::from_bytes_be(&p_bytes).expect("sm2 p");
        let a = u(123456789);
        let b = u(987654321);
        // is_sm2_p 命中时走 SM2_N0_INV / SM2_MONT_R2 预计算（roundtrip 契约对拍）
        let lhs = to_montgomery(&a, &p);
        let fast = montgomery_mul_cios(&lhs, &b, &p);
        assert_eq!(fast, a.mul_mod(&b, &p), "SM2 快速路径与基准一致");
        let mr = to_montgomery(&a, &p);
        assert_eq!(from_montgomery(&mr, &p), a, "SM2 域往返");
    }

    /// 边界：a=0 / b=0 / a=b=p-1
    #[test]
    fn cios_boundary_values() {
        let p = p61();
        assert_eq!(montgomery_mul_cios(&U256::ZERO, &u(5), &p), U256::ZERO);
        assert_eq!(montgomery_mul_cios(&u(5), &U256::ZERO, &p), U256::ZERO);
        let pm1 = (&p).sub_mod(&u(1), &p);
        // (p-1)² mod p = 1（roundtrip 契约）
        let m_pm1 = to_montgomery(&pm1, &p);
        assert_eq!(montgomery_mul_cios(&m_pm1, &pm1, &p), U256::ONE);
    }
}
