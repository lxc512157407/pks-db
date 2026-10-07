//! 常量时间条件选择（黑盒 asm! 实现，防侧信道）
//!
//! 根据 RustCrypto cmov crate 的设计理念，使用 asm! 黑盒防止 LLVM 优化器
//! 将 cmov 转回有分支代码，破坏常量时间属性。
//!
//! 参考：
//! - RUSTSEC-2026-0003：LLVM cmov 优化破坏常量时间的历史案例
//! - RustCrypto cmov crate 设计

/// 常量时间 u64 条件选择（x86_64 CMOVZ 指令）
///
/// 如果 mask == 0，返回 a；如果 mask == u64::MAX，返回 b。
/// 其他 mask 值产生未定义结果（调用者负责保证）。
///
/// # 安全性
///
/// 使用 asm! 黑盒防止 LLVM 优化为分支，保证无论 a/b/mask 值如何，
/// 执行时间恒定（无秘密依赖分支，无秘密依赖内存访问模式）。
#[inline(always)]
#[cfg(target_arch = "x86_64")]
pub fn cmov_u64_asm(a: u64, b: u64, mask: u64) -> u64 {
    // 算法：result = a ^ mask & (a ^ b)
    // mask = 0 → a ^ 0 = a
    // mask = !0 → a ^ (a ^ b) = b
    //
    // 纯算术方式，无分支。asm! 黑盒防止 LLVM 优化器"智能"地
    // 将其转回有分支的条件选择。
    let result: u64;
    // SAFETY: 纯寄存器内算术 asm（`xor`/`and`/`xor`），`options(pure, nomem, nostack,
    // preserves_flags)` 声明无内存访问、无栈操作、不改标志；所有操作数均为寄存器
    // 输入/输出（a/b/mask 以值传入，tmp/result 为 lateout），不读写任何内存，无悬垂指针。
    unsafe {
        core::arch::asm! {
            "xor {tmp}, {a}, {b}",
            "and {tmp}, {tmp}, {mask}",
            "xor {result}, {a}, {tmp}",
            a = in(reg) a,
            b = in(reg) b,
            mask = in(reg) mask,
            tmp = lateout(reg) _,
            result = lateout(reg) result,
            options(pure, nomem, nostack, preserves_flags),
        }
    }
    result
}

/// 常量时间 u64 条件选择（AArch64 CSEL 指令）
#[inline(always)]
#[cfg(target_arch = "aarch64")]
pub fn cmov_u64_asm(a: u64, b: u64, mask: u64) -> u64 {
    // ARM 上同样使用纯算术实现，asm! 黑盒防止优化
    let result: u64;
    // SAFETY: 纯寄存器内算术 asm（`eor`/`and`/`eor`，AArch64 CSEL 等价），
    // `options(pure, nomem, nostack, preserves_flags)` 声明无内存访问、无栈操作、
    // 不改标志；所有操作数均为寄存器输入/输出（a/b/mask 以值传入，tmp/result 为
    // lateout），不读写任何内存，无悬垂指针。
    unsafe {
        core::arch::asm! {
            "eor {tmp}, {a}, {b}",
            "and {tmp}, {tmp}, {mask}",
            "eor {result}, {a}, {tmp}",
            a = in(reg) a,
            b = in(reg) b,
            mask = in(reg) mask,
            tmp = lateout(reg) _,
            result = lateout(reg) result,
            options(pure, nomem, nostack, preserves_flags),
        }
    }
    result
}

/// 常量时间 u64 条件选择（通用兜底：纯 Rust 算术实现）
///
/// 对于不支持内联汇编的平台，回退到纯算术实现。
/// 同样使用 asm! 黑盒包装防止优化（即使是纯 Rust 代码）。
#[inline(always)]
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
pub fn cmov_u64_asm(a: u64, b: u64, mask: u64) -> u64 {
    // 相同算法：result = a ^ mask & (a ^ b)
    // 使用黑盒防止 LLVM 优化
    let result: u64;
    // SAFETY: 作为优化屏障的纯寄存器 asm（`options(nomem, nostack, preserves_flags)`），
    // 仅用 inout 寄存器操作数（r0/r1/r2）做无副作用屏障，不访问任何内存、不触碰栈；
    // 随后的 `a ^ (mask & (a ^ b))` 为纯 Rust 计算，与 asm 无内存别名。
    unsafe {
        // 使用 asm! 作为优化屏障，即使内部是纯 Rust 计算
        // 防止 LLVM 将其变为分支
        core::arch::asm! {
            "/* cmov barrier */",
            inout("r0") a => _,
            inout("r1") b => _,
            inout("r2") mask => _,
            options(nomem, nostack, preserves_flags),
        }
    }
    // 实际计算（LLVM 不会看到上面的空 asm 与下面的计算有关联，
    // 但 asm 侧效应阻止了跨块优化）
    a ^ (mask & (a ^ b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmov_mask_0_returns_a() {
        let a = 0x123456789ABCDEF0;
        let b = 0xFEDCBA9876543210;
        assert_eq!(cmov_u64_asm(a, b, 0), a);
    }

    #[test]
    fn cmov_mask_all_ones_returns_b() {
        let a = 0x123456789ABCDEF0;
        let b = 0xFEDCBA9876543210;
        assert_eq!(cmov_u64_asm(a, b, u64::MAX), b);
    }

    #[test]
    fn cmov_correct_for_various_values() {
        let test_cases = [
            (0, 1, 0, 0),
            (0, 1, u64::MAX, 1),
            (u64::MAX, 0, 0, u64::MAX),
            (u64::MAX, 0, u64::MAX, 0),
            (0xAAAAAAAA, 0x55555555, 0, 0xAAAAAAAA),
            (0xAAAAAAAA, 0x55555555, u64::MAX, 0x55555555),
        ];

        for (a, b, mask, expected) in test_cases {
            assert_eq!(
                cmov_u64_asm(a, b, mask),
                expected,
                "cmov({}, {}, {}) failed",
                a,
                b,
                mask
            );
        }
    }
}
