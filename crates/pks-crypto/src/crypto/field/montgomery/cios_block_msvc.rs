//! MSVC x86_64 CIOS 分段实现：把 Montgomery CIOS 拆成最小可复用原语，
//! 逐段验证汇编收益。
//!
//! 与 `cios_msvc.rs` 的整块 4-round fused asm 不同，本文件只汇编化
//! `add_mul_vvw_4_at`（4-limb 乘加链，每 round 调用 2 次，整次 CIOS 共 8 次），
//! 其余（m 计算、round 末尾 carry 合并）保持 Rust，便于隔离测量：
//!   - 如果「blocked」比 Rust baseline 快 → 乘加链 asm 有收益；
//!   - 如果「blocked」比 fused asm 快但 ≤ Rust → 寄存器压力确实在拖累。
//!
//! 算法对齐 Rust `add_mul_limb`：
//!   t[i]_new = lo_i + t[i]_old + carry_prev   （三个 u64，两次 add 产生 c0、c1）
//!   carry_next = hi_i + c0 + c1
//!
//! asm 关键约束：`xor` 会清除 CF，因此 `xor r10d, r10d` 必须放在 `mulx`
//! 之后、第一次 `add` **之前**。mulx（BMI2）不修改 CF/OF，所以 xor 清 CF
//! 无害；随后的 `add` 会重新设置 CF，`adc r10, 0` 才能正确捕获进位。

use crate::crypto::big_int::U256;

/// # Safety
/// 调用者必须确保目标 CPU 支持 BMI2（汇编使用 `mulx` 指令）。`t` 必须指向至少 8 个
/// 连续可写的 u64（即 `[u64; 8]`），`offset` 必须满足 `offset + 4 <= 8`
/// （调用方保证 `offset ∈ {0,1,2,3}`），以便 asm 访问 `t[offset..offset+4]` 不越界。
/// `x` 必须指向 4 个连续有效的 u64（`[u64; 4]`）。`t` 与 `x` 不得重叠（asm 读 x 同时写 t）。
#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[target_feature(enable = "bmi2")]
#[allow(dead_code)]
pub(crate) unsafe fn add_mul_vvw_4_at_msvc_asm_unchecked(
    t: &mut [u64; 8],
    offset: usize,
    x: &[u64; 4],
    y: u64,
) -> u64 {
    // 偏移在调用方保证合法（CIOS 内 offset ∈ {0,1,2,3}）。
    let t_ptr = t.as_mut_ptr().wrapping_add(offset);
    let x_ptr = x.as_ptr();
    // 最终 carry 通过 r8 写出。
    let carry: u64;

    // SAFETY: asm 仅使用 BMI2 `mulx` 与标准 `add`/`adc`/`xor`/`mov`；本函数已标注
    // #[target_feature(enable = "bmi2")]，CPU 支持得到保证。`t_ptr` 由
    // t.as_mut_ptr().wrapping_add(offset) 得到，调用方保证 offset ∈ {0,1,2,3} 且 t 为
    // [u64;8]，故访问 t[offset..offset+4] 共 4 个 u64 不越界；`x_ptr` 指向 &[u64;4] 的
    // 4 个有效 u64；t 与 x 不重叠。除显式列出的 r8/rax/rdx/r9/r10 外不触碰其它寄存器，
    // 且无栈操作（options(nostack) 正确）。
    unsafe {
        std::arch::asm!(
            // rdx 作为 MULX 隐式源操作数，装入单 limb y。
            "mov rdx, {y}",
            // r8 = 运行 carry（全 u64），初始 0。
            "xor r8d, r8d",

            // ============================================================
            // limb 0: carry_prev = 0
            //   t[0] = lo0 + t[0]_old
            //   carry = hi0 + c0
            // ============================================================
            // xor 必须在 add 之前：mulx 不碰 CF，xor 清 CF 无害，add 会重设 CF。
            "xor r10d, r10d",
            "mulx rax, r9, qword ptr [{x} + 0]",   // (rax=hi0, r9=lo0) = y*x[0]
            "add r9, qword ptr [{t} + 0]",         // r9 = lo0 + t[0]; CF=c0
            "adc r10, 0",                          // r10 = c0
            "mov qword ptr [{t} + 0], r9",
            "add rax, r10",                        // rax = hi0 + c0 = carry1
            "mov r8, rax",

            // ============================================================
            // limb 1: carry_prev = r8
            //   t[1] = lo1 + t[1]_old + carry_prev
            //   carry = hi1 + c0 + c1
            // ============================================================
            "xor r10d, r10d",
            "mulx rax, r9, qword ptr [{x} + 8]",   // (rax=hi1, r9=lo1)
            "add r9, qword ptr [{t} + 8]",         // r9 = lo1 + t[1]; CF=c0
            "adc r10, 0",                          // r10 = c0
            "add r9, r8",                          // r9 += carry_prev; CF=c1
            "adc r10, 0",                          // r10 = c0 + c1 = overflow
            "mov qword ptr [{t} + 8], r9",
            "add rax, r10",                        // rax = hi1 + overflow = carry2
            "mov r8, rax",

            // ============================================================
            // limb 2: 同 limb 1
            // ============================================================
            "xor r10d, r10d",
            "mulx rax, r9, qword ptr [{x} + 16]",
            "add r9, qword ptr [{t} + 16]",
            "adc r10, 0",
            "add r9, r8",
            "adc r10, 0",
            "mov qword ptr [{t} + 16], r9",
            "add rax, r10",
            "mov r8, rax",

            // ============================================================
            // limb 3: 同 limb 1
            // ============================================================
            "xor r10d, r10d",
            "mulx rax, r9, qword ptr [{x} + 24]",
            "add r9, qword ptr [{t} + 24]",
            "adc r10, 0",
            "add r9, r8",
            "adc r10, 0",
            "mov qword ptr [{t} + 24], r9",
            "add rax, r10",
            "mov r8, rax",

            y = in(reg) y,
            x = in(reg) x_ptr,
            t = in(reg) t_ptr,
            // r8 最终值即返回的 carry。
            out("r8") carry,
            out("rax") _,
            out("rdx") _,
            out("r9") _,
            out("r10") _,
            options(nostack),
        );

        carry
    }
}

#[inline(always)]
fn add64_with_carry(a: u64, b: u64, carry: u64) -> (u64, u64) {
    let (s1, c1) = a.overflowing_add(b);
    let (s2, c2) = s1.overflowing_add(carry);
    (s2, (c1 as u64) | (c2 as u64))
}

/// # Safety
/// 调用者必须确保目标 CPU 支持 BMI2：本函数体经由 `add_mul_vvw_4_at_msvc_asm_unchecked`
/// 间接执行 `mulx` 指令。此外 `a`/`b`/`p` 必须是合法的 `U256`，`n0_inv` 必须是对应模数
/// `p` 的 Montgomery 因子 n0'（见 `cios_core::montgomery_n0_inv`），否则仅结果错误、
/// 不涉及内存安全。局部 `t` 为 [u64;8]，循环内 `offset = i ∈ 0..4` 满足不越界约束。
#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[allow(dead_code)]
pub(crate) unsafe fn montgomery_mul_cios_msvc_blocked_unchecked(
    a: &U256,
    b: &U256,
    p: &U256,
    n0_inv: u64,
) -> ([u64; 4], u64) {
    let mut t = [0u64; 8];
    let mut carry = 0u64;

    for i in 0..4 {
        // 乘法阶段：t[i..] += a * b[i]
        // SAFETY: `add_mul_vvw_4_at_msvc_asm_unchecked` 要求 BMI2（mulx），由本函数
        // # Safety 约定由调用方保证；`offset = i ∈ 0..4` 配合局部 `t = [u64;8]` 保证
        // t[i..i+4] 不越界；`x` 为 a.words / p.words（各 4 个有效 u64），与 t 不重叠。
        let c1 = unsafe { add_mul_vvw_4_at_msvc_asm_unchecked(&mut t, i, &a.words, b.words[i]) };
        // m = t[i] · n0' mod 2^64（消低 limb 的 Montgomery 因子）
        let m = t[i].wrapping_mul(n0_inv);
        // 约简阶段：t[i..] += p * m
        // SAFETY: 同上——要求 BMI2 由调用方保证，offset = i ∈ 0..4 不越界，
        // x = p.words（4 个有效 u64），与 t 不重叠。
        let c2 = unsafe { add_mul_vvw_4_at_msvc_asm_unchecked(&mut t, i, &p.words, m) };
        // round 末尾：t[i+4] = c1 + c2 + carry
        let (sum, c) = add64_with_carry(c1, c2, carry);
        t[i + 4] = sum;
        carry = c;
    }

    ([t[4], t[5], t[6], t[7]], carry)
}
