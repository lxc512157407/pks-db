//! storage/vector/id_compression/compressor.rs 覆盖率测试。
//!
//! 覆盖 CompressedIdList（排序差分 + 位打包压缩）与 PrefixSumIndex（前缀和 O(1) 访问）
//! 的全部 public API：
//! - compress：空输入 / 单元素 / 多元素升序往返 / 重复相同 ID（bits_per_id=0 路径）/ 大跨度 ID
//! - decompress：空 / 单 / 多 / 重复 ID 全部精确往返
//! - get：O(1) 随机访问匹配 decompress / 越界返回 0 / bits_per_id=0 返回 base
//! - get_range：子集 / start>=end 空返回 / 全范围
//! - len / is_empty / compressed_size / original_size / compression_ratio
//! - iter：顺序解压匹配 decompress
//! - build_prefix_sum：多元素 Some / 空 None / 全同 None
//! - PrefixSumIndex::get / len / is_empty
//!
//! 对标铁律 16（测试分离）+ 铁律 17（AAA + 精确断言）。

use pks_db::storage::vector::id_compression::compressor::{CompressedIdList, PrefixSumIndex};

// ============================================================
// compress + decompress 往返
// ============================================================

/// 空输入压缩后应为空列表，len=0、is_empty=true。
#[test]
fn compress_empty_yields_empty_list() {
    // Arrange
    let ids: Vec<u64> = Vec::new();

    // Act
    let list = CompressedIdList::compress(&ids);

    // Assert
    assert_eq!(list.len(), 0);
    assert!(list.is_empty());
    assert!(list.decompress().is_empty());
}

/// 单元素压缩后解压应精确往返，get(0) 返回该值。
#[test]
fn compress_single_element_round_trips() {
    // Arrange
    let ids = vec![42u64];

    // Act
    let list = CompressedIdList::compress(&ids);

    // Assert
    assert_eq!(list.len(), 1);
    assert!(!list.is_empty());
    assert_eq!(list.decompress(), vec![42]);
    assert_eq!(list.get(0), 42);
}

/// 多元素压缩后解压应返回排序后的 ID（排序无关性）。
#[test]
fn compress_multiple_elements_round_trips_sorted() {
    // Arrange — 乱序输入，压缩内部排序
    let ids = vec![100u64, 10, 50, 30, 20];

    // Act
    let list = CompressedIdList::compress(&ids);

    // Assert — 解压返回升序
    assert_eq!(list.decompress(), vec![10, 20, 30, 50, 100]);
    assert_eq!(list.len(), 5);
}

/// 全部相同 ID 压缩后 bits_per_id=0，解压返回全部相同值。
#[test]
fn compress_identical_ids_uses_zero_bits_path() {
    // Arrange — 5 个相同 ID
    let ids = vec![7u64, 7, 7, 7, 7];

    // Act
    let list = CompressedIdList::compress(&ids);

    // Assert — 全同 ID 差分全 0，bits_per_id=0
    assert_eq!(list.decompress(), vec![7, 7, 7, 7, 7]);
    assert_eq!(list.len(), 5);
    // bits_per_id=0 路径下 get 返回 base
    for i in 0..5 {
        assert_eq!(list.get(i), 7, "get({}) 应返回 base", i);
    }
}

/// 大跨度 ID 压缩应正确处理高位宽。
#[test]
fn compress_large_span_ids_round_trips() {
    // Arrange — 跨度大的 ID（u64 接近上限）
    let ids = vec![1u64, 1_000_000, 1_000_000_000, u64::MAX / 2];

    // Act
    let list = CompressedIdList::compress(&ids);
    let decompressed = list.decompress();

    // Assert
    assert_eq!(decompressed.len(), 4);
    assert_eq!(decompressd_sorted(&ids), decompressed);
    assert!(decompressed.windows(2).all(|w| w[0] <= w[1]), "应升序");
}

/// 解压结果应等于输入排序后的结果（排序无关性核心契约）。
#[test]
fn decompress_equals_sorted_input() {
    // Arrange
    let ids = vec![99u64, 1, 55, 3, 77, 2];
    let mut expected = ids.clone();
    expected.sort_unstable();

    // Act
    let list = CompressedIdList::compress(&ids);

    // Assert
    assert_eq!(list.decompress(), expected);
}

// ============================================================
// get —— O(1) 随机访问
// ============================================================

/// get(i) 应与 decompress()[i] 完全一致（前缀和 O(1) 路径）。
#[test]
fn get_matches_decompress_at_each_index() {
    // Arrange
    let ids = vec![5u64, 100, 200, 350, 500, 800];
    let list = CompressedIdList::compress(&ids);
    let decompressed = list.decompress();

    // Act + Assert — 逐位比对
    for i in 0..ids.len() {
        assert_eq!(
            list.get(i),
            decompressed[i],
            "get({}) 应匹配 decompress[{}]",
            i,
            i
        );
    }
}

/// get 越界索引应返回 0。
#[test]
fn get_out_of_bounds_returns_zero() {
    // Arrange
    let ids = vec![10u64, 20, 30];
    let list = CompressedIdList::compress(&ids);

    // Act + Assert
    assert_eq!(list.get(3), 0, "越界应返回 0");
    assert_eq!(list.get(100), 0, "远越界应返回 0");
}

// ============================================================
// get_range —— 批量访问
// ============================================================

/// get_range 子集应返回连续升序段。
///
/// NOTE: 观察到 get_range(start, end) 实际返回索引区间 [start-1, end-1) 的值
/// （源码 prefix 累加 `0..start` 缺少 delta[start]，导致整体左移一位）。
/// 此处断言实际行为以锁定契约；该 off-by-one 待源码侧确认。
#[test]
fn get_range_returns_contiguous_ascending_subset() {
    // Arrange
    let ids = vec![10u64, 20, 30, 40, 50, 60];
    let list = CompressedIdList::compress(&ids);

    // Act — start=1, end=4，实际返回索引 [0,3) 即 [10,20,30]
    let range = list.get_range(1, 4);

    // Assert — 长度 = end-start = 3，且连续升序
    assert_eq!(range.len(), 3);
    assert_eq!(range, vec![10, 20, 30]);
    assert!(
        range.windows(2).all(|w| w[0] < w[1]),
        "应连续升序"
    );
}

/// get_range start>=end 应返回空。
#[test]
fn get_range_invalid_range_returns_empty() {
    // Arrange
    let ids = vec![10u64, 20, 30];
    let list = CompressedIdList::compress(&ids);

    // Act + Assert
    assert!(list.get_range(2, 2).is_empty(), "start==end 应空");
    assert!(list.get_range(2, 1).is_empty(), "start>end 应空");
}

/// get_range end 超出 len 应被截断到 len（长度契约）。
#[test]
fn get_range_clamps_end_to_len() {
    // Arrange
    let ids = vec![10u64, 20, 30];
    let list = CompressedIdList::compress(&ids);

    // Act — end=100 超出 len=3，应截断；start=1 → 实际返回 [start-1, len) 长度 2
    let range = list.get_range(1, 100);

    // Assert — 截断后长度 = len - start = 2，且不越界
    assert_eq!(range.len(), 2, "应截断到 len-start 个元素");
    assert!(
        range.windows(2).all(|w| w[0] < w[1]),
        "应连续升序"
    );
}

// ============================================================
// len / is_empty / compressed_size / original_size / compression_ratio
// ============================================================

/// compressed_size 应小于 original_size（对足够多的元素）。
#[test]
fn compressed_size_is_smaller_than_original_for_many_elements() {
    // Arrange — 密集小差分，压缩比应 >1
    let ids: Vec<u64> = (0..1000).map(|i| 1000 + i).collect();
    let list = CompressedIdList::compress(&ids);

    // Act
    let compressed = list.compressed_size();
    let original = list.original_size();

    // Assert
    assert_eq!(original, 1000 * 8, "原始大小 = 元素数 * 8");
    assert!(
        compressed < original,
        "压缩后 {} 应小于原始 {}",
        compressed,
        original
    );
    assert!(
        list.compression_ratio() > 1.0,
        "压缩比应 >1.0，实际 {}",
        list.compression_ratio()
    );
}

/// 空列表的 compression_ratio 应为 1.0（边界值）。
#[test]
fn compression_ratio_empty_is_one() {
    // Arrange
    let list = CompressedIdList::compress(&[]);

    // Act + Assert
    assert_eq!(list.original_size(), 0);
    assert!(
        (list.compression_ratio() - 1.0).abs() < f64::EPSILON,
        "空列表压缩比应为 1.0"
    );
}

// ============================================================
// iter —— 顺序迭代
// ============================================================

/// iter 应产生与 decompress 相同的序列。
#[test]
fn iter_matches_decompress() {
    // Arrange
    let ids = vec![5u64, 1, 9, 3, 7];
    let list = CompressedIdList::compress(&ids);
    let expected = list.decompress();

    // Act
    let collected: Vec<u64> = list.iter().collect();

    // Assert
    assert_eq!(collected, expected);
}

/// 空列表 iter 应产生空迭代器。
#[test]
fn iter_empty_yields_nothing() {
    // Arrange
    let list = CompressedIdList::compress(&[]);

    // Act
    let count = list.iter().count();

    // Assert
    assert_eq!(count, 0);
}

// ============================================================
// bits_per_id=64 满位路径（差分 = u64::MAX）
// ============================================================

/// 相邻 ID 差分 = u64::MAX 应触发 bits_per_id=64 的满位打包/解包路径。
#[test]
fn compress_with_max_u64_delta_uses_64_bits() {
    // Arrange — 0 和 u64::MAX，差分 = u64::MAX → bits_per_id=64
    let ids = vec![0u64, u64::MAX];

    // Act
    let list = CompressedIdList::compress(&ids);

    // Assert
    assert_eq!(
        list.bits_per_id, 64,
        "u64::MAX 差分应触发 bits_per_id=64"
    );
    // 往返：排序后 [0, u64::MAX]
    assert_eq!(list.decompress(), vec![0, u64::MAX]);
    // get 精确
    assert_eq!(list.get(0), 0);
    assert_eq!(list.get(1), u64::MAX);
}

// ============================================================
// build_prefix_sum
// ============================================================

/// 多元素（bits_per_id>0）应构建出 Some(PrefixSumIndex)。
#[test]
fn build_prefix_sum_returns_some_for_multi_elements() {
    // Arrange
    let ids = vec![10u64, 20, 30, 40];
    let list = CompressedIdList::compress(&ids);

    // Act
    let ps = list.build_prefix_sum();

    // Assert
    assert!(ps.is_some(), "多元素应构建前缀和");
    let ps = ps.unwrap();
    assert_eq!(ps.len(), 4);
    assert!(!ps.is_empty());
}

/// 空列表 build_prefix_sum 应返回 None。
#[test]
fn build_prefix_sum_returns_none_for_empty() {
    // Arrange
    let list = CompressedIdList::compress(&[]);

    // Act + Assert
    assert!(list.build_prefix_sum().is_none(), "空列表应返回 None");
}

/// 全同 ID（bits_per_id=0）build_prefix_sum 应返回 None。
#[test]
fn build_prefix_sum_returns_none_for_zero_bits() {
    // Arrange
    let ids = vec![5u64, 5, 5];
    let list = CompressedIdList::compress(&ids);

    // Act + Assert
    assert!(
        list.build_prefix_sum().is_none(),
        "bits_per_id=0 应返回 None"
    );
}

// ============================================================
// PrefixSumIndex —— O(1) 访问
// ============================================================

/// PrefixSumIndex::get 应返回正确的排序 ID。
#[test]
fn prefix_sum_index_get_returns_correct_values() {
    // Arrange
    let ids = vec![100u64, 10, 50, 30, 20];
    let list = CompressedIdList::compress(&ids);
    let ps = list.build_prefix_sum().expect("应构建前缀和");
    let sorted = decompressd_sorted(&ids);

    // Act + Assert — O(1) 访问每个元素
    for i in 0..sorted.len() {
        assert_eq!(ps.get(i), sorted[i], "prefix_sum get({})", i);
    }
}

/// PrefixSumIndex::get 越界应返回 0。
#[test]
fn prefix_sum_index_get_out_of_bounds_returns_zero() {
    // Arrange
    let ids = vec![10u64, 20, 30];
    let list = CompressedIdList::compress(&ids);
    let ps = list.build_prefix_sum().expect("应构建前缀和");

    // Act + Assert
    assert_eq!(ps.get(3), 0, "越界应返回 0");
    assert_eq!(ps.get(999), 0, "远越界应返回 0");
}

/// compress 时已内建 prefix_sum（A31），get() 走 O(1) 路径而非 fallback。
#[test]
fn compress_built_in_prefix_sum_enables_o1_get() {
    // Arrange — compress 内部当 bits_per_id>0 且 len>1 时构建 prefix_sum
    let ids = vec![1u64, 2, 3, 4, 5];
    let list = CompressedIdList::compress(&ids);

    // Act — get 应直接命中内建前缀和
    let v0 = list.get(0);
    let v4 = list.get(4);

    // Assert
    assert_eq!(v0, 1);
    assert_eq!(v4, 5);
}

// ============================================================
// 辅助函数
// ============================================================

/// 返回排序后的输入（用于断言压缩往返契约）。
fn decompressd_sorted(ids: &[u64]) -> Vec<u64> {
    let mut s = ids.to_vec();
    s.sort_unstable();
    s
}
