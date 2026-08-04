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
