use super::*;
#[cfg(target_arch = "x86_64")]

mod r30_sse2_kernel_direct_tests {

    use super::*;

    /// 1..=9 与奇偶混合数据：SSE2 内核 vs AVX2 内核逐算子一致（等价测试 oracle）。

    #[test]

    fn r30_sse2_kernel_matches_avx2_all_ops() {
        let data: Vec<i64> = vec![-9, -3, 0, 1, 2, 2, 7, 8, 15, 42, -1, 3];

        let target = 2i64;

        for cmp in [
            SimdCmp::Eq,
            SimdCmp::Ne,
            SimdCmp::Gt,
            SimdCmp::Gte,
            SimdCmp::Lt,
            SimdCmp::Lte,
        ] {
            let mut sse2_hits = Vec::new();

            let mut avx2_hits = Vec::new();

            unsafe {
                simd_filter_i64_sse2(&data, target, cmp, &mut sse2_hits);

                simd_filter_i64_avx2(&data, target, cmp, &mut avx2_hits);
            }

            assert_eq!(sse2_hits, avx2_hits, "SSE2/AVX2 内核不一致");

            // 标量参照（第三重 oracle）

            let scalar: Vec<usize> = data
                .iter()
                .enumerate()
                .filter(|(_, v)| simd_cmp_i64(**v, target, cmp))
                .map(|(i, _)| i)
                .collect();

            assert_eq!(sse2_hits, scalar, "SSE2 内核与标量参照不一致");
        }
    }

    /// 边界尺寸：奇数长（SSE2 尾部标量处理 1 个）/空/恰好偶数。

    #[test]

    fn r30_sse2_kernel_tail_and_edges() {
        let cases: Vec<Vec<i64>> = vec![
            vec![], // 空
            vec![5], // 单元素（纯尾部）
            vec![5, 5], // 恰好 1 批
            vec![5, 5, 5], // 1 批 + 1 尾
            (0..7).map(|i| i - 3).collect(), // 奇数长混合
        ];

        for data in cases {
            let target = 2i64;

            for cmp in [SimdCmp::Eq, SimdCmp::Gt, SimdCmp::Lte] {
                let mut sse2_hits = Vec::new();

                let mut avx2_hits = Vec::new();

                unsafe {
                    simd_filter_i64_sse2(&data, target, cmp, &mut sse2_hits);

                    simd_filter_i64_avx2(&data, target, cmp, &mut avx2_hits);
                }

                assert_eq!(sse2_hits, avx2_hits, "边界尺寸不一致");
            }
        }
    }

    /// 极值：i64::MIN/MAX 与目标相等/比较不越界。

    #[test]

    fn r30_sse2_kernel_extremes() {
        let data: Vec<i64> = vec![i64::MIN, i64::MAX, 0, -1, 1];

        let mut sse2_hits = Vec::new();

        let mut avx2_hits = Vec::new();

        unsafe {
            simd_filter_i64_sse2(&data, i64::MIN, SimdCmp::Eq, &mut sse2_hits);

            simd_filter_i64_avx2(&data, i64::MIN, SimdCmp::Eq, &mut avx2_hits);
        }

        assert_eq!(sse2_hits, vec![0usize]);

        assert_eq!(sse2_hits, avx2_hits);

        let mut sse2_hits = Vec::new();

        let mut avx2_hits = Vec::new();

        unsafe {
            simd_filter_i64_sse2(&data, i64::MAX, SimdCmp::Gt, &mut sse2_hits);

            simd_filter_i64_avx2(&data, i64::MAX, SimdCmp::Gt, &mut avx2_hits);
        }

        assert!(sse2_hits.is_empty(), "无值可大于 MAX");

        assert_eq!(sse2_hits, avx2_hits);
    }

    /// simd_cmp_mask_sse2 掩码位提取（低 2 位 lane mask）。

    #[test]

    fn r30_sse2_mask_bits() {
        use std::arch::x86_64::*;

        unsafe {
            let a = _mm_set_epi64x(5, 3);

            let b = _mm_set1_epi64x(3);

            // lane0=3 == 3 → bit0；lane1=5 > 3 → bit1

            let eq = simd_cmp_mask_sse2(a, b, SimdCmp::Eq);

            assert_eq!(eq, 0b01, "Eq 只 lane0");

            let gt = simd_cmp_mask_sse2(a, b, SimdCmp::Gt);

            assert_eq!(gt, 0b10, "Gt 只 lane1");

            let gte = simd_cmp_mask_sse2(a, b, SimdCmp::Gte);

            assert_eq!(gte, 0b11, "Gte 双 lane");

            let ne = simd_cmp_mask_sse2(a, b, SimdCmp::Ne);

            assert_eq!(ne, 0b10, "Ne 只 lane1");
        }
    }
}
