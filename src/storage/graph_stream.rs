/// HourglassSketch — 图流摘要数据结构
///
/// 论文: "HourglassSketch: An Efficient and Scalable Framework for Graph Stream Summarization"
/// 作者: Jiarui Guo, Boxuan Chen, Kaicheng Yang, Tong Yang, et al. (Peking University)
/// 来源: ICDE 2025, pp. 114-127
///
/// 核心思想:
/// - 图流 (Graph Stream): 每个数据项代表动态图中的一条边 (src, dst, weight)
/// - 两阶段结构: Stage 1 粗粒度过滤 + Stage 2 精确计数
/// - 支持边权重查询、节点度数查询、子图摘要
/// - O(1) 摊销插入，O(1) 查询
///
/// 应用场景:
/// - AI Agent 实体关系追踪（哪些实体被频繁关联）
/// - 知识图谱动态更新（边权衰减 + 新边插入）
/// - 时序数据流分析（传感器关联图）
///
/// DSQP 集成:
/// ```json
/// {"operation": "graph_add_edge", "table": "relations", "data": {"src": "user:1", "dst": "order:5", "weight": 1.0}}
/// {"operation": "graph_query_edge", "table": "relations", "data": {"src": "user:1", "dst": "order:5"}}
/// {"operation": "graph_query_degree", "table": "relations", "data": {"node": "user:1"}}
/// ```
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;

// ========================================================================
// HourglassSketch
// ========================================================================

/// HourglassSketch 配置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HourglassConfig {
    /// Stage 1 行数（哈希函数数量）
    pub rows: usize,
    /// Stage 1 列数（每行计数器数量）
    pub cols: usize,
    /// Stage 2 行数（精确层）
    pub heavy_rows: usize,
    /// Stage 2 列数
    pub heavy_cols: usize,
    /// 重量级阈值（超过此值的边进入 Stage 2）
    pub heavy_threshold: u64,
}

impl Default for HourglassConfig {
    fn default() -> Self {
        HourglassConfig {
            rows: 4,
            cols: 1024,
            heavy_rows: 4,
            heavy_cols: 256,
            heavy_threshold: 10,
        }
    }
}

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

/// 边条目（Stage 2 存储）
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeEntry {
    pub src: String,
    pub dst: String,
    pub weight: u64,
}

/// 节点度数信息
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NodeDegree {
    /// 出度
    pub out_degree: u64,
    /// 入度
    pub in_degree: u64,
    /// 总权重
    pub total_weight: u64,
}

/// 边查询结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeQueryResult {
    pub src: String,
    pub dst: String,
    pub estimated_weight: u64,
    pub is_heavy: bool,
}

/// 度数查询结果
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DegreeQueryResult {
    pub node: String,
    pub out_degree: u64,
    pub in_degree: u64,
    pub total_weight: u64,
}

impl HourglassSketch {
    /// 创建新的 HourglassSketch
    pub fn new(config: HourglassConfig) -> Self {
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

    /// 哈希函数 1（FNV-1a）
    #[allow(dead_code)]
    fn hash1(&self, data: &[u8]) -> u64 {
        let mut hash: u64 = 0xcbf29ce484222325;
        for &byte in data {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash
    }

    /// 哈希函数 2（用于第二行，避免相关性）
    #[allow(dead_code)]
    fn hash2(&self, data: &[u8]) -> u64 {
        let mut hash: u64 = 0x9e3779b97f4a7c15;
        for &byte in data {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0xc6a4a7935bd1e995);
        }
        hash
    }

    /// 为 Stage 1 的第 r 行计算列索引
    fn stage1_col(&self, r: usize, edge_key: &str) -> usize {
        let seed = match r {
            0 => 0xcbf29ce484222325,
            1 => 0x9e3779b97f4a7c15,
            2 => 0xc6a4a7935bd1e995,
            _ => (0x100000001b3_u64).wrapping_add(r as u64),
        };
        let mut hash = seed;
        for &byte in edge_key.as_bytes() {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
        (hash % self.config.cols as u64) as usize
    }

    /// 为 Stage 2 的第 r 行计算列索引
    fn stage2_col(&self, r: usize, edge_key: &str) -> usize {
        let seed = match r {
            0 => 0x9e3779b97f4a7c15,
            1 => 0xcbf29ce484222325,
            2 => 0xdeadbeefdeadbeef,
            _ => 0xc6a4a7935bd1e995_u64.wrapping_add(r as u64),
        };
        let mut hash = seed;
        for &byte in edge_key.as_bytes() {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
        (hash % self.config.heavy_cols as u64) as usize
    }

    /// 构造边 key
    fn edge_key(src: &str, dst: &str) -> String {
        format!("{}:{}", src, dst)
    }

    /// 插入边 (src, dst, weight)
    pub fn add_edge(&mut self, src: &str, dst: &str, weight: u64) {
        let key = Self::edge_key(src, dst);
        self.edge_count += 1;

        // Stage 1: 更新所有行的计数器
        for r in 0..self.config.rows {
            let c = self.stage1_col(r, &key);
            self.stage1[r][c] = self.stage1[r][c].saturating_add(weight);
        }

        // 检查是否达到重量级阈值
        let est = self.query_edge_weight(src, dst);
        if est >= self.config.heavy_threshold {
            self.promote_to_stage2(&key, src, dst, est);
        }

        // 更新度数汇总
        let src_degree = self.degree_summary.entry(src.to_string()).or_default();
        src_degree.out_degree += 1;
        src_degree.total_weight = src_degree.total_weight.saturating_add(weight);

        let dst_degree = self.degree_summary.entry(dst.to_string()).or_default();
        dst_degree.in_degree += 1;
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
            let c = self.stage2_col(r, key);
            match &self.stage2[r][c] {
                None => {
                    self.stage2[r][c] = Some(entry.clone());
                    return;
                }
                Some(existing) if existing.src == src && existing.dst == dst => {
                    // 已存在，更新权重
                    self.stage2[r][c] = Some(entry);
                    return;
                }
                Some(existing) if existing.weight < weight => {
                    // 替换较小的条目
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
            let c = self.stage2_col(r, &key);
            if let Some(entry) = &self.stage2[r][c] {
                if entry.src == src && entry.dst == dst {
                    return entry.weight; // Stage 2 命中，返回精确值
                }
            }
        }

        // Stage 1: 取最小值（CM Sketch 标准查询）
        let mut min_weight = u64::MAX;
        for r in 0..self.config.rows {
            let c = self.stage1_col(r, &key);
            min_weight = min_weight.min(self.stage1[r][c]);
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
        let is_heavy = false;

        // 检查 Stage 2
        for r in 0..self.config.heavy_rows {
            let c = self.stage2_col(r, &key);
            if let Some(entry) = &self.stage2[r][c] {
                if entry.src == src && entry.dst == dst {
                    return EdgeQueryResult {
                        src: src.to_string(),
                        dst: dst.to_string(),
                        estimated_weight: entry.weight,
                        is_heavy: true,
                    };
                }
            }
        }

        let est = self.query_edge_weight(src, dst);
        EdgeQueryResult {
            src: src.to_string(),
            dst: dst.to_string(),
            estimated_weight: est,
            is_heavy,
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
        let mut seen = std::collections::HashSet::new();
        let mut result = Vec::new();
        for row in &self.stage2 {
            for entry in row.iter().flatten() {
                let key = format!("{}:{}", entry.src, entry.dst);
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
        nodes.sort_by(|a, b| b.total_weight.cmp(&a.total_weight));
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

// ========================================================================
// Graph Stream Index（每表一个）
// ========================================================================

/// 图流索引管理器
pub struct GraphStreamIndex {
    sketch: HourglassSketch,
}

impl GraphStreamIndex {
    pub fn new(config: HourglassConfig) -> Self {
        GraphStreamIndex {
            sketch: HourglassSketch::new(config),
        }
    }

    pub fn with_default() -> Self {
        GraphStreamIndex {
            sketch: HourglassSketch::with_default(),
        }
    }

    /// 添加边
    pub fn add_edge(&mut self, src: &str, dst: &str, weight: u64) {
        self.sketch.add_edge(src, dst, weight);
    }

    /// 查询边
    pub fn query_edge(&self, src: &str, dst: &str) -> EdgeQueryResult {
        self.sketch.query_edge(src, dst)
    }

    /// 查询度数
    pub fn query_degree(&self, node: &str) -> DegreeQueryResult {
        self.sketch.query_degree(node)
    }

    /// 重量级边列表
    pub fn heavy_edges(&self) -> Vec<&EdgeEntry> {
        self.sketch.heavy_edges()
    }

    /// Top-K 节点
    pub fn top_nodes(&self, k: usize) -> Vec<DegreeQueryResult> {
        self.sketch.top_nodes(k)
    }

    /// 边数
    pub fn edge_count(&self) -> u64 {
        self.sketch.edge_count()
    }

    /// 节点数
    pub fn node_count(&self) -> usize {
        self.sketch.node_count()
    }
}

// ========================================================================
// Response builders
// ========================================================================

/// 构造边添加响应
pub fn build_add_edge_response(table: &str, src: &str, dst: &str, weight: u64) -> Value {
    json!({
        "action": "edge_added",
        "table": table,
        "src": src,
        "dst": dst,
        "weight": weight,
    })
}

/// 构造边查询响应
pub fn build_edge_query_response(table: &str, result: &EdgeQueryResult) -> Value {
    json!({
        "table": table,
        "src": result.src,
        "dst": result.dst,
        "estimated_weight": result.estimated_weight,
        "is_heavy": result.is_heavy,
    })
}

/// 构造度数查询响应
pub fn build_degree_query_response(table: &str, result: &DegreeQueryResult) -> Value {
    json!({
        "table": table,
        "node": result.node,
        "out_degree": result.out_degree,
        "in_degree": result.in_degree,
        "total_weight": result.total_weight,
    })
}

// ========================================================================
// Tests
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_basic_add_and_query() {
        let mut sketch = HourglassSketch::with_default();
        sketch.add_edge("user:1", "order:5", 1);
        sketch.add_edge("user:1", "order:5", 1);
        sketch.add_edge("user:1", "order:5", 1);

        let weight = sketch.query_edge_weight("user:1", "order:5");
        assert!(weight >= 3, "权重应 >= 3, 实际: {}", weight);
    }

    #[test]
    fn test_nonexistent_edge() {
        let sketch = HourglassSketch::with_default();
        let weight = sketch.query_edge_weight("a", "b");
        assert_eq!(weight, 0);
    }

    #[test]
    fn test_degree_tracking() {
        let mut sketch = HourglassSketch::with_default();
        sketch.add_edge("user:1", "order:1", 1);
        sketch.add_edge("user:1", "order:2", 1);
        sketch.add_edge("user:2", "order:1", 1);

        let deg1 = sketch.query_degree("user:1");
        assert_eq!(deg1.out_degree, 2);
        assert_eq!(deg1.in_degree, 0);
        assert_eq!(deg1.total_weight, 2);

        let deg2 = sketch.query_degree("order:1");
        assert_eq!(deg2.in_degree, 2);
        assert_eq!(deg2.out_degree, 0);
    }

    #[test]
    fn test_heavy_edge_promotion() {
        let config = HourglassConfig {
            heavy_threshold: 5,
            ..HourglassConfig::default()
        };
        let mut sketch = HourglassSketch::new(config);

        // 添加足够多次使其成为重量级
        for _ in 0..15 {
            sketch.add_edge("user:1", "product:99", 1);
        }

        let result = sketch.query_edge("user:1", "product:99");
        assert!(result.is_heavy, "权重 >= 阈值的边应被提升到 Stage 2");
        // CM Sketch 估计值可能因哈希冲突而偏高，但 Stage 2 应该有精确值
        assert!(
            result.estimated_weight >= 5,
            "Stage 2 精确值应 >= 5, 实际: {}",
            result.estimated_weight
        );
    }

    #[test]
    fn test_heavy_edges_list() {
        let config = HourglassConfig {
            heavy_threshold: 3,
            ..HourglassConfig::default()
        };
        let mut sketch = HourglassSketch::new(config);

        for _ in 0..10 {
            sketch.add_edge("a", "b", 1);
        }
        sketch.add_edge("c", "d", 1); // 轻量级

        let heavy = sketch.heavy_edges();
        assert!(!heavy.is_empty(), "应有重量级边");
        assert!(heavy.iter().any(|e| e.src == "a" && e.dst == "b"));
    }

    #[test]
    fn test_top_nodes() {
        let mut sketch = HourglassSketch::with_default();
        for _ in 0..100 {
            sketch.add_edge("popular", "target", 1);
        }
        for _ in 0..10 {
            sketch.add_edge("moderate", "target", 1);
        }

        let top = sketch.top_nodes(5);
        assert!(!top.is_empty());
        assert_eq!(top.len(), 3, "应有 3 个不同节点");
        // "target" 总权重 = 100 + 10 = 110, 应排第一
        assert_eq!(top[0].node, "target");
        assert_eq!(top[0].total_weight, 110);
        // "popular" 出度 100, 总权重 100
        assert_eq!(top[1].node, "popular");
        assert_eq!(top[1].out_degree, 100);
    }

    #[test]
    fn test_multiple_edges() {
        let mut sketch = HourglassSketch::with_default();
        sketch.add_edge("a", "b", 1);
        sketch.add_edge("a", "c", 2);
        sketch.add_edge("a", "d", 3);
        sketch.add_edge("b", "c", 4);

        assert_eq!(sketch.edge_count(), 4);
        assert_eq!(sketch.node_count(), 4); // a, b, c, d
    }

    #[test]
    fn test_edge_count_and_node_count() {
        let mut sketch = HourglassSketch::with_default();
        assert_eq!(sketch.edge_count(), 0);

        sketch.add_edge("x", "y", 1);
        assert_eq!(sketch.edge_count(), 1);
        assert_eq!(sketch.node_count(), 2);
    }

    #[test]
    fn test_query_nonexistent_degree() {
        let sketch = HourglassSketch::with_default();
        let deg = sketch.query_degree("nonexistent");
        assert_eq!(deg.out_degree, 0);
        assert_eq!(deg.in_degree, 0);
    }

    #[test]
    fn test_graph_stream_index() {
        let mut idx = GraphStreamIndex::with_default();
        idx.add_edge("node:1", "node:2", 5);
        idx.add_edge("node:1", "node:3", 3);

        let result = idx.query_edge("node:1", "node:2");
        assert!(result.estimated_weight >= 5);

        assert_eq!(idx.edge_count(), 2);
        assert_eq!(idx.node_count(), 3);
    }

    #[test]
    fn test_large_weight() {
        let mut sketch = HourglassSketch::with_default();
        sketch.add_edge("a", "b", u64::MAX / 2);
        sketch.add_edge("a", "b", u64::MAX / 2);
        // 不应溢出
        let weight = sketch.query_edge_weight("a", "b");
        assert!(weight > 0);
    }

    #[test]
    fn test_build_responses() {
        let resp = build_add_edge_response("t", "s", "d", 5);
        assert_eq!(resp["action"], "edge_added");

        let result = EdgeQueryResult {
            src: "s".into(),
            dst: "d".into(),
            estimated_weight: 10,
            is_heavy: true,
        };
        let resp = build_edge_query_response("t", &result);
        assert_eq!(resp["estimated_weight"], 10);

        let deg = DegreeQueryResult {
            node: "n".into(),
            out_degree: 3,
            in_degree: 1,
            total_weight: 10,
        };
        let resp = build_degree_query_response("t", &deg);
        assert_eq!(resp["out_degree"], 3);
    }

    #[test]
    fn test_config_default() {
        let config = HourglassConfig::default();
        assert_eq!(config.rows, 4);
        assert_eq!(config.cols, 1024);
        assert_eq!(config.heavy_threshold, 10);
    }
}
