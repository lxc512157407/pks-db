/// 向量 ID 无损压缩模块（Lossless Vector ID Compression — Meta/arXiv 2025）
///
/// 核心思想：HNSW 邻居列表和 IVF 倒排列表中的向量 ID（u32/u64）
/// 存在大量冗余，利用以下特性进行无损压缩：
/// 1. **排序无关性**：邻居/倒排列表中的 ID 顺序不影响搜索结果
///    → 排序后可用差分编码（delta encoding），大幅降低熵
/// 2. **ANS（非对称数字系统）**：比 Huffman 更快且压缩率更高的熵编码
/// 3. **位打包（bit-packing）**：排序差分后的值通常很小，用 ⌈log₂(max+1)⌉ 位存储
///
/// 压缩效果：
/// - HNSW 邻居 ID（u32 → 平均 4-5 位）：~7x 压缩
/// - IVF 倒排列表 ID（u64 → 差分后 2-3 字节）：~3-5x 压缩
/// - 总体索引内存节省：~30%（十亿级数据集验证，Meta FAISS 团队）
///
/// 在线模式：支持随机访问单个元素（解压单个 ID），搜索时按需解压
/// 离线模式：整块压缩/解压，用于持久化和传输

mod ans;
mod bitpack;
mod compressor;

pub use ans::{CompressedInvertedList, CompressedNeighborList};
pub use compressor::{CompressedIdIter, CompressedIdList, PrefixSumIndex};
pub(super) use bitpack::{bitpack, bitunpack, bitunpack_one, bitunpack_range};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compress_decompress_small() {
        let ids = vec![100, 50, 200, 30, 150];
        let compressed = CompressedIdList::compress(&ids);
        let decompressed = compressed.decompress();

        let mut sorted_ids = ids.clone();
        sorted_ids.sort_unstable();
        assert_eq!(decompressed, sorted_ids);
    }

    #[test]
    fn test_compress_empty() {
        let compressed = CompressedIdList::compress(&[]);
        assert!(compressed.is_empty());
        assert_eq!(compressed.decompress(), Vec::<u64>::new());
    }

    #[test]
    fn test_compress_single() {
        let compressed = CompressedIdList::compress(&[42u64]);
        let decompressed = compressed.decompress();
        assert_eq!(decompressed, vec![42]);
    }

    #[test]
    fn test_compress_identical() {
        let ids = vec![100u64; 100];
        let compressed = CompressedIdList::compress(&ids);
        assert_eq!(compressed.bits_per_id, 0);
        assert!(compressed.compressed_size() < ids.len() * 8);
        let decompressed = compressed.decompress();
        assert_eq!(decompressed, ids);
    }

    #[test]
    fn test_compress_sequential() {
        let ids: Vec<u64> = (1000..1100).collect();
        let compressed = CompressedIdList::compress(&ids);
        assert_eq!(compressed.bits_per_id, 1);
        let decompressed = compressed.decompress();
        assert_eq!(decompressed, ids);
        assert!(compressed.compressed_size() < 50);
    }

    #[test]
    fn test_compress_large_sparse() {
        let ids: Vec<u64> = vec![10, 20, 35, 67, 89, 123, 156, 200, 245, 300];
        let compressed = CompressedIdList::compress(&ids);
        let decompressed = compressed.decompress();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        assert_eq!(decompressed, sorted);
        assert!(compressed.compression_ratio() > 1.5);
    }

    #[test]
    fn test_compressed_neighbors() {
        let neighbors = vec![
            vec![10, 20, 30],
            vec![5, 15],
            vec![100],
        ];
        let compressed = CompressedNeighborList::compress_neighbors(&neighbors);

        assert_eq!(compressed.num_layers(), 3);
        assert_eq!(compressed.decompress_layer(0), vec![10, 20, 30]);
        assert_eq!(compressed.decompress_layer(1), vec![5, 15]);
        assert_eq!(compressed.decompress_layer(2), vec![100]);
    }

    #[test]
    fn test_compressed_inverted_list() {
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
    fn test_bitpack_roundtrip() {
        let values = vec![0, 1, 3, 7, 0, 5, 2, 6, 1, 4];
        let bits = 3;
        let packed = bitpack(&values, bits);
        let unpacked = bitunpack(&packed, bits, values.len());
        assert_eq!(unpacked, values);
    }

    #[test]
    fn test_bitpack_single_bit() {
        let values = vec![0, 1, 1, 0, 1, 0, 0, 1];
        let packed = bitpack(&values, 1);
        let unpacked = bitunpack(&packed, 1, values.len());
        assert_eq!(unpacked, values);
    }

    #[test]
    fn test_prefix_sum_random_access() {
        let ids: Vec<u64> = (100..200).collect();
        let compressed = CompressedIdList::compress(&ids);
        let prefix = compressed.build_prefix_sum().unwrap();

        for i in 0..100 {
            assert_eq!(prefix.get(i), 100 + i as u64);
        }
    }
}
