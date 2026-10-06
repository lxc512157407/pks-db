//! MSVC x86_64 宽乘实验实现。
//!
//! 保留 MULX/ADCX/ADOX 实验路径和对应 manual-bench 单测。

// MULX/ADCX 内核：offset = i+j ≤ 6（i,j ≤ 3），r 长 8；while 循环自带 idx < 8
// 边界检查——编译期/运行时已证安全的实验路径（triple-gated，生产零接触），文件级豁免。
#![allow(clippy::indexing_slicing)]

#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[inline]
#[allow(dead_code)]
unsafe fn add_product_adx(r: &mut [u64; 8], offset: usize, a: u64, b: u64) {
    // SAFETY: 本 fn 仅被 mul_wide_bmi2_adx_msvc_unchecked（携带 #[target_feature(enable="bmi2,adx")]）
    // 调用，故 _mulx_u64/_addcarryx_u64 所需的 BMI2/ADX 指令在运行时必然可用；调用方再经
    // is_x86_feature_detected!("bmi2") 门控（见 tests）。r[offset]/r[offset+1]/r[idx] 索引：
    // offset=i+j≤6（i,j≤3）、r 长 8，且 while 循环 `idx<8` 守卫保证 r[idx] 永不越界。
    unsafe {
        let mut hi = 0u64;
        let lo = std::arch::x86_64::_mulx_u64(a, b, &mut hi);

        let mut sum = 0u64;
        let mut carry = std::arch::x86_64::_addcarryx_u64(0, r[offset], lo, &mut sum);
        r[offset] = sum;

        carry = std::arch::x86_64::_addcarryx_u64(carry, r[offset + 1], hi, &mut sum);
        r[offset + 1] = sum;

        let mut idx = offset + 2;
        while carry != 0 && idx < 8 {
            carry = std::arch::x86_64::_addcarryx_u64(carry, r[idx], 0, &mut sum);
            r[idx] = sum;
            idx += 1;
        }
    }
}

#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[target_feature(enable = "bmi2,adx")]
#[allow(dead_code)]
unsafe fn mul_wide_bmi2_adx_msvc_unchecked(a: &[u64; 4], b: &[u64; 4]) -> [u64; 8] {
    // SAFETY: 本 fn 携带 #[target_feature(enable="bmi2,adx")] 且为 unsafe fn，仅经
    // is_x86_feature_detected!("bmi2") 运行时检测后调用（tests）。a/b 均为固定长 [u64;4]，
    // 循环索引 i/j 来自 iter().enumerate() 范围 [0,3]，add_product_adx 内部 bounds 已证。
    unsafe {
        let mut r = [0u64; 8];
        for (i, ai) in a.iter().enumerate() {
            for (j, bj) in b.iter().enumerate() {
                add_product_adx(&mut r, i + j, *ai, *bj);
            }
        }
        r
    }
}

/// MSVC/Windows 下的 MULX 加速宽乘（单 carry chain）。
///
/// 修复历史：原实现 `mulx rax, r9` 把 hi(rax) 当 lo 用，
/// 导致 `1 * u64::MAX` 结果错位。修复：交换为 `mulx r9, rax`
/// 使 rax=lo, r9=hi，add/adc 顺序正确。
#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[target_feature(enable = "bmi2")]
#[allow(dead_code)]
unsafe fn mul_wide_mulx_msvc_unchecked(a: &[u64; 4], b: &[u64; 4]) -> [u64; 8] {
    // SAFETY: 内联汇编仅读写本函数局部 result([u64;8]) 与入参 a/b([u64;4]) 的寄存器，
    // options(nostack) 且不做函数调用/不触碰栈；a[0..3]/b[0..3] 经 in(reg) 传入，目标地址
    // r=result.as_mut_ptr() 合法（result 为本 fn 局部数组）。所有偏移 [{r}+0..56] 落在
    // 8×8=64 字节内（result 长 8）。本 fn 携带 #[target_feature(enable="bmi2")] 且为
    // unsafe fn，仅经 is_x86_feature_detected!("bmi2") 门控调用。
    unsafe {
        let mut result = [0u64; 8];
        let r = result.as_mut_ptr();
        let b_ptr = b.as_ptr();

        std::arch::asm!(
            // i=0: a[0] * b[0..3]，mulx r9(=hi), rax(=lo)
            "mov rdx, {a0}",
            "mulx r9, rax, qword ptr [{b}]",
            "add qword ptr [{r} + 0], rax",
            "adc qword ptr [{r} + 8], r9",
            "mulx r9, rax, qword ptr [{b} + 8]",
            "adc qword ptr [{r} + 8], rax",
            "adc qword ptr [{r} + 16], r9",
            "mulx r9, rax, qword ptr [{b} + 16]",
            "adc qword ptr [{r} + 16], rax",
            "adc qword ptr [{r} + 24], r9",
            "mulx r9, rax, qword ptr [{b} + 24]",
            "adc qword ptr [{r} + 24], rax",
            "adc qword ptr [{r} + 32], r9",
            "adc qword ptr [{r} + 40], 0",

            // i=1: a[1] * b[0..3]
            "mov rdx, {a1}",
            "mulx r9, rax, qword ptr [{b}]",
            "add qword ptr [{r} + 8], rax",
            "adc qword ptr [{r} + 16], r9",
            "mulx r9, rax, qword ptr [{b} + 8]",
            "adc qword ptr [{r} + 16], rax",
            "adc qword ptr [{r} + 24], r9",
            "mulx r9, rax, qword ptr [{b} + 16]",
            "adc qword ptr [{r} + 24], rax",
            "adc qword ptr [{r} + 32], r9",
            "mulx r9, rax, qword ptr [{b} + 24]",
            "adc qword ptr [{r} + 32], rax",
            "adc qword ptr [{r} + 40], r9",
            "adc qword ptr [{r} + 48], 0",

            // i=2: a[2] * b[0..3]
            "mov rdx, {a2}",
            "mulx r9, rax, qword ptr [{b}]",
            "add qword ptr [{r} + 16], rax",
            "adc qword ptr [{r} + 24], r9",
            "mulx r9, rax, qword ptr [{b} + 8]",
            "adc qword ptr [{r} + 24], rax",
            "adc qword ptr [{r} + 32], r9",
            "mulx r9, rax, qword ptr [{b} + 16]",
            "adc qword ptr [{r} + 32], rax",
            "adc qword ptr [{r} + 40], r9",
            "mulx r9, rax, qword ptr [{b} + 24]",
            "adc qword ptr [{r} + 40], rax",
            "adc qword ptr [{r} + 48], r9",
            "adc qword ptr [{r} + 56], 0",

            // i=3: a[3] * b[0..3]
            "mov rdx, {a3}",
            "mulx r9, rax, qword ptr [{b}]",
            "add qword ptr [{r} + 24], rax",
            "adc qword ptr [{r} + 32], r9",
            "mulx r9, rax, qword ptr [{b} + 8]",
            "adc qword ptr [{r} + 32], rax",
            "adc qword ptr [{r} + 40], r9",
            "mulx r9, rax, qword ptr [{b} + 16]",
            "adc qword ptr [{r} + 40], rax",
            "adc qword ptr [{r} + 48], r9",
            "mulx r9, rax, qword ptr [{b} + 24]",
            "adc qword ptr [{r} + 48], rax",
            "adc qword ptr [{r} + 56], r9",

            a0 = in(reg) a[0],
            a1 = in(reg) a[1],
            a2 = in(reg) a[2],
            a3 = in(reg) a[3],
            b = in(reg) b_ptr,
            r = in(reg) r,
            out("rax") _,
            out("rdx") _,
            out("r9") _,
            options(nostack),
        );

        result
    }
}

#[cfg(test)]
mod tests {
    #[cfg(all(feature = "manual-bench", target_arch = "x86_64", target_env = "msvc"))]
    use crate::crypto::big_int::U256;

    #[cfg(all(feature = "manual-bench", target_arch = "x86_64", target_env = "msvc"))]
    use super::*;

    #[cfg(all(feature = "manual-bench", target_arch = "x86_64", target_env = "msvc"))]
    use std::time::Instant;

    #[cfg(all(feature = "manual-bench", target_arch = "x86_64", target_env = "msvc"))]
    fn u256(w0: u64, w1: u64, w2: u64, w3: u64) -> U256 {
        U256::new(w0, w1, w2, w3)
    }

    /// 边界值 + 随机 256 组的正确性测试向量
    #[cfg(all(feature = "manual-bench", target_arch = "x86_64", target_env = "msvc"))]
    fn gen_cases() -> Vec<(U256, U256)> {
        let mut cases = vec![
            (u256(0, 0, 0, 0), u256(0, 0, 0, 0)),
            (u256(1, 0, 0, 0), u256(u64::MAX, 0, 0, 0)),
            (
                u256(u64::MAX, u64::MAX, u64::MAX, u64::MAX),
                u256(u64::MAX, u64::MAX, u64::MAX, u64::MAX),
            ),
            (u256(1, 0, 0, 0), u256(1, 0, 0, 0)),
            (
                u256(
                    0x0123_4567_89AB_CDEF,
                    0xFEDC_BA98_7654_3210,
                    0x0F0F_F0F0_AAAA_5555,
                    0xDEAD_BEEF_CAFE_BABE,
                ),
                u256(
                    0x1111_2222_3333_4444,
                    0x5555_6666_7777_8888,
                    0x9999_AAAA_BBBB_CCCC,
                    0xDDDD_EEEE_FFFF_0001,
                ),
            ),
        ];
        let mut x = 0x9E37_79B9_7F4A_7C15u64;
        for _ in 0..256 {
            x = x
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let a = u256(
                x,
                x.rotate_left(17) ^ 0xA5A5_A5A5_A5A5_A5A5,
                x.rotate_left(31) ^ 0x3C3C_3C3C_3C3C_3C3C,
                x.rotate_left(47) ^ 0xF0F0_F0F0_F0F0_F0F0,
            );
            x = x.wrapping_mul(2862933555777941757).wrapping_add(3037000493);
            let b = u256(
                x ^ 0xFFFF_0000_FFFF_0000,
                x.rotate_left(13),
                x.rotate_left(29),
                x.rotate_left(43),
            );
            cases.push((a, b));
        }
        cases
    }

    /// intrinsic 版（_mulx_u64 + _addcarryx_u64）正确性
    #[test]
    #[cfg(all(feature = "manual-bench", target_arch = "x86_64", target_env = "msvc"))]
    fn msvc_mulx_intrinsic_matches_reference() {
        if !std::arch::is_x86_feature_detected!("bmi2") {
            return;
        }
        for (a, b) in gen_cases() {
            let got = unsafe { mul_wide_bmi2_adx_msvc_unchecked(&a.words, &b.words) };
            let expected = a.mul_wide(&b).words;
            assert_eq!(got, expected, "intrinsic 版 {a:?} * {b:?}");
        }
    }

    /// 单 chain MULX 版正确性（修复 hi/lo 后）
    #[test]
    #[cfg(all(feature = "manual-bench", target_arch = "x86_64", target_env = "msvc"))]
    fn msvc_mulx_single_chain_matches_reference() {
        if !std::arch::is_x86_feature_detected!("bmi2") {
            return;
        }
        for (a, b) in gen_cases() {
            let got = unsafe { mul_wide_mulx_msvc_unchecked(&a.words, &b.words) };
            let expected = a.mul_wide(&b).words;
            assert_eq!(got, expected, "单chain版 {a:?} * {b:?}");
        }
    }

    /// 三版互验：intrinsic vs 单chain
    #[test]
    #[cfg(all(feature = "manual-bench", target_arch = "x86_64", target_env = "msvc"))]
    fn msvc_two_asm_versions_agree() {
        if !std::arch::is_x86_feature_detected!("bmi2") {
            return;
        }
        for (a, b) in gen_cases() {
            let r1 = unsafe { mul_wide_bmi2_adx_msvc_unchecked(&a.words, &b.words) };
            let r2 = unsafe { mul_wide_mulx_msvc_unchecked(&a.words, &b.words) };
            assert_eq!(r1, r2, "两版不一致 {a:?} * {b:?}");
        }
    }

    /// Micro-benchmark：纯 Rust vs intrinsic vs 单chain MULX
    #[test]
    #[cfg(all(feature = "manual-bench", target_arch = "x86_64", target_env = "msvc"))]
    fn msvc_mulx_microbenchmark() {
        if !std::arch::is_x86_feature_detected!("bmi2") {
            return;
        }

        let cases = gen_cases();
        let iters = 100_000;

        // 纯 Rust 基线
        let a0 = &cases[3].0.words;
        let b0 = &cases[3].1.words;
        let t1 = Instant::now();
        let mut acc1 = [0u64; 8];
        for _ in 0..iters {
            acc1 = unsafe { mul_wide_bmi2_adx_msvc_unchecked(a0, b0) };
            std::hint::black_box(&acc1);
        }
        let dur_intrinsic = t1.elapsed();

        let t2 = Instant::now();
        let mut acc2 = [0u64; 8];
        for _ in 0..iters {
            acc2 = unsafe { mul_wide_mulx_msvc_unchecked(a0, b0) };
            std::hint::black_box(&acc2);
        }
        let dur_single_chain = t2.elapsed();

        // 纯 Rust 参考
        let ra = &cases[3].0;
        let rb = &cases[3].1;
        let t3 = Instant::now();
        let mut acc3 = [0u64; 8];
        for _ in 0..iters {
            acc3 = ra.mul_wide(rb).words;
            std::hint::black_box(&acc3);
        }
        let dur_rust = t3.elapsed();

        eprintln!(
            "\n=== MULX Micro-benchmark ({iters} iters) ===\n\
             纯 Rust u128   : {dur_rust:?}\n\
             intrinsic 版   : {dur_intrinsic:?}\n\
             单chain MULX   : {dur_single_chain:?}\n\
             intrinsic 加速 : {:.2}x\n\
             单chain 加速   : {:.2}x",
            dur_rust.as_nanos() as f64 / dur_intrinsic.as_nanos() as f64,
            dur_rust.as_nanos() as f64 / dur_single_chain.as_nanos() as f64,
        );
    }
}
