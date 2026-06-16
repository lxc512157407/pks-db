/// 向量水印 (Vector Watermarking — NeurIPS 2025)
///
/// 在 HNSW 图中嵌入不可见水印，用于:
/// - 向量数据集版权保护
/// - 所有权验证
/// - 侵权检测
///
/// 核心思想:
/// 1. 识别 HNSW 中的"透明节点"（低查询频率的节点）
/// 2. 在透明节点的邻居列表中嵌入水印信息
/// 3. 对查询性能影响 < 0.1%（只修改低频访问的节点）
///
/// 水印嵌入方式:
/// - 调整邻居排列顺序编码 bit 信息
/// - 利用邻居排序的冗余性（排序不影响搜索正确性）
use std::collections::HashMap;

use super::hnsw::{HnswIndex, NodeId};

/// 水印配置
#[derive(Debug, Clone)]
pub struct WatermarkConfig {
    /// 水印密钥（用于确定透明节点和水印位置）
    pub secret_key: u64,
    /// 水印容量（bits）
    pub capacity: usize,
    /// 查询频率阈值：低于此值的节点被视为"透明"
    pub transparency_threshold: u64,
    /// 每个邻居列表可嵌入的 bits 数
    pub bits_per_neighbor_list: usize,
}

impl Default for WatermarkConfig {
    fn default() -> Self {
        Self {
            secret_key: 0xDEADBEEF,
            capacity: 128,
            transparency_threshold: 10,
            bits_per_neighbor_list: 2,
        }
    }
}

/// 水印验证结果
#[derive(Debug, Clone)]
pub struct WatermarkVerifyResult {
    /// 是否检测到水印
    pub detected: bool,
    /// 提取的水印数据
    pub extracted_data: Vec<u8>,
    /// 匹配的水印 bits 数
    pub matched_bits: usize,
    /// 总 bits 数
    pub total_bits: usize,
    /// 置信度 (0.0~1.0)
    pub confidence: f32,
}

/// 向量水印管理器
pub struct VectorWatermark {
    config: WatermarkConfig,
    /// 水印数据
    watermark_data: Vec<u8>,
    /// 已嵌入水印的节点 ID
    watermarked_nodes: Vec<NodeId>,
    /// B104: 嵌入前记录的原始邻居对，用于验证时判断交换状态
    original_neighbor_pairs: HashMap<NodeId, (NodeId, NodeId)>,
    /// 查询频率统计（用于识别透明节点）
    query_frequency: HashMap<NodeId, u64>,
}

impl VectorWatermark {
    pub fn new(config: WatermarkConfig) -> Self {
        Self {
            config,
            watermark_data: Vec::new(),
            watermarked_nodes: Vec::new(),
            original_neighbor_pairs: HashMap::new(),
            query_frequency: HashMap::new(),
        }
    }

    /// 记录查询频率（在每次搜索时调用）
    pub fn record_query(&mut self, node_id: NodeId) {
        *self.query_frequency.entry(node_id).or_insert(0) += 1;
    }

    /// 识别透明节点（低查询频率的节点）
    ///
    /// NeurIPS 2025 核心发现: HNSW 中大量节点几乎不被查询到
    fn find_transparent_nodes(&self, index: &HnswIndex) -> Vec<NodeId> {
        let mut transparent = Vec::new();
        for (nid, node_opt) in index.nodes.iter().enumerate() {
            if let Some(node) = node_opt {
                if node.neighbors.is_empty() {
                    continue;
                }
                // 底层邻居数 >= 3 才有嵌入空间
                let bottom_neighbors = node.neighbors.last().map(|n| n.len()).unwrap_or(0);
                if bottom_neighbors < 3 {
                    continue;
                }
                let freq = self
                    .query_frequency
                    .get(&(nid as NodeId))
                    .copied()
                    .unwrap_or(0);
                if freq <= self.config.transparency_threshold {
                    transparent.push(nid as NodeId);
                }
            }
        }
        transparent
    }

    /// 嵌入水印到 HNSW 索引
    ///
    /// 通过调整邻居排列顺序编码水印 bits:
    /// - 偶排列 = bit 0
    /// - 奇排列 = bit 1
    pub fn embed(&mut self, index: &mut HnswIndex, data: &[u8]) -> Result<usize, String> {
        if data.is_empty() {
            return Err("水印数据不能为空".to_string());
        }

        let transparent = self.find_transparent_nodes(index);
        if transparent.is_empty() {
            return Err("没有找到透明节点，无法嵌入水印".to_string());
        }

        // 将水印数据转为 bits
        let bits: Vec<u8> = data
            .iter()
            .flat_map(|&b| (0..8).map(move |i| (b >> i) & 1))
            .collect();
        let max_bits = transparent.len() * self.config.bits_per_neighbor_list;
        let embed_bits = bits.len().min(max_bits).min(self.config.capacity);

        let mut bit_idx = 0;
        let mut embedded_nodes = 0;

        for &nid in &transparent {
            if bit_idx >= embed_bits {
                break;
            }

            if let Some(Some(node)) = index.nodes.get_mut(nid as usize) {
                if let Some(bottom_layer) = node.neighbors.last_mut() {
                    if bottom_layer.len() < 3 {
                        continue;
                    }

                    // 利用伪随机排列确定基准排序
                    let hash = simple_hash(self.config.secret_key, nid);
                    let bit = bits[bit_idx];

                    // B104: 记录嵌入前的原始邻居对（交换前）
                    let len = bottom_layer.len();
                    self.original_neighbor_pairs
                        .insert(nid, (bottom_layer[len - 2], bottom_layer[len - 1]));

                    // 编码方式: 如果 hash % 2 != bit，则交换最后两个邻居
                    // 这改变了排列的奇偶性，编码了 1 bit
                    if (hash % 2) as u8 != bit {
                        bottom_layer.swap(len - 1, len - 2);
                    }

                    bit_idx += 1;
                    embedded_nodes += 1;
                }
            }
        }

        self.watermark_data = data.to_vec();
        self.watermarked_nodes = transparent.into_iter().take(embedded_nodes).collect();

        Ok(bit_idx)
    }

    /// 验证水印
    pub fn verify(&self, index: &HnswIndex, expected_data: &[u8]) -> WatermarkVerifyResult {
        let expected_bits: Vec<u8> = expected_data
            .iter()
            .flat_map(|&b| (0..8).map(move |i| (b >> i) & 1))
            .collect();

        let mut extracted_bits = Vec::new();
        let mut matched = 0;
        let mut checked = 0;

        for (idx, &nid) in self.watermarked_nodes.iter().enumerate() {
            if idx >= expected_bits.len() {
                break;
            }

            if let Some(Some(node)) = index.nodes.get(nid as usize) {
                if let Some(bottom_layer) = node.neighbors.last() {
                    if bottom_layer.len() < 3 {
                        continue;
                    }

                    let hash = simple_hash(self.config.secret_key, nid);
                    // B104: 通过嵌入时记录的原始邻居对判断交换状态
                    // 原实现用 bottom_layer[last] > bottom_layer[last-2] 判断，
                    // 但邻居 ID 大小关系与是否交换无关，导致验证失败。
                    let extracted_bit = if let Some(&(orig_a, orig_b)) =
                        self.original_neighbor_pairs.get(&nid)
                    {
                        let len = bottom_layer.len();
                        let curr_a = bottom_layer[len - 2];
                        let curr_b = bottom_layer[len - 1];
                        let is_swapped = curr_a == orig_b && curr_b == orig_a;
                        if is_swapped {
                            (hash % 2) ^ 1
                        } else {
                            hash % 2
                        }
                    } else {
                        // 无原始记录，无法可靠提取
                        hash % 2
                    };

                    extracted_bits.push(extracted_bit as u8);

                    if extracted_bit as u8 == expected_bits[idx] {
                        matched += 1;
                    }
                    checked += 1;
                }
            }
        }

        // 将提取的 bits 转回 bytes
        let extracted_data: Vec<u8> = extracted_bits
            .chunks(8)
            .map(|chunk| {
                let mut byte = 0u8;
                for (i, &bit) in chunk.iter().enumerate() {
                    byte |= bit << i;
                }
                byte
            })
            .collect();

        let confidence = if checked > 0 {
            matched as f32 / checked as f32
        } else {
            0.0
        };
        let detected = confidence > 0.6;

        WatermarkVerifyResult {
            detected,
            extracted_data,
            matched_bits: matched,
            total_bits: checked,
            confidence,
        }
    }

    /// 水印统计
    pub fn stats(&self) -> WatermarkStats {
        WatermarkStats {
            embedded_nodes: self.watermarked_nodes.len(),
            watermark_size: self.watermark_data.len(),
            capacity: self.config.capacity,
            transparent_count: self
                .query_frequency
                .values()
                .filter(|&&f| f <= self.config.transparency_threshold)
                .count(),
        }
    }
}

/// 水印统计
#[derive(Debug, Clone)]
pub struct WatermarkStats {
    pub embedded_nodes: usize,
    pub watermark_size: usize,
    pub capacity: usize,
    pub transparent_count: usize,
}

/// 简易哈希函数
fn simple_hash(key: u64, node_id: NodeId) -> u64 {
    let mut h = key;
    h = h.wrapping_mul(0x517cc1b727220a95);
    h ^= node_id as u64;
    h = h.wrapping_mul(0x517cc1b727220a95);
    h ^= h >> 32;
    h
}
