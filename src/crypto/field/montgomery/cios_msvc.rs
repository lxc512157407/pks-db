//! MSVC x86_64 Montgomery CIOS 汇编实验路径。
//!
//! 该模块只在 `manual-bench + x86_64-msvc` 下编译，用于隔离 BMI2/ADX
//! inline asm 的寄存器压力风险，避免污染默认 Rust Word-by-Word 主路径。
//!
//! v2.12：逐行翻译 gmsm gfp_cmn_amd64.s 的 gfpMul，寄存器分配逐 round 核对。
//!
//! 语法：Rust x86_64 inline asm = Intel 语法（`.intel_syntax noprefix`）。
//! MULX 语法: mulx r_hi, r_lo, r/m64
//! - AT&T gmsm: MULXQ src, lo, hi → Intel: mulx hi, lo, src
//! - AMD 手册: mulx r/m64, r64, r64 → hi 在前, lo 在中, src 在后
//!
//! 寄存器映射（gmsm → 本实现）：
//!   acc0=lo, acc1=lo, acc2=lo, acc3=lo, acc4=lo, acc5=lo, t0=lo
//!   每 round 重分配，用后释放，供下一 round 复用。

use crate::crypto::big_int::U256;

fn subtract_p_with_head(x: [u64; 4], head: u64, p: &U256) -> ([u64; 4], u64) {
    let mut diff = [0u64; 4];
    let mut borrow = 0u64;
    for i in 0..4 {
        let (d1, b1) = x[i].overflowing_sub(p.words[i]);
        let (d2, b2) = d1.overflowing_sub(borrow);
        diff[i] = d2;
        borrow = (b1 as u64) | (b2 as u64);
    }
    let keep = ((borrow & !head) as i64) < 0;
    if keep {
        ([x[0], x[1], x[2], x[3]], 1)
    } else {
        ([diff[0], diff[1], diff[2], diff[3]], 0)
    }
}

#[target_feature(enable = "bmi2,adx")]
pub(super) unsafe fn montgomery_mul_cios_msvc_asm_unchecked(
    a: &U256,
    b: &U256,
    p: &U256,
    n0_inv: u64,
) -> ([u64; 4], u64) {
    // 本实现逐行翻译 gmsm gfp_cmn_amd64.s 第120-304行。
    // gmsm 使用 AT&T 语法：mulx src, lo, hi
    // Intel 语法（Rust asm!）：mulx hi, lo, src
    // gmsm 的 acc0 = lo, acc1 = hi，所以 acc0 是低位，acc1 是高位。

    // 加载常量 np[0]（= n0_inv）到内存位置，供 asm 引用
    let np0 = n0_inv;

    // ============================================================
    // Round 0
    // ============================================================
    let mut r8: u64 = 0; // acc0 (lo)
    let mut r9: u64 = 0; // acc1 (hi)
    let mut r10: u64 = 0; // acc2
    let mut r11: u64 = 0; // acc3
    let mut r12: u64 = 0; // acc4
    let mut r13: u64 = 0; // acc5
    let mut rax: u64 = 0;
    let mut rdx: u64 = 0;

    std::arch::asm!(
        // --- x * y[0] ---
        "mov rdx, {y0}",
        "mulx [x0], {r8}, {r9}",
        "mulx [x1], {r10}, rax",
        "adcx {r9}, rax",
        "mulx [x2], {r9}, {r10}",
        "adcx {r10}, r9",
        "mulx [x3], {r10}, {r11}",
        "adcx {r11}, r10",
        "adcx {r13}, {r11}",  // r13 = 0 (xor'd later), acc5 进位
        // --- Reduction step 0 ---
        // m = acc0 * n0_inv
        "mov rdx, {n0}",
        "mulx {r8}, rdx, rdx",
        // m * p[0]: lo→r8, hi→rax
        "mulx [p0], {r8}, rax",
        "adox {r8}, r8",
        // m * p[1]: lo→r9, hi→r14
        "mulx [p1], {r9}, r14",
        "adcx r14, rax",
        "adox {r9}, r9",
        // m * p[2]: lo→r10, hi→r14
        "mulx [p2], {r10}, r14",
        "adcx r14, r9",
        "adox {r10}, r10",
        // m * p[3]: lo→r11, hi→r14
        "mulx [p3], {r11}, r14",
        "adcx r14, r10",
        "adox {r11}, r11",
        // Final: lo→r12, hi→r14, 然后 r14→r11+r12 链
        "adcx {r13}, r14",
        "adox {r11}, {r12}",
        "adox {r13}, {r13}",
        "xor {r8}, {r8}",  // optional clear acc0

        x0 = in(reg) a.words.as_ptr(),
        x1 = in(reg) a.words.as_ptr().wrapping_add(8),
        x2 = in(reg) a.words.as_ptr().wrapping_add(16),
        x3 = in(reg) a.words.as_ptr().wrapping_add(24),
        y0 = in(reg) b.words[0],
        p0 = in(reg) p.words.as_ptr(),
        p1 = in(reg) p.words.as_ptr().wrapping_add(8),
        p2 = in(reg) p.words.as_ptr().wrapping_add(16),
        p3 = in(reg) p.words.as_ptr().wrapping_add(24),
        n0 = in(reg) np0,
        r8 = out(reg) r8,
        r9 = out(reg) r9,
        r10 = out(reg) r10,
        r11 = out(reg) r11,
        r12 = out(reg) r12,
        r13 = out(reg) r13,
        out("r14") _,
        out("rax") _,
        out("rdx") _,
        options(nostack, preserves_flags),
    );

    // ============================================================
    // Round 1
    // ============================================================
    let mut rax1: u64 = 0;
    std::arch::asm!(
        "mov rdx, {y1}",
        "mulx [x0], rax, {r9}",
        "adox {r9}, rax",
        "mulx [x1], {r9}, r14",
        "adcx r14, rax",
        "adox {r10}, {r9}",
        "mulx [x2], {r10}, r14",
        "adcx r14, {r9}",
        "adox {r11}, {r10}",
        "mulx [x3], {r11}, r14",
        "adcx r14, {r10}",
        "adox {r12}, {r11}",
        "adcx {r13}, r14",
        "adox {r8}, {r12}",
        "adox {r13}, {r13}",
        "xor {r9}, {r9}",
        // Reduction step 1
        "mov rdx, {n0}",
        "mulx {r9}, rdx, rdx",
        "mulx [p0], {r9}, rax",
        "adox {r9}, r9",
        "mulx [p1], {r9}, r14",
        "adcx r14, rax",
        "adox {r10}, {r9}",
        "mulx [p2], {r10}, r14",
        "adcx r14, {r9}",
        "adox {r11}, {r10}",
        "mulx [p3], {r11}, r14",
        "adcx r14, {r10}",
        "adox {r12}, {r11}",
        "adcx {r11}, r14",
        "adox {r12}, {r12}",
        "adox {r13}, {r13}",
        "xor {r10}, {r10}",

        y1 = in(reg) b.words[1],
        x0 = in(reg) a.words.as_ptr(),
        p0 = in(reg) p.words.as_ptr(),
        p1 = in(reg) p.words.as_ptr().wrapping_add(8),
        p2 = in(reg) p.words.as_ptr().wrapping_add(16),
        p3 = in(reg) p.words.as_ptr().wrapping_add(24),
        n0 = in(reg) np0,
        r9 = inout(reg) r9,
        r10 = inout(reg) r10,
        r11 = inout(reg) r11,
        r12 = inout(reg) r12,
        r13 = inout(reg) r13,
        out("r8") _,
        out("r14") _,
        out("rax") _,
        out("rdx") _,
        options(nostack, preserves_flags),
    );

    // ============================================================
    // Round 2
    // ============================================================
    std::arch::asm!(
        "mov rdx, {y2}",
        "mulx [x0], rax, {r10}",
        "adox {r10}, rax",
        "mulx [x1], {r10}, r14",
        "adcx r14, rax",
        "adox {r11}, {r10}",
        "mulx [x2], {r11}, r14",
        "adcx r14, {r10}",
        "adox {r12}, {r11}",
        "mulx [x3], {r12}, r14",
        "adcx r14, {r11}",
        "adox {r13}, {r12}",
        "adcx {r9}, r14",
        "adox {r10}, {r13}",
        "adox {r13}, {r13}",
        "xor {r11}, {r11}",
        // Reduction step 2
        "mov rdx, {n0}",
        "mulx {r11}, rdx, rdx",
        "mulx [p0], {r11}, rax",
        "adox {r11}, r11",
        "mulx [p1], {r11}, r14",
        "adcx r14, rax",
        "adox {r12}, {r11}",
        "mulx [p2], {r12}, r14",
        "adcx r14, {r11}",
        "adox {r13}, {r12}",
        "mulx [p3], {r13}, r14",
        "adcx r14, {r12}",
        "adox {r9}, {r13}",
        "adcx {r13}, r14",
        "adox {r10}, {r9}",
        "adox {r13}, {r13}",
        "xor {r12}, {r12}",

        y2 = in(reg) b.words[2],
        x0 = in(reg) a.words.as_ptr(),
        p0 = in(reg) p.words.as_ptr(),
        p1 = in(reg) p.words.as_ptr().wrapping_add(8),
        p2 = in(reg) p.words.as_ptr().wrapping_add(16),
        p3 = in(reg) p.words.as_ptr().wrapping_add(24),
        n0 = in(reg) np0,
        r9 = inout(reg) r9,
        r10 = inout(reg) r10,
        r11 = inout(reg) r11,
        r12 = inout(reg) r12,
        r13 = inout(reg) r13,
        out("r8") _,
        out("r14") _,
        out("rax") _,
        out("rdx") _,
        options(nostack, preserves_flags),
    );

    // ============================================================
    // Round 3
    // ============================================================
    std::arch::asm!(
        "mov rdx, {y3}",
        "mulx [x0], rax, {r11}",
        "adox {r11}, rax",
        "mulx [x1], {r11}, r14",
        "adcx r14, rax",
        "adox {r12}, {r11}",
        "mulx [x2], {r12}, r14",
        "adcx r14, {r11}",
        "adox {r13}, {r12}",
        "mulx [x3], {r13}, r14",
        "adcx r14, {r11}",
        "adox {r9}, {r13}",
        "adcx {r10}, r14",
        "adox {r11}, {r10}",
        "adox {r13}, {r13}",
        "xor {r12}, {r12}",
        // Last reduction step
        "mov rdx, {n0}",
        "mulx {r12}, rdx, rdx",
        "mulx [p0], {r12}, rax",
        "adox {r12}, r12",
        "mulx [p1], {r12}, r14",
        "adcx r14, rax",
        "adox {r13}, {r12}",
        "mulx [p2], {r13}, r14",
        "adcx r14, {r12}",
        "adox {r9}, {r13}",
        "mulx [p3], {r9}, r14",
        "adcx r14, {r13}",
        "adox {r10}, {r9}",
        "adcx {r9}, r14",
        "adox {r11}, {r10}",
        "adox {r13}, {r13}",
        "adox {r13}, {r13}",

        y3 = in(reg) b.words[3],
        x0 = in(reg) a.words.as_ptr(),
        p0 = in(reg) p.words.as_ptr(),
        p1 = in(reg) p.words.as_ptr().wrapping_add(8),
        p2 = in(reg) p.words.as_ptr().wrapping_add(16),
        p3 = in(reg) p.words.as_ptr().wrapping_add(24),
        n0 = in(reg) np0,
        r9 = inout(reg) r9,
        r10 = inout(reg) r10,
        r11 = inout(reg) r11,
        r12 = inout(reg) r12,
        r13 = inout(reg) r13,
        out("r8") _,
        out("r14") _,
        out("rax") _,
        out("rdx") _,
        options(nostack, preserves_flags),
    );

    // gmsm: gfpCarry(r12, r13, r8, r9, ...)
    // 即 {r12, r13, r8, r9} -= p2，然后条件选择
    subtract_p_with_head([r12, r13, r8, r9], r13, p)
}
