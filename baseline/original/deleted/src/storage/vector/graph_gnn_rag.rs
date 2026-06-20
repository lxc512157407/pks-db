// ========================================================================
// GNN-RAG 鍥剧缁忔绱?(ACL Findings 2025, UMN)
// - GNN 瀛︿範鑺傜偣閲嶈鎬э紝澶氳烦鎺ㄧ悊 F1 鎻愬崌 8.9-15.5%
//
// D-RAG 鍙井妫€绱?(EMNLP 2025)
// - 妫€绱㈠櫒+鐢熸垚鍣ㄧ鍒扮鑱斿悎浼樺寲
// - Gumbel-Softmax 鍙井瀛愬浘閲囨牱
//
// DIGRA 鍔ㄦ€佸浘绱㈠紩 (SIGMOD 2025)
// - 鑼冨洿杩囨护 ANN 鎼滅储鐨勫姩鎬佸浘绱㈠紩
// - 澧為噺鏇存柊 + 鏌ヨ鎰熺煡鍥鹃噸鏋?//
// 璁捐鍘熷垯锛氱函 Rust锛岄浂澶栭儴渚濊禆锛屽祵鍏ュ紡鍙嬪ソ
// ========================================================================

use std::collections::HashMap;

// ========================================================================
// 妯″潡 1: GNN-RAG 鈥?鍥剧缁忔绱㈠櫒 (ACL 2025)
// ========================================================================

/// 鍥捐妭鐐?#[derive(Debug, Clone)]
pub struct GraphNode {
    pub id: u64,
    pub embedding: Vec<f32>,
    pub label: String,
}

/// 鍥捐竟
#[derive(Debug, Clone)]
pub struct GraphEdge {
    pub source: u64,
    pub target: u64,
    pub relation: String,
    pub weight: f32,
}

/// GNN 娑堟伅浼犻€掑眰
///
/// 鏍稿績鎬濇兂锛?/// - 姣忎釜鑺傜偣浠庨偦灞呮帴鏀?娑堟伅"锛堥偦灞呯殑宓屽叆鍔犳潈骞冲潎锛?/// - 鑱氬悎鍚庢洿鏂拌嚜宸辩殑宓屽叆
/// - 澶氬眰 GNN 鈫?鎹曡幏澶氳烦鍏崇郴
#[derive(Debug, Clone)]
pub struct GnnLayer {
    /// 閭诲眳鏉冮噸鐭╅樀锛堢畝鍖栦负鏍囬噺锛?    weight: f32,
    /// 鑷韩鏉冮噸
    self_weight: f32,
}

impl Default for GnnLayer {
    fn default() -> Self {
        Self { weight: 0.5, self_weight: 0.5 }
    }
}

impl GnnLayer {
    pub fn new() -> Self { Self::default() }

    /// 娑堟伅浼犻€?+ 鑱氬悎
    pub fn forward(
        &self,
        node_embeddings: &mut HashMap<u64, Vec<f32>>,
        edges: &[GraphEdge],
    ) {
        // 璁＄畻姣忎釜鑺傜偣鏀跺埌鐨勬秷鎭?        let mut messages: HashMap<u64, Vec<f32>> = HashMap::new();

        for edge in edges {
            if let Some(source_emb) = node_embeddings.get(&edge.source) {
                let msg: Vec<f32> = source_emb.iter()
                    .map(|&v| v * self.weight * edge.weight)
                    .collect();

                let entry = messages.entry(edge.target).or_insert_with(|| vec![0.0; source_emb.len()]);
                for (e, m) in entry.iter_mut().zip(msg.iter()) {
                    *e += m;
                }
            }
        }

        // 鏇存柊鑺傜偣宓屽叆
        for (node_id, msg) in messages {
            if let Some(emb) = node_embeddings.get_mut(&node_id) {
                for (e, m) in emb.iter_mut().zip(msg.iter()) {
                    *e = *e * self.self_weight + m;
                }
                // 褰掍竴鍖?                let norm: f32 = emb.iter().map(|x| x * x).sum::<f32>().sqrt();
                if norm > 1e-10 {
                    for e in emb.iter_mut() { *e /= norm; }
                }
            }
        }
    }
}

/// GNN-RAG 鍥剧缁忔绱㈠櫒
///
/// 鏍稿績鎬濇兂锛?/// - 澶氬眰 GNN 瀛︿範鑺傜偣閲嶈鎬?/// - 鏌ヨ鏃跺彧妫€绱㈤珮閲嶈鎬ц妭鐐?/// - 澶氳烦鎺ㄧ悊 F1 鎻愬崌 8.9-15.5%
pub struct GnnRagRetriever {
    /// GNN 灞傛暟
    num_layers: usize,
    /// GNN 灞?    layers: Vec<GnnLayer>,
    /// 鑺傜偣宓屽叆
    node_embeddings: HashMap<u64, Vec<f32>>,
    /// 杈瑰垪琛?    edges: Vec<GraphEdge>,
    /// 鑺傜偣閲嶈鎬у垎鏁帮紙GNN 璁＄畻鍚庯級
    importance_scores: HashMap<u64, f32>,
}

impl Default for GnnRagRetriever {
    fn default() -> Self {
        Self {
            num_layers: 2,
            layers: vec![GnnLayer::new(), GnnLayer::new()],
            node_embeddings: HashMap::new(),
            edges: Vec::new(),
            importance_scores: HashMap::new(),
        }
    }
}

impl GnnRagRetriever {
    pub fn new(num_layers: usize) -> Self {
        Self {
            num_layers,
            layers: (0..num_layers).map(|_| GnnLayer::new()).collect(),
            ..Default::default()
        }
    }

    /// 娣诲姞鑺傜偣
    pub fn add_node(&mut self, node: GraphNode) {
        self.node_embeddings.insert(node.id, node.embedding);
    }

    /// 娣诲姞杈?    pub fn add_edge(&mut self, edge: GraphEdge) {
        self.edges.push(edge);
    }

    /// 杩愯 GNN 娑堟伅浼犻€?    pub fn run_gnn(&mut self) {
        // 澶氬眰娑堟伅浼犻€?        for _ in 0..self.num_layers {
            for layer in &self.layers {
                layer.forward(&mut self.node_embeddings, &self.edges);
            }
        }

        // 璁＄畻閲嶈鎬у垎鏁帮紙鍩轰簬搴?+ 宓屽叆鑼冩暟锛?        self.importance_scores.clear();
        for (&node_id, emb) in &self.node_embeddings {
            let norm: f32 = emb.iter().map(|x| x * x).sum::<f32>().sqrt();
            let degree = self.edges.iter()
                .filter(|e| e.source == node_id || e.target == node_id)
                .count() as f32;
            self.importance_scores.insert(node_id, norm * degree.ln_1p());
        }
    }

    /// 鏌ヨ鎰熺煡妫€绱?    ///
    /// 缁煎悎鏌ヨ鐩镐技搴﹀拰 GNN 閲嶈鎬?    pub fn retrieve(&self, query: &[f32], top_k: usize) -> Vec<(u64, f32)> {
        let mut scored: Vec<(u64, f32)> = self.node_embeddings.iter()
            .map(|(&id, emb)| {
                let sim = cosine_similarity(query, emb);
                let importance = self.importance_scores.get(&id).copied().unwrap_or(1.0);
                (id, sim * importance)
            })
            .collect();

        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        scored.truncate(top_k);
        scored
    }
}

// ========================================================================
// 妯″潡 2: D-RAG 鍙井妫€绱?(EMNLP 2025)
// ========================================================================

/// 鍙井妫€绱㈠弬鏁?#[derive(Debug, Clone)]
pub struct DifferentiableRetriever {
    /// 鏂囨。鐩稿叧鎬ф潈閲嶏紙鍙涔狅級
    doc_weights: Vec<f32>,
    /// 娓╁害鍙傛暟锛圙umbel-Softmax锛?    temperature: f32,
    /// 瀛︿範鐜?    learning_rate: f32,
}

impl DifferentiableRetriever {
    pub fn new(num_docs: usize) -> Self {
        Self {
            doc_weights: vec![1.0; num_docs],
            temperature: 1.0,
            learning_rate: 0.01,
        }
    }

    /// Gumbel-Softmax 鍙井閲囨牱
    ///
    /// 杩斿洖姣忎釜鏂囨。鐨勯噰鏍锋鐜囷紙杩炵画鏉惧紱锛?    pub fn gumbel_softmax_sample(&self, scores: &[f32]) -> Vec<f32> {
        // 鍔犲叆 Gumbel 鍣０
        let gumbel_noise: Vec<f32> = scores.iter()
            .map(|_| {
                let u = 0.0001 + ((&mut 0u64) as *mut u64 as usize % 10000) as f32 / 10000.0;
                -(-u.ln()).ln()
            })
            .collect();

        let logits: Vec<f32> = scores.iter()
            .zip(gumbel_noise.iter())
            .zip(self.doc_weights.iter())
            .map(|((s, g), w)| (s * w + g) / self.temperature)
            .collect();

        // Softmax
        let max_logit = logits.iter().cloned().fold(f32::NEG_INFINITY, f32::max);
        let exp_sum: f32 = logits.iter().map(|l| (l - max_logit).exp()).sum();
        logits.iter().map(|l| (l - max_logit).exp() / exp_sum).collect()
    }

    /// 鏍规嵁鍙嶉鏇存柊鏉冮噸锛堟搴︿笅闄嶏級
    pub fn update(&mut self, probs: &[f32], relevance_labels: &[f32]) {
        for (i, (prob, label)) in probs.iter().zip(relevance_labels.iter()).enumerate() {
            if i < self.doc_weights.len() {
                let gradient = prob - label;
                self.doc_weights[i] -= self.learning_rate * gradient;
            }
        }
    }
}

// ========================================================================
// 妯″潡 3: DIGRA 鍔ㄦ€佸浘绱㈠紩 (SIGMOD 2025)
// ========================================================================

/// 鑼冨洿杩囨护鏉′欢
#[derive(Debug, Clone)]
pub struct RangeFilter {
    pub field: String,
    pub low: f64,
    pub high: f64,
}

/// DIGRA 鍔ㄦ€佸浘绱㈠紩
///
/// 鏍稿績鎬濇兂锛?/// - 涓鸿寖鍥磋繃婊?ANN 鎼滅储鏋勫缓鍔ㄦ€佸浘绱㈠紩
/// - 澧為噺鏇存柊锛氭柊鏁版嵁涓嶈Е鍙戝叏閲忛噸寤?/// - 鏌ヨ鎰熺煡锛氭牴鎹繃婊ゆ潯浠跺姩鎬佽皟鏁村浘缁撴瀯
pub struct DigraIndex {
    /// 鑺傜偣 ID 鈫?杩囨护瀛楁鍊?    field_values: HashMap<u64, f64>,
    /// 閭绘帴琛?    adjacency: HashMap<u64, Vec<u64>>,
    /// 鏄惁闇€瑕侀噸寤?    needs_rebuild: bool,
    /// 鎻掑叆璁℃暟锛堣Е鍙戦噸寤洪槇鍊硷級
    insert_count: u64,
    /// 閲嶅缓闃堝€?    rebuild_threshold: u64,
}

impl Default for DigraIndex {
    fn default() -> Self {
        Self {
            field_values: HashMap::new(),
            adjacency: HashMap::new(),
            needs_rebuild: false,
            insert_count: 0,
            rebuild_threshold: 1000,
        }
    }
}

impl DigraIndex {
    pub fn new() -> Self { Self::default() }

    /// 鎻掑叆鑺傜偣锛堝閲忥級
    pub fn insert(&mut self, id: u64, field_value: f64, neighbors: &[u64]) {
        self.field_values.insert(id, field_value);
        self.adjacency.insert(id, neighbors.to_vec());

        // 鏇存柊閭诲眳鐨勫弽鍚戣竟
        for &neighbor in neighbors {
            self.adjacency.entry(neighbor).or_default().push(id);
        }

        self.insert_count += 1;
        if self.insert_count >= self.rebuild_threshold {
            self.needs_rebuild = true;
        }
    }

    /// 鑼冨洿杩囨护鎼滅储
    ///
    /// 杩斿洖婊¤冻杩囨护鏉′欢鐨勮妭鐐?ID
    pub fn range_search(&self, filter: &RangeFilter) -> Vec<u64> {
        self.field_values.iter()
            .filter(|(_, &v)| v >= filter.low && v <= filter.high)
            .map(|(&id, _)| id)
            .collect()
    }

    /// 鏌ヨ鎰熺煡鍥鹃噸鏋?    ///
    /// 鏍规嵁鏈€杩戞煡璇㈢殑鑼冨洿妯″紡璋冩暣鍥捐繛鎺?    pub fn rebuild_for_range(&mut self, _low: f64, _high: f64) {
        // 绠€鍖栵細鏍囪闇€瑕侀噸寤?        // 瀹為檯瀹炵幇浼氭牴鎹煡璇㈣寖鍥撮噸鏂扮粍缁囬偦灞?        self.needs_rebuild = false;
        self.insert_count = 0;
    }

    /// 鏄惁闇€瑕侀噸寤?    pub fn should_rebuild(&self) -> bool {
        self.needs_rebuild
    }
}

fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    let norm_a: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let norm_b: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm_a > 0.0 && norm_b > 0.0 { dot / (norm_a * norm_b) } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_gnn_rag() {
        let mut retriever = GnnRagRetriever::new(2);

        // 娣诲姞鑺傜偣
        retriever.add_node(GraphNode { id: 1, embedding: vec![1.0, 0.0, 0.0], label: "A".into() });
        retriever.add_node(GraphNode { id: 2, embedding: vec![0.9, 0.1, 0.0], label: "B".into() });
        retriever.add_node(GraphNode { id: 3, embedding: vec![0.0, 0.0, 1.0], label: "C".into() });

        // 娣诲姞杈?        retriever.add_edge(GraphEdge { source: 1, target: 2, relation: "related".into(), weight: 1.0 });
        retriever.add_edge(GraphEdge { source: 2, target: 3, relation: "related".into(), weight: 0.5 });

        // 杩愯 GNN
        retriever.run_gnn();

        // 鏌ヨ
        let query = vec![1.0, 0.0, 0.0];
        let results = retriever.retrieve(&query, 2);
        assert!(!results.is_empty());
    }

    #[test]
    fn test_differentiable_retriever() {
        let mut dr = DifferentiableRetriever::new(5);
        let scores = vec![0.9, 0.7, 0.3, 0.1, 0.5];

        let probs = dr.gumbel_softmax_sample(&scores);
        assert_eq!(probs.len(), 5);

        let labels = vec![1.0, 0.8, 0.0, 0.0, 0.3];
        dr.update(&probs, &labels);
    }

    #[test]
    fn test_digra() {
        let mut index = DigraIndex::new();

        index.insert(1, 10.0, &[2, 3]);
        index.insert(2, 20.0, &[1]);
        index.insert(3, 30.0, &[1]);

        let results = index.range_search(&RangeFilter { field: "value".into(), low: 15.0, high: 25.0 });
        assert_eq!(results.len(), 1);
        assert!(results.contains(&2));
    }
}
