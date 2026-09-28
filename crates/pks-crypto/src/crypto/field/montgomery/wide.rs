//! Montgomery 宽乘实现。
//!
//! 负责 256×256→512 宽乘和平台加速路由，供 `mul_mod_fast` 复用。

// 宽乘内核：i/j ∈ 0..4 且 r 长 8、a/b 长 4，i+j ≤ 6、i+4 ≤ 7 恒在界内；
// asm! 操作数 a[0..3] 为定长数组字面索引——编译期已证明安全的密码学热核，
// 文件级豁免（改 get() 会切断 asm 操作数的数据流）。
#![allow(clippy::indexing_slicing)]

use crate::crypto::big_int::U256;

#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[path = "wide_msvc.rs"]
mod msvc;

/// 256×256 → 512 宽乘（纯 Rust）
fn mul_256x256(a: &U256, b: &U256) -> [u64; 8] {
    let mut r = [0u64; 8];
    for i in 0..4 {
        let mut carry: u128 = 0;
        for j in 0..4 {
            let prod = (a.words[i] as u128) * (b.words[j] as u128) + (r[i + j] as u128) + carry;
            r[i + j] = prod as u64;
            carry = prod >> 64;
        }
        r[i + 4] = (r[i + 4] as u128 + carry) as u64;
    }
    r
}

#[inline]
#[cfg(all(target_arch = "x86_64", not(target_env = "msvc")))]
fn has_bmi2() -> bool {
    !pks_common::arch::force_scalar() && std::arch::is_x86_feature_detected!("bmi2")
}

/// MULX 加速 256x256 → 512 宽乘 (x86_64 + BMI2)
#[cfg(all(target_arch = "x86_64", not(target_env = "msvc")))]
#[target_feature(enable = "bmi2")]
unsafe fn mul_wide_mulx_unchecked(a: &[u64; 4], b: &[u64; 4]) -> [u64; 8] {
    let mut result = [0u64; 8];
    let r = result.as_mut_ptr();
    let b_ptr = b.as_ptr();

    std::arch::asm!(
        // i=0: a[0] * b[0..3]
        "mov {a0}, %rdx",
        "mulx ({b}), %rax, %r9",
        "add %rax, 0({r})",
        "adc %r9, 8({r})",
        "mulx 8({b}), %rax, %r9",
        "adc %rax, 8({r})",
        "adc %r9, 16({r})",
        "mulx 16({b}), %rax, %r9",
        "adc %rax, 16({r})",
        "adc %r9, 24({r})",
        "mulx 24({b}), %rax, %r9",
        "adc %rax, 24({r})",
        "adc %r9, 32({r})",
        "adcq $0, 40({r})",

        // i=1: a[1] * b[0..3]
        "mov {a1}, %rdx",
        "mulx ({b}), %rax, %r9",
        "add %rax, 8({r})",
        "adc %r9, 16({r})",
        "mulx 8({b}), %rax, %r9",
        "adc %rax, 16({r})",
        "adc %r9, 24({r})",
        "mulx 16({b}), %rax, %r9",
        "adc %rax, 24({r})",
        "adc %r9, 32({r})",
        "mulx 24({b}), %rax, %r9",
        "adc %rax, 32({r})",
        "adc %r9, 40({r})",
        "adcq $0, 48({r})",

        // i=2: a[2] * b[0..3]
        "mov {a2}, %rdx",
        "mulx ({b}), %rax, %r9",
        "add %rax, 16({r})",
        "adc %r9, 24({r})",
        "mulx 8({b}), %rax, %r9",
        "adc %rax, 24({r})",
        "adc %r9, 32({r})",
        "mulx 16({b}), %rax, %r9",
        "adc %rax, 32({r})",
        "adc %r9, 40({r})",
        "mulx 24({b}), %rax, %r9",
        "adc %rax, 40({r})",
        "adc %r9, 48({r})",
        "adcq $0, 56({r})",

        // i=3: a[3] * b[0..3]
        "mov {a3}, %rdx",
        "mulx ({b}), %rax, %r9",
        "add %rax, 24({r})",
        "adc %r9, 32({r})",
        "mulx 8({b}), %rax, %r9",
        "adc %rax, 32({r})",
        "adc %r9, 40({r})",
        "mulx 16({b}), %rax, %r9",
        "adc %rax, 40({r})",
        "adc %r9, 48({r})",
        "mulx 24({b}), %rax, %r9",
        "adc %rax, 48({r})",
        "adc %r9, 56({r})",

        a0 = in(reg) a[0],
        a1 = in(reg) a[1],
        a2 = in(reg) a[2],
        a3 = in(reg) a[3],
        b = in(reg) b_ptr,
        r = in(reg) r,
        out("rax") _,
        out("rdx") _,
        out("r9") _,
        options(nostack, att_syntax),
    );

    result
}

/// 256x256 → 512 宽乘（平台加速）
pub fn mul_wide_fast(a: &U256, b: &U256) -> [u64; 8] {
    // 智能路由：运行时检测 BMI2 硬件支持，有则走 MULX 加速，无则 fallback 到纯软件实现
    #[cfg(all(target_arch = "x86_64", not(target_env = "msvc")))]
    {
        if has_bmi2() {
            unsafe {
                return mul_wide_mulx_unchecked(&a.words, &b.words);
            }
        }
    }
    // 踩坑记录：MSVC 的 MULX/ADCX/ADOX Comba 实验路径已验证正确，
    // 但当前 4×4 宽乘规模太小，手写版没有形成长距离双 carry chain，
    // 还引入了额外 flag 依赖和寄存器搬移，benchmark 慢于 LLVM 生成的纯 Rust/u128 路径。
    // 按 plan20 决策：默认热路径保留快速宽乘，约简交给已验证的 U512::mod_reduce。
    mul_256x256(a, b)
}
