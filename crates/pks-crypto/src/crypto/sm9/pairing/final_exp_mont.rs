//! 最终幂指数 Montgomery 域实现
//!
//! 策略：入口把 Fp12 转 Fp12Mont，在 Montgomery 域内跑完整 easy+hard
//! 幂链（避免每次 Fp::mul 的 4× Montgomery roundtrip），出口转回 Fp12。
//!
//! 性能来源（两层优化叠加）：
//! 1. Montgomery 域内消除每步 roundtrip
//! 2. Frobenius 线性变换（预计算 γ₁/γ₂/δ）把 pow(p) 的 256 次循环
//!    降为 O(1) 线性映射，final_exp 总 Frobenius 成本从 ~256000 次
//!    Fp mul 降到 ~300 次 + 入口预计算 ~768 次。

use std::sync::OnceLock;

use super::super::super::big_int::U256;
use super::super::super::field::montgomery::{Fp2Mont, Fp6Mont, Fp12Mont};
use super::super::super::field::{Fp, Fp2, Fp6, Fp12};

// ── SM9 最终幂硬部分常量（与 mod.rs 一致）─────────────────────────
const SM9_A3: u128 = 0x0002_4000_0000_0215_D941;
const SM9_A2: u128 = 0xD800_0000_0190_62ED_0000_B98B_0CB2_7659;
const SM9_NINE: u128 = 9;

// ── SM9 Frobenius 预计算指数（编译期常量）─────────────────────────
//
// (p-1)/3 和 (p-1)/2：用于入口一次性算 γ₁ = u^{(p-1)/3} 和
// δ = v^{(p-1)/2}。p 是 SM9 固定素数，这两个指数也固定，硬编码省去
// 运行时大数除法。

/// SM9 素数 p
const SM9_P: U256 = U256::new(
    0xE56F9B27E351457D,
    0x21F2934B1A7AEEDB,
    0xD603AB4FF58EC745,
    0xB640000002A3A6F1,
);

/// (p-1)/3 — 用于 γ₁ = u^{(p-1)/3}
const SM9_P_M1_DIV3: U256 = U256::new(
    0x4C7A890D4BC5C1D4,
    0xB5FB866E5E28FA49,
    0xF201391AA72F97C1,
    0x3CC0000000E137A5,
);

/// (p-1)/2 — 用于 δ = v^{(p-1)/2}
const SM9_P_M1_DIV2: U256 = U256::new(
    0xF2B7CD93F1A8A2BE,
    0x90F949A58D3D776D,
    0xEB01D5A7FAC763A2,
    0x5B2000000151D378,
);

// ── Fp12 ↔ Fp12Mont 转换 ────────────────────────────────────────

/// 普通域 Fp12 → Montgomery 域 Fp12Mont（入口转换，仅调 1 次）
fn fp12_to_mont(f: &Fp12) -> Fp12Mont {
    let p = f.a.a.a.p;
    Fp12Mont::new(
        (
            (f.a.a.a.v, f.a.a.b.v),
            (f.a.b.a.v, f.a.b.b.v),
            (f.a.c.a.v, f.a.c.b.v),
        ),
        (
            (f.b.a.a.v, f.b.a.b.v),
            (f.b.b.a.v, f.b.b.b.v),
            (f.b.c.a.v, f.b.c.b.v),
        ),
        p,
    )
}

/// Montgomery 域 Fp12Mont → 普通域 Fp12（出口转换，仅调 1 次）
fn fp12_from_mont(f: &Fp12Mont) -> Fp12 {
    let (a, b) = f.to_u256_pair();
    let p = f.p();
    Fp12 {
        a: Fp6 {
            a: Fp2 {
                a: Fp::new(a.0.0, p),
                b: Fp::new(a.0.1, p),
            },
            b: Fp2 {
                a: Fp::new(a.1.0, p),
                b: Fp::new(a.1.1, p),
            },
            c: Fp2 {
                a: Fp::new(a.2.0, p),
                b: Fp::new(a.2.1, p),
            },
        },
        b: Fp6 {
            a: Fp2 {
                a: Fp::new(b.0.0, p),
                b: Fp::new(b.0.1, p),
            },
            b: Fp2 {
                a: Fp::new(b.1.0, p),
                b: Fp::new(b.1.1, p),
            },
            c: Fp2 {
                a: Fp::new(b.2.0, p),
                b: Fp::new(b.2.1, p),
            },
        },
    }
}

// ── Frobenius 预计算常数 ────────────────────────────────────────
//
// γ₁ = u^{(p-1)/3}：Fp2 中的三次单位根，Fp6 Frobenius 的 b 槽系数
// γ₂ = γ₁²：Fp6 Frobenius 的 c 槽系数
// δ  = v^{(p-1)/2}：Fp12 Frobenius 的 w→w^p 系数
//
// 这三个值在 SM9 全生命周期固定不变（纯函数，输入固定）。
// 用 OnceLock 进程级缓存：首次访问算一次，之后永远返回引用，零开销。

/// 预计算的 Frobenius 线性变换常数
struct FrobeniusConsts {
    gamma1: Fp2Mont,
    gamma2: Fp2Mont,
    delta: Fp6Mont,
}

/// 进程级缓存：SM9 Frobenius 常数（γ₁/γ₂/δ）
///
/// 首次调用算一次（~768 次 Fp2/Fp6 mul），之后所有 pairing 共享同一份。
static SM9_FROBENIUS_CONSTS: OnceLock<FrobeniusConsts> = OnceLock::new();

/// 获取 Frobenius 预计算常数（线程安全单例）
///
/// 纯函数缓存：SM9 p 固定 → γ₁/γ₂/δ 固定 → 只需算一次。
fn get_frobenius_consts() -> &'static FrobeniusConsts {
    SM9_FROBENIUS_CONSTS.get_or_init(|| {
        let p = SM9_P;
        // γ₁ = u^{(p-1)/3}（u 是 Fp2 虚数单位：0 + 1·u）
        let u_fp2 = Fp2Mont::new(U256::ZERO, U256::ONE, p);
        let gamma1 = u_fp2.pow_u256(&SM9_P_M1_DIV3);
        // γ₂ = γ₁²
        let gamma2 = gamma1.sqr();
        // δ = v^{(p-1)/2}（v 是 Fp6 基元：0 + 1·v + 0·v²，v³=u）
        let v_fp6 = Fp6Mont::new(
            (U256::ZERO, U256::ZERO),
            (U256::ONE, U256::ZERO),
            (U256::ZERO, U256::ZERO),
            p,
        );
        let delta = v_fp6.pow_u256(&SM9_P_M1_DIV2);
        FrobeniusConsts {
            gamma1,
            gamma2,
            delta,
        }
    })
}

// ── Montgomery 域最终幂指数（Frobenius 线性变换版本）─────────────

/// 简单部分 f^{(p^6-1)(p^2+1)}，Montgomery 域内运算
fn final_exp_easy_mont(f: &Fp12Mont, fc: &FrobeniusConsts) -> Fp12Mont {
    // 优化：t = f^{p^6-1} = conj(f) / f = conj(f)² / norm(f)
    // norm(f) = a² - b²·v ∈ Fp6
    // 内联计算消除冗余 sqr（conj(f)² 和 norm 共享 a²、b²）
    let a_sq = f.a.sqr(); // 1 Fp6 sqr
    let b_sq = f.b.sqr(); // 1 Fp6 sqr
    let b_sq_v = b_sq.mul_by_v(); // b²·v
    let ab = f.a.mul(&f.b); // 1 Fp6 mul

    // conj(f)² = (a - b·w)² = (a² + b²·v, -2ab)
    let conj_sq_a = a_sq.add(&b_sq_v);
    let conj_sq_b = ab.add(&ab).neg(); // -2ab

    // norm(f) = a² - b²·v
    let norm = a_sq.sub(&b_sq_v);
    let norm_inv = norm.inv(); // Fp6 逆

    // t = conj(f)² / norm(f)
    let t = Fp12Mont::from_fp6(conj_sq_a.mul(&norm_inv), conj_sq_b.mul(&norm_inv), f.p());
    // t^{p²}：线性变换替代 pow(p²) 的 512 次循环
    let t_p2 = t.frobenius_p2_fast(&fc.gamma1, &fc.gamma2, &fc.delta);
    t_p2.mul(&t)
}

/// GT cyclotomic subgroup 幂运算，Montgomery 域内运算。
///
/// hard part 输入来自 easy part，已经落在 cyclotomic/unitary subgroup，
/// 因此平方可以用 `cyclotomic_sqr()` 代替普通 `sqr()`。注意不能把这个函数用于
/// 任意 Fp12 元素；`cyclotomic_sqr` 只在 GT/cyclotomic 元素上等价于普通平方。
/// cyclotomic 幂运算（2-bit 窗口法 — 通用路径）
///
/// 对 cyclotomic subgroup 元素做 f^n，用 2-bit 窗口减少 mul 次数。
/// 预计算 f¹、f²、f³，每 2 bit 只需 1 次 mul（而非最多 2 次）。
fn cyclotomic_pow_mont(f: &Fp12Mont, n: u128) -> Fp12Mont {
    if n == 0 {
        return Fp12Mont::one(f.p());
    }

    // 预计算窗口表：[f^0=1, f^1, f^2, f^3]
    let f2 = f.cyclotomic_sqr();
    let f3 = f2.mul(f);

    let highest_bit = 127 - n.leading_zeros();

    let mut result: Fp12Mont;
    let mut bit;

    if highest_bit % 2 == 1 {
        result = *f;
        bit = highest_bit - 1;
    } else {
        let window = ((n >> (highest_bit - 1)) & 0b11) as u8;
        result = match window {
            1 => *f,
            2 => f2,
            3 => f3,
            _ => unreachable!("highest 2-bit window can't be 0"),
        };
        bit = highest_bit.saturating_sub(2);
    }

    while bit >= 2 {
        result = result.cyclotomic_sqr();
        result = result.cyclotomic_sqr();
        let window = ((n >> (bit - 1)) & 0b11) as u8;
        match window {
            0 => {}
            1 => result = result.mul(f),
            2 => result = result.mul(&f2),
            3 => result = result.mul(&f3),
            _ => unreachable!(),
        }
        if bit == 1 {
            break;
        }
        bit -= 2;
    }

    if (n & 1) == 1 {
        result = result.cyclotomic_sqr();
        result = result.mul(f);
    }

    result
}

/// 硬部分 f^{(p^4-p^2+1)/n}，Montgomery 域内运算
fn final_exp_hard_mont(f: &Fp12Mont, fc: &FrobeniusConsts) -> Fp12Mont {
    // ── 第一组：A3 相关项 ──
    let f_a3 = cyclotomic_pow_mont(f, SM9_A3);
    // 优化：f ∈ cyclotomic subgroup（easy part 输出），f_a3 = f^A3 仍在其中，
    // 对 cyclotomic 元素 inv = conj（共轭），省掉整个 Fp6Mont::inv + mul 链。
    let f_neg_a3 = f_a3.conj();
    let f_neg_a3_p = f_neg_a3.frobenius_p_fast(&fc.gamma1, &fc.gamma2, &fc.delta);
    let f_neg_a3_p1 = f_neg_a3_p.mul(&f_neg_a3);
    let f_neg_a3_p2 = f_neg_a3_p1.mul(&f_neg_a3);

    // ── 第二组：9·(p+1) 相关项 ──
    let f_p = f.frobenius_p_fast(&fc.gamma1, &fc.gamma2, &fc.delta);
    let f_p2 = f_p.frobenius_p_fast(&fc.gamma1, &fc.gamma2, &fc.delta);
    let f_p3 = f_p2.frobenius_p_fast(&fc.gamma1, &fc.gamma2, &fc.delta);
    let f_p1 = f.mul(&f_p);
    let f_9_p1 = cyclotomic_pow_mont(&f_p1, SM9_NINE);

    // ── 第三组：l = f^{4 - A3·(p+2) + 9·(p+1)} ──
    let f_2 = f.sqr();
    let f_4 = f_2.sqr();
    let f_l = f_4.mul(&f_neg_a3_p2).mul(&f_9_p1);

    // ── 第四组：A2·(p^2 - A3·(p+1) + 2p) ──
    let f_2p = f_p.sqr();
    let f_m = f_neg_a3_p1.mul(&f_2p);
    let f_p_var = f_p2.mul(&f_m);
    let f_q = cyclotomic_pow_mont(&f_p_var, SM9_A2);

    // ── 第五组：最终合成 + p^3 贡献 ──
    let f_r = f_q.mul(&f_l);
    f_p3.mul(&f_r)
}

/// 最终幂指数（Montgomery 域 + Frobenius 线性变换版本）
///
/// 入口转 Montgomery 域 → 取缓存的 γ₁/γ₂/δ → 域内跑 easy+hard → 出口转回普通域。
/// 算法等价于 mod.rs::final_exponentiation，但：
///   1. 消除每次 Fp::mul 的 roundtrip
///   2. Frobenius 从 256 次循环降为 O(1) 线性映射
///   3. Frobenius 常数 γ₁/γ₂/δ 用 OnceLock 进程级缓存，只算一次
pub fn final_exponentiation_mont(f: &Fp12) -> Fp12 {
    let p = f.a.a.a.p;
    debug_assert_eq!(p, SM9_P, "final_exp_mont 仅支持 SM9 素数 p");

    // 退化输入处理（2026-10-02）：Miller loop 对退化配对（如 G1×G1 调试配对
    // 的生成元自乘）可产生 f=0——0 的任意正次幂仍为 0，数学上良定义，直接
    // 返回零。否则 easy part 的 norm.inv() 会触发 Fp::inv() 零元素 panic
    // （🟡-18.68 fail-fast 语义保留给真正异常的调用方，退化配对走显式分支）。
    if f.is_zero() {
        return Fp12::zero(p);
    }

    let f_mont = fp12_to_mont(f);
    final_exponentiation_from_mont(&f_mont)
}

/// Montgomery 域输入的最终幂指数。
///
/// Miller loop 若已在 Montgomery 域内累加，可直接调用本函数，避免先转普通域、
/// 再由 [`final_exponentiation_mont`] 重新转回 Montgomery 域的双重边界转换。
///
/// 为什么这一步有价值：v3.5 以后预计算 multi-miller 的 accumulator 已经是
/// `Fp12Mont`。如果仍调用 `final_exponentiation_mont(&Fp12)`，就必须先把 Miller
/// 结果转回普通域，再在 final exp 入口转回 Montgomery 域；这两个边界转换没有
/// 数学意义，只是实现历史遗留。这里提供 Montgomery 入口，让 Miller loop 和
/// final exponentiation 在同一个域表示里衔接。
pub fn final_exponentiation_from_mont(f_mont: &Fp12Mont) -> Fp12 {
    debug_assert_eq!(f_mont.p(), SM9_P, "final_exp_mont 仅支持 SM9 素数 p");

    let fc = get_frobenius_consts();
    let f_easy = final_exp_easy_mont(f_mont, fc);
    let f_hard = final_exp_hard_mont(&f_easy, fc);
    fp12_from_mont(&f_hard)
}

/// GT cyclotomic 幂运算（Montgomery 域 + cyclotomic_sqr 加速）。
///
/// 用于 SM9 签名路径的 `g^r`：g = e(P1, Ppub) ∈ GT（cyclotomic subgroup），
/// 普通 `Fp12::pow` 走 plain-domain naive square-and-multiply，是签名的主要瓶颈。
/// 本函数把 g 转入 Montgomery 域，用 `Fp12Mont::cyclotomic_pow`（2-bit 窗口 +
/// cyclotomic_sqr）计算 g^r，再转回 plain domain。
///
/// **前置条件**：`g` 必须是 GT 元素（已过 final exponentiation 的配对结果）。
/// 对非 cyclotomic 元素调用会得到错误结果。
///
/// 性能：相比 plain `Fp12::pow`，省去每步 Montgomery roundtrip + 用
/// cyclotomic_sqr（约 0.5x 普通 sqr 成本），预期 g^r 整体 ~1.5-2x 加速。
pub fn gt_pow_mont(g: &Fp12, exp: &U256) -> Fp12 {
    let p = g.a.a.a.p;
    debug_assert_eq!(p, SM9_P, "gt_pow_mont 仅支持 SM9 素数 p");

    // 入口：plain Fp12 → Montgomery 域（一次性）
    let g_mont = fp12_to_mont(g);
    // GT 幂：cyclotomic subgroup 内用 2-bit 窗口 + cyclotomic_sqr
    let result_mont = g_mont.cyclotomic_pow(exp);
    // 出口：Montgomery 域 → plain Fp12（一次性）
    fp12_from_mont(&result_mont)
}
