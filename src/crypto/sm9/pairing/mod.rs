//! SM9 R-ate 配对实现
//!
//! G1 × G2 → GT（GT ⊂ Fp12*）双线性配对。
//! 使用标准 R-ate Miller loop（循环 T=6s+2，66 位）+ Frobenius 收尾两步
//! + 最终幂指数 SM9 特定分解。
//!
//! 算法忠实于 GM/T 0044.5-2016 标准，参考实现 libsmx/gm-sdk-rs。

mod final_exp_mont;
mod frobenius;
mod jacobian;
mod pairing_helpers;

use super::super::big_int::U256;
use super::super::ec::{ec_add_affine, EcPoint, Sm9Curve};
use super::super::field::{Fp, Fp12, Fp2, LineEval};
use super::g2::EcPoint2;
use pairing_helpers::{add_and_line, double_and_line, ec_double, vertical_line};

/// 椭圆曲线标量乘法（double-and-add）
pub fn scalar_mul_ec(k: &U256, p: &EcPoint, curve: &Sm9Curve) -> EcPoint {
    let mut result = EcPoint::infinity(curve.p);
    let mut base = *p;
    let mut exp = *k;

    while !exp.is_zero() {
        if exp.is_odd() {
            result = ec_add(&result, &base, curve);
        }
        base = ec_double(&base, curve);
        exp = exp.shr1();
    }
    result
}

/// SM9 标量乘法（使用默认曲线参数，供外部 CPU 回退使用）
pub fn scalar_mul_ec_public(k: &U256, p: &EcPoint) -> EcPoint {
    scalar_mul_ec(k, p, &Sm9Curve::params())
}

/// 点加法（EC1: 委托给 ec::ec_add_affine 公共实现）
pub fn ec_add(p1: &EcPoint, p2: &EcPoint, curve: &Sm9Curve) -> EcPoint {
    ec_add_affine(p1, p2, |p| ec_double(p, curve))
}

// ═══════════════════════════════════════════════════════════════
// SM9 R-ate 配对 API
// ═══════════════════════════════════════════════════════════════

/// 当前构建是否具备标准 SM9 G1×G2 非退化配对能力。
pub fn sm9_pairing_available() -> bool {
    true
}

/// SM9 配对 G1×G1（主要用于调试/内部测试，标准 SM9 操作使用 G1×G2 版本）。
pub fn sm9_pairing_g1(p: &EcPoint, q: &EcPoint, curve: &Sm9Curve) -> Fp12 {
    let f = miller_loop(p, q, &curve.n, curve);
    final_exponentiation(&f, curve)
}

/// SM9 R-ate 配对 e(P, Q)：G1 × G2 → GT
///
/// P ∈ G1（Fp 点），Q ∈ G2（Fp2 点）。
/// 算法：R-ate Miller loop（循环 T=6s+2，66 位）+ Frobenius 收尾两步 + 最终幂指数。
///
/// 成本结构（Finesse, arXiv:2509.10051）：Miller loop ≈ 40%，final exp ≈ 60%。
/// 当前 final exp 在 Montgomery 域内做（final_exp_mont），已是单次配对的成本下限；
/// 要进一步降本只能从「合并多次 Miller loop 共享一次 final exp」入手（见
/// [`multi_miller_pairing`]）。
pub fn sm9_pairing(p: &EcPoint, q: &EcPoint2, curve: &Sm9Curve) -> Fp12 {
    let f = miller_loop_r_ate(q, p, curve);
    final_exp_mont::final_exponentiation_mont(&f)
}

/// Multi-Miller 配对乘积：`e(p1,q1) · e(p2,q2)`（一次最终幂）。
///
/// **优化原理（顶论 ePrint 2024/640 (c) "Multi-Miller Loop"）**：
/// 配对的乘积 = 乘积的 Miller loop：`e(a,b)·e(c,d) = final_exp(ML(a,b)·ML(c,d))`。
/// 两个 Miller loop 共用同一个 Fp12 累加器 `f` 和同一条 `T_LOOP_PARAM` 位扫描轨迹，
/// 每轮把两条线函数都乘进 `f`，最后只做 **一次** final exponentiation，
/// 从而省掉第二个配对各自的 final exp（占单次配对 ~60%）。
///
/// **SM9 验签应用**：`w' = e(S,P)·e(P1,Ppub)^h`。
/// 由双线性性 `e(P1,Ppub)^h = e([h]P1,Ppub)`（缩放 G1 参数），上式改写为
/// `w' = e(S,P)·e([h]P1,Ppub)`，两个 G1×G2 配对合并进 multi-miller。
/// 相比当前路径（`e(S,P)` 完整配对 + `g^h` 昂贵的 256-bit Fp12 幂），multi-miller
/// 用「一次 G1 标量乘 + 一个额外 Miller loop」替代了 naive square-and-multiply 的
/// `g^h`（≈3ms），且验签不再依赖 `g_precomp` 缓存。
///
/// 踩坑记录：也可以写作 `e(P1,[h]Ppub)`，但这会引入更贵的 G2 标量乘，
/// 在当前实现里会吞掉大部分收益；因此验签路径应优先把标量放到 G1 侧。
///
/// 参数顺序与 [`sm9_pairing`] 一致：p*∈G1，q*∈G2。
pub fn multi_miller_pairing(
    p1: &EcPoint,
    q1: &EcPoint2,
    p2: &EcPoint,
    q2: &EcPoint2,
    curve: &Sm9Curve,
) -> Fp12 {
    let f = multi_miller_loop_r_ate(q1, p1, q2, p2, curve);
    final_exp_mont::final_exponentiation_mont(&f)
}

// ═════════════════════════════════════════════════════════════════
// 最终幂指数 — SM9 BN256 特定分解
// ═════════════════════════════════════════════════════════════════
//
// 计算 f^((p^12 - 1) / n)，分解为：
//   (p^12 - 1) = (p^6 - 1) · (p^2 + 1) · (p^4 - p^2 + 1)
//   最终 / n 进入 hard part
//
// SM9 BN256 的特定分解常量（来自 libsmx/sm9_core，源自标准参数推导）：
//   - A3 = 6s + 5（u128，66 位，与 Miller loop T=6s+2 同源）
//   - A2 = 128 位常量（注意：libsmx 把它注释为 "SM9 群阶 n"，但这具有误导性——
//     实际 n 是 256 位。A2 是 (p^4-p^2+1)/n 在 BN256 上的特定分解系数）
//   - NINE = 9（平凡）
//
// 工程差异（vs libsmx）：
//   - 命名带数学含义（f_a3, f_neg_a3_p1, ...），非单字母
//   - 详尽注释每个中间步骤的指数含义
//   - Fp12::inv 不返回 Option（零元无意义，整个配对已退化）

/// SM9 最终幂硬部分常量 A3 = 6s + 5
const SM9_A3: u128 = 0x0002_4000_0000_0215_D941;

/// SM9 最终幂硬部分常量 A2（128 位，源自标准参数推导）
const SM9_A2: u128 = 0xD800_0000_0190_62ED_0000_B98B_0CB2_7659;

/// SM9 最终幂硬部分常量 NINE = 9
const SM9_NINE: u128 = 9;

/// 最终幂指数简单部分：f^{(p^6-1)(p^2+1)}
///
/// Reason:
///   - f^{p^6-1} = f^{p^6} · f^{-1} = conj(f) · f^{-1}
///     （Fp6 是 Fp12 的 p^6 固定子域，f^{p^6} 把 Fp6 系数固定，把 w 翻为 -w，即共轭）
///   - 然后 (f^{p^6-1})^{p^2+1} = t^{p^2} · t，其中 t = f^{p^6-1}
fn final_exp_easy(f: &Fp12) -> Fp12 {
    let f_conj = f.conj(); // f^{p^6}
    let f_inv = f.inv(); // f^{-1}
    let t = f_conj.mul(&f_inv); // t = f^{p^6-1}
    let t_p2 = t.frobenius_p2(); // t^{p^2}
    t_p2.mul(&t) // t^{p^2+1} = f^{(p^6-1)(p^2+1)}
}

/// 在 GT 群中计算 f^n（n 为 u128），使用标准 Fp12 平方
///
/// Reason: GT 是 Fp12* 的 n 阶子群，理论上可用 cyclotomic square 优化
/// （因 f ∈ GT 时 f^{p^6} = f^{-1}，平方可降为 Fp4 子结构运算）。
/// 当前实现朴素平方保证正确性，优化版本待后续 Plan 收尾时加入。
fn cyclotomic_pow(f: &Fp12, n: u128) -> Fp12 {
    f.pow_u128(n)
}

/// 最终幂指数硬部分：计算 f^{(p^4-p^2+1)/n}
///
/// 算法（SM9 BN256 特定分解，参考 sm9_core / libsmx）：
///   p^4 - p^2 + 1 = 4 - A3·(p+2) + 9·(p+1) + A2·(p^2 - A3·(p+1) + 2p) + p^3·n
///   两边除以 n 后，p^3·n/n 项贡献 p^3 因子（通过 Frobenius_p3 实现）。
///
/// 中间变量命名约定：`f_<exponent>`，指数以可读形式给出。
fn final_exp_hard(f: &Fp12) -> Fp12 {
    // ── 第一组：A3 相关项（提供 -A3·(p+2) 因子）──
    let f_a3 = cyclotomic_pow(f, SM9_A3); // f^{A3}
    let f_neg_a3 = f_a3.inv(); // f^{-A3}
    let f_neg_a3_p = f_neg_a3.frobenius_p(); // f^{-A3·p}
    let f_neg_a3_p1 = f_neg_a3_p.mul(&f_neg_a3); // f^{-A3·(p+1)}
    let f_neg_a3_p2 = f_neg_a3_p1.mul(&f_neg_a3); // f^{-A3·(p+2)}

    // ── 第二组：9·(p+1) 相关项 ──
    let f_p = f.frobenius_p(); // f^p
    let f_p2 = f_p.frobenius_p(); // f^{p^2}
    let f_p3 = f_p2.frobenius_p(); // f^{p^3}
    let f_p1 = f.mul(&f_p); // f^{p+1}
    let f_9_p1 = cyclotomic_pow(&f_p1, SM9_NINE); // f^{9·(p+1)}

    // ── 第三组：l = f^{4 - A3·(p+2) + 9·(p+1)} ──
    let f_2 = f.sqr(); // f²
    let f_4 = f_2.sqr(); // f⁴
    let f_l = f_4.mul(&f_neg_a3_p2).mul(&f_9_p1);

    // ── 第四组：A2·(p^2 - A3·(p+1) + 2p) 相关项 ──
    let f_2p = f_p.sqr(); // f^{2p}
    let f_m = f_neg_a3_p1.mul(&f_2p); // f^{-A3·(p+1)+2p}
    let f_p_var = f_p2.mul(&f_m); // f^{p^2-A3·(p+1)+2p}
    let f_q = cyclotomic_pow(&f_p_var, SM9_A2); // ...^{A2}

    // ── 第五组：最终合成 + p^3 贡献（来自 Frobenius_p3）──
    let f_r = f_q.mul(&f_l);
    f_p3.mul(&f_r)
}

/// 最终幂指数 f^((p^12 - 1) / n) — SM9 BN256 特定分解实现
///
/// 算法忠实于 GM/T 0044.5-2016 标准（与 libsmx/sm9_core 等价），
/// 工程实现差异：见模块头注释。
pub(crate) fn final_exponentiation(f: &Fp12, _curve: &Sm9Curve) -> Fp12 {
    let f_easy = final_exp_easy(f);
    final_exp_hard(&f_easy)
}

/// Miller Loop 算法（标准实现，含垂直线函数除法）
pub(crate) fn miller_loop(p: &EcPoint, q: &EcPoint, n: &U256, curve: &Sm9Curve) -> Fp12 {
    let p_val = curve.p;
    let mut f = Fp12::one(p_val);
    let mut v = *p;

    for_each_bit_after_top(n, |_i, bit| {
        f = f.sqr();
        let (l, v2) = double_and_line(&v, q, curve);
        let v_line = vertical_line(&v2, q, p_val);
        f = f.mul(&l).mul(&v_line.inv());
        v = v2;

        if bit {
            let (l, v_new) = add_and_line(&v, p, q, curve);
            let v_line = vertical_line(&v_new, q, p_val);
            f = f.mul(&l).mul(&v_line.inv());
            v = v_new;
        }
    });

    f
}

/// 零分配位迭代器 — 从 n 的次高位向下迭代
#[inline]
fn for_each_bit_after_top<F: FnMut(usize, bool)>(n: &U256, mut f: F) {
    let mut top: i32 = 255;
    while top >= 0 {
        let w = (top as usize) / 64;
        let b = (top as usize) % 64;
        if (n.words[w] >> b) & 1 == 1 {
            break;
        }
        top -= 1;
    }
    let mut i = top - 1;
    while i >= 0 {
        let w = (i as usize) / 64;
        let b = (i as usize) % 64;
        f(i as usize, (n.words[w] >> b) & 1 == 1);
        i -= 1;
    }
}

// ═══════════════════════════════════════════════════════════════
// R-ate Miller loop（SM9 标准）
// ═══════════════════════════════════════════════════════════════

/// R-ate Miller loop 参数 T = 6s+2（SM9 BN256 Optimal Ate pairing 标准参数）
///
/// T 的来源：BN 曲线参数 s 满足 p = p(s)，n = n(s)，T = 6s+2。
/// SM9 选择的 s 使得 T = 0x2400000000215D93E（66 位）。
/// 循环 T 的二进制位（跳过最高位 bit 65），然后做 Frobenius 收尾两步。
const T_LOOP_PARAM: u128 = 0x0002_4000_0000_0215_D93E;

/// T_LOOP_PARAM 的有效位数（不含最高位），用于 Miller loop 循环范围
/// 0x2400000000215D93E 的 bit_length = 66，跳过最高位后循环 65 步
const T_BITS: u32 = 65;

/// Fp 标量乘 Fp2：s · (a + bu) = s·a + s·b·u
fn fp_mul_fp2(s: &Fp, x: &Fp2) -> Fp2 {
    Fp2::new(s.mul(&x.a), s.mul(&x.b))
}

/// 将线函数系数与 G1 点 P 的坐标结合（线函数在 P 点处求值）
///
/// 线函数 ℓ 有 3 个 Fp2 系数 (a, b, c)，求值后：
///   - a 系数乘以 yP（→ 1 槽 a.a）
///   - b 常数项不变（→ v·w 槽 b.b）
///   - c 系数乘以 xP（→ v²·w 槽 b.c）
fn eval_line_at_p(line: &LineEval, px: &Fp, py: &Fp) -> LineEval {
    LineEval {
        a: fp_mul_fp2(py, &line.a),
        b: line.b,
        c: fp_mul_fp2(px, &line.c),
    }
}

/// SM9 R-ate Miller loop
///
/// 计算 f = MillerLoop(Q, P)，其中 Q ∈ G2（倍乘），P ∈ G1（求值点）。
///
/// 算法（对照 libsmx/sm9_core）：
/// 1. 初始化 T = Q（G2 Jacobian），f = 1
/// 2. 循环 T_LOOP_PARAM 的 bit 64 到 bit 0（共 65 步）：
///    - f = f²
///    - T, ℓ = double_with_line(T)；f *= ℓ(P)
///    - 若当前 bit=1：T, ℓ = add_with_line(T, Q)；f *= ℓ(P)
/// 3. Frobenius 收尾：f *= ℓ_{T,π₁(Q)}(P) · ℓ_{T+π₁(Q),-π₂(Q)}(P)
fn miller_loop_r_ate(q: &EcPoint2, p: &EcPoint, curve: &Sm9Curve) -> Fp12 {
    let p_val = curve.p;
    let mut t = jacobian::G2Jacobian::from_affine(q);
    let mut f = Fp12::one(p_val);

    // — 主循环：扫描 T_LOOP_PARAM 的 bit 64..0 —
    for i in (0..T_BITS).rev() {
        f = f.sqr();

        // 点倍 + 切线
        let (t2, line) = t.double_with_line();
        t = t2;
        f = f.mul_by_line(&eval_line_at_p(&line, &p.x, &p.y));

        // 当前位为 1 时加点 Q + 割线
        if (T_LOOP_PARAM >> i) & 1 == 1 {
            let (t_new, line2) = t.add_with_line(q);
            t = t_new;
            f = f.mul_by_line(&eval_line_at_p(&line2, &p.x, &p.y));
        }
    }

    // — Frobenius 收尾两步：T += π₁(Q), T += -π₂(Q) —
    // Reason: R-ate 配对要求循环结束后加 Q 的 Frobenius 像，使结果映射到 n 阶根。
    let q1 = frobenius::g2_frobenius_p(q, p_val);
    let q2 = frobenius::g2_frobenius_p2_neg(q, p_val);

    let (t_after_q1, line_q1) = t.add_with_line(&q1);
    f = f.mul_by_line(&eval_line_at_p(&line_q1, &p.x, &p.y));

    let (_t_final, line_q2) = t_after_q1.add_with_line(&q2);
    f = f.mul_by_line(&eval_line_at_p(&line_q2, &p.x, &p.y));

    f
}

/// 合并两个 R-ate Miller loop（不做最终幂），供 multi-miller 优化使用。
///
/// 返回 `ML(q1,p1) · ML(q2,p2)`，调用方再补一次 [`final_exp_mont::final_exponentiation_mont`]
/// 即得 `e(p1,q1) · e(p2,q2)`。
///
/// 实现要点（与单 Miller loop [`miller_loop_r_ate`] 对照）：
/// - 两个 G2 Jacobian 累加器 `t1/t2` 各自跟踪自己的基点，**互不干扰**；
/// - 每轮 `f = f²` 只做一次（两个 loop 共享），随后两条 double/add 线函数
///   都乘进同一个 `f`；
/// - Frobenius 收尾两步也各自独立（每个 loop 用自己的 T 累加器做 +π₁(Q)/-π₂(Q)），
///   因为两条 Miller 轨迹在代数上完全独立。
fn multi_miller_loop_r_ate(
    q1: &EcPoint2,
    p1: &EcPoint,
    q2: &EcPoint2,
    p2: &EcPoint,
    curve: &Sm9Curve,
) -> Fp12 {
    let p_val = curve.p;
    let mut t1 = jacobian::G2Jacobian::from_affine(q1);
    let mut t2 = jacobian::G2Jacobian::from_affine(q2);
    let mut f = Fp12::one(p_val);

    // — 主循环：两条轨迹同步扫描 T_LOOP_PARAM 的 bit 64..0 —
    for i in (0..T_BITS).rev() {
        f = f.sqr();

        let (t, line) = t1.double_with_line();
        t1 = t;
        f = f.mul_by_line(&eval_line_at_p(&line, &p1.x, &p1.y));

        let (t, line) = t2.double_with_line();
        t2 = t;
        f = f.mul_by_line(&eval_line_at_p(&line, &p2.x, &p2.y));

        if (T_LOOP_PARAM >> i) & 1 == 1 {
            let (t, line) = t1.add_with_line(q1);
            t1 = t;
            f = f.mul_by_line(&eval_line_at_p(&line, &p1.x, &p1.y));

            let (t, line) = t2.add_with_line(q2);
            t2 = t;
            f = f.mul_by_line(&eval_line_at_p(&line, &p2.x, &p2.y));
        }
    }

    // — Frobenius 收尾：两条轨迹各自独立做两步（各自用自己的 T 累加器）—
    let q1_f1 = frobenius::g2_frobenius_p(q1, p_val);
    let q1_f2 = frobenius::g2_frobenius_p2_neg(q1, p_val);
    let q2_f1 = frobenius::g2_frobenius_p(q2, p_val);
    let q2_f2 = frobenius::g2_frobenius_p2_neg(q2, p_val);

    let (t1a, line) = t1.add_with_line(&q1_f1);
    f = f.mul_by_line(&eval_line_at_p(&line, &p1.x, &p1.y));
    let (_t1_final, line) = t1a.add_with_line(&q1_f2);
    f = f.mul_by_line(&eval_line_at_p(&line, &p1.x, &p1.y));

    let (t2a, line) = t2.add_with_line(&q2_f1);
    f = f.mul_by_line(&eval_line_at_p(&line, &p2.x, &p2.y));
    let (_t2_final, line) = t2a.add_with_line(&q2_f2);
    f = f.mul_by_line(&eval_line_at_p(&line, &p2.x, &p2.y));

    f
}
