//! Montgomery CIOS 乘法 Rust 主路径。
//!
//! 默认路径只保留 Word-by-Word/CIOS Rust 基线；MSVC BMI2/ADX inline asm
//! 隔离在 `cios_msvc` 子模块中，避免寄存器压力风险污染主实现。

use crate::crypto::big_int::U256;

// 整块 4-round fused asm 路径（`cios_msvc.rs`）已弃用：模板语法 `[x0]` 与
// `{r8}`（positional `out("r8")` 上的占位符）在 Rust asm! 下无法编译，且寄存器
// 压力过大致使收益为负。保留文件供后续拆段复评，但当前不挂载模块。

// 分段版：只汇编化 4-limb 乘加链原语，其余保持 Rust，用于逐段定位收益。
#[cfg(all(feature = "manual-bench", target_arch = "x86_64", target_env = "msvc"))]
#[path = "cios_block_msvc.rs"]
mod cios_block_msvc;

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

fn montgomery_n0_inv(p: &U256) -> u64 {
    inv_mod_2_64_odd(p.words[0]).wrapping_neg()
}

// ── SM9 预计算常量（编译期算出，消除运行时重复计算）──────────────
//
// 这些常量在 SM9 全生命周期不变。montgomery_mul_cios 每次调用都重算
// n0_inv（6 次 wrapping_mul 循环），是最高频的纯函数浪费。
// SM9_P 与 fp.rs::SM9_P 完全一致（4 个 u64 limb, little-endian）。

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

fn add64_with_carry(a: u64, b: u64, carry: u64) -> (u64, u64) {
    let (s1, c1) = a.overflowing_add(b);
    let (s2, c2) = s1.overflowing_add(carry);
    (s2, (c1 as u64) | (c2 as u64))
}

fn subtract_p_with_head(x: [u64; 4], head: u64, p: &U256) -> U256 {
    let mut diff = [0u64; 4];
    let mut borrow = 0u64;
    for i in 0..4 {
        let (d1, b1) = x[i].overflowing_sub(p.words[i]);
        let (d2, b2) = d1.overflowing_sub(borrow);
        diff[i] = d2;
        borrow = (b1 as u64) | (b2 as u64);
    }

    // REDC 输出可能携带 1-bit head。此时即使低 256 位小于 p，真实值也是
    // head·2^256 + x，必须减 p。gmsm 的 gfpCarry 用 `borrow &^ head`
    // 做同样判断，这里保持一致，避免边界值在 Fp6/Fp12 中间态才暴露错误。
    if (borrow & !head) != 0 {
        U256::new(x[0], x[1], x[2], x[3])
    } else {
        U256::new(diff[0], diff[1], diff[2], diff[3])
    }
}

fn montgomery_r_mod_p(p: &U256) -> U256 {
    U256::ZERO.sub_mod256(p)
}

fn montgomery_r2_mod_p(p: &U256) -> U256 {
    let r = montgomery_r_mod_p(p);
    r.mul_mod(&r, p)
}

fn reduce_5_limbs_once(t: &mut [u64; 5], p: &U256) -> bool {
    let mut borrow = 0u64;
    for (i, word) in t.iter_mut().take(4).enumerate() {
        let (d1, b1) = word.overflowing_sub(p.words[i]);
        let (d2, b2) = d1.overflowing_sub(borrow);
        *word = d2;
        borrow = (b1 as u64) | (b2 as u64);
    }
    let (hi, b1) = t[4].overflowing_sub(borrow);
    t[4] = hi;
    !b1
}

#[allow(dead_code)]
fn reduce_5_limbs_to_u256(mut t: [u64; 5], p: &U256) -> U256 {
    for _ in 0..4 {
        let low = U256::new(t[0], t[1], t[2], t[3]);
        if t[4] == 0 && low.lt(p) {
            return low;
        }

        let mut candidate = t;
        if reduce_5_limbs_once(&mut candidate, p) {
            t = candidate;
        } else {
            return low;
        }
    }

    U256::new(t[0], t[1], t[2], t[3])
}

/// Montgomery CIOS 乘法：返回 a·b·R⁻¹ mod p。
///
/// 输入 `a` 和 `b` 应已在 Montgomery 域内；该函数作为 Phase 3A 独立基线，
/// 暂不替换 `Fp::mul()` 默认路径。
///
/// 踩坑记录：Montgomery 域值和普通域值长得都是 `U256`，但语义完全不同。
/// 如果把普通域 `x` 直接传给本函数，会得到 `x·y·R⁻¹` 而不是 `x·y`。
/// 所以 Phase 3 先提供独立 API + FpMont/Fp2Mont 试验类型，等 Fp2/Fp6/Fp12
/// 全链路验证后，再考虑替换主 `Fp` 热路径。
#[doc(hidden)]
#[inline]
pub fn montgomery_mul_cios_rust_baseline(a: &U256, b: &U256, p: &U256) -> U256 {
    // Word-by-Word Montgomery：每一轮 a×b[i] 后，立刻取当前低 limb
    // `T[i]` 计算 `m = T[i]·n0' mod 2^64`，再加上 `m·p` 消掉低 limb。
    // 这避免先完整算 512-bit 再另做约简，是后续汇编化的稳定语义基线。
    //
    // SM9 快速路径：用编译期预计算的 n0_inv，省去每次 6× wrapping_mul 循环。
    let n0_inv = if is_sm9_p(p) {
        SM9_N0_INV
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
/// 用于逐段 benchmark，判断「寄存器压力」与「乘加链 asm 收益」哪个是主因：
///   - blocked ≈ baseline → 乘加链 asm 在 4×4 规模无收益，LLVM 已足够；
///   - blocked < fused    → 整块 fused 的寄存器压力确实是拖累；
///   - blocked < baseline → 乘加链 asm 有真实收益，可考虑接入主路径。
pub fn montgomery_mul_cios_blocked_experiment(a: &U256, b: &U256, p: &U256) -> U256 {
    #[cfg(all(feature = "manual-bench", target_arch = "x86_64", target_env = "msvc"))]
    {
        if std::arch::is_x86_feature_detected!("bmi2") {
            let n0_inv = montgomery_n0_inv(p);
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
    // SM9 快速路径：用编译期预计算的 R²，省去 montgomery_r2_mod_p 的大数平方
    let r2 = if is_sm9_p(p) {
        SM9_MONT_R2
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

// ============================================================================
// BMI2+ADX 自动优化版：与 Rust baseline 代码完全相同，只是加了 target_feature
// 让 LLVM 知道可以用 MULX/ADCX/ADOX 指令。验证 LLVM 自动优化是否够用。
// ============================================================================

#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[inline(always)]
fn add_mul_limb_adx(acc_limb: &mut u64, x: u64, y: u64, carry: u64) -> u64 {
    let product = (x as u128) * (y as u128);
    let lo = product as u64;
    let hi = (product >> 64) as u64;
    let (sum0, c0) = lo.overflowing_add(*acc_limb);
    let (sum1, c1) = sum0.overflowing_add(carry);
    *acc_limb = sum1;
    hi.wrapping_add(c0 as u64).wrapping_add(c1 as u64)
}

#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[inline(always)]
fn add_mul_vvw_4_at_adx<const O: usize>(t: &mut [u64; 8], x: &[u64; 4], y: u64) -> u64 {
    let c0 = add_mul_limb_adx(&mut t[O], x[0], y, 0);
    let c1 = add_mul_limb_adx(&mut t[O + 1], x[1], y, c0);
    let c2 = add_mul_limb_adx(&mut t[O + 2], x[2], y, c1);
    add_mul_limb_adx(&mut t[O + 3], x[3], y, c2)
}

#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[inline(always)]
fn montgomery_wbw_round_adx<const I: usize>(
    t: &mut [u64; 8],
    a: &[u64; 4],
    b_limb: u64,
    p: &[u64; 4],
    n0_inv: u64,
    carry: &mut u64,
) {
    let c1 = add_mul_vvw_4_at_adx::<I>(t, a, b_limb);
    let m = t[I].wrapping_mul(n0_inv);
    let c2 = add_mul_vvw_4_at_adx::<I>(t, p, m);
    let (sum, c) = add64_with_carry(c1, c2, *carry);
    t[I + 4] = sum;
    *carry = c;
}

/// BMI2+ADX 自动优化版 CIOS：与 baseline 代码完全相同，
/// 只是整体标注 target_feature，让 LLVM 自由使用 MULX/ADCX/ADOX。
#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[target_feature(enable = "bmi2,adx")]
#[allow(dead_code)]
pub unsafe fn montgomery_mul_cios_bmi2_adx(a: &U256, b: &U256, p: &U256) -> U256 {
    let n0_inv = if is_sm9_p(p) {
        SM9_N0_INV
    } else {
        montgomery_n0_inv(p)
    };
    let mut t = [0u64; 8];
    let mut carry = 0u64;
    montgomery_wbw_round_adx::<0>(&mut t, &a.words, b.words[0], &p.words, n0_inv, &mut carry);
    montgomery_wbw_round_adx::<1>(&mut t, &a.words, b.words[1], &p.words, n0_inv, &mut carry);
    montgomery_wbw_round_adx::<2>(&mut t, &a.words, b.words[2], &p.words, n0_inv, &mut carry);
    montgomery_wbw_round_adx::<3>(&mut t, &a.words, b.words[3], &p.words, n0_inv, &mut carry);
    subtract_p_with_head([t[4], t[5], t[6], t[7]], carry, p)
}

/// Release-build micro-benchmark：Rust baseline CIOS vs blocked asm CIOS。
///
/// 关键：必须在 `--release` 下跑，debug build 下 LLVM 优化被禁用，
/// u128 乘法退化为函数调用，MULX asm 的对比数据完全不可信。
#[cfg(all(
    test,
    feature = "manual-bench",
    target_arch = "x86_64",
    target_env = "msvc"
))]
mod bench {
    use super::*;
    use std::time::Instant;

    #[test]
    fn cios_baseline_vs_blocked_release() {
        if !std::arch::is_x86_feature_detected!("bmi2") {
            return;
        }
        let p = U256::new(
            SM9_P_WORDS[0],
            SM9_P_WORDS[1],
            SM9_P_WORDS[2],
            SM9_P_WORDS[3],
        );
        let a = U256::new(
            0x0123_4567_89AB_CDEF,
            0xFEDC_BA98_7654_3210,
            0x0F0F_F0F0_AAAA_5555,
            0xDEAD_BEEF_CAFE_BABE,
        );
        let b = U256::new(
            0x1111_2222_3333_4444,
            0x5555_6666_7777_8888,
            0x9999_AAAA_BBBB_CCCC,
            0xDDDD_EEEE_FFFF_0001,
        );
        let iters = 1_000_000;
        let n0 = SM9_N0_INV; // 公平对比：两者都用编译期常量

        // 正确性验证（直接调底层，绕过 asm_experiment 的每次算 n0_inv）
        let r1 = montgomery_mul_cios_rust_baseline(&a, &b, &p);
        let (x, head) =
            unsafe { cios_block_msvc::montgomery_mul_cios_msvc_blocked_unchecked(&a, &b, &p, n0) };
        let r2 = subtract_p_with_head(x, head, &p);
        assert_eq!(r1.words, r2.words, "CIOS baseline vs blocked 结果不一致");
        let r3 = unsafe { montgomery_mul_cios_bmi2_adx(&a, &b, &p) };
        assert_eq!(r1.words, r3.words, "CIOS baseline vs bmi2_adx 结果不一致");

        // Rust baseline
        let t1 = Instant::now();
        let mut acc = U256::ZERO;
        for _ in 0..iters {
            acc = montgomery_mul_cios_rust_baseline(&a, &b, &p);
            std::hint::black_box(&acc);
        }
        let dur_base = t1.elapsed();

        // Blocked asm：直接调底层，用 SM9_N0_INV 常量，公平对比
        let t2 = Instant::now();
        for _ in 0..iters {
            let (x2, h2) = unsafe {
                cios_block_msvc::montgomery_mul_cios_msvc_blocked_unchecked(&a, &b, &p, n0)
            };
            acc = subtract_p_with_head(x2, h2, &p);
            std::hint::black_box(&acc);
        }
        let dur_blk = t2.elapsed();

        // BMI2+ADX 自动优化版
        let t3 = Instant::now();
        for _ in 0..iters {
            acc = unsafe { montgomery_mul_cios_bmi2_adx(&a, &b, &p) };
            std::hint::black_box(&acc);
        }
        let dur_adx = t3.elapsed();

        eprintln!(
            "\n=== CIOS Release Micro-benchmark ({iters} iters, 公平对比) ===\n\
             Rust baseline       : {dur_base:?}\n\
             Blocked asm         : {dur_blk:?}  ({:.2}x)\n\
             BMI2+ADX auto-opt   : {dur_adx:?}  ({:.2}x)",
            dur_base.as_nanos() as f64 / dur_blk.as_nanos() as f64,
            dur_base.as_nanos() as f64 / dur_adx.as_nanos() as f64,
        );
    }

    /// 批量 3 次 CIOS（模拟 Fp2 Karatsuba）：
    /// 关键实验——验证"批量让 carry chain 变长"是否让 BMI2+ADX 有优势。
    /// 单次 CIOS 时 BMI2+ADX = 1.00x（没有批量对象）。
    /// 3 次连续 CIOS 时，如果 LLVM 做了跨 CIOS 指令交错，
    /// BMI2+ADX 应该明显快于 baseline。
    #[test]
    fn cios_batch3_baseline_vs_bmi2_adx() {
        let p = U256::new(
            SM9_P_WORDS[0],
            SM9_P_WORDS[1],
            SM9_P_WORDS[2],
            SM9_P_WORDS[3],
        );
        let a = U256::new(
            0x0123_4567_89AB_CDEF,
            0xFEDC_BA98_7654_3210,
            0x0F0F_F0F0_AAAA_5555,
            0xDEAD_BEEF_CAFE_BABE,
        );
        let b = U256::new(
            0x1111_2222_3333_4444,
            0x5555_6666_7777_8888,
            0x9999_AAAA_BBBB_CCCC,
            0xDDDD_EEEE_FFFF_0001,
        );
        let c = U256::new(
            0x2222_3333_4444_5555,
            0x6666_7777_8888_9999,
            0xAAAA_BBBB_CCCC_DDDD,
            0xEEEE_FFFF_0001_1234,
        );
        let iters = 1_000_000;

        // 批量 3 次 baseline
        let t1 = Instant::now();
        let mut acc = U256::ZERO;
        for _ in 0..iters {
            let r1 = montgomery_mul_cios_rust_baseline(&a, &b, &p);
            let r2 = montgomery_mul_cios_rust_baseline(&r1, &c, &p);
            acc = montgomery_mul_cios_rust_baseline(&r2, &a, &p);
            std::hint::black_box(&acc);
        }
        let dur_base3 = t1.elapsed();

        // 批量 3 次 BMI2+ADX
        let t2 = Instant::now();
        for _ in 0..iters {
            let r1 = unsafe { montgomery_mul_cios_bmi2_adx(&a, &b, &p) };
            let r2 = unsafe { montgomery_mul_cios_bmi2_adx(&r1, &c, &p) };
            acc = unsafe { montgomery_mul_cios_bmi2_adx(&r2, &a, &p) };
            std::hint::black_box(&acc);
        }
        let dur_adx3 = t2.elapsed();

        eprintln!(
            "\n=== Batch-3 CIOS ({iters} iters, 模拟 Fp2 Karatsuba) ===\n\
             Baseline (3×CIOS) : {dur_base3:?}  ({:.1} ns/op)\n\
             BMI2+ADX (3×CIOS) : {dur_adx3:?}  ({:.1} ns/op)\n\
             ADX 加速          : {:.2}x",
            dur_base3.as_nanos() as f64 / iters as f64 / 3.0,
            dur_adx3.as_nanos() as f64 / iters as f64 / 3.0,
            dur_base3.as_nanos() as f64 / dur_adx3.as_nanos() as f64,
        );
    }

    /// 批量 9 次 CIOS（模拟 Fp6 mul 朴素 9-mul）：
    /// 如果批量 3 有收益，批量 9 应该收益更大。
    #[test]
    fn cios_batch9_baseline_vs_bmi2_adx() {
        let p = U256::new(
            SM9_P_WORDS[0],
            SM9_P_WORDS[1],
            SM9_P_WORDS[2],
            SM9_P_WORDS[3],
        );
        let inputs = [
            U256::new(
                0x0123_4567_89AB_CDEF,
                0xFEDC_BA98_7654_3210,
                0x0F0F_F0F0_AAAA_5555,
                0xDEAD_BEEF_CAFE_BABE,
            ),
            U256::new(
                0x1111_2222_3333_4444,
                0x5555_6666_7777_8888,
                0x9999_AAAA_BBBB_CCCC,
                0xDDDD_EEEE_FFFF_0001,
            ),
            U256::new(
                0x2222_3333_4444_5555,
                0x6666_7777_8888_9999,
                0xAAAA_BBBB_CCCC_DDDD,
                0xEEEE_FFFF_0001_1234,
            ),
        ];
        let iters = 500_000;

        // 批量 9 次 baseline（3×3 链式）
        let t1 = Instant::now();
        let mut acc = U256::ZERO;
        for _ in 0..iters {
            let mut r = inputs[0];
            for _j in 0..9 {
                let idx = _j % 3;
                r = montgomery_mul_cios_rust_baseline(&r, &inputs[idx], &p);
            }
            acc = r;
            std::hint::black_box(&acc);
        }
        let dur_base9 = t1.elapsed();

        // 批量 9 次 BMI2+ADX
        let t2 = Instant::now();
        for _ in 0..iters {
            let mut r = inputs[0];
            for _j in 0..9 {
                let idx = _j % 3;
                r = unsafe { montgomery_mul_cios_bmi2_adx(&r, &inputs[idx], &p) };
            }
            acc = r;
            std::hint::black_box(&acc);
        }
        let dur_adx9 = t2.elapsed();

        eprintln!(
            "\n=== Batch-9 CIOS ({iters} iters, 模拟 Fp6 mul) ===\n\
             Baseline (9×CIOS) : {dur_base9:?}  ({:.1} ns/op)\n\
             BMI2+ADX (9×CIOS) : {dur_adx9:?}  ({:.1} ns/op)\n\
             ADX 加速          : {:.2}x",
            dur_base9.as_nanos() as f64 / iters as f64 / 9.0,
            dur_adx9.as_nanos() as f64 / iters as f64 / 9.0,
            dur_base9.as_nanos() as f64 / dur_adx9.as_nanos() as f64,
        );
    }
}
