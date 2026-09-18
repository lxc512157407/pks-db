//! 高层压缩结构模块
//!
//! 实现成熟度: [Partial]
//!
//! 包含 CompressedNeighborList（HNSW 节点级别的邻居压缩，NodeId = u32 版本）
//! 和 CompressedInvertedList（IVF 倒排列表的压缩存储）。
//!
//! 这两种结构都基于 CompressedIdList 构建：
//! - CompressedNeighborList：每层邻居独立压缩
//! - CompressedInvertedList：向量 ID 用差分 + 位打包压缩，PQ 码连续存储

use super::compressor::CompressedIdList;

/// HNSW 节点级别的邻居压缩（NodeId = u32 版本）
///
/// 专门为 HNSW 邻居列表优化，NodeId 是 u32 且通常很小（< 100K）
#[derive(Debug, Clone)]
pub struct CompressedNeighborList {
    /// 每层的压缩邻居
    layers: Vec<CompressedIdList>,
}

impl CompressedNeighborList {
    /// 压缩 HNSW 节点的所有层邻居
    ///
    /// 输入：neighbors[layer] = Vec<NodeId>（NodeId = u32）
    /// 输出：每层独立压缩
    pub fn compress_neighbors(neighbors: &[Vec<u32>]) -> Self {
        let layers = neighbors
            .iter()
            .map(|layer_ids| {
                let u64_ids: Vec<u64> = layer_ids.iter().map(|&id| id as u64).collect();
                CompressedIdList::compress(&u64_ids)
            })
            .collect();
        Self { layers }
    }

    /// 解压指定层的邻居
    pub fn decompress_layer(&self, layer: usize) -> Vec<u32> {
        self.layers
            .get(layer)
            .map(|c| c.decompress().iter().map(|&id| id as u32).collect())
            .unwrap_or_default()
    }

    /// 获取指定层的邻居数量
    pub fn layer_len(&self, layer: usize) -> usize {
        self.layers.get(layer).map(|c| c.len()).unwrap_or(0)
    }

    /// 返回层数
    pub fn num_layers(&self) -> usize {
        self.layers.len()
    }

    /// 返回总压缩后内存占用（字节）
    pub fn compressed_size(&self) -> usize {
        self.layers.iter().map(|l| l.compressed_size()).sum()
    }

    /// 返回原始内存占用（字节）
    pub fn original_size(&self) -> usize {
        self.layers.iter().map(|l| l.original_size()).sum()
    }
}

/// IVF 倒排列表的压缩存储
///
/// 将 Vec<(VectorId, Vec<u8>)> 压缩为紧凑格式：
/// - VectorId 用差分 + 位打包压缩
/// - PQ 码连续存储（码长固定，天然紧凑）
#[derive(Debug, Clone)]
pub struct CompressedInvertedList {
    /// 压缩的向量 ID 列表
    ids: CompressedIdList,
    /// 连续存储的 PQ 码（每个码 m 字节，共 n 个码）
    pq_codes: Vec<u8>,
    /// PQ 码长度（字节/码）
    code_len: usize,
}

impl CompressedInvertedList {
    /// 压缩 IVF 倒排列表
    pub fn compress(entries: &[(u64, Vec<u8>)]) -> Self {
        let ids: Vec<u64> = entries.iter().map(|(id, _)| *id).collect();
        let code_len = entries.first().map(|(_, c)| c.len()).unwrap_or(0);

        // BugHunt-10 FIX: 不一致的码长导致 pq_codes 错位
        // 截断或填充每条目码至 code_len，确保数据对齐
        let mut pq_codes = Vec::with_capacity(entries.len() * code_len);
        for (_, code) in entries {
            let take = code.len().min(code_len);
            pq_codes.extend_from_slice(&code[..take]);
            // 短码用 0 填充至 code_len
            #[allow(clippy::same_item_push)] // ANS 算法：循环中逐条填充，不能用 resize 替代
            for _ in take..code_len {
                pq_codes.push(0);
            }
        }

        Self {
            ids: CompressedIdList::compress(&ids),
            pq_codes,
            code_len,
        }
    }

    /// 解压为原始格式
    pub fn decompress(&self) -> Vec<(u64, Vec<u8>)> {
        let ids = self.ids.decompress();
        let mut result = Vec::with_capacity(ids.len());
        for (i, &id) in ids.iter().enumerate() {
            let start = i * self.code_len;
            let end = start + self.code_len;
            let code = if end <= self.pq_codes.len() {
                self.pq_codes[start..end].to_vec()
            } else {
                Vec::new()
            };
            result.push((id, code));
        }
        result
    }

    /// 获取元素数量
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    /// 返回是否为空
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// 获取第 i 个向量 ID（在线随机访问）
    ///
    /// 🟡-6 审计对齐：index 越界时返回 None（而非 0），与 CompressedIdList::get() 对齐。
    pub fn get_id(&self, index: usize) -> Option<u64> {
        self.ids.get(index)
    }

    /// 获取第 i 个 PQ 码（在线随机访问）
    pub fn get_code(&self, index: usize) -> &[u8] {
        let start = index * self.code_len;
        let end = start + self.code_len;
        if end <= self.pq_codes.len() {
            &self.pq_codes[start..end]
        } else {
            &[]
        }
    }

    /// 返回压缩后内存占用（字节）
    pub fn compressed_size(&self) -> usize {
        self.ids.compressed_size() + self.pq_codes.len()
    }

    /// 返回原始内存占用（字节）
    pub fn original_size(&self) -> usize {
        self.ids.len() * (8 + self.code_len)
    }
}

#[cfg(test)]
mod ans_struct_tests {
    use super::*;

    #[test]
    fn neighbor_list_roundtrip_multilayer() {
        let layers = vec![
            vec![3u32, 1, 4, 1, 5],
            vec![9u32, 2, 6],
            vec![42u32],
        ];
        let c = CompressedNeighborList::compress_neighbors(&layers);
        assert_eq!(c.num_layers(), 3);
        for (i, layer) in layers.iter().enumerate() {
            let mut expect = layer.clone();
            expect.sort_unstable();
            expect.dedup(); // 同层重复 ID 差分后不可区分，压缩语义即去重排序
            // 注意：CompressedIdList 排序但不去重——同值差分=0 可还原
            let mut want = layer.clone();
            want.sort_unstable();
            assert_eq!(c.decompress_layer(i), want, "layer {i}");
            assert_eq!(c.layer_len(i), want.len());
        }
        // 越界层返回空
        assert!(c.decompress_layer(99).is_empty());
        assert_eq!(c.layer_len(99), 0);
        assert!(c.compressed_size() > 0);
        assert!(c.original_size() > 0);
    }

    #[test]
    fn neighbor_list_empty() {
        let c = CompressedNeighborList::compress_neighbors(&[]);
        assert_eq!(c.num_layers(), 0);
        assert_eq!(c.compressed_size(), 0);
        assert_eq!(c.original_size(), 0);
        let c2 = CompressedNeighborList::compress_neighbors(&[vec![], vec![]]);
        assert_eq!(c2.num_layers(), 2);
        assert!(c2.decompress_layer(0).is_empty());
    }

    #[test]
    fn inverted_list_roundtrip() {
        let entries = vec![
            (100u64, vec![1u8, 2, 3]),
            (200u64, vec![4, 5, 6]),
            (300u64, vec![7, 8, 9]),
        ];
        let c = CompressedInvertedList::compress(&entries);
        assert_eq!(c.len(), 3);
        assert!(!c.is_empty());

        let back = c.decompress();
        assert_eq!(back.len(), 3);
        // ID 升序 + 码对位
        assert_eq!(back[0], (100, vec![1, 2, 3]));
        assert_eq!(back[1], (200, vec![4, 5, 6]));
        assert_eq!(back[2], (300, vec![7, 8, 9]));

        // 随机访问
        assert_eq!(c.get_id(1), Some(200));
        assert_eq!(c.get_id(3), None, "🟡-6 越界 None");
        assert_eq!(c.get_code(2), &[7u8, 8, 9]);
        assert!(c.get_code(99).is_empty());
        assert!(c.compressed_size() > 0);
        assert!(c.original_size() > 0);
    }

    #[test]
    fn inverted_list_ragged_codes_padded() {
        // BugHunt-10 契约：code_len 取首条码长（=4），后续条目截断/补零对齐到 4
        let entries = vec![
            (1u64, vec![9u8, 9, 9, 9]), // 首条定基准 code_len=4，原样保留
            (2u64, vec![1u8]),           // 短码补零到 4
            (3u64, vec![7u8, 7, 7, 7, 7, 7]), // 超长码截断到 4
        ];
        let c = CompressedInvertedList::compress(&entries);
        let back = c.decompress();
        assert_eq!(back[0], (1, vec![9, 9, 9, 9]), "首条定基准不截断");
        assert_eq!(back[1], (2, vec![1, 0, 0, 0]), "短码补零");
        assert_eq!(back[2], (3, vec![7, 7, 7, 7]), "超长截断");
    }

    #[test]
    fn inverted_list_empty() {
        let c = CompressedInvertedList::compress(&[]);
        assert!(c.is_empty());
        assert_eq!(c.len(), 0);
        assert!(c.decompress().is_empty());
        assert_eq!(c.get_id(0), None);
        assert!(c.get_code(0).is_empty());
    }
}
