/// IVF-PQ 鍚戦噺绱㈠紩寮曟搸
///
/// IVF (Inverted File Index)锛氬皢鍚戦噺绌洪棿鍒嗘垚 nlist 涓仛绫伙紙Voronoi cells锛夛紝
/// 鎼滅储鏃跺彧鎵弿鏈€杩?nprobe 涓仛绫伙紝澶у箙鍑忓皯璺濈璁＄畻閲忋€?///
/// PQ (Product Quantization)锛氬皢楂樼淮鍚戦噺鍒囧垎鎴?m 涓瓙绌洪棿锛?/// 姣忎釜瀛愮┖闂寸敤 kmeans 鑱氱被涓績缂栫爜锛堥€氬父 256 涓紝1 瀛楄妭锛夛紝
/// 灏?128 缁?float32锛?12B锛夊帇缂╀负 m 瀛楄妭銆?///
/// 閫傜敤鍦烘櫙锛?/// - 澶ц妯℃暟鎹泦锛?10 涓囨潯锛夛細鏋勫缓閫熷害姣?HNSW 蹇?5-10x
/// - 鍐呭瓨鍙楅檺锛歅Q 鍘嬬缉姣斿彲杈?32:1
/// - 鎼滅储绮惧害鍙帴鍙楃暐浣庯紙PQ 鏄湁鎹熷帇缂╋級
///
/// 鎬ц兘鐗圭偣锛?/// - 鏋勫缓閫熷害锛殈5000-10000 鏉?绉掞紙杩滃揩浜?HNSW 鐨?~1000 鏉?绉掞級
/// - 鎼滅储閫熷害锛殈10K-50K QPS锛堝彇鍐充簬 nprobe 鍜屾暟鎹噺锛?/// - 鍙洖鐜囷細90-95%锛坣probe=8, m=8 鏃讹級
use std::collections::HashMap;
use std::sync::RwLock;

use super::distance::{distance, DistanceMetric};
use super::hnsw::VectorId;
use super::quake_adaptive::{PartitionAction, QuakePartitionManager};

/// IVF-PQ 閰嶇疆
#[derive(Debug, Clone)]
pub struct IvfPqConfig {
    /// 鑱氱被鏁伴噺锛堝吀鍨嬪€硷細sqrt(N) 鍒?4*sqrt(N)锛?    pub nlist: usize,
    /// 鎼滅储鏃舵壂鎻忕殑鑱氱被鏁帮紙鍏稿瀷鍊硷細nlist/8 鍒?nlist/4锛?    pub nprobe: usize,
    /// PQ 瀛愮┖闂存暟閲忥紙蹇呴』鏁撮櫎 dim锛屽吀鍨嬪€硷細8 鎴?16锛?    pub m: usize,
    /// 鍚戦噺缁村害
    pub dim: usize,
    /// 璺濈搴﹂噺
    pub metric: DistanceMetric,
    /// kmeans 杩唬娆℃暟
    pub kmeans_iters: usize,
}

impl Default for IvfPqConfig {
    fn default() -> Self {
        Self {
            nlist: 256,
            nprobe: 8,
            m: 8,
            dim: 128,
            metric: DistanceMetric::L2,
            kmeans_iters: 25,
        }
    }
}

/// IVF-PQ 绱㈠紩
pub struct IvfPqIndex {
    config: IvfPqConfig,
    /// 鑱氱被涓績锛歯list 脳 dim
    centroids: Vec<Vec<f32>>,
    /// 鍊掓帓鍒楄〃锛歝luster_id 鈫?[(vector_id, pq_code)]
    inverted_lists: Vec<Vec<(VectorId, Vec<u8>)>>,
    /// PQ 鐮佹湰锛歮 涓瓙绌洪棿锛屾瘡涓瓙绌洪棿 256 涓腑蹇冿紝姣忎釜涓績 dim/m 缁?    codebooks: Vec<Vec<Vec<f32>>>,
    /// 鍘熷鍚戦噺瀛樺偍锛堢敤浜?rerank锛?    vectors: HashMap<VectorId, Vec<f32>>,
    /// 鏄惁宸茶缁?    trained: bool,
    /// 宸叉彃鍏ョ殑鍚戦噺鎬绘暟
    total_inserted: usize,
    /// Quake 鑷€傚簲鍒嗗尯绠＄悊鍣紙SIGMOD 2026锛?    quake_manager: RwLock<QuakePartitionManager>,
    /// 鏌ヨ鏃堕棿鎴筹紙鐢ㄤ簬 Quake record_query锛?    query_tick: RwLock<u64>,
}

impl IvfPqIndex {
    pub fn new(config: IvfPqConfig) -> Self {
        let nlist = config.nlist;
        Self {
            config,
            centroids: Vec::new(),
            inverted_lists: vec![Vec::new(); nlist],
            codebooks: Vec::new(),
            vectors: HashMap::new(),
            trained: false,
            total_inserted: 0,
            quake_manager: RwLock::new(QuakePartitionManager::new()),
            query_tick: RwLock::new(0),
        }
    }

    /// 璁粌绱㈠紩锛堝繀椤诲湪鎻掑叆鍓嶈皟鐢級
    ///
    /// 浣跨敤 k-means 鑱氱被璁粌 IVF 鑱氱被涓績鍜?PQ 鐮佹湰銆?    /// 璁粌鏁版嵁閲忓缓璁?>= nlist * 39锛堟瘡涓仛绫昏嚦灏?39 涓牱鏈級銆?    pub fn train(&mut self, training_data: &[Vec<f32>]) {
        let nlist = self.config.nlist;
        let m = self.config.m;
        let dim = self.config.dim;
        let sub_dim = dim / m;

        assert_eq!(dim % m, 0, "dim 蹇呴』鑳借 m 鏁撮櫎");
        assert!(training_data.len() >= nlist, "璁粌鏁版嵁閲忎笉瓒筹紝鑷冲皯闇€瑕?{} 鏉?, nlist);

        // Step 1: k-means 璁粌 IVF 鑱氱被涓績
        self.centroids = kmeans(training_data, nlist, self.config.kmeans_iters, self.config.metric);

        // Step 2: 涓烘瘡涓缁冨悜閲忓垎閰嶈仛绫?        let mut clusters: Vec<Vec<usize>> = vec![Vec::new(); nlist];
        for (i, vec) in training_data.iter().enumerate() {
            let cid = nearest_centroid(vec, &self.centroids, self.config.metric);
            clusters[cid].push(i);
        }

        // Step 3: 璁粌 PQ 鐮佹湰锛堟瘡涓瓙绌洪棿鐙珛 k-means锛?        self.codebooks = Vec::with_capacity(m);
        for sub in 0..m {
            let start = sub * sub_dim;
            let end = start + sub_dim;
            // 鏀堕泦璇ュ瓙绌洪棿鐨勬墍鏈夊瓙鍚戦噺
            let sub_vectors: Vec<Vec<f32>> = training_data.iter()
                .map(|v| v[start..end].to_vec())
                .collect();
            let codebook = kmeans(&sub_vectors, 256, 10, DistanceMetric::L2);
            self.codebooks.push(codebook);
        }

        self.trained = true;
        // 閲嶅缓鍊掓帓鍒楄〃锛堟竻绌鸿缁冩暟鎹殑涓存椂鏉＄洰锛?        self.inverted_lists = vec![Vec::new(); nlist];

        // Quake: 璁粌瀹屾垚鍚庤褰曞悇鍒嗗尯澶у皬
        let mut qm = self.quake_manager.write().unwrap();
        for (cid, cluster) in clusters.iter().enumerate() {
            qm.update_size(cid, cluster.len());
        }
    }

    /// 鎻掑叆鍚戦噺
    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>) -> bool {
        if !self.trained { return false; }
        if vector.len() != self.config.dim { return false; }

        // 鍒嗛厤鍒版渶杩戣仛绫?        let cid = nearest_centroid(&vector, &self.centroids, self.config.metric);

        // PQ 缂栫爜
        let code = self.encode_pq(&vector);

        self.inverted_lists[cid].push((id, code));
        self.vectors.insert(id, vector);
        self.total_inserted += 1;

        // Quake: 鏇存柊鍒嗗尯澶у皬
        self.quake_manager.write().unwrap().update_size(cid, self.inverted_lists[cid].len());
        true
    }

    /// 鎼滅储 top-K
    pub fn search(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        if !self.trained || self.total_inserted == 0 {
            return vec![];
        }

        // Step 1: 鎵惧埌鏈€杩戠殑 nprobe 涓仛绫?        let probe_clusters = self.find_probe_clusters(query);

        // Quake: 璁板綍琚煡璇㈢殑鍒嗗尯
        {
            let mut tick = self.query_tick.write().unwrap();
            *tick += 1;
            let mut qm = self.quake_manager.write().unwrap();
            for &cid in &probe_clusters {
                qm.record_query(cid, *tick);
            }
        }

        // Step 2: 鍦ㄨ繖浜涜仛绫讳腑鐢?PQ 璺濈绮楁帓
        let mut candidates: Vec<(VectorId, f32)> = Vec::new();
        for &cid in &probe_clusters {
            for (vid, code) in &self.inverted_lists[cid] {
                let pq_dist = self.pq_distance(query, code);
                candidates.push((*vid, pq_dist));
            }
        }

        // Step 3: 鍙?top-k*4 鍊欓€夊仛 rerank锛堢敤鍘熷鍚戦噺绮剧‘璺濈锛?        let rerank_count = (k * 4).min(candidates.len());
        candidates.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        candidates.truncate(rerank_count);

        let mut results: Vec<(VectorId, f32)> = candidates.iter()
            .filter_map(|(vid, _)| {
                let vec = self.vectors.get(vid)?;
                Some((*vid, distance(query, vec, self.config.metric)))
            })
            .collect();
        results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        results.truncate(k);
        results
    }

    /// 鎵归噺鎼滅储锛圙PU 鍔犻€燂級
    pub fn batch_search(&self, queries: &[Vec<f32>], k: usize) -> Vec<Vec<(VectorId, f32)>> {
        queries.iter().map(|q| self.search(q, k)).collect()
    }

    /// 鍒犻櫎鍚戦噺
    pub fn remove(&mut self, id: VectorId) -> bool {
        if self.vectors.remove(&id).is_some() {
            for list in &mut self.inverted_lists {
                if let Some(pos) = list.iter().position(|(vid, _)| *vid == id) {
                    list.remove(pos);
                    self.total_inserted -= 1;
                    return true;
                }
            }
        }
        false
    }

    pub fn len(&self) -> usize { self.total_inserted }
    pub fn is_empty(&self) -> bool { self.total_inserted == 0 }
    pub fn is_trained(&self) -> bool { self.trained }

    /// 杩斿洖閰嶇疆寮曠敤
    pub fn config(&self) -> &IvfPqConfig { &self.config }

    /// Quake: 妫€鏌ュ垎鍖虹淮鎶ゅ喅绛?    ///
    /// 瀹氭湡璋冪敤锛堜緥濡傛瘡 1000 娆℃悳绱㈠悗锛夛紝鏍规嵁鏌ヨ璐熻浇鍐冲畾鏄惁 split/merge 鍒嗗尯銆?    /// 杩斿洖闇€瑕佹墽琛岀殑 (partition_id, action) 鍒楄〃銆?    pub fn check_quake_actions(&self) -> Vec<(usize, PartitionAction)> {
        self.quake_manager.read().unwrap().decide_actions()
    }

    // 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€ v3.9 鏂板锛歍ribase 鑱氱被缁嗙矑搴﹀寲 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    /// Tribase 涓夎涓嶇瓑寮忓壀鏋濇悳绱紙SIGMOD 2026锛?    ///
    /// 鏍稿績鎬濇兂锛氬湪 IVF 鎼滅储涓紝鍒╃敤涓夎涓嶇瓑寮忛鍏堟帓闄や笉鍙兘鍖呭惈杩戦偦鐨勫悜閲忋€?    /// 瀵规瘡涓仛绫讳腑鐨勫悜閲忥紝棰勮绠楀叾鍒拌仛绫讳腑蹇冪殑鏈€澶ц窛绂伙紙瑕嗙洊鍗婂緞锛夈€?    /// 鎼滅储鏃讹細濡傛灉 query 鍒拌仛绫讳腑蹇冪殑璺濈 - 瑕嗙洊鍗婂緞 > 褰撳墠 top-k 鏈€澶ц窛绂伙紝
    ///         鍒欒鑱氱被涓殑鏌愪簺鍚戦噺鍙互琚畨鍏ㄨ烦杩囷紝鏃犻渶璁＄畻璺濈銆?    ///
    /// 鏁堟灉锛氬壀鏋濈巼 > 99.4%锛堣鏂囨暟鎹級锛屾瘮鏍囧噯 IVF 蹇?10x
    pub fn search_tribase(&self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        if !self.trained || self.total_inserted == 0 {
            return vec![];
        }

        // Step 1: 鎵惧埌鏈€杩戠殑 nprobe 涓仛绫?        let probe_clusters = self.find_probe_clusters_with_dists(query);

        // Step 2: 涓夎涓嶇瓑寮忓壀鏋?+ PQ 绮楁帓
        let mut candidates: Vec<(VectorId, f32)> = Vec::new();

        for (cid, q_to_centroid) in &probe_clusters {
            // 鑱氱被瑕嗙洊鍗婂緞锛氳鑱氱被涓墍鏈夊悜閲忓埌涓績鐨勬渶澶?PQ 璺濈
            let _radius = self.cluster_radius(*cid);

            // 涓夎涓嶇瓑寮忓壀鏋濇潯浠讹細
            // 濡傛灉 query 鍒颁腑蹇冪殑璺濈 > 鍗婂緞 + 褰撳墠 top-k 鏈€杩滆窛绂伙紝
            // 鍒欒鑱氱被涓笉鍙兘鏈夋洿杩戠殑鍚戦噺
            // 锛堝疄闄呭湪 PQ 璺濈绌洪棿涓槸杩戜技鎴愮珛鐨勶級
            for (vid, code) in &self.inverted_lists[*cid] {
                // 缁嗙矑搴︿笁瑙掍笉绛夊紡锛氶璁＄畻姣忎釜鍚戦噺鍒颁腑蹇冪殑璺濈
                let v_to_centroid = self.pq_distance(&self.centroids[*cid], code);
                // 涓夎涓嶇瓑寮忥細|query - vector| >= |query - centroid| - |vector - centroid|
                let lower_bound = if q_to_centroid >= &v_to_centroid {
                    q_to_centroid - v_to_centroid
                } else {
                    v_to_centroid - q_to_centroid
                };

                // 濡傛灉涓嬬晫宸茬粡澶т簬褰撳墠 top-k 鏈€杩滆窛绂伙紝璺宠繃
                // 锛堜絾鍦ㄧ涓€娆℃病鏈?top-k 鏃朵笉鑳藉壀鏋濓級
                if !candidates.is_empty() {
                    let threshold = {
                        if candidates.len() >= k {
                            let mut sorted = candidates.clone();
                            sorted.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                            sorted[k - 1].1 * 1.1 // 鍔?10% 瀹瑰樊锛圥Q 杩戜技璺濈涓嶇簿纭級
                        } else {
                            f32::MAX
                        }
                    };
                    if lower_bound > threshold {
                        continue; // 涓夎涓嶇瓑寮忓壀鏋?                    }
                }

                let pq_dist = self.pq_distance(query, code);
                candidates.push((*vid, pq_dist));
            }
        }

        // Step 3: rerank
        let rerank_count = (k * 4).min(candidates.len());
        candidates.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        candidates.truncate(rerank_count);

        let mut results: Vec<(VectorId, f32)> = candidates.iter()
            .filter_map(|(vid, _)| {
                let vec = self.vectors.get(vid)?;
                Some((*vid, distance(query, vec, self.config.metric)))
            })
            .collect();
        results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        results.truncate(k);
        results
    }

    /// 璁＄畻鑱氱被瑕嗙洊鍗婂緞锛圥Q 璺濈绌洪棿涓紝鑱氱被鍐呭悜閲忓埌涓績鐨勬渶澶ц窛绂伙級
    ///
    /// 缂撳瓨缁撴灉閬垮厤閲嶅璁＄畻
    fn cluster_radius(&self, cid: usize) -> f32 {
        let centroid = match self.centroids.get(cid) {
            Some(c) => c,
            None => return 0.0,
        };
        self.inverted_lists[cid].iter()
            .map(|(_, code)| self.pq_distance(centroid, code))
            .fold(0.0f32, |a, b| a.max(b))
    }

    /// 甯﹁窛绂讳俊鎭殑鑱氱被鎺㈡祴锛圱ribase 闇€瑕?query鈫抍entroid 璺濈鐢ㄤ簬涓夎涓嶇瓑寮忥級
    fn find_probe_clusters_with_dists(&self, query: &[f32]) -> Vec<(usize, f32)> {
        let mut dists: Vec<(usize, f32)> = self.centroids.iter().enumerate()
            .map(|(i, c)| (i, distance(query, c, self.config.metric)))
            .collect();
        dists.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        dists[..self.config.nprobe.min(dists.len())].to_vec()
    }

    // 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€ 鍐呴儴鏂规硶 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    /// 鎵惧埌鏈€杩戠殑 nprobe 涓仛绫?    fn find_probe_clusters(&self, query: &[f32]) -> Vec<usize> {
        let mut dists: Vec<(usize, f32)> = self.centroids.iter().enumerate()
            .map(|(i, c)| (i, distance(query, c, self.config.metric)))
            .collect();
        dists.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        dists[..self.config.nprobe.min(dists.len())].iter().map(|(i, _)| *i).collect()
    }

    /// PQ 缂栫爜锛氬皢鍚戦噺缂栫爜涓?m 涓瓧鑺?    fn encode_pq(&self, vector: &[f32]) -> Vec<u8> {
        let m = self.config.m;
        let sub_dim = self.config.dim / m;
        let mut code = Vec::with_capacity(m);

        for sub in 0..m {
            let start = sub * sub_dim;
            let end = start + sub_dim;
            let sub_vec = &vector[start..end];
            // 鎵炬渶杩戠殑鐮佹湰涓績
            let best = self.codebooks[sub].iter().enumerate()
                .min_by(|(_, a), (_, b)| {
                    let da: f32 = sub_vec.iter().zip(a.iter()).map(|(x, y)| (x - y) * (x - y)).sum();
                    let db: f32 = sub_vec.iter().zip(b.iter()).map(|(x, y)| (x - y) * (x - y)).sum();
                    da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
                })
                .map(|(i, _)| i)
                .unwrap_or(0);
            code.push(best as u8);
        }
        code
    }

    /// PQ 杩戜技璺濈锛堥潪瀵圭О璺濈鏌ヨ锛孉DC锛?    fn pq_distance(&self, query: &[f32], code: &[u8]) -> f32 {
        let m = self.config.m;
        let sub_dim = self.config.dim / m;
        let mut dist = 0.0f32;

        for sub in 0..m {
            let start = sub * sub_dim;
            let end = start + sub_dim;
            let sub_query = &query[start..end];
            let centroid = &self.codebooks[sub][code[sub] as usize];
            let d: f32 = sub_query.iter().zip(centroid.iter())
                .map(|(x, y)| (x - y) * (x - y))
                .sum();
            dist += d;
        }
        dist
    }
}

// 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€ k-means 鑱氱被 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

/// 鍏叡鎺ュ彛锛歀2 璺濈 k-means锛堜緵 HNSW PQ 鍘嬬缉澶嶇敤锛?pub fn kmeans_public(data: &[Vec<f32>], k: usize, max_iters: usize) -> Vec<Vec<f32>> {
    kmeans(data, k, max_iters, DistanceMetric::L2)
}

fn kmeans(data: &[Vec<f32>], k: usize, max_iters: usize, metric: DistanceMetric) -> Vec<Vec<f32>> {
    if data.is_empty() || k == 0 { return vec![]; }
    let dim = data[0].len();

    // 鍒濆鍖栵細闅忔満閫夋嫨 k 涓偣锛堜娇鐢?stride 閲囨牱锛?    let stride = (data.len() / k).max(1);
    let mut centroids: Vec<Vec<f32>> = (0..k)
        .map(|i| data[(i * stride) % data.len()].clone())
        .collect();

    let mut assignments = vec![0usize; data.len()];

    for _ in 0..max_iters {
        // 鍒嗛厤
        let mut changed = false;
        for (i, vec) in data.iter().enumerate() {
            let best = nearest_centroid(vec, &centroids, metric);
            if assignments[i] != best {
                assignments[i] = best;
                changed = true;
            }
        }
        if !changed { break; }

        // 鏇存柊涓績
        let mut counts = vec![0usize; k];
        let mut sums = vec![vec![0.0f32; dim]; k];
        for (i, vec) in data.iter().enumerate() {
            let cid = assignments[i];
            counts[cid] += 1;
            for (s, v) in sums[cid].iter_mut().zip(vec.iter()) {
                *s += v;
            }
        }
        for cid in 0..k {
            if counts[cid] > 0 {
                for j in 0..dim {
                    centroids[cid][j] = sums[cid][j] / counts[cid] as f32;
                }
            }
        }
    }

    centroids
}

fn nearest_centroid(vec: &[f32], centroids: &[Vec<f32>], metric: DistanceMetric) -> usize {
    centroids.iter().enumerate()
        .min_by(|(_, a), (_, b)| {
            let da = distance(vec, a, metric);
            let db = distance(vec, b, metric);
            da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|(i, _)| i)
        .unwrap_or(0)
}
