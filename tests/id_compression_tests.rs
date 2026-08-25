//! 向量 ID 无损压缩模块集成测试（铁律 16 迁移自 src/storage/vector/id_compression/mod.rs）
//!
//! 覆盖：
//! - CompressedIdList 压缩/解压往返（小规模 / 空 / 单元素 / 全同 / 顺序 / 稀疏）
//! - CompressedNeighborList 多层邻居压缩
//! - CompressedInvertedList 倒排列表压缩
//! - bitpack / bitunpack 位打包往返
//! - PrefixSumIndex O(1) 随机访问

use pks_db::storage::vector::id_compression::bitpack::{bitpack, bitunpack};
use pks_db::storage::vector::id_compression::{
    CompressedIdList, CompressedInvertedList, CompressedNeighborList,
};

#[test]
fn compress_decompress_roundtrip_small() {
    let ids = vec![100, 50, 200, 30, 150];
    let compressed = CompressedIdList::compress(&ids);
    let decompressed = compressed.decompress();

    let mut sorted_ids = ids.clone();
    sorted_ids.sort_unstable();
    assert_eq!(decompressed, sorted_ids);
}

#[test]
fn compress_handles_empty_input() {
    let compressed = CompressedIdList::compress(&[]);
    assert!(compressed.is_empty());
    assert_eq!(compressed.decompress(), Vec::<u64>::new());
}

#[test]
fn compress_handles_single_element() {
    let compressed = CompressedIdList::compress(&[42u64]);
    let decompressed = compressed.decompress();
    assert_eq!(decompressed, vec![42]);
}

#[test]
fn compress_identical_values_uses_zero_bits() {
    let ids = vec![100u64; 100];
    let compressed = CompressedIdList::compress(&ids);
    assert_eq!(compressed.bits_per_id, 0);
    assert!(compressed.compressed_size() < ids.len() * 8);
    let decompressed = compressed.decompress();
    assert_eq!(decompressed, ids);
}

#[test]
fn compress_sequential_values_use_one_bit() {
    let ids: Vec<u64> = (1000..1100).collect();
    let compressed = CompressedIdList::compress(&ids);
    assert_eq!(compressed.bits_per_id, 1);
    let decompressed = compressed.decompress();
    assert_eq!(decompressed, ids);
    assert!(compressed.compressed_size() < 50);
}

#[test]
fn compress_large_sparse_roundtrip() {
    let ids: Vec<u64> = vec![10, 20, 35, 67, 89, 123, 156, 200, 245, 300];
    let compressed = CompressedIdList::compress(&ids);
    let decompressed = compressed.decompress();
    let mut sorted = ids.clone();
    sorted.sort_unstable();
    assert_eq!(decompressed, sorted);
    assert!(compressed.compression_ratio() > 1.5);
}

#[test]
fn compressed_neighbors_roundtrip_per_layer() {
    let neighbors = vec![vec![10, 20, 30], vec![5, 15], vec![100]];
    let compressed = CompressedNeighborList::compress_neighbors(&neighbors);

    assert_eq!(compressed.num_layers(), 3);
    assert_eq!(compressed.decompress_layer(0), vec![10, 20, 30]);
    assert_eq!(compressed.decompress_layer(1), vec![5, 15]);
    assert_eq!(compressed.decompress_layer(2), vec![100]);
}

#[test]
fn compressed_inverted_list_roundtrip() {
    let entries = vec![
        (100u64, vec![1u8, 2, 3]),
        (200u64, vec![4u8, 5, 6]),
        (300u64, vec![7u8, 8, 9]),
    ];
    let compressed = CompressedInvertedList::compress(&entries);
    assert_eq!(compressed.len(), 3);

    let decompressed = compressed.decompress();
    assert_eq!(decompressed[0].0, 100);
    assert_eq!(decompressed[1].0, 200);
    assert_eq!(decompressed[2].0, 300);
}

#[test]
fn bitpack_roundtrip_multi_bit() {
    let values = vec![0, 1, 3, 7, 0, 5, 2, 6, 1, 4];
    let bits = 3;
    let packed = bitpack(&values, bits);
    let unpacked = bitunpack(&packed, bits, values.len());
    assert_eq!(unpacked, values);
}

#[test]
fn bitpack_roundtrip_single_bit() {
    let values = vec![0, 1, 1, 0, 1, 0, 0, 1];
    let packed = bitpack(&values, 1);
    let unpacked = bitunpack(&packed, 1, values.len());
    assert_eq!(unpacked, values);
}

#[test]
fn prefix_sum_supports_random_access() {
    let ids: Vec<u64> = (100..200).collect();
    let compressed = CompressedIdList::compress(&ids);
    let prefix = compressed.build_prefix_sum().unwrap();

    for i in 0..100 {
        assert_eq!(prefix.get(i), Some(100 + i as u64));
    }
}
