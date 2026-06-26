//! CIOS Release-build micro-benchmark
//!
//! 对比 Rust baseline / blocked asm / BMI2+ADX 三条路径。
//!
//! 关键：必须在 `--release` 下跑，debug build 下 LLVM 优化被禁用，
//! u128 乘法退化为函数调用，MULX asm 的对比数据完全不可信。

#[cfg(all(
    test,
    feature = "manual-bench",
    target_arch = "x86_64",
    target_env = "msvc"
))]
mod tests {
    use super::*;
    use crate::crypto::big_int::U256;
    use crate::crypto::field::montgomery::cios_block_msvc;
    use crate::crypto::field::montgomery::cios_bmi2::montgomery_mul_cios_bmi2_adx;
    use crate::crypto::field::montgomery::cios_core;
    use std::time::Instant;

    const SM9_P_WORDS: [u64; 4] = [
        0xE56F9B27E351457D,
        0x21F2934B1A7AEEDB,
        0xD603AB4FF58EC745,
        0xB640000002A3A6F1,
    ];
    const SM9_N0_INV: u64 = 0x9E66_8405_628D_5EAD;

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

        // 正确性验证
        let r1 = cios_core::montgomery_mul_cios_rust_baseline(&a, &b, &p);
        let (x, head) = unsafe {
            cios_block_msvc::montgomery_mul_cios_msvc_blocked_unchecked(&a, &b, &p, SM9_N0_INV)
        };
        let r2 = cios_core::subtract_p_with_head(x, head, &p);
        assert_eq!(r1.words, r2.words, "CIOS baseline vs blocked 结果不一致");
        let r3 = unsafe { montgomery_mul_cios_bmi2_adx(&a, &b, &p) };
        assert_eq!(r1.words, r3.words, "CIOS baseline vs bmi2_adx 结果不一致");

        // Rust baseline
        let t1 = Instant::now();
        let mut acc = U256::ZERO;
        for _ in 0..iters {
            acc = cios_core::montgomery_mul_cios_rust_baseline(&a, &b, &p);
            std::hint::black_box(&acc);
        }
        let dur_base = t1.elapsed();

        // Blocked asm：直接调底层，用 SM9_N0_INV 常量，公平对比
        let t2 = Instant::now();
        for _ in 0..iters {
            let (x2, h2) = unsafe {
                cios_block_msvc::montgomery_mul_cios_msvc_blocked_unchecked(&a, &b, &p, SM9_N0_INV)
            };
            acc = cios_core::subtract_p_with_head(x2, h2, &p);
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
            let r1 = cios_core::montgomery_mul_cios_rust_baseline(&a, &b, &p);
            let r2 = cios_core::montgomery_mul_cios_rust_baseline(&r1, &c, &p);
            acc = cios_core::montgomery_mul_cios_rust_baseline(&r2, &a, &p);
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
                r = cios_core::montgomery_mul_cios_rust_baseline(&r, &inputs[idx], &p);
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
