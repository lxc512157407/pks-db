// Vamana 图辅助方法 — 距离计算、medoid 选择
//
// 从 graph.rs 提取的内部辅助方法，控制文件长度（铁律 2）。

use super::super::helpers::OrderedFloat;
use super::graph::VamanaGraph;
use std::collections::BinaryHeap;

impl VamanaGraph {
    /// PQ 编码距离计算（内部使用）
    ///
    /// 根据度量类型（L2/InnerProduct/Cosine）查表计算两个 PQ 编码的距离。
    /// 审计21 🔴-1: 原代码仅 metric_code==2(IP) 走点积，Cosine(0) 误落 L2 平方差。
    /// 修：非 L2（Cosine+IP）走点积；仅 L2(1) 走平方差。归一化后 Cosine≡IP。
    pub(crate) fn pq_distance(&self, code_a: &[u8], code_b: &[u8]) -> f32 {
        let num_subspaces = self.pq_codec.config.num_subspaces;
        let sub_dim = self.pq_codec.config.sub_dim();
        if self.config.metric_code != 1 {
            let mut total_dot = 0.0f32;
            for s in 0..num_subspaces {
                let ca = code_a[s] as usize;
                let cb = code_b[s] as usize;
                if ca < self.pq_codec.codebooks[s].len() && cb < self.pq_codec.codebooks[s].len() {
                    let a = &self.pq_codec.codebooks[s][ca];
                    let b = &self.pq_codec.codebooks[s][cb];
                    for i in 0..sub_dim {
                        total_dot += a[i] * b[i];
                    }
                }
            }
            return -total_dot;
        }
        let mut total = 0.0f32;
        for s in 0..num_subspaces {
            let ca = code_a[s] as usize;
            let cb = code_b[s] as usize;
            if ca < self.pq_codec.codebooks[s].len() && cb < self.pq_codec.codebooks[s].len() {
                let a = &self.pq_codec.codebooks[s][ca];
                let b = &self.pq_codec.codebooks[s][cb];
                for i in 0..sub_dim {
                    let diff = a[i] - b[i];
                    total += diff * diff;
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
                if i != j {
                    total += self.pq_distance(&self.nodes[i].pq_code, &self.nodes[j].pq_code);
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
