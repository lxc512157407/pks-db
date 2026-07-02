//! FFX Engine 深度边界值和异常值测试
//!
//! 测试目标：向量化执行引擎的真实 bug 猎杀
//! 1. Bitmap 边界条件（0位、64位、超界位）
//! 2. 位运算边界（AND/OR 不同长度组合）
//! 3. 计数器溢出和精确度
//! 4. 谓词评估边界
//! 5. 并发竞态条件

use pks_db::execution::ffx_engine::Bitmap;
use std::collections::HashMap;

#[cfg(test)]
mod ffx_engine_boundary_tests {
    use super::*;

    // ==================== Bitmap 边界值测试 ====================

    #[test]
    fn test_bitmap_zero_length() {
        // Arrange: 创建 0 长度的 bitmap
        // Act
        let bitmap = Bitmap::new(0);
        let bitmap_false = Bitmap::new_false(0);

        // Assert
        assert_eq!(bitmap.len(), 0, "Zero-length bitmap should have len=0");
        assert_eq!(bitmap_false.len(), 0, "Zero-length false bitmap should have len=0");
        assert_eq!(bitmap.count(), 0, "Zero-length bitmap should have count=0");
        assert_eq!(bitmap_false.count(), 0, "Zero-length false bitmap should have count=0");
    }

    #[test]
    fn test_bitmap_single_bit() {
        // Arrange: 创建 1 位 bitmap
        let mut bitmap = Bitmap::new(1);

        // Act
        assert_eq!(bitmap.len(), 1);
        assert_eq!(bitmap.count(), 1);
        assert!(bitmap.is_set(0));

        bitmap.set(0, false);

        // Assert
        assert_eq!(bitmap.count(), 0, "After clearing bit, count should be 0");
        assert!(!bitmap.is_set(0));
    }

    #[test]
    fn test_bitmap_exact_64_bits() {
        // Arrange: 创建正好 64 位的 bitmap
        let bitmap = Bitmap::new(64);

        // Act & Assert
        assert_eq!(bitmap.len(), 64);
        assert_eq!(bitmap.count(), 64, "All 64 bits should be set");
        // 验证每个位都被设置
        for i in 0..64 {
            assert!(bitmap.is_set(i), "Bit {} should be set in 64-bit bitmap", i);
        }
    }

    #[test]
    fn test_bitmap_65_bits_crosses_word_boundary() {
        // Arrange: 创建 65 位 bitmap（跨越两个 word）
        let bitmap = Bitmap::new(65);

        // Act & Assert
        assert_eq!(bitmap.len(), 65);
        assert_eq!(bitmap.count(), 65);
        // 验证每个位都被设置
        for i in 0..65 {
            assert!(bitmap.is_set(i), "Bit {} should be set in 65-bit bitmap", i);
        }
        // 验证第66位（不存在）返回false
        assert!(!bitmap.is_set(65), "Bit 65 (out of bounds) should not be set");
    }

    #[test]
    fn test_bitmap_large_size() {
        // Arrange: 创建大 bitmap (1024 位)
        let bitmap = Bitmap::new(1024);

        // Act & Assert
        assert_eq!(bitmap.len(), 1024);
        assert_eq!(bitmap.count(), 1024);
        // 1024 位需要 16 个 word (1024 / 64 = 16)
        // 验证通过 count 和 len 推断内部状态正确
    }

    #[test]
    fn test_bitmap_set_out_of_bounds() {
        // Arrange: 创建 64 位 bitmap
        let mut bitmap = Bitmap::new(64);

        // Act: 设置越界位
        bitmap.set(64, true);  // 正好越界
        bitmap.set(100, true); // 远超越界
        bitmap.set(usize::MAX, true); // 极端越界

        // Assert: 越界设置应该被忽略，不影响原 bitmap
        assert_eq!(bitmap.len(), 64);
        assert_eq!(bitmap.count(), 64, "Out-of-bounds sets should be ignored");
    }

    #[test]
    fn test_bitmap_get_out_of_bounds() {
        // Arrange: 创建 64 位 bitmap
        let bitmap = Bitmap::new(64);

        // Act: 获取越界位
        let result_64 = bitmap.get(64);
        let result_100 = bitmap.get(100);
        let result_max = bitmap.get(usize::MAX);

        // Assert: 越界获取应该返回 false
        assert!(!result_64, "Out-of-bounds get should return false");
        assert!(!result_100, "Far out-of-bounds get should return false");
        assert!(!result_max, "Extremely out-of-bounds get should return false");
    }

    // ==================== BUG-1: tail_mask 在 bits=0 时的边界问题 ====================

    #[test]
    fn test_tail_mask_zero_bits() {
        // Arrange: 测试 tail_mask(0) 的行为
        // 当 bits=0 时，tail_mask 返回 u64::MAX，这可能是个 bug
        // 因为当 len % 64 = 0 时，tail_mask(0) = u64::MAX 会保留所有位

        // Act: 创建 64 的倍数长度的 bitmap
        let bitmap_64 = Bitmap::new(64);
        let bitmap_128 = Bitmap::new(128);

        // Assert: 验证所有位都被正确设置
        assert_eq!(bitmap_64.count(), 64, "64-bit bitmap should have all bits set");
        assert_eq!(bitmap_128.count(), 128, "128-bit bitmap should have all bits set");
        // 验证每个位都可以访问
        for i in 0..64 {
            assert!(bitmap_64.is_set(i), "Bit {} should be set in 64-bit bitmap", i);
        }
        for i in 0..128 {
            assert!(bitmap_128.is_set(i), "Bit {} should be set in 128-bit bitmap", i);
        }
    }

    #[test]
    fn test_bitmap_tail_mask_preserves_all_bits() {
        // BUG-1 验证：当 len % 64 = 0 时，tail_mask(0) = u64::MAX 是正确的
        // 因为最后一个 word 需要全部保留

        let bitmap_64 = Bitmap::new(64);
        let bitmap_128 = Bitmap::new(128);

        // 所有位都应该被设置
        assert_eq!(bitmap_64.count(), 64);
        assert_eq!(bitmap_128.count(), 128);

        // 验证边界位
        assert!(bitmap_64.is_set(63), "Last bit of 64-bit bitmap should be set");
        assert!(bitmap_128.is_set(127), "Last bit of 128-bit bitmap should be set");
    }

    // ==================== BUG-2: 计数器精确度测试 ====================

    #[test]
    fn test_bitmap_count_precision_after_and() {
        // Arrange: 创建两个 bitmap
        let mut bitmap1 = Bitmap::new(100);
        let mut bitmap2 = Bitmap::new(50);

        // Act: 清除 bitmap2 的一些位
        for i in 0..50 {
            if i % 2 == 0 {
                bitmap2.set(i, false);
            }
        }

        let initial_count2 = bitmap2.count();

        bitmap1.and(&bitmap2);

        // Assert: 验证 count 精确
        // bitmap1 原来 100 位全设置，bitmap2 有 25 位设置
        // AND 后应该有 25 位
        assert_eq!(bitmap1.count(), initial_count2, "AND should match other's count");
        assert_eq!(bitmap1.count(), 25, "Expected 25 bits set after AND");
    }

    #[test]
    fn test_bitmap_count_precision_after_or() {
        // Arrange: 创建两个 bitmap
        let mut bitmap1 = Bitmap::new(50);
        let mut bitmap2 = Bitmap::new(100);

        // Act: 清除一些位使它们不重叠
        for i in 0..50 {
            bitmap1.set(i, false);
        }
        for i in 50..100 {
            bitmap2.set(i, false);
        }

        bitmap1.or(&bitmap2);

        // Assert: OR 后应该扩展到 max(len1, len2)
        assert_eq!(bitmap1.len(), 100, "OR should expand to max length");
    }

    // ==================== BUG-3: set 方法计数器逻辑 ====================

    #[test]
    fn test_bitmap_set_same_bit_twice() {
        // Arrange: 创建 bitmap
        let mut bitmap = Bitmap::new(10);

        // Act: 重复设置同一位
        let count_after_first = bitmap.count();
        bitmap.set(5, true);
        let count_after_second_set = bitmap.count();
        bitmap.set(5, true); // 重复设置 true
        let count_after_duplicate = bitmap.count();

        // Assert: 重复设置 true 不应该增加计数
        assert_eq!(count_after_second_set, count_after_first, "Setting true on already-true bit shouldn't change count");
        assert_eq!(count_after_duplicate, count_after_second_set, "Duplicate true set shouldn't change count");
    }

    #[test]
    fn test_bitmap_set_clear_set_cycle() {
        // Arrange: 创建 bitmap
        let mut bitmap = Bitmap::new(10);

        // Act: 设置 -> 清除 -> 设置 循环
        bitmap.set(5, true);
        let count_after_set = bitmap.count();
        bitmap.set(5, false);
        let count_after_clear = bitmap.count();
        bitmap.set(5, true);
        let count_after_reset = bitmap.count();

        // Assert: 计数应该正确反映状态
        assert_eq!(count_after_set, bitmap.count(), "First set should work");
        assert_eq!(count_after_clear, count_after_set - 1, "Clear should decrement count");
        assert_eq!(count_after_reset, count_after_set, "Reset should increment count");
    }

    #[test]
    fn test_bitmap_clear_same_bit_twice() {
        // Arrange: 创建 bitmap
        let mut bitmap = Bitmap::new(10);

        // Act: 重复清除同一位
        bitmap.set(5, false);
        let count_after_first_clear = bitmap.count();
        bitmap.set(5, false); // 重复设置 false
        let count_after_duplicate_clear = bitmap.count();

        // Assert: 重复清除 false 不应该减少计数
        assert_eq!(count_after_duplicate_clear, count_after_first_clear, "Duplicate false set shouldn't change count");
    }

    // ==================== BUG-4: 计数器溢出测试 ====================

    #[test]
    fn test_bitmap_count_overflow_protection() {
        // Arrange: 创建大 bitmap 并大量设置位
        let mut bitmap = Bitmap::new(1000);

        // Act: 尝试触发计数器溢出
        for i in 0..1000 {
            bitmap.set(i, true);
        }

        // Assert: 计数应该准确
        assert_eq!(bitmap.count(), 1000);

        // 清除一些位
        for i in 0..500 {
            bitmap.set(i, false);
        }
        assert_eq!(bitmap.count(), 500);

        // 再次设置
        for i in 0..500 {
            bitmap.set(i, true);
        }
        assert_eq!(bitmap.count(), 1000, "Count should remain accurate after cycles");
    }

    #[test]
    fn test_bitmap_count_with_very_large_size() {
        // Arrange: 创建非常大的 bitmap (接近 usize 限制)
        let large_size = 100_000;
        let bitmap = Bitmap::new(large_size);

        // Act & Assert: 验证大 bitmap 的计数
        assert_eq!(bitmap.len(), large_size);
        assert_eq!(bitmap.count(), large_size);

        // 清除一半
        let mut bitmap_mut = Bitmap::new(large_size);
        for i in (0..large_size).step_by(2) {
            bitmap_mut.set(i, false);
        }
        assert_eq!(bitmap_mut.count(), large_size / 2);
    }

    // ==================== 位运算边界测试 ====================

    #[test]
    fn test_bitmap_and_different_lengths() {
        // Arrange: 创建不同长度的 bitmap
        let mut bitmap_long = Bitmap::new(100);
        let bitmap_short = Bitmap::new(50);

        // Act: AND 操作
        bitmap_long.and(&bitmap_short);

        // Assert: 结果长度应该是 min(len1, len2)
        assert_eq!(bitmap_long.len(), 100, "AND should preserve self length");
        assert_eq!(bitmap_long.count(), 50, "AND should result in shorter bitmap's count");
        // 验证超出 short 长度的位被清除
        for i in 50..100 {
            assert!(!bitmap_long.is_set(i), "Bits beyond short length should be cleared");
        }
    }

    #[test]
    fn test_bitmap_or_different_lengths() {
        // Arrange: 创建不同长度的 bitmap
        let mut bitmap_short = Bitmap::new(50);
        let bitmap_long = Bitmap::new(100);

        // Act: OR 操作
        bitmap_short.or(&bitmap_long);

        // Assert: 结果长度应该是 max(len1, len2)
        assert_eq!(bitmap_short.len(), 100, "OR should expand to max length");
        assert_eq!(bitmap_short.count(), 100, "OR should result in longer bitmap's count");
    }

    #[test]
    fn test_bitmap_and_with_zero_length() {
        // Arrange: 创建 bitmap 和零长度 bitmap
        let mut bitmap = Bitmap::new(100);
        let bitmap_zero = Bitmap::new(0);

        // Act: AND 操作
        bitmap.and(&bitmap_zero);

        // Assert: 结果应该是全零
        assert_eq!(bitmap.count(), 0, "AND with zero-length should result in all zeros");
        assert_eq!(bitmap.len(), 100, "Length should be preserved");
    }

    #[test]
    fn test_bitmap_or_with_zero_length() {
        // Arrange: 创建 bitmap 和零长度 bitmap
        let mut bitmap = Bitmap::new(100);
        let bitmap_zero = Bitmap::new(0);

        // Act: OR 操作
        bitmap.or(&bitmap_zero);

        // Assert: 结果应该保持不变
        assert_eq!(bitmap.count(), 100, "OR with zero-length should preserve self");
    }

    #[test]
    fn test_bitmap_and_both_zero_length() {
        // Arrange: 两个零长度 bitmap
        let mut bitmap1 = Bitmap::new(0);
        let bitmap2 = Bitmap::new(0);

        // Act: AND 操作
        bitmap1.and(&bitmap2);

        // Assert: 应该安全处理
        assert_eq!(bitmap1.len(), 0);
        assert_eq!(bitmap1.count(), 0);
    }

    #[test]
    fn test_bitmap_or_both_zero_length() {
        // Arrange: 两个零长度 bitmap
        let mut bitmap1 = Bitmap::new(0);
        let bitmap2 = Bitmap::new(0);

        // Act: OR 操作
        bitmap1.or(&bitmap2);

        // Assert: 应该安全处理
        assert_eq!(bitmap1.len(), 0);
        assert_eq!(bitmap1.count(), 0);
    }

    // ==================== count_ones 精确度测试 ====================

    #[test]
    fn test_bitmap_count_ones_accuracy() {
        // Arrange: 创建 bitmap 并设置特定位
        let mut bitmap = Bitmap::new(100);
        for i in 0..100 {
            if i % 3 == 0 {
                bitmap.set(i, false);
            }
        }

        // Act: 使用 count_ones 重新计算
        let manual_count = bitmap.count_ones();

        // Assert: count_ones 应该与 cached count 一致
        assert_eq!(manual_count, bitmap.count(), "count_ones should match cached count");
        // 0-99之间有34个3的倍数（包括0）：floor(99/3)+1 = 33+1 = 34
        assert_eq!(bitmap.count(), 66, "Expected 66 bits set (100 - 34 multiples of 3, including 0)");
    }

    #[test]
    fn test_bitmap_count_ones_after_mutation() {
        // Arrange: 创建 bitmap
        let mut bitmap = Bitmap::new(50);

        // Act: 修改后验证 count_ones
        for i in 0..50 {
            if i % 2 == 0 {
                bitmap.set(i, false);
            }
        }

        let cached_count = bitmap.count();
        let recomputed_count = bitmap.count_ones();

        // Assert: 两种计数方法应该一致
        assert_eq!(cached_count, recomputed_count, "Cached and recomputed counts should match");
        assert_eq!(cached_count, 25, "Expected 25 bits set (odd indices)");
    }

    // ==================== materialize 测试 ====================

    #[test]
    fn test_bitmap_materialize_empty() {
        // Arrange: 创建全零 bitmap
        let bitmap = Bitmap::new_false(10);
        let rows = vec![
            HashMap::new(),
            HashMap::new(),
        ];

        // Act: 物化
        let result = bitmap.materialize_hashmap_rows(&rows);

        // Assert: 应该返回空向量
        assert_eq!(result.len(), 0, "Materializing zero bitmap should yield empty vec");
    }

    #[test]
    fn test_bitmap_materialize_full() {
        // Arrange: 创建全设置 bitmap
        let bitmap = Bitmap::new(2);
        let mut row1 = HashMap::new();
        row1.insert("id".to_string(), serde_json::json!(1));
        let mut row2 = HashMap::new();
        row2.insert("id".to_string(), serde_json::json!(2));
        let rows = vec![row1, row2];

        // Act: 物化
        let result = bitmap.materialize_hashmap_rows(&rows);

        // Assert: 应该返回所有行
        assert_eq!(result.len(), 2, "Materializing full bitmap should yield all rows");
    }

    #[test]
    fn test_bitmap_materialize_partial() {
        // Arrange: 创建部分设置的 bitmap
        let mut bitmap = Bitmap::new(4);
        bitmap.set(1, false);
        bitmap.set(3, false);

        let rows: Vec<HashMap<String, serde_json::Value>> = (0..4)
            .map(|i| {
                let mut map = HashMap::new();
                map.insert("idx".to_string(), serde_json::json!(i));
                map
            })
            .collect();

        // Act: 物化
        let result = bitmap.materialize_hashmap_rows(&rows);

        // Assert: 应该只返回索引 0 和 2
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].get("idx"), Some(&serde_json::json!(0)));
        assert_eq!(result[1].get("idx"), Some(&serde_json::json!(2)));
    }

    #[test]
    fn test_bitmap_materialize_out_of_bounds_access() {
        // Arrange: bitmap 长度小于 rows 长度
        let bitmap = Bitmap::new(2);

        let rows: Vec<HashMap<String, serde_json::Value>> = (0..5)
            .map(|i| {
                let mut map = HashMap::new();
                map.insert("idx".to_string(), serde_json::json!(i));
                map
            })
            .collect();

        // Act: 物化
        let result = bitmap.materialize_hashmap_rows(&rows);

        // Assert: 超出 bitmap 长度的行应该被忽略
        assert_eq!(result.len(), 2, "Only rows within bitmap length should be materialized");
    }
}

// ==================== proptest 不变量测试 ====================

#[cfg(test)]
mod ffx_engine_proptests {
    use super::*;
    use proptest::prelude::*;

    // 测试 Bitmap 长度不变量：new(len) 应该创建 len 位的 bitmap
    proptest! {
        #[test]
        fn prop_bitmap_new_len(len in 0usize..10000) {
            let bitmap = Bitmap::new(len);
            prop_assert_eq!(bitmap.len(), len);
        }
    }

    // 测试 Bitmap count 不变量：全设置 bitmap 的 count 应该等于 len
    proptest! {
        #[test]
        fn prop_bitmap_new_count(len in 0usize..10000) {
            let bitmap = Bitmap::new(len);
            prop_assert_eq!(bitmap.count(), len);
        }
    }

    // 测试 Bitmap set/get 不变量：设置后读取应该返回相同值
    proptest! {
        #[test]
        fn prop_bitmap_set_get(len in 1usize..1000, idx in 0usize..1000, value in proptest::bool::ANY) {
            let mut bitmap = Bitmap::new(len);
            bitmap.set(idx, value);
            let expected = if idx < len { value } else { false };
            prop_assert_eq!(bitmap.get(idx), expected);
        }
    }

    // 测试 AND 不变量：AND 后 count <= min(count1, count2)
    proptest! {
        #[test]
        fn prop_bitmap_and_count(len1 in 0usize..1000, len2 in 0usize..1000) {
            let mut bitmap1 = Bitmap::new(len1);
            let bitmap2 = Bitmap::new(len2);
            let count1 = bitmap1.count();
            let count2 = bitmap2.count();
            let min_count = count1.min(count2);

            bitmap1.and(&bitmap2);

            prop_assert!(bitmap1.count() <= min_count);
        }
    }

    // 测试 OR 不变量：OR 后 count >= max(count1, count2)
    proptest! {
        #[test]
        fn prop_bitmap_or_count(len1 in 0usize..1000, len2 in 0usize..1000) {
            let mut bitmap1 = Bitmap::new(len1);
            let bitmap2 = Bitmap::new(len2);
            let count1 = bitmap1.count();
            let count2 = bitmap2.count();
            let max_count = count1.max(count2);

            bitmap1.or(&bitmap2);

            prop_assert!(bitmap1.count() >= max_count);
        }
    }

    // 测试 count_ones 不变量：count_ones 应该等于 cached count
    proptest! {
        #[test]
        fn prop_bitmap_count_ones_matches(len in 0usize..1000) {
            let mut bitmap = Bitmap::new(len);

            // 随机设置一些位
            for i in (0..len).step_by(3) {
                bitmap.set(i, false);
            }

            let cached_count = bitmap.count();
            let recomputed_count = bitmap.count_ones();

            prop_assert_eq!(cached_count, recomputed_count);
        }
    }
}

// ==================== 性能边界测试 ====================

#[cfg(test)]
mod ffx_engine_performance_tests {
    use super::*;

    #[test]
    fn test_bitmap_large_and_performance() {
        // Arrange: 创建大 bitmap
        let mut bitmap1 = Bitmap::new(100_000);
        let bitmap2 = Bitmap::new(100_000);

        // Act: 测量 AND 性能
        let start = std::time::Instant::now();
        bitmap1.and(&bitmap2);
        let duration = start.elapsed();

        // Assert: 应该在合理时间内完成
        assert!(duration.as_millis() < 100, "Large AND operation should complete quickly");
    }

    #[test]
    fn test_bitmap_large_or_performance() {
        // Arrange: 创建大 bitmap
        let mut bitmap1 = Bitmap::new(100_000);
        let bitmap2 = Bitmap::new(100_000);

        // Act: 测量 OR 性能
        let start = std::time::Instant::now();
        bitmap1.or(&bitmap2);
        let duration = start.elapsed();

        // Assert: 应该在合理时间内完成
        assert!(duration.as_millis() < 100, "Large OR operation should complete quickly");
    }

    #[test]
    fn test_bitmap_count_ones_performance() {
        // Arrange: 创建大 bitmap
        let bitmap = Bitmap::new(100_000);

        // Act: 测量 count_ones 性能
        let start = std::time::Instant::now();
        let _count = bitmap.count_ones();
        let duration = start.elapsed();

        // Assert: 应该在合理时间内完成
        assert!(duration.as_millis() < 50, "count_ones should complete quickly");
    }
}
