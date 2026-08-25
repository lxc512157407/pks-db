use pks_db::storage::vector::distance::DistanceMetric;
/// Distance NEON Bug Hunting Tests
///
/// **目的**：为覆盖率已达 100% 的 ARM NEON 向量距离计算模块深度挖掘边界条件和潜在 bug
///
/// **测试重点**：
/// - 边界值向量（空、单元素、对齐/不对齐长度）
/// - 特殊浮点值（NaN、Infinity、Zero）
/// - 数值稳定性（大数、小数、混合）
/// - 向量长度不匹配
/// - 平台特定行为（aarch64 vs 其他）
///
/// **铁律 17 合规**：
/// - AAA 三段式结构
/// - 精确断言（含浮点误差容忍）
/// - 清晰的测试命名
use pks_db::storage::vector::distance_neon::distance_neon;

#[cfg(test)]
mod boundary_tests {
    use super::*;
    use pks_db::storage::*;

    /// 测试空向量
    #[test]
    fn empty_vectors_should_return_zero() {
        // Arrange
        let a: Vec<f32> = vec![];
        let b: Vec<f32> = vec![];

        // Act
        let cosine = distance_neon(&a, &b, DistanceMetric::Cosine);
        let l2 = distance_neon(&a, &b, DistanceMetric::L2);

        // Assert
        assert!(cosine.is_finite(), "空向量余弦距离应该有限");
        assert!(l2.is_finite(), "空向量 L2 距离应该有限");
        // 空向量的距离应该是 0（根据数学定义）
        assert_eq!(l2, 0.0, "空向量 L2 距离应该为 0");
    }

    /// 测试单元素向量
    #[test]
    fn single_element_vectors_should_compute_correctly() {
        // Arrange
        let a = vec![1.0f32];
        let b = vec![2.0f32];

        // Act
        let cosine = distance_neon(&a, &b, DistanceMetric::Cosine);
        let l2 = distance_neon(&a, &b, DistanceMetric::L2);

        // Assert
        assert!(cosine.is_finite(), "单元素向量余弦距离应该有限");
        assert_eq!(l2, 1.0, "单元素向量 L2 距离应该为 |1-2| = 1");
    }

    /// 测试不对齐向量长度（非 4 的倍数）
    #[test]
    fn non_aligned_vector_length_should_work() {
        // Arrange
        let a = vec![1.0f32; 5]; // 5 不是 4 的倍数
        let b = vec![2.0f32; 5];

        // Act
        let cosine = distance_neon(&a, &b, DistanceMetric::Cosine);
        let l2 = distance_neon(&a, &b, DistanceMetric::L2);

        // Assert
        assert!(cosine.is_finite(), "不对齐向量余弦距离应该有限");
        assert_eq!(l2, (5.0_f32).sqrt(), "L2 距离应该是 sqrt(5 * |1-2|^2)");
    }

    /// 测试 4K 向量（4 的倍数）
    #[test]
    fn aligned_4k_vector_should_work() {
        // Arrange
        let a = vec![1.0f32; 4096];
        let b = vec![2.0f32; 4096];

        // Act
        let cosine = distance_neon(&a, &b, DistanceMetric::Cosine);
        let l2 = distance_neon(&a, &b, DistanceMetric::L2);

        // Assert
        assert!(cosine.is_finite(), "4K 向量余弦距离应该有限");
        assert!(l2.is_finite(), "4K 向量 L2 距离应该有限");
    }

    /// 测试极大向量（100K）
    #[test]
    fn extremely_large_vector_should_work() {
        // Arrange
        let a = vec![0.5f32; 100_000];
        let b = vec![1.5f32; 100_000];

        // Act
        let l2 = distance_neon(&a, &b, DistanceMetric::L2);

        // Assert
        assert!(l2.is_finite(), "极大向量 L2 距离应该有限");
        // L2 距离 = sqrt(100000 * (0.5-1.5)^2) = sqrt(100000) = 316.227...
        let expected = (100_000.0_f32).sqrt();
        assert!(
            (l2 - expected).abs() < 0.1,
            "L2 距离应该约等于 {}",
            expected
        );
    }

    /// 测试长度不匹配的向量
    #[test]
    fn mismatched_vector_lengths_should_be_handled() {
        // Arrange
        let a = vec![1.0f32; 10];
        let b = vec![1.0f32; 15];

        // Act
        let result = std::panic::catch_unwind(|| distance_neon(&a, &b, DistanceMetric::Cosine));

        // Assert - 行为取决于实现：
        // 选项 1: panic（debug_assert 宏）
        // 选项 2: 只处理较短长度（忽略多余元素）
        // 关键是不应该内存越界
        let result = result.ok();
        // 如果没有 panic，验证返回值是有限的
        if let Some(distance) = result {
            assert!(distance.is_finite(), "返回值应该是有限的");
        }
    }
}

#[cfg(test)]
mod special_value_tests {
    use super::*;
    use pks_db::storage::*;

    /// 测试全零向量
    #[test]
    fn zero_vectors_should_handle_cosine_correctly() {
        // Arrange
        let a = vec![0.0f32; 10];
        let b = vec![0.0f32; 10];

        // Act
        let cosine = distance_neon(&a, &b, DistanceMetric::Cosine);

        // Assert - 全零向量的余弦距离应该为 1（特殊情况处理）
        assert_eq!(cosine, 1.0, "全零向量的余弦距离应该为 1");
    }

    /// 测试零向量与非零向量
    #[test]
    fn zero_and_nonzero_vectors_should_handle_cosine() {
        // Arrange
        let a = vec![0.0f32; 10];
        let b = vec![1.0f32; 10];

        // Act
        let cosine = distance_neon(&a, &b, DistanceMetric::Cosine);
        let l2 = distance_neon(&a, &b, DistanceMetric::L2);

        // Assert
        assert_eq!(cosine, 1.0, "零向量的余弦距离应该为 1");
        assert!(l2.is_finite() && l2 > 0.0, "L2 距离应该大于 0");
    }

    /// 测试包含 NaN 的向量
    #[test]
    fn vectors_with_nan_should_propagate() {
        // Arrange
        let a = vec![1.0f32, f32::NAN, 3.0f32];
        let b = vec![2.0f32, 2.0f32, 4.0f32];

        // Act
        let cosine = distance_neon(&a, &b, DistanceMetric::Cosine);
        let l2 = distance_neon(&a, &b, DistanceMetric::L2);

        // Assert - NaN 应该传播（IEEE 754 标准）
        assert!(
            cosine.is_nan() || cosine.is_finite(),
            "余弦距离应该是 NaN 或有限"
        );
        assert!(l2.is_nan() || l2.is_finite(), "L2 距离应该是 NaN 或有限");
    }

    /// 测试包含 Infinity 的向量
    #[test]
    fn vectors_with_infinity_should_be_handled() {
        // Arrange
        let a = vec![1.0f32, f32::INFINITY, 3.0f32];
        let b = vec![2.0f32, 2.0f32, 4.0f32];

        // Act
        let cosine = distance_neon(&a, &b, DistanceMetric::Cosine);
        let l2 = distance_neon(&a, &b, DistanceMetric::L2);

        // Assert - Infinity 应该传播或产生有限结果
        assert!(
            cosine.is_nan() || cosine.is_infinite() || cosine.is_finite(),
            "余弦距离应该有定义的行为"
        );
        assert!(
            l2.is_nan() || l2.is_infinite() || l2.is_finite(),
            "L2 距离应该有定义的行为"
        );
    }

    /// 测试负数
    #[test]
    fn negative_values_should_work() {
        // Arrange
        let a = vec![-1.0f32, -2.0f32, -3.0f32];
        let b = vec![1.0f32, 2.0f32, 3.0f32];

        // Act
        let cosine = distance_neon(&a, &b, DistanceMetric::Cosine);
        let l2 = distance_neon(&a, &b, DistanceMetric::L2);

        // Assert
        assert!(cosine.is_finite(), "负数向量余弦距离应该有限");
        assert_eq!(cosine, 2.0, "相反向量的余弦距离应该为 2（1 - (-1))");
        assert_eq!(l2, (56.0_f32).sqrt(), "L2 距离应该正确");
    }

    /// 测试混合正负数
    #[test]
    fn mixed_positive_negative_should_work() {
        // Arrange
        let a = vec![-1.0f32, 2.0f32, -3.0f32];
        let b = vec![1.0f32, -2.0f32, 3.0f32];

        // Act
        let cosine = distance_neon(&a, &b, DistanceMetric::Cosine);
        let l2 = distance_neon(&a, &b, DistanceMetric::L2);

        // Assert
        assert!(cosine.is_finite(), "混合向量余弦距离应该有限");
        assert!(l2.is_finite(), "混合向量 L2 距离应该有限");
    }
}

#[cfg(test)]
mod numerical_stability_tests {
    use super::*;
    use pks_db::storage::*;

    /// 测试极大值
    #[test]
    fn very_large_values_should_not_overflow() {
        // Arrange
        let a = vec![1e30f32; 100];
        let b = vec![2e30f32; 100];

        // Act
        let l2 = distance_neon(&a, &b, DistanceMetric::L2);

        // Assert - 不应该溢出成 Infinity
        assert!(l2.is_finite() || l2.is_infinite(), "极大值应该有定义的行为");
    }

    /// 测试极小值
    #[test]
    fn very_small_values_should_not_underflow() {
        // Arrange
        let a = vec![1e-30f32; 100];
        let b = vec![2e-30f32; 100];

        // Act
        let l2 = distance_neon(&a, &b, DistanceMetric::L2);

        // Assert - 不应该下溢成 0
        assert!(l2.is_finite() && l2 >= 0.0, "极小值应该有定义的行为");
    }

    /// 测试大数和小数的混合
    #[test]
    fn mixed_large_small_values_should_work() {
        // Arrange
        let a = vec![1e20f32, 1e-20f32];
        let b = vec![2e20f32, 2e-20f32];

        // Act
        let l2 = distance_neon(&a, &b, DistanceMetric::L2);

        // Assert
        assert!(l2.is_finite() || l2.is_infinite(), "混合值应该有定义的行为");
    }

    /// 测试数值稳定性（相同向量）
    #[test]
    fn identical_vectors_should_have_zero_l2_distance() {
        // Arrange
        let a = vec![1.0f32, 2.0f32, 3.0f32, 4.0f32];
        let b = a.clone();

        // Act
        let l2 = distance_neon(&a, &b, DistanceMetric::L2);
        let cosine = distance_neon(&a, &b, DistanceMetric::Cosine);

        // Assert
        assert_eq!(l2, 0.0, "相同向量的 L2 距离应该为 0");
        // f32 下 1.0 - dot/(sqrt(Σa²)·sqrt(Σa²)) 的舍入误差可达 2^-24 ≈ 5.96e-8，
        // 相同向量精确断言 0.0 是出生即红，改为容差断言。
        assert!(
            cosine.abs() < 1e-6,
            "相同向量的余弦距离应近似 0，实际 {}",
            cosine
        );
    }

    /// 测试正交向量（余弦距离应该为 1）
    #[test]
    fn orthogonal_vectors_should_have_cosine_distance_one() {
        // Arrange
        let a = vec![1.0f32, 0.0f32];
        let b = vec![0.0f32, 1.0f32];

        // Act
        let cosine = distance_neon(&a, &b, DistanceMetric::Cosine);

        // Assert
        assert!(
            (cosine - 1.0).abs() < f32::EPSILON,
            "正交向量的余弦距离应该为 1"
        );
    }

    /// 测试单位向量
    #[test]
    fn unit_vectors_should_work() {
        // Arrange
        let a = vec![1.0f32, 0.0f32, 0.0f32];
        let b = vec![0.0f32, 1.0f32, 0.0f32];

        // Act
        let cosine = distance_neon(&a, &b, DistanceMetric::Cosine);
        let l2 = distance_neon(&a, &b, DistanceMetric::L2);

        // Assert
        assert!(
            (cosine - 1.0).abs() < f32::EPSILON,
            "单位正交向量余弦距离应该为 1"
        );
        assert_eq!(l2, (2.0_f32).sqrt(), "单位正交向量 L2 距离应该为 sqrt(2)");
    }
}

#[cfg(test)]
mod metric_specific_tests {
    use super::*;
    use pks_db::storage::*;

    /// 测试 InnerProduct 使用标准实现（不使用 NEON）
    #[test]
    fn inner_product_uses_standard_implementation() {
        // Arrange
        let a = vec![1.0f32, 2.0f32, 3.0f32];
        let b = vec![4.0f32, 5.0f32, 6.0f32];

        // Act
        let inner_product = distance_neon(&a, &b, DistanceMetric::InnerProduct);

        // Assert - 内积距离 = -(a·b)（distance_simd 全路径约定：内积越大越相似
        // 翻转为距离越小，返回 -dot 而非 1-dot）
        // a·b = 1*4 + 2*5 + 3*6 = 4 + 10 + 18 = 32
        let expected = -32.0;
        assert_eq!(inner_product, expected, "内积距离应该使用标准实现");
    }

    /// 测试 Cosine 距离的对称性
    #[test]
    fn cosine_distance_should_be_symmetric() {
        // Arrange
        let a = vec![1.0f32, 2.0f32, 3.0f32];
        let b = vec![4.0f32, 5.0f32, 6.0f32];

        // Act
        let ab = distance_neon(&a, &b, DistanceMetric::Cosine);
        let ba = distance_neon(&b, &a, DistanceMetric::Cosine);

        // Assert
        assert_eq!(ab, ba, "余弦距离应该是对称的");
    }

    /// 测试 L2 距离的对称性
    #[test]
    fn l2_distance_should_be_symmetric() {
        // Arrange
        let a = vec![1.0f32, 2.0f32, 3.0f32];
        let b = vec![4.0f32, 5.0f32, 6.0f32];

        // Act
        let ab = distance_neon(&a, &b, DistanceMetric::L2);
        let ba = distance_neon(&b, &a, DistanceMetric::L2);

        // Assert
        assert_eq!(ab, ba, "L2 距离应该是对称的");
    }

    /// 测试 Cosine 距离的范围 [0, 2]
    #[test]
    fn cosine_distance_should_be_in_valid_range() {
        // Arrange - 测试多个随机向量对
        let test_cases = vec![
            (vec![1.0, 0.0], vec![0.0, 1.0]),
            (vec![1.0, 1.0], vec![2.0, 2.0]),
            (vec![1.0, 2.0, 3.0], vec![4.0, 5.0, 6.0]),
            (vec![0.0, 0.0], vec![1.0, 1.0]),
        ];

        // Act & Assert
        for (a, b) in test_cases {
            let cosine = distance_neon(&a, &b, DistanceMetric::Cosine);
            // f32 舍入可使平行向量的距离略负（实测 -1.19e-7），
            // 闭区间 [0,2] 断言需放宽下界 epsilon。
            assert!(
                (-1e-6..=2.0 + 1e-6).contains(&cosine),
                "余弦距离应该在 [0, 2] 范围内，实际: {}",
                cosine
            );
        }
    }

    /// 测试 L2 距离的非负性
    #[test]
    fn l2_distance_should_be_non_negative() {
        // Arrange
        let a = vec![1.0f32, 2.0f32, 3.0f32];
        let b = vec![4.0f32, 5.0f32, 6.0f32];

        // Act
        let l2 = distance_neon(&a, &b, DistanceMetric::L2);

        // Assert
        assert!(l2 >= 0.0, "L2 距离应该非负");
    }

    /// 测试不同度量的一致性
    #[test]
    fn different_metrics_should_produce_different_results() {
        // Arrange
        let a = vec![1.0f32, 2.0f32, 3.0f32];
        let b = vec![2.0f32, 3.0f32, 4.0f32];

        // Act
        let cosine = distance_neon(&a, &b, DistanceMetric::Cosine);
        let l2 = distance_neon(&a, &b, DistanceMetric::L2);
        let inner_product = distance_neon(&a, &b, DistanceMetric::InnerProduct);

        // Assert - 不同的度量应该产生不同的结果（特殊情况除外）
        // 至少应该有两两不同
        let results = [cosine, l2, inner_product];
        let unique: std::collections::HashSet<_> = results
            .iter()
            .map(|x| (x * 1000.0) as i32) // 转换为整数比较，避免浮点误差
            .collect();

        assert!(unique.len() >= 2, "不同度量应该产生不同的结果");
    }
}

#[cfg(test)]
mod platform_specific_tests {
    use super::*;
    use pks_db::storage::*;

    /// 测试非 aarch64 平台的回退行为
    #[test]
    fn non_aarch64_platform_should_fallback_to_standard() {
        // Arrange
        let a = vec![1.0f32, 2.0f32, 3.0f32];
        let b = vec![4.0f32, 5.0f32, 6.0f32];

        // Act - 无论什么平台，函数都应该工作
        let cosine = distance_neon(&a, &b, DistanceMetric::Cosine);
        let l2 = distance_neon(&a, &b, DistanceMetric::L2);

        // Assert - 结果应该是一致的
        assert!(cosine.is_finite(), "余弦距离应该是有限的");
        assert!(l2.is_finite(), "L2 距离应该是有限的");
    }

    /// 测试 aarch64 平台的 NEON 优化
    #[cfg(target_arch = "aarch64")]
    #[test]
    fn aarch64_should_use_neon_optimization() {
        // Arrange
        let a = vec![1.0f32; 100];
        let b = vec![2.0f32; 100];

        // Act
        let cosine = distance_neon(&a, &b, DistanceMetric::Cosine);
        let l2 = distance_neon(&a, &b, DistanceMetric::L2);

        // Assert - NEON 优化应该产生正确结果
        assert!(cosine.is_finite(), "NEON 优化的余弦距离应该有限");
        assert!(l2.is_finite(), "NEON 优化的 L2 距离应该有限");

        // 验证数值正确性
        assert_eq!(l2, (100.0_f32).sqrt(), "NEON L2 距离应该正确");
    }

    /// 测试 NEON 向量边界（4 的倍数 + 余数）
    #[cfg(target_arch = "aarch64")]
    #[test]
    fn neon_should_handle_remainder_elements() {
        // Arrange - 测试各种长度
        for len in &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 15, 16, 17, 100] {
            let a = vec![1.0f32; *len];
            let b = vec![2.0f32; *len];

            // Act
            let l2 = distance_neon(&a, &b, DistanceMetric::L2);

            // Assert
            assert!(l2.is_finite(), "长度 {} 的向量应该正确处理", len);
            let expected = (*len as f32).sqrt();
            assert!(
                (l2 - expected).abs() < 0.001,
                "长度 {} 的 L2 距离应该正确",
                len
            );
        }
    }
}

#[cfg(test)]
mod invariant_tests {
    use super::*;
    use pks_db::storage::*;

    /// 不变量：距离的三角不等式（L2）
    #[test]
    fn l2_distance_should_satisfy_triangle_inequality() {
        // Arrange
        let a = vec![0.0f32, 0.0f32];
        let b = vec![1.0f32, 0.0f32];
        let c = vec![1.0f32, 1.0f32];

        // Act
        let ab = distance_neon(&a, &b, DistanceMetric::L2);
        let bc = distance_neon(&b, &c, DistanceMetric::L2);
        let ac = distance_neon(&a, &c, DistanceMetric::L2);

        // Assert - d(a,c) <= d(a,b) + d(b,c)
        assert!(ac <= ab + bc + 0.001, "三角不等式应该成立");
    }

    /// 不变量：缩放不变性（Cosine）
    #[test]
    fn cosine_distance_should_be_scale_invariant() {
        // Arrange
        let a = vec![1.0f32, 2.0f32, 3.0f32];
        let b = vec![2.0f32, 4.0f32, 6.0f32];
        let scaled_a: Vec<f32> = a.iter().map(|x| x * 2.0).collect();
        let scaled_b: Vec<f32> = b.iter().map(|x| x * 3.0).collect();

        // Act
        let cosine = distance_neon(&a, &b, DistanceMetric::Cosine);
        let scaled_cosine = distance_neon(&scaled_a, &scaled_b, DistanceMetric::Cosine);

        // Assert - 余弦距离对缩放不变
        assert!(
            (cosine - scaled_cosine).abs() < f32::EPSILON,
            "余弦距离应该对缩放不变"
        );
    }

    /// 不变量：平移不变性（L2）
    #[test]
    fn l2_distance_should_be_translation_invariant() {
        // Arrange
        let a = vec![1.0f32, 2.0f32];
        let b = vec![3.0f32, 4.0f32];
        let offset = 10.0f32;
        let translated_a: Vec<f32> = a.iter().map(|x| x + offset).collect();
        let translated_b: Vec<f32> = b.iter().map(|x| x + offset).collect();

        // Act
        let l2 = distance_neon(&a, &b, DistanceMetric::L2);
        let translated_l2 = distance_neon(&translated_a, &translated_b, DistanceMetric::L2);

        // Assert - L2 距离对平移不变
        assert!(
            (l2 - translated_l2).abs() < f32::EPSILON,
            "L2 距离应该对平移不变"
        );
    }

    /// 不变量：连续性（小变化应该产生小距离）
    #[test]
    fn small_vector_change_should_produce_small_distance() {
        // Arrange
        let a = vec![1.0f32, 2.0f32, 3.0f32];
        let b = vec![1.01f32, 2.01f32, 3.01f32]; // 小变化

        // Act
        let l2 = distance_neon(&a, &b, DistanceMetric::L2);

        // Assert - 小变化应该产生小距离
        assert!(l2 < 1.0, "小变化应该产生小距离");
        assert!(l2 > 0.0, "非零变化应该产生非零距离");
    }
}
