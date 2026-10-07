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

/// # Safety
/// 调用者须确保 CPU 支持 BMI2（函数体使用 `mulx` 指令）。`a`/`b` 必须为有效的
/// `&[u64; 4]`（各 4 个 u64）；函数内部按该定长访问 `b[0..3]`、`a[0..3]` 及结果
/// `[u64; 8]` 的 0..56 字节偏移，不得传入更短的切片。
///
/// MULX 加速 256x256 → 512 宽乘 (x86_64 + BMI2)
#[cfg(all(target_arch = "x86_64", not(target_env = "msvc")))]
#[target_feature(enable = "bmi2")]
unsafe fn mul_wide_mulx_unchecked(a: &[u64; 4], b: &[u64; 4]) -> [u64; 8] {
    let mut result = [0u64; 8];
    let r = result.as_mut_ptr();
    let b_ptr = b.as_ptr();

    // SAFETY: 本函数 `#[target_feature(enable = "bmi2")]`，`mulx` 指令的 CPU 支持得到保证。
    // `r` 指向局部 `[u64; 8]`（64 字节），asm 仅访问偏移 0..56（即元素 0..7），写入不越界；
    // `b_ptr` 指向 `&[u64; 4]`，仅读取偏移 0..24（元素 0..3），不越界；`a[0..3]` 为合法索引。
    // `result`（r）与 `b` 指向不同内存，无别名冲突；`options(nostack)` 正确（未触碰栈），
    // 临时寄存器 rax/rdx/r9 均声明为 out/scratch。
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
            // SAFETY: `mul_wide_mulx_unchecked` 要求 BMI2（mulx），进入此分支前已通过
            // `has_bmi2()` 运行时检测（`is_x86_feature_detected!("bmi2")`）保证 CPU 支持；
            // `a.words`/`b.words` 均为 `[u64; 4]`，满足该 unsafe fn 的 # Safety 约定。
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
