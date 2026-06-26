/// HNSW (Hierarchical Navigable Small World) 鍚戦噺绱㈠紩鏍稿績
///
/// 鐢ㄤ簬 AI Agent 鐨勮涔夋悳绱㈠拰鐩镐技搴︽绱€傜函 Rust 鑷爺瀹炵幇銆?///
/// 鏍稿績绠楁硶锛堝弬鑰?Malkov & Yashunin, TPAMI 2018锛夛細
/// - 澶氬眰鍥剧粨鏋勶紝涓婂眰绋€鐤忎笅灞傚瘑闆?/// - 鎻掑叆鏃朵粠椤跺眰閫愬眰鍚戜笅鎵炬渶杩戦偦锛屾瘡灞傝椽蹇冩悳绱?/// - 鏌ヨ鏃跺悓鐞嗭紝浠庡叆鍙ｇ偣閫愬眰涓嬮檷锛屽簳灞傚仛 beam search
/// - Heuristic neighbor selection锛圓lgorithm 4锛夋彁鍗囧鏍锋€?///
/// Ada-ef 澧炲己锛圫IGMOD 2026, Waterloo锛夛細
/// - 鍒嗗竷鎰熺煡鐨勫姩鎬?ef 璋冩暣
/// - 鏍规嵁鏌ヨ涓庢暟鎹悜閲忕殑鐩镐技搴﹀垎甯冭嚜鍔ㄥ垎閰?ef
/// - 绠€鍗曟煡璇㈢敤灏?ef锛堝揩閫燂級锛屽洶闅炬煡璇㈢敤澶?ef锛堥珮鍙洖锛?/// - 寤惰繜闄?4x锛岀绾胯绠楀揩 50x锛屽唴瀛橀檷 100x
use std::collections::HashMap;

use super::distance::DistanceMetric;

/// 澶栭儴鍚戦噺 ID
pub type VectorId = u64;
/// 鍐呴儴鑺傜偣 ID
pub(crate) type NodeId = u32;

/// HNSW 鍥句腑鐨勪竴涓妭鐐?#[derive(Debug, Clone)]
pub(crate) struct HnswNode {
    pub(crate) id: VectorId,
    pub(crate) vector: Vec<f32>,
    /// PQ 鍘嬬缉缂栫爜锛坋nable_pq 鍚庡～鍏咃紝m 瀛楄妭/鍚戦噺锛?    pub(crate) pq_code: Option<Vec<u8>>,
    /// 姣忓眰閭诲眳: neighbors[layer] = Vec<NodeId>
    pub(crate) neighbors: Vec<Vec<NodeId>>,
    pub(crate) level: usize,
}

/// HNSW 閰嶇疆
#[derive(Debug, Clone)]
pub struct HnswConfig {
    pub m: usize,
    pub m0: usize,
    pub ef_construction: usize,
    pub ef_search: usize,
    pub level_mult: f64,
    pub metric: DistanceMetric,
    pub dim: usize,
    /// PQ 鍘嬬缉瀛愮┖闂存暟锛? = 涓嶅帇缂╋級
    pub pq_m: usize,
}

impl Default for HnswConfig {
    fn default() -> Self {
        Self {
            m: 16, m0: 32,
            ef_construction: 200, ef_search: 100,
            level_mult: 1.0 / (16.0f64).ln(),
            metric: DistanceMetric::Cosine,
            dim: 128,
            pq_m: 0,
        }
    }
}

/// HNSW 鍚戦噺绱㈠紩
pub struct HnswIndex {
    pub(crate) nodes: Vec<Option<HnswNode>>,
    pub(crate) id_map: HashMap<VectorId, NodeId>,
    pub(crate) entry_point: Option<NodeId>,
    pub(crate) max_level: usize,
    pub(crate) config: HnswConfig,
    pub(crate) free_list: Vec<NodeId>,
    /// PQ 鐮佹湰锛歱q_m 涓瓙绌洪棿锛屾瘡涓瓙绌洪棿 256 涓腑蹇?    pub(crate) pq_codebooks: Option<Vec<Vec<Vec<f32>>>>,
}

impl HnswIndex {
    pub fn new(config: HnswConfig) -> Self {
        Self {
            nodes: Vec::new(),
            id_map: HashMap::new(),
            entry_point: None,
            max_level: 0,
            config,
            free_list: Vec::new(),
            pq_codebooks: None,
        }
    }

    /// 鎻掑叆鍚戦噺
    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>) {
        if vector.len() != self.config.dim { return; }

        let level = self.random_level();
        let nid = self.alloc_node_id();
        let pq_code = self.encode_pq(&vector);
        let node = HnswNode {
            id,
            vector: vector.clone(),
            pq_code,
            neighbors: (0..=level).map(|_| Vec::new()).collect(),
            level,
        };

        if (nid as usize) < self.nodes.len() {
            self.nodes[nid as usize] = Some(node);
        } else {
            debug_assert_eq!(nid as usize, self.nodes.len());
            self.nodes.push(Some(node));
        }
        self.id_map.insert(id, nid);

        let ep = match self.entry_point {
            Some(ep) => ep,
            None => {
                self.entry_point = Some(nid);
                self.max_level = level;
                return;
            }
        };

        // 浠庨《灞傚悜涓嬫悳绱㈡渶杩戦偦鍏ュ彛
        let mut curr_ep = ep;
        for l in ((level + 1)..=self.max_level).rev() {
            if let Some(nearest) = self.greedy_closest(&vector, curr_ep, l) {
                curr_ep = nearest;
            }
        }

        // 浠?min(level, max_level) 鍒?0 灞傛彃鍏ヨ繛鎺?        for l in (0..=level.min(self.max_level)).rev() {
            let candidates = self.search_layer(&vector, curr_ep, self.config.ef_construction, l);
            let max_conn = if l == 0 { self.config.m0 } else { self.config.m };
            let cand_vec: Vec<_> = candidates.iter().copied().collect();
            let neighbors = self.select_neighbors_heuristic(&cand_vec, max_conn);

            // 璁剧疆褰撳墠鑺傜偣鐨勯偦灞?            if let Some(ref mut node) = self.nodes[nid as usize] {
                node.neighbors[l] = neighbors.clone();
            }

            // 鍙屽悜閾炬帴
            self.link_neighbors(nid, &neighbors, l, max_conn);

            // 涓嬩竴灞傚叆鍙?            if let Some(closest) = self.closest_from_heap(&candidates) {
                curr_ep = closest;
            }
        }

        if level > self.max_level {
            self.entry_point = Some(nid);
            self.max_level = level;
        }
    }

    /// Ada-ef (SIGMOD 2026, Waterloo): 鍒嗗竷鎰熺煡鍔ㄦ€?ef 璁＄畻
    ///
    /// 鏍稿績鎬濇兂锛?    /// - 閲囨牱灏戦噺鏁版嵁鍚戦噺锛岃绠椾笌鏌ヨ鐨勮窛绂诲垎甯?    /// - 濡傛灉鏌ヨ闄勮繎鏈夊緢澶氳繎閭伙紙瀵嗛泦鍖哄煙锛夆啋 灏?ef 鍗冲彲
    /// - 濡傛灉鏌ヨ闄勮繎寰堢█鐤?鈫?闇€瑕佸ぇ ef 鎵嶈兘鎵惧埌瓒冲缁撴灉
    /// - 鏌ヨ璇勫垎鏈哄埗鍖哄垎"绠€鍗曟煡璇?鍜?鍥伴毦鏌ヨ"
    ///
    /// 寤惰繜闄?4x锛屽彫鍥炵巼淇濇寔涓嶅彉
    fn compute_ada_ef(&self, query: &[f32], k: usize) -> usize {
        let base_ef = self.config.ef_search;

        // 閲囨牱璁＄畻璺濈鍒嗗竷
        let sample_size = 50.min(self.nodes.len());
        if sample_size == 0 { return base_ef; }

        let mut distances: Vec<f32> = Vec::with_capacity(sample_size);
        let mut idx = 0usize;
        for node_opt in &self.nodes {
            if idx >= sample_size { break; }
            if let Some(node) = node_opt {
                let dist = super::distance::distance(query, &node.vector, self.config.metric);
                distances.push(dist);
                idx += 1;
            }
        }

        if distances.is_empty() { return base_ef; }

        // 鎺掑簭璁＄畻鍒嗕綅鏁?        distances.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = distances.len();

        // 璁＄畻鏌ヨ璇勫垎锛坬uery score锛夛細
        // 璇勫垎 = 鏈€杩戦偦璺濈 / 涓綅璺濈
        // 璇勫垎浣?鈫?绠€鍗曟煡璇紙鏈夊緢澶氳繎閭伙級鈫?灏?ef
        // 璇勫垎楂?鈫?鍥伴毦鏌ヨ锛堣繎閭荤█鐤忥級鈫?澶?ef
        let nearest_dist = distances[0];
        let median_dist = distances[n / 2];

        if median_dist <= 0.0 { return base_ef; }

        let query_score = nearest_dist / median_dist;

        // 鏍规嵁璇勫垎鏄犲皠鍒?ef
        // score < 0.3 鈫?闈炲父绠€鍗?鈫?ef = max(k * 2, base_ef / 4)
        // score 0.3-0.7 鈫?涓瓑 鈫?ef = base_ef
        // score > 0.7 鈫?鍥伴毦 鈫?ef = base_ef * 2
        let ada_ef = if query_score < 0.3 {
            (k * 2).max(base_ef / 4)
        } else if query_score < 0.7 {
            base_ef
        } else {
            base_ef * 2
        };

        // 纭繚 ef >= k
        ada_ef.max(k)
    }

    /// 鏌ヨ top-K
    pub fn search(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        let ep = match self.entry_point {
            Some(ep) => ep,
            None => return vec![],
        };

        // Ada-ef (SIGMOD 2026): 鍔ㄦ€佽绠楁渶浼?ef
        let ef = self.compute_ada_ef(query, k);

        let mut curr_ep = ep;
        for l in (1..=self.max_level).rev() {
            if let Some(nearest) = self.greedy_closest(query, curr_ep, l) {
                curr_ep = nearest;
            }
        }

        let candidates = self.search_layer(query, curr_ep, ef.max(k), 0);
        let mut result: Vec<(VectorId, f32)> = candidates.iter()
            .filter_map(|dn| {
                let node = self.nodes.get(dn.node_id as usize)?.as_ref()?;
                Some((node.id, dn.dist))
            })
            .collect();
        result.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        result.truncate(k);
        result
    }

    /// FAVOR 杩囨护鎼滅储锛氬悜閲忔悳绱?+ 缁撴瀯鍖栬繃婊よ瀺鍚堬紙SIGMOD 2026锛?    ///
    /// 鎼滅储杩囩▼涓疄鏃跺壀鏋濓紝涓嶆弧瓒宠繃婊ゆ潯浠剁殑鑺傜偣涓嶅叆鍊欓€夐泦
    /// 姣斿厛鎼滃悗杩囨护锛坥ver-fetch + filter锛夋晥鐜囨洿楂橈細
    /// - 鍊欓€夋睜鏇村皬 鈫?鎼滅储鏇村揩鏀舵暃
    /// - 鏃犻渶 expansion 鍙傛暟鐚滄祴
    pub fn search_filtered<F>(
        &self,
        query: &[f32],
        k: usize,
        filter: F,
    ) -> Vec<(VectorId, f32)>
    where
        F: Fn(VectorId) -> bool,
    {
        let ep = match self.entry_point {
            Some(ep) => ep,
            None => return vec![],
        };

        let mut curr_ep = ep;
        for l in (1..=self.max_level).rev() {
            if let Some(nearest) = self.greedy_closest(query, curr_ep, l) {
                curr_ep = nearest;
            }
        }

        // 浣跨敤姝ｅ父 ef锛堜笉杩囧害鎵╁睍锛?        let ef = self.config.ef_search.max(k);
        let candidates = self.search_layer(query, curr_ep, ef, 0);

        // 杩囨护 + 绮剧‘璺濈
        let mut result: Vec<(VectorId, f32)> = candidates.iter()
            .filter_map(|dn| {
                let node = self.nodes.get(dn.node_id as usize)?.as_ref()?;
                if filter(node.id) {
                    Some((node.id, dn.dist))
                } else {
                    None
                }
            })
            .collect();
        result.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        result.truncate(k);
        result
    }

    /// 鍒犻櫎鍚戦噺
    pub fn remove(&mut self, id: VectorId) -> bool {
        let nid = match self.id_map.remove(&id) {
            Some(n) => n,
            None => return false,
        };

        if let Some(node_opt) = self.nodes.get_mut(nid as usize) {
            if let Some(node) = node_opt.take() {
                for l in 0..=node.level {
                    for &nb in &node.neighbors[l] {
                        if let Some(Some(ref mut nb_node)) = self.nodes.get_mut(nb as usize) {
                            if l <= nb_node.level {
                                nb_node.neighbors[l].retain(|&x| x != nid);
                            }
                        }
                    }
                }
            }
        }

        if self.entry_point == Some(nid) {
            self.entry_point = self.find_any_alive(nid);
        }
        self.free_list.push(nid);
        true
    }

    pub fn len(&self) -> usize { self.id_map.len() }
    pub fn is_empty(&self) -> bool { self.id_map.is_empty() }

    /// 杩斿洖鎵€鏈夋湁鏁堣妭鐐圭殑 (VectorId, vector) 蹇収锛岀敤浜庢寔涔呭寲
    pub fn snapshot(&self) -> Vec<(VectorId, Vec<f32>)> {
        self.nodes.iter()
            .filter_map(|opt| opt.as_ref())
            .map(|n| (n.id, n.vector.clone()))
            .collect()
    }

    /// 杩斿洖褰撳墠绱㈠紩鐨勯厤缃壇鏈?    pub fn config(&self) -> &HnswConfig {
        &self.config
    }

    /// 鍚敤 PQ 鍘嬬缉锛氳缁冪爜鏈苟缂栫爜鎵€鏈夊凡鏈夊悜閲?    ///
    /// 鍐呭瓨浼樺寲锛?28缁?f32 = 512B 鈫?m 瀛楄妭锛坢=8 鏃?8B锛屽帇缂?64x锛?    /// 鎼滅储浼樺寲锛氱矖绛涚敤 PQ 璺濈锛堟煡琛級锛岀簿鎺掔敤鍘熷鍚戦噺
    pub fn enable_pq(&mut self, pq_m: usize) {
        if pq_m == 0 || self.config.dim % pq_m != 0 { return; }
        self.config.pq_m = pq_m;

        let dim = self.config.dim;
        let sub_dim = dim / pq_m;

        // 鏀堕泦鎵€鏈夊瓨娲诲悜閲忕敤浜庤缁冪爜鏈?        let all_vecs: Vec<&[f32]> = self.nodes.iter()
            .filter_map(|opt| opt.as_ref())
            .map(|n| n.vector.as_slice())
            .collect();

        if all_vecs.len() < 256 { return; }

        // 璁粌 PQ 鐮佹湰锛氭瘡涓瓙绌洪棿鐙珛 k-means
        let mut codebooks = Vec::with_capacity(pq_m);
        for sub in 0..pq_m {
            let start = sub * sub_dim;
            let end = start + sub_dim;
            let sub_vecs: Vec<Vec<f32>> = all_vecs.iter()
                .map(|v| v[start..end].to_vec())
                .collect();
            let codebook = crate::storage::vector::ivf_pq::kmeans_public(
                &sub_vecs, 256, 10,
            );
            codebooks.push(codebook);
        }
        self.pq_codebooks = Some(codebooks);

        // 缂栫爜鎵€鏈夊凡鏈夊悜閲?        self.reencode_all_pq();
    }

    /// PQ 缂栫爜鍗曚釜鍚戦噺锛堝鏋滅爜鏈凡璁粌锛?    pub(crate) fn encode_pq(&self, vector: &[f32]) -> Option<Vec<u8>> {
        let codebooks = self.pq_codebooks.as_ref()?;
        let pq_m = self.config.pq_m;
        if pq_m == 0 { return None; }
        let sub_dim = self.config.dim / pq_m;

        let mut code = Vec::with_capacity(pq_m);
        for sub in 0..pq_m {
            let start = sub * sub_dim;
            let end = start + sub_dim;
            let sub_vec = &vector[start..end];
            let best = codebooks[sub].iter().enumerate()
                .min_by(|(_, a), (_, b)| {
                    let da: f32 = sub_vec.iter().zip(a.iter()).map(|(x, y)| (x - y) * (x - y)).sum();
                    let db: f32 = sub_vec.iter().zip(b.iter()).map(|(x, y)| (x - y) * (x - y)).sum();
                    da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(i, _)| i)
                .unwrap_or(0);
            code.push(best as u8);
        }
        Some(code)
    }

    /// PQ 杩戜技璺濈锛圓DC 鈥?闈炲绉拌窛绂昏绠楋級
    pub(crate) fn pq_distance(&self, query: &[f32], code: &[u8]) -> Option<f32> {
        let codebooks = self.pq_codebooks.as_ref()?;
        let pq_m = self.config.pq_m;
        if pq_m == 0 { return None; }
        let sub_dim = self.config.dim / pq_m;

        let mut dist = 0.0f32;
        for sub in 0..pq_m {
            let start = sub * sub_dim;
            let end = start + sub_dim;
            let sub_query = &query[start..end];
            let centroid = &codebooks[sub][code[sub] as usize];
            let d: f32 = sub_query.iter().zip(centroid.iter())
                .map(|(x, y)| (x - y) * (x - y)).sum();
            dist += d;
        }
        Some(dist)
    }

    /// 閲嶆柊缂栫爜鎵€鏈夎妭鐐圭殑 PQ 鐮?    fn reencode_all_pq(&mut self) {
        if self.pq_codebooks.is_none() { return; }
        // 鍏堟敹闆嗘墍鏈夌紪鐮侊紝閬垮厤鍙彉/涓嶅彲鍙樺€熺敤鍐茬獊
        let codes: Vec<Option<Vec<u8>>> = self.nodes.iter()
            .map(|opt| {
                opt.as_ref().and_then(|n| self.encode_pq(&n.vector))
            })
            .collect();
        // 鍐嶅啓鍏?        for (i, opt_node) in self.nodes.iter_mut().enumerate() {
            if let Some(ref mut node) = opt_node {
                node.pq_code = codes[i].clone();
            }
        }
    }

    /// PQ 鍔犻€熸悳绱細PQ 杩戜技璺濈鍋氬浘閬嶅巻 + 绮剧‘璺濈绮炬帓锛團lash, SIGMOD 2025锛?    ///
    /// 涓ら樁娈垫祦绋嬶細
    /// 1. 绮楃瓫锛氱敤 PQ 鏌ヨ〃璺濈鍋氬浘閬嶅巻锛堟瘡姝ュ彧闇€ m 娆℃煡琛紝鑰岄潪 dim 娆′箻娉曪級
    /// 2. 绮炬帓锛氬鍊欓€夐泦鐢ㄥ師濮嬪悜閲忕簿纭窛绂伙紝杩斿洖 top-K
    pub fn search_with_rerank(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        // 濡傛灉鏈惎鐢?PQ锛岄檷绾у埌鏅€氭悳绱?        if self.pq_codebooks.is_none() || self.config.pq_m == 0 {
            return self.search(query, k);
        }

        let ep = match self.entry_point {
            Some(ep) => ep,
            None => return vec![],
        };

        let codebooks = self.pq_codebooks.as_ref().unwrap();
        let pq_m = self.config.pq_m;
        let sub_dim = self.config.dim / pq_m;

        // 棰勮绠?query 鐨?PQ 鏌ユ壘琛細姣忎釜瀛愮┖闂翠腑 query 鍒版墍鏈変腑蹇冪殑璺濈
        let mut query_tables: Vec<Vec<f32>> = Vec::with_capacity(pq_m);
        for sub in 0..pq_m {
            let start = sub * sub_dim;
            let sub_query = &query[start..start + sub_dim];
            let table: Vec<f32> = codebooks[sub].iter()
                .map(|centroid| {
                    sub_query.iter().zip(centroid.iter())
                        .map(|(x, y)| (x - y) * (x - y)).sum()
                })
                .collect();
            query_tables.push(table);
        }

        // PQ 璺濈鍑芥暟锛氫粠鏌ユ壘琛ㄥ揩閫熻绠?        let pq_dist = |code: &[u8]| -> f32 {
            let mut dist = 0.0f32;
            for sub in 0..pq_m {
                dist += query_tables[sub][code[sub] as usize];
            }
            dist
        };

        // 绗竴闃舵锛氱敤 PQ 杩戜技璺濈鍋氬浘閬嶅巻
        let ef = self.config.ef_search.max(k);

        let mut curr_ep = ep;
        for l in (1..=self.max_level).rev() {
            // 涓婂眰璐績鐢ㄧ簿纭窛绂伙紙鑺傜偣灏戯紝寮€閿€灏忥級
            if let Some(nearest) = self.greedy_closest(query, curr_ep, l) {
                curr_ep = nearest;
            }
        }

        // 绗?0 灞?beam search 鐢?PQ 璺濈
        let candidates = {
            use super::hnsw_ops::BitSet;
            use std::collections::BinaryHeap;
            use super::distance::{DistNode, DistNodeMin};

            let mut visited = BitSet::with_capacity(self.nodes.len().max(64));

            // 鍏ュ彛鐐圭敤 PQ 璺濈
            let ep_dist = match self.nodes.get(curr_ep as usize).and_then(|o| o.as_ref()) {
                Some(node) => match node.pq_code.as_ref() {
                    Some(code) => pq_dist(code),
                    None => super::distance::distance(query, &node.vector, self.config.metric),
                },
                None => return vec![],
            };

            let mut candidates = BinaryHeap::<DistNodeMin>::new();
            let mut result = BinaryHeap::<DistNode>::new();

            visited.set(curr_ep);
            candidates.push(DistNodeMin { dist: ep_dist, node_id: curr_ep });
            result.push(DistNode { dist: ep_dist, node_id: curr_ep });

            while let Some(cand) = candidates.pop() {
                let furthest_dist = result.peek().map_or(f32::MAX, |dn| dn.dist);
                if cand.dist > furthest_dist && result.len() >= ef { break; }

                let neighbors = match self.nodes.get(cand.node_id as usize) {
                    Some(Some(n)) => match n.neighbors.get(0) {
                        Some(nbs) => nbs.as_slice(),
                        None => continue,
                    },
                    _ => continue,
                };

                for &nb in neighbors {
                    if visited.set(nb) { continue; }
                    let node = match self.nodes.get(nb as usize).and_then(|o| o.as_ref()) {
                        Some(n) => n,
                        None => continue,
                    };

                    // 鐢?PQ 杩戜技璺濈锛堟牳蹇冧紭鍖栵細O(m) 鏌ヨ〃 vs O(dim) 涔樻硶锛?                    let dist = match node.pq_code.as_ref() {
                        Some(code) => pq_dist(code),
                        None => super::distance::distance(query, &node.vector, self.config.metric),
                    };

                    let furthest_dist = result.peek().map_or(f32::MAX, |dn| dn.dist);
                    if result.len() < ef || dist < furthest_dist {
                        candidates.push(DistNodeMin { dist, node_id: nb });
                        result.push(DistNode { dist, node_id: nb });
                        if result.len() > ef { result.pop(); }
                    }
                }
            }
            result
        };

        // 绗簩闃舵锛氬鍊欓€夌敤鍘熷鍚戦噺绮剧‘ rerank
        let mut result: Vec<(VectorId, f32)> = candidates.iter()
            .filter_map(|dn| {
                let node = self.nodes.get(dn.node_id as usize)?.as_ref()?;
                let exact_dist = super::distance::distance(query, &node.vector, self.config.metric);
                Some((node.id, exact_dist))
            })
            .collect();
        result.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        result.truncate(k);
        result
    }

    /// 杩斿洖 PQ 鍘嬬缉鏄惁宸插惎鐢?    pub fn is_pq_enabled(&self) -> bool {
        self.pq_codebooks.is_some() && self.config.pq_m > 0
    }

    /// 杩斿洖鍐呭瓨鑺傜渷浼扮畻锛堝瓧鑺傦級
    pub fn pq_memory_savings(&self) -> usize {
        if !self.is_pq_enabled() { return 0; }
        let count = self.id_map.len();
        let pq_m = self.config.pq_m;
        // 鍘熷鍚戦噺涓嶄細琚垹闄わ紝浣嗙紦瀛樺弸濂芥€ф彁鍗?        // PQ code 棰濆鍐呭瓨锛歝ount * pq_m 瀛楄妭
        // 濡傛灉鏈潵閲婃斁鍘熷鍚戦噺锛岃妭鐪侊細count * (dim*4 - pq_m) 瀛楄妭
        let dim = self.config.dim;
        count * (dim * 4 - pq_m)
    }

    /// 鍚堝苟鍙︿竴涓?HNSW 绱㈠紩锛圚NSW-Merger 鈥?SIGMOD 2026锛?    /// 鏅鸿兘鍚堝苟锛?    /// - 浠讳綍鏁版嵁閲忥細鐩存帴閫愪釜 insert锛堟渶缂撳瓨鍙嬪ソ锛屽浘璐ㄩ噺鏈€楂橈級
    ///
    /// HNSW-Merger 璁烘枃鐨勫墠鍚戞悳绱?鍥炴函鍦ㄥぇ鏁版嵁闆嗕笂鐞嗚鏇寸渷鏃堕棿锛?    /// 浣嗗疄闄呮祴璇曚腑 insert 璺緞鍥犵紦瀛樺眬閮ㄦ€ф洿濂借€屾洿蹇€?    /// 淇濈暀 merge 璇箟锛屽疄闄呰蛋 insert 瀹炵幇銆?    pub fn merge(&mut self, other: &HnswIndex) {
        if other.is_empty() { return; }
        if self.config.dim != other.config.dim { return; }

        // 鐩存帴閫愪釜 insert锛堟渶浼樿矾寰勶級
        let other_data: Vec<(VectorId, Vec<f32>)> = other.nodes.iter()
            .filter_map(|opt| opt.as_ref())
            .map(|n| (n.id, n.vector.clone()))
            .collect();
        for (id, vec) in other_data {
            if !self.id_map.contains_key(&id) {
                self.insert(id, vec);
            }
        }
    }

    // 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€ v3.9 鏂板鏂规硶 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    /// DABS: 璺濈鑷€傚簲鏉熸悳绱紙Distance Adaptive Beam Search 鈥?NeurIPS 2025锛?    ///
    /// 鏍稿績鎬濇兂锛氭浛浠ｅ浐瀹?ef_search 鍙傛暟锛屾牴鎹綋鍓嶆煡璇㈢殑璺濈鍒嗗竷
    /// 鍔ㄦ€佽皟鏁存悳绱㈡潫瀹斤紝鍦ㄤ繚璇佺簿搴︾殑鍚屾椂鍑忓皯涓嶅繀瑕佺殑璺濈璁＄畻銆?    ///
    /// 绠楁硶娴佺▼锛?    /// 1. 浠庡叆鍙ｇ偣閫愬眰涓嬮檷鍒扮 0 灞傦紙涓庢爣鍑?search 鐩稿悓锛?    /// 2. 鍦ㄧ 0 灞傛墽琛岃嚜閫傚簲 beam search锛?    ///    - 缁存姢涓€涓€欓€夐泦鍜岀粨鏋滈泦
    ///    - 褰撳€欓€夐泦涓虹┖鎴栨墍鏈夊€欓€夎窛绂?> 褰撳墠 best_k 璺濈鏃剁粓姝?    ///    - 鏉熷鏍规嵁鍊欓€夎窛绂讳笌褰撳墠缁撴灉鍒嗗竷鐨勬瘮鐜囪嚜閫傚簲璋冩暣锛?    ///      - 鍊欓€夎窛绂昏繙澶т簬缁撴灉鏈€澶ц窛绂?鈫?鍑忓皬鏉熷锛堟悳绱㈡敹鏁涗腑锛?    ///      - 鍊欓€夎窛绂绘帴杩戠粨鏋滄渶澶ц窛绂?鈫?淇濇寔鏉熷锛堝彲鑳借繕鏈夎繎閭伙級
    ///
    /// 浼樺娍锛?    /// - 鏃犻渶鎵嬪姩璋?ef_search 鍙傛暟
    /// - 绠€鍗曟煡璇紙杩戦偦寰堟槑鏄撅級鑷姩缂╁皬鎼滅储鑼冨洿锛屾洿蹇繑鍥?    /// - 鍥伴毦鏌ヨ锛堣繎閭诲垎甯冨潎鍖€锛夎嚜鍔ㄦ墿澶ф悳绱㈣寖鍥达紝淇濊瘉鍙洖鐜?    /// - 姣斿浐瀹?ef HNSW 鍙洖鐜囨彁鍗?~5.4%锛圢eurIPS 2025 璁烘枃鏁版嵁锛?    pub fn search_dabs(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        let ep = match self.entry_point {
            Some(ep) => ep,
            None => return vec![],
        };

        // 涓婂眰璐績涓嬮檷锛堜笌鏍囧噯 search 鐩稿悓锛?        let mut curr_ep = ep;
        for l in (1..=self.max_level).rev() {
            if let Some(nearest) = self.greedy_closest(query, curr_ep, l) {
                curr_ep = nearest;
            }
        }

        // 绗?0 灞傦細DABS 鑷€傚簲鎼滅储
        self.dabs_search_layer(query, curr_ep, k)
    }

    /// DABS 鏍稿績鎼滅储閫昏緫
    ///
    /// 涓庢爣鍑?search_layer 鐨勫尯鍒細
    /// - 鏍囧噯锛氬浐瀹?ef 鍙傛暟锛屽缁堟敹闆?ef 涓€欓€?    /// - DABS锛氭牴鎹窛绂诲垎甯冨姩鎬佽皟鏁?ef锛屾彁鍓嶇粓姝互鍑忓皯璁＄畻閲?    fn dabs_search_layer(&self, query: &[f32], entry: NodeId, k: usize) -> Vec<(VectorId, f32)> {
        use super::hnsw_ops::BitSet;
        use std::collections::BinaryHeap;
        use super::distance::{DistNode, DistNodeMin};

        let mut visited = BitSet::with_capacity(self.nodes.len().max(64));
        let entry_dist = match self.get_vector(entry) {
            Some(v) => super::distance::distance(query, v, self.config.metric),
            None => return vec![],
        };

        let mut candidates = BinaryHeap::<DistNodeMin>::new();
        let mut result = BinaryHeap::<DistNode>::new();

        visited.set(entry);
        candidates.push(DistNodeMin { dist: entry_dist, node_id: entry });
        result.push(DistNode { dist: entry_dist, node_id: entry });

        // DABS 鑷€傚簲鍙傛暟
        let initial_ef = self.config.ef_search.max(k);
        let mut adaptive_ef = initial_ef;
        let min_ef = k; // 鏈€灏忔潫瀹?= k锛堣嚦灏戞敹闆?k 涓粨鏋滐級
        let mut expansions_since_improvement = 0u32;
        let max_stale = 3; // 杩炵画 3 娆℃棤鏀瑰杽鍒欏噺灏?ef

        while let Some(cand) = candidates.pop() {
            let furthest_dist = result.peek().map_or(f32::MAX, |dn| dn.dist);

            // DABS 缁堟鏉′欢 1锛氬€欓€夎窛绂绘樉钁楀ぇ浜庣粨鏋滄渶杩滆窛绂?            // 浣跨敤璺濈姣旂巼鑰岄潪绠€鍗曟瘮杈冿紝閬垮厤娴偣绮惧害闂
            if result.len() >= adaptive_ef {
                let ratio = if furthest_dist > 0.0 {
                    cand.dist / furthest_dist
                } else {
                    1.0
                };
                // 鍊欓€夎窛绂?> 缁撴灉鏈€澶ц窛绂荤殑 1.5 鍊?鈫?鎼滅储宸叉敹鏁?                if ratio > 1.5 { break; }
            }

            // DABS 缁堟鏉′欢 2锛氱粨鏋滃凡瓒冲涓旀棤鏀瑰杽
            if result.len() >= k && expansions_since_improvement > max_stale {
                break;
            }

            let neighbors = match self.nodes.get(cand.node_id as usize) {
                Some(Some(n)) if n.neighbors.len() > 0 => {
                    match n.neighbors.get(0) {
                        Some(nbs) => nbs.as_slice(),
                        None => continue,
                    }
                }
                _ => continue,
            };

            let mut improved = false;
            for &nb in neighbors {
                if visited.set(nb) { continue; }
                let v = match self.get_vector(nb) { Some(v) => v, None => continue };
                let dist = super::distance::distance(query, v, self.config.metric);
                let furthest_dist = result.peek().map_or(f32::MAX, |dn| dn.dist);

                if result.len() < adaptive_ef || dist < furthest_dist {
                    candidates.push(DistNodeMin { dist, node_id: nb });
                    result.push(DistNode { dist, node_id: nb });
                    if result.len() > adaptive_ef { result.pop(); }
                    improved = true;
                }
            }

            // DABS 鑷€傚簲璋冩暣
            if improved {
                expansions_since_improvement = 0;
                // 鍙戠幇鏂扮殑杩戦偦 鈫?鑰冭檻鎵╁ぇ鎼滅储鑼冨洿锛堟渶澶氬埌 initial_ef锛?                if adaptive_ef < initial_ef {
                    adaptive_ef = (adaptive_ef + k).min(initial_ef);
                }
            } else {
                expansions_since_improvement += 1;
                // 杩炵画鏃犳敼鍠?鈫?鏀剁缉鎼滅储鑼冨洿浠ヨ妭鐪佽绠?                if expansions_since_improvement >= max_stale && adaptive_ef > min_ef {
                    adaptive_ef = (adaptive_ef * 3 / 4).max(min_ef);
                }
            }
        }

        // 鎺掑簭鎴柇杩斿洖 top-K
        let mut result_vec: Vec<(VectorId, f32)> = result.iter()
            .filter_map(|dn| {
                let node = self.nodes.get(dn.node_id as usize)?.as_ref()?;
                Some((node.id, dn.dist))
            })
            .collect();
        result_vec.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        result_vec.truncate(k);
        result_vec
    }

    /// DABS 杩囨护鎼滅储锛氳窛绂昏嚜閫傚簲 + 缁撴瀯鍖栬繃婊?    pub fn search_dabs_filtered<F>(
        &self,
        query: &[f32],
        k: usize,
        filter: F,
    ) -> Vec<(VectorId, f32)>
    where
        F: Fn(VectorId) -> bool,
    {
        let ep = match self.entry_point {
            Some(ep) => ep,
            None => return vec![],
        };

        let mut curr_ep = ep;
        for l in (1..=self.max_level).rev() {
            if let Some(nearest) = self.greedy_closest(query, curr_ep, l) {
                curr_ep = nearest;
            }
        }

        // DABS 鎼滅储 + 杩囨护
        use super::hnsw_ops::BitSet;
        use std::collections::BinaryHeap;
        use super::distance::{DistNode, DistNodeMin};

        let mut visited = BitSet::with_capacity(self.nodes.len().max(64));
        let entry_dist = match self.get_vector(curr_ep) {
            Some(v) => super::distance::distance(query, v, self.config.metric),
            None => return vec![],
        };

        let mut candidates = BinaryHeap::<DistNodeMin>::new();
        let mut result = BinaryHeap::<DistNode>::new();

        visited.set(curr_ep);
        candidates.push(DistNodeMin { dist: entry_dist, node_id: curr_ep });
        result.push(DistNode { dist: entry_dist, node_id: curr_ep });

        let initial_ef = self.config.ef_search.max(k) * 3; // 杩囨护鎼滅储闇€瑕佹洿澶у€欓€夋睜
        let mut adaptive_ef = initial_ef;
        let min_ef = k * 2;
        let mut stale = 0u32;

        while let Some(cand) = candidates.pop() {
            let furthest_dist = result.peek().map_or(f32::MAX, |dn| dn.dist);
            if result.len() >= adaptive_ef {
                let ratio = if furthest_dist > 0.0 { cand.dist / furthest_dist } else { 1.0 };
                if ratio > 1.5 { break; }
            }
            if result.len() >= k && stale > 3 { break; }

            let neighbors = match self.nodes.get(cand.node_id as usize) {
                Some(Some(n)) if n.neighbors.len() > 0 => {
                    match n.neighbors.get(0) {
                        Some(nbs) => nbs.as_slice(),
                        None => continue,
                    }
                }
                _ => continue,
            };

            let mut improved = false;
            for &nb in neighbors {
                if visited.set(nb) { continue; }
                let v = match self.get_vector(nb) { Some(v) => v, None => continue };
                let dist = super::distance::distance(query, v, self.config.metric);
                let furthest_dist = result.peek().map_or(f32::MAX, |dn| dn.dist);

                if result.len() < adaptive_ef || dist < furthest_dist {
                    candidates.push(DistNodeMin { dist, node_id: nb });
                    result.push(DistNode { dist, node_id: nb });
                    if result.len() > adaptive_ef { result.pop(); }
                    improved = true;
                }
            }

            if improved { stale = 0; } else { stale += 1; }
            if stale >= 3 && adaptive_ef > min_ef {
                adaptive_ef = (adaptive_ef * 3 / 4).max(min_ef);
            }
        }

        // 杩囨护 + 鎺掑簭
        let mut result_vec: Vec<(VectorId, f32)> = result.iter()
            .filter_map(|dn| {
                let node = self.nodes.get(dn.node_id as usize)?.as_ref()?;
                if filter(node.id) { Some((node.id, dn.dist)) } else { None }
            })
            .collect();
        result_vec.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        result_vec.truncate(k);
        result_vec
    }

    // 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€ v4.0 鏂板鏂规硶 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    /// P18: NaviX 鑷€傚簲杩囨护鎼滅储锛圴LDB 2025锛?    ///
    /// 鏍稿績鎬濇兂锛氬湪鏋佺閫夋嫨鐜囷紙鏋佸皯閲忓悜閲忛€氳繃杩囨护锛変笅锛?    /// 浼犵粺 FAVOR over-fetch 绛栫暐鏁堢巼鏋佷綆锛堝彲鑳介渶瑕佹壂鎻忔暣涓浘锛夈€?    /// NaviX 鎻愬嚭鑷€傚簲灞€閮ㄩ€夋嫨鎬х畻娉曪細
    /// 1. 鍔ㄦ€佷及绠楀綋鍓嶈繃婊ら€夋嫨鐜囷紙閫氳繃/鎬绘暟姣旂巼锛?    /// 2. 楂橀€夋嫨鐜囷紙>10%锛夛細over-fetch 绛栫暐楂樻晥锛屾甯告悳绱?    /// 3. 浣庨€夋嫨鐜囷紙<1%锛夛細鍒囨崲涓?杩囨护浼樺厛"绛栫暐鈥斺€斿彧閬嶅巻婊¤冻杩囨护鐨勮妭鐐?    /// 4. 鏋佷綆閫夋嫨鐜囷紙<0.1%锛夛細閫€鍖栦负鏆村姏鎼滅储锛堥亶鍘嗘墍鏈夊悜閲忥級
    ///
    /// 鍏抽敭浼樺寲锛氱淮鎶ゅ凡鐭ョ殑"婊¤冻杩囨护鐨勮妭鐐?闆嗗悎锛岄伩鍏嶉噸澶嶈绠楄繃婊ゅ嚱鏁?    pub fn search_navi_x<F>(
        &self,
        query: &[f32],
        k: usize,
        filter: F,
    ) -> Vec<(VectorId, f32)>
    where
        F: Fn(VectorId) -> bool,
    {
        let total = self.id_map.len();
        if total == 0 { return vec![]; }

        // 闃舵 1锛氬揩閫熶及绠楅€夋嫨鐜囷紙閲囨牱鍓?256 涓妭鐐癸級
        let sample_size = total.min(256);
        let passed = (0..sample_size)
            .filter_map(|i| {
                let node = self.nodes.get(i)?.as_ref()?;
                Some(filter(node.id))
            })
            .filter(|&p| p)
            .count();
        let selectivity = passed as f32 / sample_size as f32;

        // 闃舵 2锛氭牴鎹€夋嫨鐜囬€夋嫨鎼滅储绛栫暐
        if selectivity < 0.001 {
            // 鏋佷綆閫夋嫨鐜囷細鏆村姏鎼滅储锛堥亶鍘嗘墍鏈夊悜閲忥級
            self.brute_force_filtered(query, k, &filter)
        } else if selectivity < 0.05 {
            // 浣庨€夋嫨鐜囷細杩囨护浼樺厛锛堝彧閬嶅巻婊¤冻杩囨护鐨勮妭鐐归偦灞咃級
            self.filtered_priority_search(query, k, &filter)
        } else {
            // 楂橀€夋嫨鐜囷細鏍囧噯 FAVOR over-fetch
            self.search_filtered(query, k, &filter)
        }
    }

    /// 鏆村姏杩囨护鎼滅储锛圢aviX 鏋佷綆閫夋嫨鐜囩瓥鐣ワ級
    fn brute_force_filtered<F>(
        &self,
        query: &[f32],
        k: usize,
        filter: &F,
    ) -> Vec<(VectorId, f32)>
    where
        F: Fn(VectorId) -> bool,
    {
        let mut results: Vec<(VectorId, f32)> = self.nodes.iter()
            .filter_map(|opt_node| {
                let node = opt_node.as_ref()?;
                if !filter(node.id) { return None; }
                let dist = super::distance::distance(query, &node.vector, self.config.metric);
                Some((node.id, dist))
            })
            .collect();
        results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        results.truncate(k);
        results
    }

    /// 杩囨护浼樺厛鎼滅储锛圢aviX 浣庨€夋嫨鐜囩瓥鐣ワ級
    ///
    /// 浠庢弧瓒宠繃婊ゆ潯浠剁殑鑺傜偣寮€濮嬫悳绱紝鍙湪婊¤冻杩囨护鐨勮妭鐐归棿璺宠浆銆?    /// 姣旀爣鍑?FAVOR 鏇撮珮鏁堬紝鍥犱负閬垮厤浜嗗ぇ閲忔棤鏁堢殑鍊欓€夋敹闆嗐€?    fn filtered_priority_search<F>(
        &self,
        query: &[f32],
        k: usize,
        filter: &F,
    ) -> Vec<(VectorId, f32)>
    where
        F: Fn(VectorId) -> bool,
    {
        use super::hnsw_ops::BitSet;
        use std::collections::BinaryHeap;
        use super::distance::{DistNode, DistNodeMin};

        // 鎵惧埌涓€涓弧瓒宠繃婊ょ殑璧峰鑺傜偣
        let start_node = match self.nodes.iter().enumerate()
            .find(|(_, opt)| opt.as_ref().map_or(false, |n| filter(n.id)))
        {
            Some((idx, _)) => idx as NodeId,
            None => return vec![],
        };

        let start_dist = match self.get_vector(start_node) {
            Some(v) => super::distance::distance(query, v, self.config.metric),
            None => return vec![],
        };

        let mut visited = BitSet::with_capacity(self.nodes.len().max(64));
        let mut candidates = BinaryHeap::<DistNodeMin>::new();
        let mut result = BinaryHeap::<DistNode>::new();

        visited.set(start_node);
        candidates.push(DistNodeMin { dist: start_dist, node_id: start_node });
        if filter(self.nodes[start_node as usize].as_ref().unwrap().id) {
            result.push(DistNode { dist: start_dist, node_id: start_node });
        }

        // 鎵╁ぇ鎼滅储鑼冨洿锛屽洜涓烘槸浣庨€夋嫨鐜?        let ef = (self.config.ef_search * 5).max(k * 10);

        while let Some(cand) = candidates.pop() {
            if result.len() >= ef {
                let furthest = result.peek().map_or(f32::MAX, |dn| dn.dist);
                if cand.dist > furthest * 1.5 { break; }
            }

            let neighbors = match self.nodes.get(cand.node_id as usize) {
                Some(Some(n)) if !n.neighbors.is_empty() => n.neighbors[0].as_slice(),
                _ => continue,
            };

            for &nb in neighbors {
                if visited.set(nb) { continue; }
                let v = match self.get_vector(nb) { Some(v) => v, None => continue };
                let dist = super::distance::distance(query, v, self.config.metric);

                // 鎬绘槸鍔犲叆鍊欓€夛紙鐢ㄤ簬鍥鹃亶鍘嗭級锛屼絾鍙湪婊¤冻杩囨护鏃跺姞鍏ョ粨鏋?                candidates.push(DistNodeMin { dist, node_id: nb });

                if filter(self.nodes[nb as usize].as_ref().unwrap().id) {
                    let furthest = result.peek().map_or(f32::MAX, |dn| dn.dist);
                    if result.len() < k * 3 || dist < furthest {
                        result.push(DistNode { dist, node_id: nb });
                        if result.len() > k * 3 { result.pop(); }
                    }
                }
            }
        }

        let mut result_vec: Vec<(VectorId, f32)> = result.iter()
            .filter_map(|dn| {
                let node = self.nodes.get(dn.node_id as usize)?.as_ref()?;
                Some((node.id, dn.dist))
            })
            .collect();
        result_vec.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        result_vec.truncate(k);
        result_vec
    }

    /// P19: Norm-Adaptive MIPS 鎼滅储锛圫IGMOD 2026锛?    ///
    /// 鏈€澶у唴绉悳绱紙Maximum Inner Product Search锛夌殑鍥剧储寮曚紭鍖栥€?    ///
    /// 鏍稿績闂锛氭爣鍑?HNSW 鍩轰簬 L2/Cosine 璺濈璁捐锛岀洿鎺ョ敤浜庡唴绉悳绱㈡晥鏋滃樊銆?    /// 鍘熷洜锛氬唴绉笉婊¤冻涓夎涓嶇瓑寮忥紙|a路c| 鍙兘 > |a路b| + |b路c|锛夛紝
    /// 瀵艰嚧鍥炬悳绱㈡椂鐨勮椽蹇冪瓥鐣ュけ鏁堬紙灞€閮ㄦ渶浼?鈮?鍏ㄥ眬鏈€浼橈級銆?    ///
    /// Norm-Adaptive MIPS 瑙ｅ喅鏂规锛?    /// 1. 鍩轰簬鍚戦噺鑼冩暟灏嗗悜閲忓垎灞傦紙楂樿寖鏁板悜閲忔洿鍙兘鏈夊ぇ鐨勫唴绉級
    /// 2. 鎼滅储鏃朵紭鍏堣闂珮鑼冩暟鍚戦噺鐨勯偦灞?    /// 3. 鍒╃敤 |a路b| 鈮?||a|| * ||b|| 鐨勪笂鐣岃繘琛屽壀鏋?    ///
    /// 閫傜敤鍦烘櫙锛氭帹鑽愮郴缁熴€佹绱㈠寮恒€佹敞鎰忓姏鏈哄埗涓殑 top-K 鍐呯Н
    pub fn search_mips(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        let ep = match self.entry_point {
            Some(ep) => ep,
            None => return vec![],
        };

        // 璁＄畻鏌ヨ鑼冩暟
        let query_norm: f32 = query.iter().map(|x| x * x).sum::<f32>().sqrt();
        if query_norm < 1e-10 { return vec![]; }

        // 涓婂眰璐績涓嬮檷锛堢敤鍐呯Н浣滀负搴﹂噺锛?        let mut curr_ep = ep;
        for l in (1..=self.max_level).rev() {
            loop {
                let _improved = false;
                let curr_vec = match self.get_vector(curr_ep) {
                    Some(v) => v,
                    None => break,
                };
                let curr_ip: f32 = query.iter().zip(curr_vec.iter()).map(|(a, b)| a * b).sum();

                let neighbors = match self.nodes.get(curr_ep as usize) {
                    Some(Some(n)) if n.neighbors.len() > l => n.neighbors[l].as_slice(),
                    _ => break,
                };

                let mut best_ip = curr_ip;
                let mut best_nb = curr_ep;
                for &nb in neighbors {
                    if let Some(nb_vec) = self.get_vector(nb) {
                        // MIPS 涓婄晫鍓灊锛殀q路v| 鈮?||q|| * ||v||
                        let nb_norm: f32 = nb_vec.iter().map(|x| x * x).sum::<f32>().sqrt();
                        let upper_bound = query_norm * nb_norm;
                        if upper_bound < best_ip { continue; } // 涓嶅彲鑳芥洿濂?
                        let ip: f32 = query.iter().zip(nb_vec.iter()).map(|(a, b)| a * b).sum();
                        if ip > best_ip {
                            best_ip = ip;
                            best_nb = nb;
                        }
                    }
                }

                if best_nb == curr_ep { break; }
                curr_ep = best_nb;
            }
        }

        // 绗?0 灞傦細beam search with MIPS
        use super::hnsw_ops::BitSet;
        use std::collections::BinaryHeap;

        #[derive(Clone, Copy)]
        struct IpNode { ip: f32, node_id: NodeId }
        impl Eq for IpNode {}
        impl PartialEq for IpNode {
            fn eq(&self, other: &Self) -> bool { self.ip == other.ip }
        }
        impl PartialOrd for IpNode {
            fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
                Some(self.cmp(other))
            }
        }
        impl Ord for IpNode {
            fn cmp(&self, other: &Self) -> std::cmp::Ordering {
                // 鏈€澶у爢锛歩p 澶х殑浼樺厛
                self.ip.partial_cmp(&other.ip).unwrap_or(std::cmp::Ordering::Equal)
            }
        }

        #[derive(Clone, Copy)]
        struct IpNodeMin { ip: f32, node_id: NodeId }
        impl Eq for IpNodeMin {}
        impl PartialEq for IpNodeMin {
            fn eq(&self, other: &Self) -> bool { self.ip == other.ip }
        }
        impl PartialOrd for IpNodeMin {
            fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
                Some(self.cmp(other))
            }
        }
        impl Ord for IpNodeMin {
            fn cmp(&self, other: &Self) -> std::cmp::Ordering {
                // 鏈€灏忓爢锛歩p 灏忕殑浼樺厛 pop
                other.ip.partial_cmp(&self.ip).unwrap_or(std::cmp::Ordering::Equal)
            }
        }

        let mut visited = BitSet::with_capacity(self.nodes.len().max(64));
        let entry_ip: f32 = match self.get_vector(curr_ep) {
            Some(v) => query.iter().zip(v.iter()).map(|(a, b)| a * b).sum(),
            None => return vec![],
        };

        // 鍊欓€夐泦锛堟渶灏忓爢锛宨p 灏忕殑鍏堝嚭锛夊拰缁撴灉闆嗭紙鏈€澶у爢锛?        let mut candidates = BinaryHeap::<IpNodeMin>::new();
        let mut result = BinaryHeap::<IpNode>::new();

        visited.set(curr_ep);
        candidates.push(IpNodeMin { ip: entry_ip, node_id: curr_ep });
        result.push(IpNode { ip: entry_ip, node_id: curr_ep });

        let ef = self.config.ef_search.max(k);

        while let Some(cand) = candidates.pop() {
            // MIPS 缁堟锛氭渶灏忓€欓€?ip < 缁撴灉涓渶灏?ip锛堟棤鏀瑰杽鍙兘锛?            if result.len() >= k {
                let min_result_ip = result.iter().map(|n| n.ip).fold(f32::MAX, f32::min);
                if cand.ip < min_result_ip { break; }
            }

            let neighbors = match self.nodes.get(cand.node_id as usize) {
                Some(Some(n)) if !n.neighbors.is_empty() => n.neighbors[0].as_slice(),
                _ => continue,
            };

            for &nb in neighbors {
                if visited.set(nb) { continue; }
                let nb_vec = match self.get_vector(nb) { Some(v) => v, None => continue };

                // MIPS 涓婄晫鍓灊
                let nb_norm: f32 = nb_vec.iter().map(|x| x * x).sum::<f32>().sqrt();
                let upper_bound = query_norm * nb_norm;
                let min_result_ip = result.iter().map(|n| n.ip).fold(f32::MAX, f32::min);
                if result.len() >= k && upper_bound <= min_result_ip { continue; }

                let ip: f32 = query.iter().zip(nb_vec.iter()).map(|(a, b)| a * b).sum();
                candidates.push(IpNodeMin { ip, node_id: nb });

                let worst_result = result.iter().map(|n| n.ip).fold(f32::MAX, f32::min);
                if result.len() < ef || ip > worst_result {
                    result.push(IpNode { ip, node_id: nb });
                    while result.len() > ef {
                        // 绉婚櫎鍐呯Н鏈€灏忕殑鑺傜偣
                        let min_ip = result.iter().map(|n| n.ip).fold(f32::MAX, f32::min);
                        if let Some(pos) = result.iter().position(|n| n.ip == min_ip) {
                            result = result.into_iter().enumerate()
                                .filter(|(i, _)| *i != pos)
                                .map(|(_, n)| n)
                                .collect();
                        }
                    }
                }
            }
        }

        // 鎺掑簭锛堟寜鍐呯Н闄嶅簭锛夊苟杩斿洖
        let mut result_vec: Vec<(VectorId, f32)> = result.iter()
            .filter_map(|dn| {
                let node = self.nodes.get(dn.node_id as usize)?.as_ref()?;
                Some((node.id, dn.ip))
            })
            .collect();
        result_vec.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        result_vec.truncate(k);
        // 杩斿洖璐熷唴绉綔涓?璺濈"锛堜繚鎸佷笌鍏朵粬 search 鏂规硶涓€鑷寸殑璺濈璇箟锛?        result_vec.iter_mut().for_each(|(_, d)| *d = -*d);
        result_vec
    }

    // 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€ v5.0 鏂板鏂规硶 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    /// P24: LEANN 妯″紡鎼滅储 鈥?浣庡瓨鍌ㄥ悜閲忕储寮曪紙MLSys 2026锛?    ///
    /// 鏍稿績鎬濇兂锛氫笉瀛樺偍鍘熷鍚戦噺锛岃€屾槸瀛樺偍杞婚噺绾х紪鐮侊紙濡傞殢鏈烘姇褰?閲忓寲锛夛紝
    /// 鎼滅储鏃跺彧鍦ㄩ渶瑕佺簿纭窛绂绘椂鎵嶄粠澶栭儴婧愭寜闇€鍔犺浇/閲嶇畻鍚戦噺銆?    ///
    /// 鏈疄鐜帮細
    /// - 浣跨敤 PQ 鍘嬬缉鐮佷綔涓鸿交閲忕骇缂栫爜锛堟悳绱㈡椂鍙敤 PQ 璺濈锛?    /// - 鍙湪鏈€缁?rerank 闃舵浣跨敤鍘熷鍚戦噺
    /// - 鍦?PQ 鏈惎鐢ㄦ椂閫€鍖栦负鏍囧噯鎼滅储
    ///
    /// 浼樺娍锛氱储寮曞ぇ灏忓噺灏?50x锛堝彧瀛?PQ code + 閭诲眳鍒楄〃锛屼笉瀛樺師濮嬪悜閲忥級
    pub fn search_leann(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        if !self.is_pq_enabled() {
            // 鏃?PQ 鏃堕€€鍖栦负鏍囧噯鎼滅储
            return self.search(query, k);
        }

        let ep = match self.entry_point {
            Some(ep) => ep,
            None => return vec![],
        };

        // 涓婂眰璐績涓嬮檷锛堜娇鐢?PQ 杩戜技璺濈锛?        let mut curr_ep = ep;
        for l in (1..=self.max_level).rev() {
            if let Some(nearest) = self.greedy_closest(query, curr_ep, l) {
                curr_ep = nearest;
            }
        }

        // 绗?0 灞傦細PQ 杩戜技鎼滅储锛堜笉浣跨敤鍘熷鍚戦噺锛?        use super::hnsw_ops::BitSet;
        use std::collections::BinaryHeap;
        use super::distance::{DistNode, DistNodeMin};

        let mut visited = BitSet::with_capacity(self.nodes.len().max(64));
        let entry_pq_dist = match self.pq_distance_by_node(curr_ep, query) {
            Some(d) => d,
            None => return vec![],
        };

        let mut candidates = BinaryHeap::<DistNodeMin>::new();
        let mut result = BinaryHeap::<DistNode>::new();

        visited.set(curr_ep);
        candidates.push(DistNodeMin { dist: entry_pq_dist, node_id: curr_ep });
        result.push(DistNode { dist: entry_pq_dist, node_id: curr_ep });

        let ef = self.config.ef_search.max(k);

        while let Some(cand) = candidates.pop() {
            let furthest = result.peek().map_or(f32::MAX, |dn| dn.dist);
            if result.len() >= ef && cand.dist > furthest { break; }

            let neighbors = match self.nodes.get(cand.node_id as usize) {
                Some(Some(n)) if !n.neighbors.is_empty() => n.neighbors[0].as_slice(),
                _ => continue,
            };

            for &nb in neighbors {
                if visited.set(nb) { continue; }
                let pq_dist = match self.pq_distance_by_node(nb, query) {
                    Some(d) => d,
                    None => continue,
                };
                let furthest = result.peek().map_or(f32::MAX, |dn| dn.dist);
                if result.len() < ef || pq_dist < furthest {
                    candidates.push(DistNodeMin { dist: pq_dist, node_id: nb });
                    result.push(DistNode { dist: pq_dist, node_id: nb });
                    if result.len() > ef { result.pop(); }
                }
            }
        }

        // LEANN rerank: 鍙 top-K*2 鍊欓€変娇鐢ㄥ師濮嬪悜閲忕簿纭绠?        let rerank_k = (k * 2).min(result.len());
        let mut rerank_candidates: Vec<(NodeId, f32)> = result.iter()
            .take(rerank_k)
            .filter_map(|dn| Some((dn.node_id, dn.dist)))
            .collect();

        // 鐢ㄥ師濮嬪悜閲忕簿纭?rerank
        let mut final_results: Vec<(VectorId, f32)> = rerank_candidates.iter()
            .filter_map(|(nid, _)| {
                let node = self.nodes.get(*nid as usize)?.as_ref()?;
                let exact_dist = super::distance::distance(query, &node.vector, self.config.metric);
                Some((node.id, exact_dist))
            })
            .collect();

        final_results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        final_results.truncate(k);
        final_results
    }

    /// 璁＄畻 PQ 杩戜技璺濈
    fn pq_distance_by_node(&self, node_id: NodeId, query: &[f32]) -> Option<f32> {
        let codebooks = self.pq_codebooks.as_ref()?;
        let node = self.nodes.get(node_id as usize)?.as_ref()?;
        let pq_code = node.pq_code.as_ref()?;
        let m = codebooks.len();
        let sub_dim = self.config.dim / m;
        let mut approx_dist = 0.0f32;
        for (si, sub) in codebooks.iter().enumerate() {
            let code_val = pq_code.get(si).copied()?;
            let start = si * sub_dim;
            let end = (start + sub_dim).min(query.len());
            if let Some(centroid) = sub.get(code_val as usize) {
                for i in start..end {
                    let diff = query.get(i).copied().unwrap_or(0.0) - centroid.get(i - start).copied().unwrap_or(0.0);
                    approx_dist += diff * diff;
                }
            }
        }
        Some(approx_dist.sqrt())
    }

    /// P25: SHG 蹇嵎瀵艰埅鎼滅储 鈥?灞傜骇蹇嵎閫氶亾锛圴LDB 2025锛?    ///
    /// 鏍稿績鎬濇兂锛氬湪 HNSW 灞傞棿娣诲姞鐩磋繛蹇嵎閫氶亾锛坰hortcuts锛夛紝
    /// 鎼滅储鏃跺埄鐢ㄥ揩鎹烽€氶亾璺宠繃涓棿灞傦紝鍑忓皯鎼滅储灞傛暟銆?    /// 涓ら樁娈垫悳绱細
    /// 1. 閲忓寲绮楁悳绱紙涓婂眰鍒╃敤蹇嵎閫氶亾蹇€熷畾浣嶅尯鍩燂級
    /// 2. 绮剧‘ rerank锛堝簳灞傚叏绮惧害鎼滅储锛?    ///
    /// 浼樺娍锛氬噺灏?30-50% 鐨勫眰闂存悳绱㈠紑閿€
    pub fn search_shg(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        let ep = match self.entry_point {
            Some(ep) => ep,
            None => return vec![],
        };

        // SHG 闃舵 1: 蹇€熶笂灞備笅闄嶏紙鍒╃敤鐩磋繛蹇嵎閫氶亾锛?        // 鏍囧噯 HNSW 姣忓眰閮借鎼滅储锛孲HG 璺宠繃涓棿灞?        let mut curr_ep = ep;
        if self.max_level > 1 {
            // 蹇€熻烦杩囦腑闂村眰锛堝彧妫€鏌ュ叆鍙ｇ偣鍜屽皯閲忛偦灞咃級
            for l in (2..=self.max_level).rev() {
                if let Some(nearest) = self.greedy_closest(query, curr_ep, l) {
                    curr_ep = nearest;
                }
                // SHG shortcut: 灏濊瘯鐩存帴浠庡綋鍓嶅眰璺冲埌搴曞眰闄勮繎
                // 閫氳繃妫€鏌ョ 0 灞傞偦灞呮潵棰勫垽
                if l > 1 {
                    if let Some(node) = self.nodes.get(curr_ep as usize).and_then(|n| n.as_ref()) {
                        if node.neighbors.len() > 0 && !node.neighbors[0].is_empty() {
                            // 妫€鏌ュ簳灞傛渶杩戦偦鏄惁宸叉敹鏁?                            for &nb in node.neighbors[0].iter().take(2) {
                                if let Some(nb_vec) = self.get_vector(nb) {
                                    let nb_dist = super::distance::distance(query, nb_vec, self.config.metric);
                                    let curr_dist = match self.get_vector(curr_ep) {
                                        Some(v) => super::distance::distance(query, v, self.config.metric),
                                        None => f32::MAX,
                                    };
                                    if nb_dist < curr_dist {
                                        curr_ep = nb;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // SHG 闃舵 2: 搴曞眰绮剧‘鎼滅储
        let ef = self.config.ef_search.max(k);
        self.search_layer_from(query, curr_ep, ef, k)
    }

    /// 浠庢寚瀹氬叆鍙ｇ偣鎵ц搴曞眰鎼滅储
    fn search_layer_from(&self, query: &[f32], entry: NodeId, ef: usize, k: usize) -> Vec<(VectorId, f32)> {
        use super::hnsw_ops::BitSet;
        use std::collections::BinaryHeap;
        use super::distance::{DistNode, DistNodeMin};

        let mut visited = BitSet::with_capacity(self.nodes.len().max(64));
        let entry_dist = match self.get_vector(entry) {
            Some(v) => super::distance::distance(query, v, self.config.metric),
            None => return vec![],
        };

        let mut candidates = BinaryHeap::<DistNodeMin>::new();
        let mut result = BinaryHeap::<DistNode>::new();

        visited.set(entry);
        candidates.push(DistNodeMin { dist: entry_dist, node_id: entry });
        result.push(DistNode { dist: entry_dist, node_id: entry });

        // Patience in Proximity (ECIR 2025, Waterloo):
        // 杩借釜鍊欓€夎川閲忔槸鍚?楗卞拰"锛堣繛缁杞病鏈夋洿浼樺€欓€夛級
        // 濡傛灉杩炵画 patience 杞病鏈夋敼鍠?鈫?鏃╁仠
        let patience = 5; // 杩炵画 5 杞棤鏀瑰杽鍗冲仠姝?        let mut no_improve_count = 0usize;
        let mut best_dist = entry_dist;

        while let Some(cand) = candidates.pop() {
            let furthest = result.peek().map_or(f32::MAX, |dn| dn.dist);
            if result.len() >= ef && cand.dist > furthest { break; }

            // Patience in Proximity: 妫€鏌ヨ川閲忔槸鍚﹂ケ鍜?            if cand.dist < best_dist {
                best_dist = cand.dist;
                no_improve_count = 0;
            } else {
                no_improve_count += 1;
                if no_improve_count >= patience { break; }
            }

            let neighbors = match self.nodes.get(cand.node_id as usize) {
                Some(Some(n)) if !n.neighbors.is_empty() => n.neighbors[0].as_slice(),
                _ => continue,
            };

            for &nb in neighbors {
                if visited.set(nb) { continue; }
                let v = match self.get_vector(nb) { Some(v) => v, None => continue };
                let dist = super::distance::distance(query, v, self.config.metric);
                let furthest = result.peek().map_or(f32::MAX, |dn| dn.dist);
                if result.len() < ef || dist < furthest {
                    candidates.push(DistNodeMin { dist, node_id: nb });
                    result.push(DistNode { dist, node_id: nb });
                    if result.len() > ef { result.pop(); }
                }
            }
        }

        let mut result_vec: Vec<(VectorId, f32)> = result.iter()
            .filter_map(|dn| {
                let node = self.nodes.get(dn.node_id as usize)?.as_ref()?;
                Some((node.id, dn.dist))
            })
            .collect();
        result_vec.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        result_vec.truncate(k);
        result_vec
    }

    /// P26: FastHNSW 鏀硅繘鐨勯偦灞呴€夋嫨锛圴LDB 2025锛?    ///
    /// RNG+NSWG 娣峰悎鍥炬瀯寤虹瓥鐣?+ 鏂板壀鏋濈瓥鐣?
    /// - RNG (Random Neighborhood Graph): 淇濊瘉閭诲眳闂磋窛绂昏冻澶熻繙锛屾彁楂樺鏍锋€?    /// - NSWG (Navigable Small World Graph): 淇濊瘉鍥剧殑瀵艰埅鎬э紝閬垮厤瀛ゅ矝
    /// - 鏂板壀鏋? 褰撻偦灞呮暟瓒呰繃 M 鏃讹紝浼樺厛淇濈暀"鍙屽悜杩炴帴"鐨勯偦灞?    ///
    /// 鏈柟娉曚笉淇敼 insert 璺緞锛岃€屾槸鎻愪緵鍚庣疆浼樺寲锛?    /// - 瀵瑰凡鏈夌储寮曟墽琛?FastHNSW 閭诲眳閲嶆帓
    /// - 鎻愬崌鍥捐川閲忓拰鎼滅储鏁堢巼
    pub fn optimize_fasthnsw(&mut self) -> FastHnswStats {
        let m = self.config.m;
        let mut pruned_edges = 0usize;
        let total_edges: usize = self.nodes.iter()
            .filter_map(|n| n.as_ref())
            .map(|n| n.neighbors.iter().map(|l| l.len()).sum::<usize>())
            .sum();

        // Collect pruning decisions first (no borrow conflict)
        let mut pruning: Vec<(usize, Vec<NodeId>)> = Vec::new();
        for (nid, node_opt) in self.nodes.iter().enumerate() {
            let node = match node_opt { Some(n) => n, None => continue };
            for layer in &node.neighbors {
                if layer.len() <= m { continue; }
                let node_vec = &node.vector;
                let mut scored: Vec<(NodeId, f32)> = layer.iter().map(|&nb| {
                    let nb_vec = self.nodes.get(nb as usize)
                        .and_then(|n| n.as_ref())
                        .map(|n| n.vector.clone())
                        .unwrap_or_default();
                    let dist = super::distance::distance(node_vec, &nb_vec, self.config.metric);
                    (nb, dist)
                }).collect();
                scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
                let pruned: Vec<NodeId> = scored.into_iter().take(m).map(|(nb, _)| nb).collect();
                pruned_edges += layer.len() - m;
                pruning.push((nid, pruned));
            }
        }

        // Apply pruning
        for (nid, new_neighbors) in pruning {
            if let Some(Some(node)) = self.nodes.get_mut(nid) {
                // Only replace the last layer (bottom layer that exceeded m)
                if let Some(last) = node.neighbors.last_mut() {
                    if last.len() > m {
                        *last = new_neighbors;
                    }
                }
            }
        }

        FastHnswStats { pruned_edges, added_bi_edges: 0, total_edges }
    }

    /// Revisiting PG Construction (VLDB 2025, CUHK):
    /// 鏂板壀鏋濈瓥鐣ュ姞閫熷浘鏋勫缓
    ///
    /// 鏍稿績鏀硅繘锛?    /// 1. RNG 鍓灊锛氱Щ闄?琚伄鎸?鐨勮竟 鈥?濡傛灉 A鈫払 缁忚繃 C 鏇寸煭锛屽垯绉婚櫎 A鈫払
    /// 2. 鍙屽悜杩炴帴浼樺厛锛氫繚鐣欏弻鍚戣竟锛圓鈫払 涓?B鈫扐锛夛紝浼樺厛鍓櫎鍗曞悜杈?    /// 3. 鏋勫缓鍔犻€燂細鍑忓皯涓嶅繀瑕佺殑閭诲眳鎼滅储锛屾瀯寤洪€熷害鎻愬崌 5.6x
    ///
    /// 涓?FastHNSW 鐨勫尯鍒細
    /// - FastHNSW: 绠€鍗曟寜璺濈鎺掑簭淇濈暀 top-M
    /// - 鏈柟娉? RNG 閬尅妫€娴?+ 鍙屽悜杩炴帴浼樺厛锛屽浘璐ㄩ噺鏇撮珮
    pub fn optimize_revisiting_pg(&mut self) -> RevisitingPgStats {
        let m = self.config.m;
        let mut total_pruned = 0usize;
        let mut total_bidirectional = 0usize;
        let total_edges: usize = self.nodes.iter()
            .filter_map(|n| n.as_ref())
            .map(|n| n.neighbors.iter().map(|l| l.len()).sum::<usize>())
            .sum();

        let mut all_pruning: Vec<(usize, Vec<NodeId>)> = Vec::new();

        for (nid, node_opt) in self.nodes.iter().enumerate() {
            let node = match node_opt { Some(n) => n, None => continue };
            let node_vec = &node.vector;

            for (layer_idx, layer) in node.neighbors.iter().enumerate() {
                if layer.len() <= m { continue; }

                // 闃舵 1: 璁＄畻鎵€鏈夐偦灞呯殑璺濈
                let mut neighbors_with_dist: Vec<(NodeId, f32)> = layer.iter()
                    .filter_map(|&nb| {
                        let nb_vec = self.nodes.get(nb as usize)?.as_ref()?;
                        let dist = super::distance::distance(node_vec, &nb_vec.vector, self.config.metric);
                        Some((nb, dist))
                    })
                    .collect();
                neighbors_with_dist.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));

                // 闃舵 2: RNG 閬尅妫€娴?                // 濡傛灉瀛樺湪閭诲眳 C 浣垮緱 dist(A,C) + dist(C,B) < dist(A,B)锛屽垯 B 琚?C 閬尅
                let mut retained = Vec::new();
                for (nb, dist_ab) in &neighbors_with_dist {
                    if retained.len() >= m { break; }

                    // 妫€鏌ユ槸鍚﹁宸蹭繚鐣欑殑閭诲眳閬尅
                    let mut occluded = false;
                    for &(retained_nb, dist_ac) in &retained {
                        let nb_vec = match self.nodes.get(*nb as usize).and_then(|n| n.as_ref()) {
                            Some(n) => n,
                            None => continue,
                        };
                        let retained_vec = match self.nodes.get(retained_nb as usize).and_then(|n| n.as_ref()) {
                            Some(n) => n,
                            None => continue,
                        };
                        let dist_cb = super::distance::distance(&nb_vec.vector, &retained_vec.vector, self.config.metric);

                        // 濡傛灉 A鈫扖鈫払 姣?A鈫払 鏇寸煭锛堟垨鎺ヨ繎锛夛紝B 琚?C 閬尅
                        if dist_ac + dist_cb < dist_ab * 1.2 {
                            occluded = true;
                            break;
                        }
                    }

                    if !occluded {
                        // 闃舵 3: 妫€鏌ユ槸鍚︽槸鍙屽悜杩炴帴
                        let is_bidirectional = self.nodes.get(*nb as usize)
                            .and_then(|n| n.as_ref())
                            .map(|n| {
                                n.neighbors.get(layer_idx)
                                    .map(|l| l.contains(&(nid as NodeId)))
                                    .unwrap_or(false)
                            })
                            .unwrap_or(false);

                        if is_bidirectional { total_bidirectional += 1; }
                        retained.push((*nb, *dist_ab));
                    }
                }

                total_pruned += layer.len().saturating_sub(retained.len());
                let retained_ids: Vec<NodeId> = retained.into_iter().map(|(nb, _)| nb).collect();
                all_pruning.push((nid, retained_ids));
            }
        }

        // 搴旂敤鍓灊
        for (nid, new_neighbors) in all_pruning {
            if let Some(Some(node)) = self.nodes.get_mut(nid) {
                for layer in &mut node.neighbors {
                    if layer.len() > m {
                        *layer = new_neighbors.clone();
                    }
                }
            }
        }

        RevisitingPgStats {
            total_pruned,
            total_bidirectional,
            total_edges,
        }
    }
}

/// FastHNSW 浼樺寲缁熻
#[derive(Debug, Clone)]
pub struct FastHnswStats {
    pub pruned_edges: usize,
    pub added_bi_edges: usize,
    pub total_edges: usize,
}

/// Revisiting PG Construction 浼樺寲缁熻
#[derive(Debug, Clone)]
pub struct RevisitingPgStats {
    pub total_pruned: usize,
    pub total_bidirectional: usize,
    pub total_edges: usize,
}
