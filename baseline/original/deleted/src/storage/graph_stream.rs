/// HourglassSketch 鈥?鍥炬祦鎽樿鏁版嵁缁撴瀯
///
/// 璁烘枃: "HourglassSketch: An Efficient and Scalable Framework for Graph Stream Summarization"
/// 浣滆€? Jiarui Guo, Boxuan Chen, Kaicheng Yang, Tong Yang, et al. (Peking University)
/// 鏉ユ簮: ICDE 2025, pp. 114-127
///
/// 鏍稿績鎬濇兂:
/// - 鍥炬祦 (Graph Stream): 姣忎釜鏁版嵁椤逛唬琛ㄥ姩鎬佸浘涓殑涓€鏉¤竟 (src, dst, weight)
/// - 涓ら樁娈电粨鏋? Stage 1 绮楃矑搴﹁繃婊?+ Stage 2 绮剧‘璁℃暟
/// - 鏀寔杈规潈閲嶆煡璇€佽妭鐐瑰害鏁版煡璇€佸瓙鍥炬憳瑕?/// - O(1) 鎽婇攢鎻掑叆锛孫(1) 鏌ヨ
///
/// 搴旂敤鍦烘櫙:
/// - AI Agent 瀹炰綋鍏崇郴杩借釜锛堝摢浜涘疄浣撹棰戠箒鍏宠仈锛?/// - 鐭ヨ瘑鍥捐氨鍔ㄦ€佹洿鏂帮紙杈规潈琛板噺 + 鏂拌竟鎻掑叆锛?/// - 鏃跺簭鏁版嵁娴佸垎鏋愶紙浼犳劅鍣ㄥ叧鑱斿浘锛?///
/// DSQP 闆嗘垚:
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

/// HourglassSketch 閰嶇疆
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HourglassConfig {
    /// Stage 1 琛屾暟锛堝搱甯屽嚱鏁版暟閲忥級
    pub rows: usize,
    /// Stage 1 鍒楁暟锛堟瘡琛岃鏁板櫒鏁伴噺锛?    pub cols: usize,
    /// Stage 2 琛屾暟锛堢簿纭眰锛?    pub heavy_rows: usize,
    /// Stage 2 鍒楁暟
    pub heavy_cols: usize,
    /// 閲嶉噺绾ч槇鍊硷紙瓒呰繃姝ゅ€肩殑杈硅繘鍏?Stage 2锛?    pub heavy_threshold: u64,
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

/// 鍥炬祦鎽樿锛圚ourglassSketch 涓ら樁娈电粨鏋勶級
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HourglassSketch {
    /// 閰嶇疆
    config: HourglassConfig,
    /// Stage 1: 绮楃矑搴?CM Sketch锛堟墍鏈夎竟鐨勬潈閲嶄及璁★級
    stage1: Vec<Vec<u64>>,
    /// Stage 2: 绮剧‘璁℃暟鍣紙閲嶉噺绾ц竟锛?    stage2: Vec<Vec<Option<EdgeEntry>>>,
    /// 鑺傜偣搴︽暟姹囨€伙紙src 鈫?鎬诲嚭搴? dst 鈫?鎬诲叆搴︼級
    degree_summary: HashMap<String, NodeDegree>,
    /// 宸插鐞嗙殑杈规€绘暟
    edge_count: u64,
}

/// 杈规潯鐩紙Stage 2 瀛樺偍锛?#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeEntry {
    pub src: String,
    pub dst: String,
    pub weight: u64,
}

/// 鑺傜偣搴︽暟淇℃伅
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NodeDegree {
    /// 鍑哄害
    pub out_degree: u64,
    /// 鍏ュ害
    pub in_degree: u64,
    /// 鎬绘潈閲?    pub total_weight: u64,
}

/// 杈规煡璇㈢粨鏋?#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EdgeQueryResult {
    pub src: String,
    pub dst: String,
    pub estimated_weight: u64,
    pub is_heavy: bool,
}

/// 搴︽暟鏌ヨ缁撴灉
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DegreeQueryResult {
    pub node: String,
    pub out_degree: u64,
    pub in_degree: u64,
    pub total_weight: u64,
}

impl HourglassSketch {
    /// 鍒涘缓鏂扮殑 HourglassSketch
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

    /// 浣跨敤榛樿閰嶇疆鍒涘缓
    pub fn with_default() -> Self {
        Self::new(HourglassConfig::default())
    }

    /// 鍝堝笇鍑芥暟 1锛團NV-1a锛?    #[allow(dead_code)]
    fn hash1(&self, data: &[u8]) -> u64 {
        let mut hash: u64 = 0xcbf29ce484222325;
        for &byte in data {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash
    }

    /// 鍝堝笇鍑芥暟 2锛堢敤浜庣浜岃锛岄伩鍏嶇浉鍏虫€э級
    #[allow(dead_code)]
    fn hash2(&self, data: &[u8]) -> u64 {
        let mut hash: u64 = 0x9e3779b97f4a7c15;
        for &byte in data {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0xc6a4a7935bd1e995);
        }
        hash
    }

    /// 涓?Stage 1 鐨勭 r 琛岃绠楀垪绱㈠紩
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

    /// 涓?Stage 2 鐨勭 r 琛岃绠楀垪绱㈠紩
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

    /// 鏋勯€犺竟 key
    fn edge_key(src: &str, dst: &str) -> String {
        format!("{}:{}", src, dst)
    }

    /// 鎻掑叆杈?(src, dst, weight)
    pub fn add_edge(&mut self, src: &str, dst: &str, weight: u64) {
        let key = Self::edge_key(src, dst);
        self.edge_count += 1;

        // Stage 1: 鏇存柊鎵€鏈夎鐨勮鏁板櫒
        for r in 0..self.config.rows {
            let c = self.stage1_col(r, &key);
            self.stage1[r][c] = self.stage1[r][c].saturating_add(weight);
        }

        // 妫€鏌ユ槸鍚﹁揪鍒伴噸閲忕骇闃堝€?        let est = self.query_edge_weight(src, dst);
        if est >= self.config.heavy_threshold {
            self.promote_to_stage2(&key, src, dst, est);
        }

        // 鏇存柊搴︽暟姹囨€?        let src_degree = self.degree_summary.entry(src.to_string()).or_default();
        src_degree.out_degree += 1;
        src_degree.total_weight = src_degree.total_weight.saturating_add(weight);

        let dst_degree = self.degree_summary.entry(dst.to_string()).or_default();
        dst_degree.in_degree += 1;
        dst_degree.total_weight = dst_degree.total_weight.saturating_add(weight);
    }

    /// 灏嗛噸閲忕骇杈规彁鍗囧埌 Stage 2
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
                    // 宸插瓨鍦紝鏇存柊鏉冮噸
                    self.stage2[r][c] = Some(entry);
                    return;
                }
                Some(existing) if existing.weight < weight => {
                    // 鏇挎崲杈冨皬鐨勬潯鐩?                    self.stage2[r][c] = Some(entry);
                    return;
                }
                _ => continue,
            }
        }
    }

    /// 鏌ヨ杈规潈閲嶏紙鍙?Stage 1 鎵€鏈夎鐨勬渶灏忓€硷級
    pub fn query_edge_weight(&self, src: &str, dst: &str) -> u64 {
        let key = Self::edge_key(src, dst);

        // 鍏堟煡 Stage 2锛堢簿纭級
        for r in 0..self.config.heavy_rows {
            let c = self.stage2_col(r, &key);
            if let Some(entry) = &self.stage2[r][c] {
                if entry.src == src && entry.dst == dst {
                    return entry.weight; // Stage 2 鍛戒腑锛岃繑鍥炵簿纭€?                }
            }
        }

        // Stage 1: 鍙栨渶灏忓€硷紙CM Sketch 鏍囧噯鏌ヨ锛?        let mut min_weight = u64::MAX;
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

    /// 鏌ヨ杈硅缁嗕俊鎭?    pub fn query_edge(&self, src: &str, dst: &str) -> EdgeQueryResult {
        let key = Self::edge_key(src, dst);
        let is_heavy = false;

        // 妫€鏌?Stage 2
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

    /// 鏌ヨ鑺傜偣搴︽暟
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

    /// 鑾峰彇鎵€鏈夐噸閲忕骇杈?    pub fn heavy_edges(&self) -> Vec<&EdgeEntry> {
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

    /// 鑾峰彇鑺傜偣搴︽暟鎺掑悕锛堟寜 total_weight 闄嶅簭锛?    pub fn top_nodes(&self, k: usize) -> Vec<DegreeQueryResult> {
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

    /// 宸插鐞嗚竟鏁?    pub fn edge_count(&self) -> u64 {
        self.edge_count
    }

    /// 宸茶拷韪妭鐐规暟
    pub fn node_count(&self) -> usize {
        self.degree_summary.len()
    }
}

// ========================================================================
// Graph Stream Index锛堟瘡琛ㄤ竴涓級
// ========================================================================

/// 鍥炬祦绱㈠紩绠＄悊鍣?pub struct GraphStreamIndex {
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

    /// 娣诲姞杈?    pub fn add_edge(&mut self, src: &str, dst: &str, weight: u64) {
        self.sketch.add_edge(src, dst, weight);
    }

    /// 鏌ヨ杈?    pub fn query_edge(&self, src: &str, dst: &str) -> EdgeQueryResult {
        self.sketch.query_edge(src, dst)
    }

    /// 鏌ヨ搴︽暟
    pub fn query_degree(&self, node: &str) -> DegreeQueryResult {
        self.sketch.query_degree(node)
    }

    /// 閲嶉噺绾ц竟鍒楄〃
    pub fn heavy_edges(&self) -> Vec<&EdgeEntry> {
        self.sketch.heavy_edges()
    }

    /// Top-K 鑺傜偣
    pub fn top_nodes(&self, k: usize) -> Vec<DegreeQueryResult> {
        self.sketch.top_nodes(k)
    }

    /// 杈规暟
    pub fn edge_count(&self) -> u64 {
        self.sketch.edge_count()
    }

    /// 鑺傜偣鏁?    pub fn node_count(&self) -> usize {
        self.sketch.node_count()
    }
}

// ========================================================================
// Response builders
// ========================================================================

/// 鏋勯€犺竟娣诲姞鍝嶅簲
pub fn build_add_edge_response(table: &str, src: &str, dst: &str, weight: u64) -> Value {
    json!({
        "action": "edge_added",
        "table": table,
        "src": src,
        "dst": dst,
        "weight": weight,
    })
}

/// 鏋勯€犺竟鏌ヨ鍝嶅簲
pub fn build_edge_query_response(table: &str, result: &EdgeQueryResult) -> Value {
    json!({
        "table": table,
        "src": result.src,
        "dst": result.dst,
        "estimated_weight": result.estimated_weight,
        "is_heavy": result.is_heavy,
    })
}

/// 鏋勯€犲害鏁版煡璇㈠搷搴?pub fn build_degree_query_response(table: &str, result: &DegreeQueryResult) -> Value {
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
        assert!(weight >= 3, "鏉冮噸搴?>= 3, 瀹為檯: {}", weight);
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

        // 娣诲姞瓒冲澶氭浣垮叾鎴愪负閲嶉噺绾?        for _ in 0..15 {
            sketch.add_edge("user:1", "product:99", 1);
        }

        let result = sketch.query_edge("user:1", "product:99");
        assert!(result.is_heavy, "鏉冮噸 >= 闃堝€肩殑杈瑰簲琚彁鍗囧埌 Stage 2");
        // CM Sketch 浼拌鍊煎彲鑳藉洜鍝堝笇鍐茬獊鑰屽亸楂橈紝浣?Stage 2 搴旇鏈夌簿纭€?        assert!(
            result.estimated_weight >= 5,
            "Stage 2 绮剧‘鍊煎簲 >= 5, 瀹為檯: {}",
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
        sketch.add_edge("c", "d", 1); // 杞婚噺绾?
        let heavy = sketch.heavy_edges();
        assert!(!heavy.is_empty(), "搴旀湁閲嶉噺绾ц竟");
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
        assert_eq!(top.len(), 3, "搴旀湁 3 涓笉鍚岃妭鐐?);
        // "target" 鎬绘潈閲?= 100 + 10 = 110, 搴旀帓绗竴
        assert_eq!(top[0].node, "target");
        assert_eq!(top[0].total_weight, 110);
        // "popular" 鍑哄害 100, 鎬绘潈閲?100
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
        // 涓嶅簲婧㈠嚭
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
