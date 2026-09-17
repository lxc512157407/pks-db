//! 实现成熟度: [Partial]
//!
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

use super::types::{DegreeQueryResult, EdgeEntry, EdgeQueryResult, HourglassConfig, NodeDegree};

/// 图流摘要（HourglassSketch 两阶段结构）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HourglassSketch {
    /// 配置
    config: HourglassConfig,
    /// Stage 1: 粗粒度 CM Sketch（所有边的权重估计）
    stage1: Vec<Vec<u64>>,
    /// Stage 2: 精确计数器（重量级边）
    stage2: Vec<Vec<Option<EdgeEntry>>>,
    /// 节点度数汇总（src → 总出度, dst → 总入度）
    degree_summary: HashMap<String, NodeDegree>,
    /// 已处理的边总数
    edge_count: u64,
}

impl HourglassSketch {
    /// 创建新的 HourglassSketch
    pub fn new(config: HourglassConfig) -> Self {
        let config = HourglassConfig {
            rows: config.rows.max(1),
            cols: config.cols.max(1),
            heavy_rows: config.heavy_rows.max(1),
            heavy_cols: config.heavy_cols.max(1),
            heavy_threshold: config.heavy_threshold,
        };
        let stage1 = vec![vec![0u64; config.cols]; config.rows];
        let stage2 = vec![vec![None; config.heavy_cols]; config.heavy_rows];
        HourglassSketch {
            config,
            stage1,
            stage2,
            degree_summary: HashMap::new(),
            edge_count: 0,
        }
    }

    /// 使用默认配置创建
    pub fn with_default() -> Self {
        Self::new(HourglassConfig::default())
    }

    /// 为 Stage 1 的第 r 行计算列索引
    fn stage1_col(&self, r: usize, edge_key: &str) -> usize {
        let seed = match r {
            0 => 0xcbf2_9ce4_8422_2325,
            1 => 0x9e37_79b9_7f4a_7c15,
            2 => 0xc6a4_a793_5bd1_e995,
            _ => (0x0100_0000_01b3_u64).wrapping_add(r as u64),
        };
        let mut hash = seed;
        for &byte in edge_key.as_bytes() {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        (hash % self.config.cols.max(1) as u64) as usize
    }

    /// 为 Stage 2 的第 r 行计算列索引
    fn stage2_col(&self, r: usize, edge_key: &str) -> usize {
        let seed = match r {
            0 => 0x9e37_79b9_7f4a_7c15,
            1 => 0xcbf2_9ce4_8422_2325,
            2 => 0xdead_beef_dead_beef,
            _ => 0xc6a4_a793_5bd1_e995_u64.wrapping_add(r as u64),
        };
        let mut hash = seed;
        for &byte in edge_key.as_bytes() {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        (hash % self.config.heavy_cols.max(1) as u64) as usize
    }

    /// 构造边 key
    fn edge_key(src: &str, dst: &str) -> String {
        format!("{}:{}:{}", src.len(), src, dst)
    }

    /// 插入边 (src, dst, weight)
    pub fn add_edge(&mut self, src: &str, dst: &str, weight: u64) {
        let key = Self::edge_key(src, dst);
        self.edge_count = self.edge_count.saturating_add(1);

        let current = self.query_edge_weight(src, dst);
        let new_weight = current.saturating_add(weight);

        // Stage 1: 更新所有行的计数器
        for r in 0..self.config.rows {
            if r >= self.stage1.len() {
                break;
            }
            let c = self.stage1_col(r, &key);
            if c < self.stage1[r].len() {
                self.stage1[r][c] = self.stage1[r][c].saturating_add(weight);
            }
        }

        // 检查是否达到重量级阈值
        if new_weight >= self.config.heavy_threshold {
            self.promote_to_stage2(&key, src, dst, new_weight);
        }

        // 更新度数汇总
        self.update_degree_summary(src, dst, weight);
    }

    /// 更新度数汇总
    fn update_degree_summary(&mut self, src: &str, dst: &str, weight: u64) {
        let src_degree = self.degree_summary.entry(src.to_string()).or_default();
        src_degree.out_degree = src_degree.out_degree.saturating_add(1);
        src_degree.total_weight = src_degree.total_weight.saturating_add(weight);

        let dst_degree = self.degree_summary.entry(dst.to_string()).or_default();
        dst_degree.in_degree = dst_degree.in_degree.saturating_add(1);
        dst_degree.total_weight = dst_degree.total_weight.saturating_add(weight);
    }

    /// 将重量级边提升到 Stage 2
    fn promote_to_stage2(&mut self, key: &str, src: &str, dst: &str, weight: u64) {
        let entry = EdgeEntry {
            src: src.to_string(),
            dst: dst.to_string(),
            weight,
        };

        for r in 0..self.config.heavy_rows {
            if r >= self.stage2.len() {
                break;
            }
            let c = self.stage2_col(r, key);
            if c >= self.stage2[r].len() {
                continue;
            }
            match &self.stage2[r][c] {
                None => {
                    self.stage2[r][c] = Some(entry.clone());
                    return;
                }
                Some(existing) if existing.src == src && existing.dst == dst => {
                    self.stage2[r][c] = Some(entry);
                    return;
                }
                Some(existing) if existing.weight < weight => {
                    self.stage2[r][c] = Some(entry);
                    return;
                }
                _ => continue,
            }
        }
    }

    /// 查询边权重（取 Stage 1 所有行的最小值）
    pub fn query_edge_weight(&self, src: &str, dst: &str) -> u64 {
        let key = Self::edge_key(src, dst);

        // 先查 Stage 2（精确）
        for r in 0..self.config.heavy_rows {
            if r >= self.stage2.len() {
                break;
            }
            let c = self.stage2_col(r, &key);
            if c < self.stage2[r].len()
                && let Some(entry) = &self.stage2[r][c]
                && entry.src == src
                && entry.dst == dst
            {
                return entry.weight;
            }
        }

        // Stage 1: 取最小值（CM Sketch 标准查询）
        let mut min_weight = u64::MAX;
        for r in 0..self.config.rows {
            if r >= self.stage1.len() {
                break;
            }
            let c = self.stage1_col(r, &key);
            if c < self.stage1[r].len() {
                min_weight = min_weight.min(self.stage1[r][c]);
            }
        }

        if min_weight == u64::MAX {
            0
        } else {
            min_weight
        }
    }

    /// 查询边详细信息
    pub fn query_edge(&self, src: &str, dst: &str) -> EdgeQueryResult {
        let key = Self::edge_key(src, dst);

        // 检查 Stage 2
        for r in 0..self.config.heavy_rows {
            if r >= self.stage2.len() {
                break;
            }
            let c = self.stage2_col(r, &key);
            if c < self.stage2[r].len()
                && let Some(entry) = &self.stage2[r][c]
                && entry.src == src
                && entry.dst == dst
            {
                return EdgeQueryResult {
                    src: src.to_string(),
                    dst: dst.to_string(),
                    estimated_weight: entry.weight,
                    is_heavy: true,
                };
            }
        }

        let est = self.query_edge_weight(src, dst);
        EdgeQueryResult {
            src: src.to_string(),
            dst: dst.to_string(),
            estimated_weight: est,
            is_heavy: false,
        }
    }

    /// 查询节点度数
    pub fn query_degree(&self, node: &str) -> DegreeQueryResult {
        match self.degree_summary.get(node) {
            Some(deg) => DegreeQueryResult {
                node: node.to_string(),
                out_degree: deg.out_degree,
                in_degree: deg.in_degree,
                total_weight: deg.total_weight,
            },
            None => DegreeQueryResult {
                node: node.to_string(),
                out_degree: 0,
                in_degree: 0,
                total_weight: 0,
            },
        }
    }

    /// 获取所有重量级边
    pub fn heavy_edges(&self) -> Vec<&EdgeEntry> {
        let mut seen = HashSet::new();
        let mut result = Vec::new();
        for row in &self.stage2 {
            for entry in row.iter().flatten() {
                let key = Self::edge_key(&entry.src, &entry.dst);
                if seen.insert(key) {
                    result.push(entry);
                }
            }
        }
        result
    }

    /// 获取节点度数排名（按 total_weight 降序）
    pub fn top_nodes(&self, k: usize) -> Vec<DegreeQueryResult> {
        let mut nodes: Vec<_> = self
            .degree_summary
            .iter()
            .map(|(name, deg)| DegreeQueryResult {
                node: name.clone(),
                out_degree: deg.out_degree,
                in_degree: deg.in_degree,
                total_weight: deg.total_weight,
            })
            .collect();
        nodes.sort_by_key(|a| std::cmp::Reverse(a.total_weight));
        nodes.truncate(k);
        nodes
    }

    /// 已处理边数
    pub fn edge_count(&self) -> u64 {
        self.edge_count
    }

    /// 已追踪节点数
    pub fn node_count(&self) -> usize {
        self.degree_summary.len()
    }
}

#[cfg(test)]
mod coverage_tests {
    //! plan41 批 17：graph_stream/sketch.rs 首覆盖——HourglassSketch 两阶段结构：
    //! CM Sketch 估计上界（min-of-rows）/重量级提升 Stage 2 精确计数/度数汇总/Top-K。

    use super::*;
    use super::super::types::HourglassConfig;

    fn small_config() -> HourglassConfig {
        HourglassConfig {
            rows: 4,
            cols: 64,
            heavy_rows: 2,
            heavy_cols: 16,
            heavy_threshold: 10,
        }
    }

    #[test]
    fn query_unseen_edge_returns_zero() {
        let sk = HourglassSketch::with_default();
        assert_eq!(sk.query_edge_weight("a", "b"), 0);
        let r = sk.query_edge("a", "b");
        assert_eq!(r.estimated_weight, 0);
        assert!(!r.is_heavy);
    }

    #[test]
    fn single_edge_estimated_accurately_no_collision() {
        // 大 cols 下单边无碰撞：Stage1 min-of-rows = 精确值
        let mut sk = HourglassSketch::with_default();
        sk.add_edge("a", "b", 3);
        assert_eq!(sk.query_edge_weight("a", "b"), 3);
        // 累加
        sk.add_edge("a", "b", 4);
        assert_eq!(sk.query_edge_weight("a", "b"), 7);
        assert_eq!(sk.edge_count(), 2);
    }

    #[test]
    fn cm_sketch_min_of_rows_is_upper_bound() {
        // 碰撞场景：小 cols 强制大量碰撞，min-of-rows ≥ 真实权重（CM 上界性）
        let mut sk = HourglassSketch::new(HourglassConfig {
            rows: 3,
            cols: 2, // 极小 → 必碰撞
            heavy_rows: 1,
            heavy_cols: 1,
            heavy_threshold: u64::MAX, // 关闭 Stage2 干扰
        });
        sk.add_edge("x", "y", 5);
        sk.add_edge("u", "v", 100);
        let est = sk.query_edge_weight("x", "y");
        assert!(est >= 5, "CM 估计是上界：est={est} ≥ 真实 5");
    }

    #[test]
    fn heavy_edge_promoted_to_stage2_exact() {
        let mut sk = HourglassSketch::new(small_config());
        // 权重 12 ≥ 阈值 10 → 提升精确层
        sk.add_edge("heavy-src", "heavy-dst", 12);
        let r = sk.query_edge("heavy-src", "heavy-dst");
        assert!(r.is_heavy, "过阈值边应标记 heavy");
        assert_eq!(r.estimated_weight, 12, "Stage2 精确计数");

        // 继续累加仍精确
        sk.add_edge("heavy-src", "heavy-dst", 8);
        let r = sk.query_edge("heavy-src", "heavy-dst");
        assert_eq!(r.estimated_weight, 20);
        assert!(r.is_heavy);
    }

    #[test]
    fn light_edge_not_promoted() {
        let mut sk = HourglassSketch::new(small_config());
        sk.add_edge("s", "d", 9); // 9 < 10 阈值
        let r = sk.query_edge("s", "d");
        assert!(!r.is_heavy, "未过阈值不提升");
        assert_eq!(r.estimated_weight, 9, "走 Stage1 估计（无碰撞=精确）");
    }

    #[test]
    fn degree_summary_out_in_split() {
        let mut sk = HourglassSketch::with_default();
        sk.add_edge("a", "b", 5);
        sk.add_edge("a", "c", 7);
        sk.add_edge("b", "c", 2);

        let a = sk.query_degree("a");
        assert_eq!(a.out_degree, 2, "a 出度 2");
        assert_eq!(a.in_degree, 0);
        assert_eq!(a.total_weight, 12);

        let c = sk.query_degree("c");
        assert_eq!(c.in_degree, 2, "c 入度 2");
        assert_eq!(c.out_degree, 0);
        assert_eq!(c.total_weight, 9);

        // b 双向：出 1 入 1
        let b = sk.query_degree("b");
        assert_eq!(b.out_degree, 1);
        assert_eq!(b.in_degree, 1);
        assert_eq!(b.total_weight, 7);

        // 未见过节点全零
        let ghost = sk.query_degree("ghost");
        assert_eq!(ghost.out_degree + ghost.in_degree + ghost.total_weight, 0);

        assert_eq!(sk.node_count(), 3);
    }

    #[test]
    fn top_nodes_ordered_by_total_weight_desc() {
        let mut sk = HourglassSketch::with_default();
        sk.add_edge("small", "x", 1);
        sk.add_edge("big", "y", 50);
        sk.add_edge("mid", "z", 10);

        let top = sk.top_nodes(2);
        assert_eq!(top.len(), 2);
        // big(50) 与 y(50) 并列第一梯队，mid(10) 第三——断言集合与边界而非同权重内序
        assert!(top.iter().all(|t| t.total_weight >= 10), "截断后无低权重节点");
        let third = sk.top_nodes(3)[2].clone();
        assert_eq!(third.node, "mid", "第三名是 mid(10)");
        assert_eq!(third.total_weight, 10);
        // 全量排名：6 节点（small/x/big/y/mid/z）
        assert_eq!(sk.top_nodes(10).len(), 6);
    }

    #[test]
    fn heavy_edges_deduped_across_rows() {
        let mut sk = HourglassSketch::new(small_config());
        sk.add_edge("h1", "h1-dst", 20);
        sk.add_edge("h2", "h2-dst", 30);
        let heavies = sk.heavy_edges();
        assert_eq!(heavies.len(), 2, "两条重量级边");
        // 权重核对（不依赖顺序）
        let w: Vec<u64> = heavies.iter().map(|e| e.weight).collect();
        assert!(w.contains(&20) && w.contains(&30));
    }

    #[test]
    fn edge_key_disambiguates_prefix_strings() {
        // edge_key 编码 len 前缀：("ab","c") 与 ("a","bc") 必须是不同 key
        let mut sk = HourglassSketch::with_default();
        sk.add_edge("ab", "c", 5);
        sk.add_edge("a", "bc", 9);
        assert_eq!(sk.query_edge_weight("ab", "c"), 5, "前缀对不串扰");
        assert_eq!(sk.query_edge_weight("a", "bc"), 9);
    }

    #[test]
    fn zero_config_clamped_to_minimum() {
        // 全零配置被 clamp 到 ≥1：不 panic
        let mut sk = HourglassSketch::new(HourglassConfig {
            rows: 0,
            cols: 0,
            heavy_rows: 0,
            heavy_cols: 0,
            heavy_threshold: 1,
        });
        sk.add_edge("a", "b", 3);
        assert_eq!(sk.query_edge_weight("a", "b"), 3);
    }

    #[test]
    fn weight_saturating_no_overflow_panic() {
        let mut sk = HourglassSketch::new(small_config());
        sk.add_edge("a", "b", u64::MAX);
        sk.add_edge("a", "b", u64::MAX); // 饱和加法不 panic
        let r = sk.query_edge("a", "b");
        assert!(r.is_heavy);
        assert_eq!(r.estimated_weight, u64::MAX, "饱和在 u64::MAX");
    }
}
