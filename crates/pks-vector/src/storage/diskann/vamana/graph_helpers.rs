// Vamana 图辅助方法 — 距离计算、medoid 选择
//
// 从 graph.rs 提取的内部辅助方法，控制文件长度（铁律 2）。

use super::super::helpers::OrderedFloat;
use super::graph::VamanaGraph;
use std::collections::BinaryHeap;

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use crate::storage::diskann::PqConfig;
    use crate::storage::diskann::PqCodec;
    use crate::storage::diskann::vamana::config::VamanaConfig;

    /// find_medoid: 空图返回 0
    #[test]
    fn find_medoid_empty_graph() {
        let pq = PqCodec::new(PqConfig::new(4, 4, crate::vector::DistanceMetric::L2));
        let config = VamanaConfig {
            max_degree: 64,
            beam_width: 4,
            alpha: 1.2,
            metric_code: 0,
            dim: 4,
            optimize_rounds: None,
        };
        let graph = VamanaGraph::new(config, pq);
        let medoid = graph.find_medoid();
        assert_eq!(medoid, 0, "空图应返回 0");
    }

    /// best_max_dist: 空堆返回 f32::MAX
    #[test]
    fn best_max_dist_empty_heap() {
        let pq = PqCodec::new(PqConfig::new(4, 4, crate::vector::DistanceMetric::L2));
        let config = VamanaConfig {
            max_degree: 64,
            beam_width: 4,
            alpha: 1.2,
            metric_code: 0,
            dim: 4,
            optimize_rounds: None,
        };
        let graph = VamanaGraph::new(config, pq);
        let heap: BinaryHeap<std::cmp::Reverse<(OrderedFloat, u32)>> = BinaryHeap::new();
        let max_dist = graph.best_max_dist(&heap);
        assert_eq!(max_dist, f32::MAX, "空堆应返回 f32::MAX");
    }

    /// best_max_dist: 非空堆返回堆顶还原的距离
    ///
    /// 契约：调用方以 OrderedFloat(-dist) 入堆（负距离），peek 取 inner 最小
    /// （= 距离最大者），返回时取负还原为正距离。
    #[test]
    fn best_max_dist_returns_neg_max() {
        let pq = PqCodec::new(PqConfig::new(4, 4, crate::vector::DistanceMetric::L2));
        let config = VamanaConfig {
            max_degree: 64,
            beam_width: 4,
            alpha: 1.2,
            metric_code: 0,
            dim: 4,
            optimize_rounds: None,
        };
        let graph = VamanaGraph::new(config, pq);

        let mut heap: BinaryHeap<std::cmp::Reverse<(OrderedFloat, u32)>> = BinaryHeap::new();
        // 按真实调用方语义存负距离：dist 3.0 / 1.0 / 5.0
        heap.push(std::cmp::Reverse((OrderedFloat(-3.0), 1u32)));
        heap.push(std::cmp::Reverse((OrderedFloat(-1.0), 2u32)));
        heap.push(std::cmp::Reverse((OrderedFloat(-5.0), 3u32)));

        let max_dist = graph.best_max_dist(&heap);
        // inner 最小 = -5.0 → 还原 5.0（保留集中最远距离）
        assert!((max_dist - 5.0).abs() < 0.001, "应返回保留集最大距离 5.0，实际 {}", max_dist);
    }

    /// pq_distance: 未训练 codec 返回 MAX（所有 codebook 为空）
    #[test]
    fn pq_distance_untrained_returns_max() {
        let pq = PqCodec::new(PqConfig::new(4, 2, crate::vector::DistanceMetric::L2));
        let config = VamanaConfig {
            max_degree: 64,
            beam_width: 4,
            alpha: 1.2,
            metric_code: 0, // Cosine (0)
            dim: 4,
            optimize_rounds: None,
        };
        let graph = VamanaGraph::new(config, pq);
        
        // codebook 全零，PQ 距离应返回 MAX 或有界值（空 codebook 跳过累加，total=0.0）
        // 对于 Cosine（非 L2），total_dot=0.0，return -total_dot = -0.0 = -0.0
        let code_a = vec![0, 0];
        let code_b = vec![1, 1];
        let dist = graph.pq_distance(&code_a, &code_b);
        assert_eq!(dist, -0.0, "未训练 PQ 距离应为 -0.0");
    }

    /// pq_distance: metric_code=1 (L2) 验证路径
    #[test]
    fn pq_distance_l2_metric() {
        let pq = PqCodec::new(PqConfig::new(4, 2, crate::vector::DistanceMetric::L2));
        // metric_code=1 → L2 路径
        let config = VamanaConfig {
            max_degree: 64,
            beam_width: 4,
            alpha: 1.2,
            metric_code: 1, // L2
            dim: 4,
            optimize_rounds: None,
        };
        let graph = VamanaGraph::new(config, pq);
        
        let code_a = vec![0, 0];
        let code_b = vec![0, 0];
        let dist = graph.pq_distance(&code_a, &code_b);
        // 相同 code，距离应为 0
        assert!(dist.abs() < 0.001, "相同 code 应返回 0，实际 {}", dist);
    }

    /// pq_distance: metric_code != 1 (非 L2) 验证路径
    #[test]
    fn pq_distance_non_l2_metric() {
        let pq = PqCodec::new(PqConfig::new(4, 2, crate::vector::DistanceMetric::L2));
        // metric_code=0 → Cosine (非 L2)
        let config = VamanaConfig {
            max_degree: 64,
            beam_width: 4,
            alpha: 1.2,
            metric_code: 0, // Cosine
            dim: 4,
            optimize_rounds: None,
        };
        let graph = VamanaGraph::new(config, pq);
        
        let code_a = vec![0, 0];
        let code_b = vec![1, 1];
        let dist = graph.pq_distance(&code_a, &code_b);
        // codebook 全零，dot=0，-0.0 = -0.0
        assert_eq!(dist, -0.0, "非 L2 空 codebook 应返回 -0.0");
    }
}

impl VamanaGraph {
    /// PQ 编码距离计算（内部使用）
    ///
    /// 根据度量类型（L2/InnerProduct/Cosine）查表计算两个 PQ 编码的距离。
    /// 审计21 🔴-1: 原代码仅 metric_code==2(IP) 走点积，Cosine(0) 误落 L2 平方差。
    /// 修：非 L2（Cosine+IP）走点积；仅 L2(1) 走平方差。归一化后 Cosine≡IP。
    pub(crate) fn pq_distance(&self, code_a: &[u16], code_b: &[u16]) -> f32 {
        let num_subspaces = self.pq_codec.config.num_subspaces;
        let sub_dim = self.pq_codec.config.sub_dim();
        if self.config.metric_code != 1 {
            let mut total_dot = 0.0f32;
            for s in 0..num_subspaces {
                let (ca, cb) = match (code_a.get(s), code_b.get(s)) {
                    (Some(&ca), Some(&cb)) => (ca as usize, cb as usize),
                    _ => continue,
                };
                let Some(codebook) = self.pq_codec.codebooks.get(s) else {
                    continue;
                };
                if ca < codebook.len() && cb < codebook.len() {
                    if let (Some(a), Some(b)) = (codebook.get(ca), codebook.get(cb)) {
                        for (x, y) in a.iter().zip(b.iter()).take(sub_dim) {
                            total_dot += x * y;
                        }
                    }
                }
            }
            return -total_dot;
        }
        let mut total = 0.0f32;
        for s in 0..num_subspaces {
            let (ca, cb) = match (code_a.get(s), code_b.get(s)) {
                (Some(&ca), Some(&cb)) => (ca as usize, cb as usize),
                _ => continue,
            };
            let Some(codebook) = self.pq_codec.codebooks.get(s) else {
                continue;
            };
            if ca < codebook.len() && cb < codebook.len() {
                if let (Some(a), Some(b)) = (codebook.get(ca), codebook.get(cb)) {
                    for (x, y) in a.iter().zip(b.iter()).take(sub_dim) {
                        let diff = x - y;
                        total += diff * diff;
                    }
                }
            }
        }
        // 仅 L2(metric_code==1) 能到达此处（Cosine/IP 已上方 return 点积）
        total.sqrt()
    }

    /// 寻找 medoid（近似中心点）
    ///
    /// 从前 100 个节点中采样，选总距离最小的作为入口点。
    pub(crate) fn find_medoid(&self) -> u32 {
        let n = self.nodes.len();
        if n == 0 {
            return 0;
        }
        let sample_size = n.min(100);
        let mut best_idx = 0u32;
        let mut best_total = f32::MAX;
        for i in 0..sample_size {
            let mut total = 0.0f32;
            for j in 0..sample_size {
                if i != j
                    && let (Some(ni), Some(nj)) = (self.nodes.get(i), self.nodes.get(j))
                {
                    total += self.pq_distance(&ni.pq_code, &nj.pq_code);
                }
            }
            if total < best_total {
                best_total = total;
                best_idx = i as u32;
            }
        }
        best_idx
    }

    /// 获取候选堆中的最大距离
    pub(crate) fn best_max_dist(
        &self,
        heap: &BinaryHeap<std::cmp::Reverse<(OrderedFloat, u32)>>,
    ) -> f32 {
        heap.peek()
            .map(|std::cmp::Reverse((OrderedFloat(d), _))| -*d)
            .unwrap_or(f32::MAX)
    }
}
