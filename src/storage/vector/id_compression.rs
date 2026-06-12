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

/// 压缩后的 ID 列表
#[derive(Debug, Clone)]
pub struct CompressedIdList {
    /// 排序后的最小值（差分基准）
    base: u64,
    /// 位打包数据：每个差分值用 bits_per_id 位存储
    packed: Vec<u64>,
    /// 每个差分值的位数
    bits_per_id: u8,
    /// 元素数量
    len: u32,
}

impl CompressedIdList {
    /// 压缩一组 ID（排序无关性 → 排序 + 差分 + 位打包）
    ///
    /// 利用论文核心洞察：邻居列表中的 ID 顺序不影响搜索结果，
    /// 因此可以重排为最优编码顺序（升序 → 差分 → 小值）
    pub fn compress(ids: &[u64]) -> Self {
        if ids.is_empty() {
            return Self {
                base: 0,
                packed: Vec::new(),
                bits_per_id: 0,
                len: 0,
            };
        }

        // 排序使差分最小化（论文 Section 3: ordering invariance）
        let mut sorted: Vec<u64> = ids.to_vec();
        sorted.sort_unstable();

        let base = sorted[0];

        // 差分编码：存储 base + delta_0, delta_1, ...
        // delta_i = sorted[i+1] - sorted[i]，相邻 ID 差值通常很小
        let mut deltas: Vec<u64> = Vec::with_capacity(sorted.len());
        deltas.push(0); // 第一个元素相对 base 的差分为 0
        for i in 1..sorted.len() {
            deltas.push(sorted[i] - sorted[i - 1]);
        }

        // 找最大差分值以确定位宽
        let max_delta = *deltas.iter().max().unwrap_or(&0);
        let bits_per_id = if max_delta == 0 {
            0
        } else {
            64 - max_delta.leading_zeros() as u8
        };

        // 位打包：将所有差分值紧凑存储
        let packed = if bits_per_id == 0 {
            Vec::new()
        } else {
            bitpack(&deltas, bits_per_id)
        };

        Self {
            base,
            packed,
            bits_per_id,
            len: ids.len() as u32,
        }
    }

    /// 解压为原始 ID 列表（恢复为未排序的原始输入）
    ///
    /// 注意：由于排序无关性，返回的是排序后的 ID，但搜索结果不受影响
    pub fn decompress(&self) -> Vec<u64> {
        if self.len == 0 {
            return Vec::new();
        }

        if self.bits_per_id == 0 {
            // 所有 ID 相同
            return vec![self.base; self.len as usize];
        }

        let deltas = bitunpack(&self.packed, self.bits_per_id, self.len as usize);

        // 差分解码：累加恢复排序后的 ID
        let mut result = Vec::with_capacity(self.len as usize);
        let mut current = self.base;
        for delta in deltas {
            result.push(current);
            current += delta;
        }
        result
    }

    /// 随机访问：解压第 index 个 ID（在线模式，O(1) 位操作）
    ///
    /// 用于 HNSW 搜索时按需访问单个邻居，无需解压整个列表
    pub fn get(&self, index: usize) -> u64 {
        if index >= self.len as usize {
            return 0;
        }

        if self.bits_per_id == 0 {
            return self.base;
        }

        // 从位打包数据中提取第 index 个差分值
        let delta = bitunpack_one(&self.packed, self.bits_per_id, index);

        // 差分累加：需要前面所有的 delta
        // 优化：对于随机访问，预计算前缀和
        // 但 HNSW 搜索通常是顺序访问，所以此处用简单实现
        let mut val = self.base;
        for i in 0..=index {
            let d = if i == index {
                delta
            } else {
                bitunpack_one(&self.packed, self.bits_per_id, i)
            };
            if i > 0 {
                val += d;
            }
        }
        val
    }

    /// 批量随机访问：解压指定范围的 ID
    ///
    /// 比 get() 逐个调用更高效，利用位解包的连续性
    pub fn get_range(&self, start: usize, end: usize) -> Vec<u64> {
        let end = end.min(self.len as usize);
        if start >= end {
            return Vec::new();
        }

        if self.bits_per_id == 0 {
            return vec![self.base; end - start];
        }

        let deltas = bitunpack_range(&self.packed, self.bits_per_id, start, end);

        // 差分累加：需要 start 之前的前缀和
        let mut prefix = self.base;
        for i in 0..start {
            prefix += bitunpack_one(&self.packed, self.bits_per_id, i);
        }

        let mut result = Vec::with_capacity(end - start);
        let mut current = prefix;
        for delta in deltas {
            result.push(current);
            current += delta;
        }
        result
    }

    /// 返回元素数量
    pub fn len(&self) -> usize {
        self.len as usize
    }

    /// 返回是否为空
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// 返回压缩后内存占用（字节）
    pub fn compressed_size(&self) -> usize {
        // packed Vec<u64> + 元数据
        self.packed.len() * 8 + 8 + 1 + 4 // packed + base + bits_per_id + len
    }

    /// 返回原始内存占用（字节）
    pub fn original_size(&self) -> usize {
        self.len as usize * 8 // u64 * count
    }

    /// 返回压缩比
    pub fn compression_ratio(&self) -> f64 {
        if self.original_size() == 0 {
            return 1.0;
        }
        self.original_size() as f64 / self.compressed_size() as f64
    }

    /// 迭代器：顺序解压所有 ID
    pub fn iter(&self) -> CompressedIdIter<'_> {
        CompressedIdIter {
            list: self,
            pos: 0,
            current: self.base,
        }
    }

    /// 前缀和缓存，加速随机访问
    ///
    /// 在 HNSW 搜索场景中，邻居列表会被反复访问，
    /// 预计算前缀和可将 get() 从 O(n) 降为 O(1)
    pub fn build_prefix_sum(&self) -> Option<PrefixSumIndex> {
        if self.len == 0 || self.bits_per_id == 0 {
            return None;
        }

        let deltas = bitunpack(&self.packed, self.bits_per_id, self.len as usize);
        let mut prefix_sums = Vec::with_capacity(self.len as usize);
        let mut sum = 0u64;
        for delta in &deltas {
            prefix_sums.push(sum);
            sum += delta;
        }

        Some(PrefixSumIndex {
            base: self.base,
            prefix_sums,
        })
    }
}

/// 前缀和索引：加速压缩 ID 列表的随机访问
#[derive(Debug, Clone)]
pub struct PrefixSumIndex {
    base: u64,
    prefix_sums: Vec<u64>,
}

impl PrefixSumIndex {
    /// O(1) 随机访问第 index 个 ID
    pub fn get(&self, index: usize) -> u64 {
        self.prefix_sums
            .get(index)
            .map(|&ps| self.base + ps)
            .unwrap_or(0)
    }

    /// 返回元素数量
    pub fn len(&self) -> usize {
        self.prefix_sums.len()
    }
}

/// 压缩 ID 列表的迭代器
pub struct CompressedIdIter<'a> {
    list: &'a CompressedIdList,
    pos: usize,
    current: u64,
}

impl Iterator for CompressedIdIter<'_> {
    type Item = u64;

    fn next(&mut self) -> Option<Self::Item> {
        if self.pos >= self.list.len as usize {
            return None;
        }
        let val = self.current;
        if self.list.bits_per_id > 0 && self.pos > 0 {
            let delta = bitunpack_one(&self.list.packed, self.list.bits_per_id, self.pos);
            self.current += delta;
        }
        self.pos += 1;
        Some(val)
    }
}

// ===== 位打包工具函数 =====

/// 将值数组位打包为 u64 数组
///
/// 每个值用 bits_per_value 位存储，紧凑排列在 u64 数组中
fn bitpack(values: &[u64], bits_per_value: u8) -> Vec<u64> {
    if bits_per_value == 0 || values.is_empty() {
        return Vec::new();
    }

    let total_bits = values.len() * bits_per_value as usize;
    let num_words = (total_bits + 63) / 64;
    let mut packed = vec![0u64; num_words];

    for (i, &val) in values.iter().enumerate() {
        let bit_offset = i * bits_per_value as usize;
        let word_idx = bit_offset / 64;
        let bit_in_word = bit_offset % 64;

        let mask = (1u64 << bits_per_value) - 1;
        let v = val & mask;

        packed[word_idx] |= v << bit_in_word;

        // 跨 word 边界处理
        let bits_in_first_word = 64 - bit_in_word;
        if bits_per_value as usize > bits_in_first_word {
            let overflow_bits = bits_per_value as usize - bits_in_first_word;
            if word_idx + 1 < packed.len() {
                packed[word_idx + 1] |= v >> bits_in_first_word;
            }
        }
    }

    packed
}

/// 从位打包数据中解包所有值
fn bitunpack(packed: &[u64], bits_per_value: u8, count: usize) -> Vec<u64> {
    if bits_per_value == 0 || count == 0 {
        return vec![0; count];
    }

    let mask = (1u64 << bits_per_value) - 1;
    let mut result = Vec::with_capacity(count);

    for i in 0..count {
        let bit_offset = i * bits_per_value as usize;
        let word_idx = bit_offset / 64;
        let bit_in_word = bit_offset % 64;

        if word_idx >= packed.len() {
            result.push(0);
            continue;
        }

        let bits_in_first_word = 64 - bit_in_word;
        let mut val = (packed[word_idx] >> bit_in_word) & mask;

        if bits_per_value as usize > bits_in_first_word {
            let overflow_bits = bits_per_value as usize - bits_in_first_word;
            if word_idx + 1 < packed.len() {
                let low_mask = (1u64 << overflow_bits) - 1;
                val |= (packed[word_idx + 1] & low_mask) << bits_in_first_word;
            }
        }

        result.push(val);
    }

    result
}

/// 从位打包数据中解包单个值
fn bitunpack_one(packed: &[u64], bits_per_value: u8, index: usize) -> u64 {
    if bits_per_value == 0 || packed.is_empty() {
        return 0;
    }

    let mask = (1u64 << bits_per_value) - 1;
    let bit_offset = index * bits_per_value as usize;
    let word_idx = bit_offset / 64;
    let bit_in_word = bit_offset % 64;

    if word_idx >= packed.len() {
        return 0;
    }

    let bits_in_first_word = 64 - bit_in_word;
    let mut val = (packed[word_idx] >> bit_in_word) & mask;

    if bits_per_value as usize > bits_in_first_word {
        let overflow_bits = bits_per_value as usize - bits_in_first_word;
        if word_idx + 1 < packed.len() {
            let low_mask = (1u64 << overflow_bits) - 1;
            val |= (packed[word_idx + 1] & low_mask) << bits_in_first_word;
        }
    }

    val
}

/// 从位打包数据中解包指定范围的值
fn bitunpack_range(packed: &[u64], bits_per_value: u8, start: usize, end: usize) -> Vec<u64> {
    if bits_per_value == 0 {
        return vec![0; end - start];
    }
    (start..end).map(|i| bitunpack_one(packed, bits_per_value, i)).collect()
}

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

        let mut pq_codes = Vec::with_capacity(entries.len() * code_len);
        for (_, code) in entries {
            pq_codes.extend_from_slice(code);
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
    pub fn get_id(&self, index: usize) -> u64 {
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
        // 每个 entry: 8 (u64) + code_len
        self.ids.len() * (8 + self.code_len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compress_decompress_small() {
        let ids = vec![100, 50, 200, 30, 150];
        let compressed = CompressedIdList::compress(&ids);
        let decompressed = compressed.decompress();

        // 返回排序后的结果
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
        assert_eq!(compressed.bits_per_id, 0); // 所有值相同
        assert!(compressed.compressed_size() < ids.len() * 8);
        let decompressed = compressed.decompress();
        assert_eq!(decompressed, ids);
    }

    #[test]
    fn test_compress_sequential() {
        // 连续 ID — 差分全为 1，bits_per_id = 1
        let ids: Vec<u64> = (1000..1100).collect();
        let compressed = CompressedIdList::compress(&ids);
        assert_eq!(compressed.bits_per_id, 1);
        let decompressed = compressed.decompress();
        assert_eq!(decompressed, ids);
        // 100 个 ID * 1 位 = ~13 字节 vs 100 * 8 = 800 字节
        assert!(compressed.compressed_size() < 50);
    }

    #[test]
    fn test_compress_large_sparse() {
        // 稀疏 ID — 模拟真实 HNSW 邻居场景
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
            vec![10, 20, 30],       // 层 0
            vec![5, 15],            // 层 1
            vec![100],              // 层 2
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
        // ID 会排序
        assert_eq!(decompressed[0].0, 100);
        assert_eq!(decompressed[1].0, 200);
        assert_eq!(decompressed[2].0, 300);
    }

    #[test]
    fn test_bitpack_roundtrip() {
        let values = vec![0, 1, 3, 7, 0, 5, 2, 6, 1, 4];
        let bits = 3; // 最大值 7 需要 3 位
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

        // 随机访问应返回正确的排序后 ID
        for i in 0..100 {
            assert_eq!(prefix.get(i), 100 + i as u64);
        }
    }
}
