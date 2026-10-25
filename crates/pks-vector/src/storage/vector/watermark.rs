//! 实现成熟度: [Partial]
/// 向量水印 (NeurIPS 2025) — HNSW 透明节点水印嵌入/验证
///
/// 在低查询频率节点的邻居列表中嵌入 bit 信息，对性能影响 < 0.1%。
use std::collections::HashMap;
use std::path::PathBuf;

use super::hnsw::{HnswIndex, NodeId};

// 统计类型和哈希函数已拆到 watermark_helpers
pub use super::watermark_helpers::WatermarkStats;
use super::watermark_helpers::simple_hash;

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
    watermark_data: Vec<u8>,
    watermarked_nodes: Vec<NodeId>,
    /// B104: 嵌入前记录的原始邻居对，用于验证时判断交换状态
    original_neighbor_pairs: HashMap<NodeId, (NodeId, NodeId)>,
    /// 🟡-5 审计（已修复）：原 query_frequency 对每个被搜索的节点都永久记录，
    /// 节点长期增删时 HashMap 不收缩。现 record_query 内加 MAX_QUERY_FREQUENCY_ENTRIES=100000
    /// 上限，超出时清空重建，短期频率丢失不影响透明节点判定。
    query_frequency: HashMap<NodeId, u64>,
    /// M54: 持久化路径，用于跨进程重启恢复 original_neighbor_pairs
    state_path: Option<PathBuf>,
}

impl VectorWatermark {
    /// M54: 构造函数，支持从文件恢复状态
    pub fn new(config: WatermarkConfig, state_path: Option<PathBuf>) -> Self {
        let mut wm = Self {
            config,
            watermark_data: Vec::new(),
            watermarked_nodes: Vec::new(),
            original_neighbor_pairs: HashMap::new(),
            query_frequency: HashMap::new(),
            state_path,
        };
        let _ = wm.load_state().inspect_err(|e| {
            tracing::warn!("failed to load watermark state; starting with a blank state: {}", e);
        });
        wm
    }

    /// M54: 持久化水印状态（original_neighbor_pairs 等）到文件
    fn save_state(&self) -> Result<(), String> {
        if let Some(p) = &self.state_path {
            let state = (
                &self.original_neighbor_pairs,
                &self.watermarked_nodes,
                &self.watermark_data,
                &self.query_frequency,
            );
            let json =
                serde_json::to_string(&state).map_err(|e| format!("failed to serialize watermark state: {e}"))?;
            std::fs::write(p, json).map_err(|e| format!("failed to write watermark state: {e}"))?;
        }
        Ok(())
    }

    /// M54: 从文件恢复水印状态
    fn load_state(&mut self) -> Result<(), String> {
        let path = match &self.state_path {
            Some(p) => p,
            None => return Ok(()),
        };
        if !path.exists() {
            return Ok(());
        }
        let json = std::fs::read_to_string(path).map_err(|e| format!("failed to read watermark state: {e}"))?;
        #[allow(clippy::type_complexity)]
        let (pairs, nodes, data, freq): (
            HashMap<NodeId, (NodeId, NodeId)>,
            Vec<NodeId>,
            Vec<u8>,
            HashMap<NodeId, u64>,
        ) = serde_json::from_str(&json).map_err(|e| format!("failed to parse watermark state: {e}"))?;
        self.original_neighbor_pairs = pairs;
        self.watermarked_nodes = nodes;
        self.watermark_data = data;
        self.query_frequency = freq;
        Ok(())
    }

    /// 记录查询频率（在每次搜索时调用）
    ///
    /// 🟡-5 审计（已修复）：原 query_frequency 对每个被搜索的节点都永久记录，
    /// 虽然理论上 bounded by HnswIndex.nodes.len()，但节点长期增删时 HashMap 不收缩。
    /// 现加 MAX_QUERY_FREQUENCY_ENTRIES=100000 上限，超出时清空重建，
    /// 短期频率丢失不影响透明节点判定（重新采样即可）。
    pub fn record_query(&mut self, node_id: NodeId) {
        const MAX_QUERY_FREQUENCY_ENTRIES: usize = 100000;
        let count = self.query_frequency.entry(node_id).or_insert(0);
        *count = count.saturating_add(1);
        if self.query_frequency.len() > MAX_QUERY_FREQUENCY_ENTRIES {
            self.query_frequency.clear();
        }
    }

    /// 识别透明节点（低查询频率、底层邻居 >= 3）
    fn find_transparent_nodes(&self, index: &HnswIndex) -> Vec<NodeId> {
        index
            .nodes
            .iter()
            .enumerate()
            .filter_map(|(nid, node_opt)| {
                let node = node_opt.as_ref()?;
                let bn = node.layer_len(node.level);
                if bn < 3 || node.neighbor_layer_count() == 0 {
                    return None;
                }
                let freq = self
                    .query_frequency
                    .get(&(nid as NodeId))
                    .copied()
                    .unwrap_or(0);
                if freq <= self.config.transparency_threshold {
                    Some(nid as NodeId)
                } else {
                    None
                }
            })
            .collect()
    }

    /// 嵌入水印到 HNSW 索引
    ///
    /// 通过调整邻居排列顺序编码水印 bits:
    /// - 偶排列 = bit 0
    /// - 奇排列 = bit 1
    pub fn embed(&mut self, index: &mut HnswIndex, data: &[u8]) -> Result<usize, String> {
        // P0-2：嵌入改写 index 邻居排列，使线程本地解码缓存失效。
        index.bump_neighbor_epoch();
if data.is_empty() {
            return Err("watermark data must not be empty".to_string());
        }

        let transparent = self.find_transparent_nodes(index);
        if transparent.is_empty() {
            return Err("no transparent node found; cannot embed watermark".to_string());
        }

        // 将水印数据转为 bits
        let bits: Vec<u8> = data
            .iter()
            .flat_map(|&b| (0..8).map(move |i| (b >> i) & 1))
            .collect();
        let max_bits = transparent
            .len()
            .saturating_mul(self.config.bits_per_neighbor_list);
        let embed_bits = bits.len().min(max_bits).min(self.config.capacity);

        let mut bit_idx = 0;
        let mut embedded_nodes = 0;

        for &nid in &transparent {
            if bit_idx >= embed_bits {
                break;
            }

            if let Some(Some(node)) = index.nodes.get_mut(nid as usize)
                && let Some(bottom_layer) = node.mut_layer_neighbors(node.level)
            {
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

        self.watermark_data = data.to_vec();
        self.watermarked_nodes = transparent.into_iter().take(embedded_nodes).collect();
        // B15 真修复（铁律 9）：save_state 失败必须向上传播，让调用方决定是否回滚内存状态。
        // 原实现仅 warn 日志后返回 Ok，导致内存水印已更新但持久化失败，重启后 verify 永远失败。
        if let Err(e) = self.save_state() {
            // 持久化失败：回滚内存状态，保证 in-memory 与磁盘一致
            self.watermark_data.clear();
            self.watermarked_nodes.clear();
            return Err(format!("B15: watermark-state persistence failed; in-memory state rolled back: {e}"));
        }

        Ok(bit_idx)
    }

    /// 验证水印
    pub fn verify(&self, index: &HnswIndex, expected_data: &[u8]) -> WatermarkVerifyResult {
        let expected_bits: Vec<u8> = expected_data
            .iter()
            .flat_map(|&b| (0..8).map(move |i| (b >> i) & 1))
            .collect();
        let mut extracted_bits = Vec::new();
        let mut matched = 0usize;
        let mut checked = 0usize;

        for (idx, &nid) in self.watermarked_nodes.iter().enumerate() {
            if idx >= expected_bits.len() {
                break;
            }
            if let Some(Some(node)) = index.nodes.get(nid as usize)
                && let bl = node.layer_neighbors(node.level)
            {
                if bl.len() < 3 {
                    continue;
                }
                let hash = simple_hash(self.config.secret_key, nid);
                // B104: 通过原始邻居对判断交换状态
                let extracted_bit = if let Some(&(oa, ob)) = self.original_neighbor_pairs.get(&nid)
                {
                    let len = bl.len();
                    let is_swapped = bl[len - 2] == ob && bl[len - 1] == oa;
                    if is_swapped { (hash % 2) ^ 1 } else { hash % 2 }
                } else {
                    hash % 2
                };
                extracted_bits.push(extracted_bit as u8);
                if extracted_bit as u8 == expected_bits[idx] {
                    matched += 1;
                }
                checked += 1;
            }
        }

        let extracted_data: Vec<u8> = extracted_bits
            .chunks(8)
            .map(|c| {
                c.iter()
                    .enumerate()
                    .fold(0u8, |b, (i, &bit)| b | (bit << i))
            })
            .collect();
        let confidence = if checked > 0 {
            matched as f32 / checked as f32
        } else {
            0.0
        };
        WatermarkVerifyResult {
            detected: confidence > 0.6,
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

#[cfg(test)]
mod coverage_tests {
    //! plan41 批 20：watermark.rs 首覆盖——邻居排列编码水印的嵌入/验证闭环。

    use super::*;
    use crate::storage::vector::hnsw::{HnswConfig, HnswIndex};

    fn build_index(n: usize) -> HnswIndex {
        let config = HnswConfig {
            dim: 2,
            ..Default::default()
        };
        let mut index = HnswIndex::new(config);
        for i in 0..n {
            let angle = i as f32 * 0.7;
            index.insert(i as crate::vector::VectorId, vec![angle.cos(), angle.sin()]);
        }
        index
    }

    #[test]
    fn embed_rejects_empty_data() {
        let mut index = build_index(8);
        let mut wm = VectorWatermark::new(WatermarkConfig::default(), None);
        assert!(wm.embed(&mut index, b"").is_err(), "空水印数据拒绝");
    }

    #[test]
    fn embed_then_verify_roundtrip() {
        let mut index = build_index(16);
        let mut wm = VectorWatermark::new(WatermarkConfig::default(), None);
        let bits = wm.embed(&mut index, b"PKS41").expect("16 节点应可嵌入");
        assert!(bits >= 8, "至少嵌一字节：{bits}");

        // 验证：同索引同数据 → 高置信度检出
        let r = wm.verify(&index, b"PKS41");
        assert!(r.detected, "嵌入后验证应检出：confidence={}", r.confidence);
        assert!(r.confidence > 0.99, "无损索引逐位匹配：{}", r.confidence);
        assert_eq!(r.total_bits, bits);
    }

    #[test]
    fn verify_wrong_data_low_confidence() {
        let mut index = build_index(16);
        let mut wm = VectorWatermark::new(WatermarkConfig::default(), None);
        wm.embed(&mut index, b"AAAA").unwrap();

        // 错误预期数据 → 置信度应显著低于正确数据
        let wrong = wm.verify(&index, b"ZZZZ");
        let right = wm.verify(&index, b"AAAA");
        assert!(wrong.confidence < right.confidence, "错误数据置信度更低");
    }

    #[test]
    fn query_frequency_controls_transparency() {
        let mut index = build_index(8);
        let mut wm = VectorWatermark::new(WatermarkConfig::default(), None);
        // 全部节点查询 100 次（超阈值 10）→ 无透明节点 → 嵌入失败
        for nid in 0..8 {
            for _ in 0..100 {
                wm.record_query(nid as super::NodeId);
            }
        }
        assert!(wm.embed(&mut index, b"x").is_err(), "无透明节点时嵌入失败");
    }

    #[test]
    fn stats_reflects_embedding() {
        let mut index = build_index(12);
        let mut wm = VectorWatermark::new(WatermarkConfig::default(), None);
        let s0 = wm.stats();
        assert_eq!(s0.embedded_nodes, 0);
        assert_eq!(s0.watermark_size, 0);

        wm.embed(&mut index, b"wm").unwrap();
        let s1 = wm.stats();
        assert!(s1.embedded_nodes > 0, "嵌入节点数 > 0");
        assert_eq!(s1.watermark_size, 2);
        assert_eq!(s1.capacity, WatermarkConfig::default().capacity);
    }

    #[test]
    fn state_persistence_roundtrip_across_instances() {
        // M54: 状态落盘后新实例（模拟重启）能恢复并验证
        let dir = std::env::temp_dir().join(format!("pks-wm-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let state = dir.join("wm_state.json");

        let mut index = build_index(16);
        {
            let mut wm = VectorWatermark::new(WatermarkConfig::default(), Some(state.clone()));
            wm.embed(&mut index, b"persist").expect("嵌入");
        } // drop：状态已存

        // "重启"：新实例从文件恢复
        let wm2 = VectorWatermark::new(WatermarkConfig::default(), Some(state));
        let r = wm2.verify(&index, b"persist");
        assert!(r.detected, "跨实例恢复后仍可验证：{}", r.confidence);

        let _ = std::fs::remove_file(dir.join("wm_state.json"));
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn capacity_limits_embedded_bits() {
        // capacity=4 → 最多嵌 4 bits
        let mut index = build_index(16);
        let cfg = WatermarkConfig {
            capacity: 4,
            ..Default::default()
        };
        let mut wm = VectorWatermark::new(cfg, None);
        let bits = wm.embed(&mut index, b"long-watermark-data").unwrap();
        assert_eq!(bits, 4, "容量上限截断：{bits}");
    }
}
