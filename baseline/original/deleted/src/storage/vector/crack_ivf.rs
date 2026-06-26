/// CrackIVF: 鑷€傚簲鍒嗗尯绱㈠紩锛圕racking Vector Index 鈥?VLDB 2025锛?///
/// 鏍稿績鎬濇兂锛氫紶缁?IVF 闇€瑕侀鍏堣缁冭仛绫讳腑蹇冿紝鍐峰惎鍔ㄦ椂鏃犳硶鎼滅储銆?/// CrackIVF 灏?鏁版嵁搴?cracking"鎬濇兂寮曞叆鍚戦噺绱㈠紩锛?/// 1. 鍒濆鐘舵€侊細涓嶈缁冿紝鐩存帴鏆村姏鎼滅储锛堥浂绱㈠紩寤惰繜锛?/// 2. 姣忔鎼滅储鍚庯紝鏍规嵁鏌ヨ浣嶇疆"瑁傚紑"锛坈rack锛夌┖闂达紝褰㈡垚鑷€傚簲鍒嗗尯
/// 3. 闅忕潃鏌ヨ閲忓鍔狅紝鍒嗗尯瓒婃潵瓒婄簿缁嗭紝鎼滅储瓒婃潵瓒婂揩
/// 4. 鏈€缁堟敹鏁涘埌鎺ヨ繎棰勮缁?IVF 鐨勬€ц兘
///
/// 鏁堟灉锛?/// - 闆剁储寮曞垵濮嬪寲鏃堕棿锛坴s IVF 鐨?k-means 璁粌鏃堕棿锛?/// - 10-1000x 鍔犻€熷喎鍚姩鏌ヨ
/// - 鏈€缁堟煡璇㈡€ц兘鎺ヨ繎棰勮缁?IVF
///
/// 閫傜敤鍦烘櫙锛?/// - 鍐峰惎鍔?/ 鍗虫椂鏌ヨ锛堟暟鎹垰鍔犺浇灏遍渶鎼滅储锛?/// - 鏌ヨ鍒嗗竷涓嶅潎鍖€锛堢儹鐐瑰尯鍩熻嚜鍔ㄤ紭鍖栵級
/// - 涓?LAI 鑷€傚簲绱㈠紩鐞嗗康瀹岀編濂戝悎

use std::collections::HashMap;

use super::distance::{distance, DistanceMetric};
use super::hnsw::VectorId;

/// CrackIVF 閰嶇疆
#[derive(Debug, Clone)]
pub struct CrackIvfConfig {
    /// 鍚戦噺缁村害
    pub dim: usize,
    /// 璺濈搴﹂噺
    pub metric: DistanceMetric,
    /// 鏈€澶у垎鍖烘暟锛堣揪鍒板悗涓嶅啀瑁傚紑锛?    pub max_partitions: usize,
    /// 鍒嗚闃堝€硷細鍒嗗尯涓悜閲忔暟瓒呰繃姝ゅ€兼墠鑰冭檻瑁傚紑
    pub split_threshold: usize,
    /// 鎼滅储鏃舵壂鎻忕殑鍒嗗尯鏁?    pub nprobe: usize,
}

impl Default for CrackIvfConfig {
    fn default() -> Self {
        Self {
            dim: 128,
            metric: DistanceMetric::Cosine,
            max_partitions: 256,
            split_threshold: 100,
            nprobe: 8,
        }
    }
}

/// 鑷€傚簲鍒嗗尯
#[derive(Debug, Clone)]
struct CrackPartition {
    /// 鍒嗗尯涓績锛堟墍鏈夊悜閲忕殑鍧囧€硷級
    centroid: Vec<f32>,
    /// 鍒嗗尯鍐呯殑鍚戦噺 ID
    members: Vec<VectorId>,
    /// 鏄惁宸茶揪鍒板垎瑁傞槇鍊?    splittable: bool,
}

/// CrackIVF 绱㈠紩
pub struct CrackIvfIndex {
    config: CrackIvfConfig,
    /// 鑷€傚簲鍒嗗尯鍒楄〃
    partitions: Vec<CrackPartition>,
    /// 鍘熷鍚戦噺瀛樺偍
    vectors: HashMap<VectorId, Vec<f32>>,
    /// 鏄惁宸插垵濮嬪寲锛堣嚦灏戞湁涓€涓垎鍖猴級
    initialized: bool,
    /// 鎬绘煡璇㈡鏁帮紙鐢ㄤ簬杩借釜鑷€傚簲杩涘害锛?    query_count: usize,
}

impl CrackIvfIndex {
    pub fn new(config: CrackIvfConfig) -> Self {
        Self {
            config,
            partitions: Vec::new(),
            vectors: HashMap::new(),
            initialized: false,
            query_count: 0,
        }
    }

    /// 鎻掑叆鍚戦噺锛堟棤闇€璁粌锛岀洿鎺ュ瓨鍌級
    ///
    /// 涓庝紶缁?IVF 涓嶅悓锛孋rackIVF 涓嶉渶瑕侀鍏堣缁冨嵆鍙彃鍏ャ€?    /// 鍒濆鏃舵墍鏈夊悜閲忔斁鍏ヤ竴涓叏灞€鍒嗗尯锛屾煡璇㈡椂閫愭瑁傚紑銆?    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>) {
        if vector.len() != self.config.dim { return; }

        self.vectors.insert(id, vector);

        if !self.initialized {
            // 鍒涘缓绗竴涓垎鍖猴紝鍖呭惈鎵€鏈夊悜閲?            self.partitions.push(CrackPartition {
                centroid: vec![0.0; self.config.dim],
                members: vec![id],
                splittable: false,
            });
            self.initialized = true;
        } else {
            // 娣诲姞鍒版渶杩戠殑鍒嗗尯
            let vector_ref = self.vectors.get(&id).unwrap();
            let cid = self.nearest_partition(vector_ref);
            self.partitions[cid].members.push(id);
            // 鏇存柊涓績
            self.update_centroid(cid);
        }
    }

    /// 鎼滅储 top-K 鏈€杩戦偦
    ///
    /// 鑷€傚簲琛屼负锛?    /// 1. 鎵炬渶杩戠殑 nprobe 涓垎鍖?    /// 2. 鍦ㄨ繖浜涘垎鍖轰腑鏆村姏鎼滅储
    /// 3. 鎼滅储鍚庡皾璇曡寮€琚煡璇㈢殑鍒嗗尯锛堣嚜閫傚簲浼樺寲锛?    pub fn search(&mut self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        if self.vectors.is_empty() {
            return vec![];
        }

        self.query_count += 1;

        if self.partitions.len() <= 1 && self.partitions.get(0).map_or(true, |p| p.members.len() < self.config.split_threshold) {
            // 鍏ㄥ眬鏆村姏鎼滅储锛堝皻鏈寮€锛?            let mut results: Vec<(VectorId, f32)> = self.vectors.iter()
                .map(|(id, vec)| (*id, distance(query, vec, self.config.metric)))
                .collect();
            results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            results.truncate(k);

            // 绗竴娆℃煡璇㈠悗瑙﹀彂鍒濆瑁傚紑
            if self.query_count == 1 && self.vectors.len() >= self.config.split_threshold {
                self.crack_all();
            }

            return results;
        }

        // 鎵炬渶杩戠殑 nprobe 涓垎鍖?        let probe_ids = self.find_probe_partitions(query);

        // 鍦ㄨ繖浜涘垎鍖轰腑鎼滅储
        let mut candidates: Vec<(VectorId, f32)> = Vec::new();
        for &pid in &probe_ids {
            for &vid in &self.partitions[pid].members {
                if let Some(vec) = self.vectors.get(&vid) {
                    let dist = distance(query, vec, self.config.metric);
                    candidates.push((vid, dist));
                }
            }
        }

        candidates.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        candidates.truncate(k);

        // 鎼滅储鍚庡皾璇曡寮€琚煡璇㈢殑鍒嗗尯锛堣嚜閫傚簲浼樺寲鏍稿績锛?        for &pid in &probe_ids {
            self.try_crack_partition(pid);
        }

        candidates
    }

    /// 杩斿洖宸叉彃鍏ュ悜閲忔暟閲?    pub fn len(&self) -> usize {
        self.vectors.len()
    }

    /// 杩斿洖鏄惁涓虹┖
    pub fn is_empty(&self) -> bool {
        self.vectors.is_empty()
    }

    /// 杩斿洖褰撳墠鍒嗗尯鏁?    pub fn num_partitions(&self) -> usize {
        self.partitions.len()
    }

    /// 杩斿洖鎬绘煡璇㈡鏁?    pub fn query_count(&self) -> usize {
        self.query_count
    }

    // 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€ 鍐呴儴鏂规硶 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    /// 鎵炬渶杩戠殑 nprobe 涓垎鍖?    fn find_probe_partitions(&self, query: &[f32]) -> Vec<usize> {
        let mut dists: Vec<(usize, f32)> = self.partitions.iter().enumerate()
            .map(|(i, p)| (i, distance(query, &p.centroid, self.config.metric)))
            .collect();
        dists.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        dists[..self.config.nprobe.min(dists.len())].iter().map(|(i, _)| *i).collect()
    }

    /// 鎵炬渶杩戠殑鍒嗗尯
    fn nearest_partition(&self, vector: &[f32]) -> usize {
        let mut best = 0;
        let mut best_dist = f32::MAX;
        for (i, p) in self.partitions.iter().enumerate() {
            let d = distance(vector, &p.centroid, self.config.metric);
            if d < best_dist {
                best_dist = d;
                best = i;
            }
        }
        best
    }

    /// 鏇存柊鍒嗗尯涓績锛堝潎鍊硷級
    fn update_centroid(&mut self, pid: usize) {
        let members = &self.partitions[pid].members;
        if members.is_empty() { return; }

        let dim = self.config.dim;
        let mut sum = vec![0.0f32; dim];
        for &vid in members {
            if let Some(vec) = self.vectors.get(&vid) {
                for j in 0..dim {
                    sum[j] += vec[j];
                }
            }
        }
        let n = members.len() as f32;
        for j in 0..dim {
            sum[j] /= n;
        }
        self.partitions[pid].centroid = sum;
    }

    /// 灏濊瘯瑁傚紑鍒嗗尯锛圕rackIVF 鏍稿績鎿嶄綔锛?    ///
    /// 鏉′欢锛氬垎鍖哄悜閲忔暟 > split_threshold 涓旀€诲垎鍖烘暟 < max_partitions
    /// 鏂规硶锛氱敤 k-means (k=2) 灏嗗垎鍖轰竴鍒嗕负浜?    fn try_crack_partition(&mut self, pid: usize) {
        if self.partitions.len() >= self.config.max_partitions { return; }

        let members = self.partitions[pid].members.clone();
        if members.len() < self.config.split_threshold * 2 { return; }

        // 鑾峰彇鍒嗗尯鍐呯殑鍚戦噺
        let vectors: Vec<&Vec<f32>> = members.iter()
            .filter_map(|vid| self.vectors.get(vid))
            .collect();
        if vectors.len() < 4 { return; }

        // k=2 k-means 瑁傚紑
        let dim = self.config.dim;
        let (centroid_a, centroid_b) = self.bisect_kmeans(&vectors, dim);

        // 閲嶆柊鍒嗛厤鎴愬憳
        let mut group_a = Vec::new();
        let mut group_b = Vec::new();
        for &vid in &members {
            if let Some(vec) = self.vectors.get(&vid) {
                let da = distance(vec, &centroid_a, self.config.metric);
                let db = distance(vec, &centroid_b, self.config.metric);
                if da <= db {
                    group_a.push(vid);
                } else {
                    group_b.push(vid);
                }
            }
        }

        // 濡傛灉瑁傚紑鏃犳晥锛堜竴杈逛负绌猴級锛岃烦杩?        if group_a.is_empty() || group_b.is_empty() { return; }

        // 鏇挎崲鍘熷垎鍖轰负 group_a锛屾柊澧?group_b
        self.partitions[pid] = CrackPartition {
            centroid: centroid_a,
            members: group_a,
            splittable: false,
        };
        self.partitions.push(CrackPartition {
            centroid: centroid_b,
            members: group_b,
            splittable: false,
        });
    }

    /// 鍒濆瑁傚紑锛氬皢鍏ㄥ眬鍒嗗尯蹇€熷垎鎴愬涓垎鍖?    fn crack_all(&mut self) {
        if self.vectors.is_empty() { return; }

        let target_partitions = self.config.max_partitions.min(
            (self.vectors.len() / self.config.split_threshold).max(2)
        );

        // 鏀堕泦鎵€鏈夊悜閲忓拰 ID
        let all_data: Vec<(VectorId, Vec<f32>)> = self.vectors.iter()
            .map(|(id, vec)| (*id, vec.clone()))
            .collect();
        let vectors_only: Vec<&Vec<f32>> = all_data.iter().map(|(_, v)| v).collect();

        // k-means 鑱氱被
        let centroids = self.kmeans(&vectors_only, target_partitions, 5);

        // 鍒嗛厤鍒版渶杩戜腑蹇?        let mut new_partitions: Vec<CrackPartition> = centroids.iter()
            .map(|c| CrackPartition {
                centroid: c.clone(),
                members: Vec::new(),
                splittable: false,
            })
            .collect();

        for (id, vec) in &all_data {
            let mut best = 0;
            let mut best_dist = f32::MAX;
            for (i, c) in centroids.iter().enumerate() {
                let d = distance(vec, c, self.config.metric);
                if d < best_dist {
                    best_dist = d;
                    best = i;
                }
            }
            new_partitions[best].members.push(*id);
        }

        // 绉婚櫎绌哄垎鍖?        self.partitions = new_partitions.into_iter()
            .filter(|p| !p.members.is_empty())
            .collect();
    }

    /// k=2 k-means锛坆isect k-means锛?    fn bisect_kmeans(&self, vectors: &[&Vec<f32>], dim: usize) -> (Vec<f32>, Vec<f32>) {
        // 鐢ㄦ渶杩滀袱鐐逛綔涓哄垵濮嬩腑蹇?        let mut max_dist = 0.0f32;
        let mut best_a = 0;
        let mut best_b = 1;
        for i in 0..vectors.len().min(20) {
            for j in (i + 1)..vectors.len().min(20) {
                let d = distance(vectors[i], vectors[j], self.config.metric);
                if d > max_dist {
                    max_dist = d;
                    best_a = i;
                    best_b = j;
                }
            }
        }

        let mut centroid_a = vectors[best_a].clone();
        let mut centroid_b = vectors[best_b].clone();

        // 杩唬 3 娆★紙杞婚噺绾э級
        for _ in 0..3 {
            let mut sum_a = vec![0.0f32; dim];
            let mut sum_b = vec![0.0f32; dim];
            let mut count_a = 0usize;
            let mut count_b = 0usize;

            for vec in vectors {
                let da = distance(vec, &centroid_a, self.config.metric);
                let db = distance(vec, &centroid_b, self.config.metric);
                if da <= db {
                    for j in 0..dim { sum_a[j] += vec[j]; }
                    count_a += 1;
                } else {
                    for j in 0..dim { sum_b[j] += vec[j]; }
                    count_b += 1;
                }
            }

            if count_a > 0 {
                for j in 0..dim { centroid_a[j] = sum_a[j] / count_a as f32; }
            }
            if count_b > 0 {
                for j in 0..dim { centroid_b[j] = sum_b[j] / count_b as f32; }
            }
        }

        (centroid_a, centroid_b)
    }

    /// 绠€鏄?k-means
    fn kmeans(&self, data: &[&Vec<f32>], k: usize, max_iters: usize) -> Vec<Vec<f32>> {
        let dim = self.config.dim;
        let n = data.len().min(k * 2);
        if n == 0 || data.is_empty() { return vec![vec![0.0; dim]; k]; }

        // stride 閲囨牱鍒濆鍖?        let step = data.len() / k;
        let mut centroids: Vec<Vec<f32>> = (0..k)
            .map(|i| data[(i * step).min(data.len() - 1)].clone())
            .collect();

        for _ in 0..max_iters {
            let mut sums = vec![vec![0.0f32; dim]; k];
            let mut counts = vec![0usize; k];

            for vec in data {
                let mut best = 0;
                let mut best_dist = f32::MAX;
                for (i, c) in centroids.iter().enumerate() {
                    let d = distance(vec, c, self.config.metric);
                    if d < best_dist {
                        best_dist = d;
                        best = i;
                    }
                }
                for j in 0..dim { sums[best][j] += vec[j]; }
                counts[best] += 1;
            }

            let mut changed = false;
            for i in 0..k {
                if counts[i] > 0 {
                    for j in 0..dim {
                        let new_val = sums[i][j] / counts[i] as f32;
                        if (centroids[i][j] - new_val).abs() > 1e-6 { changed = true; }
                        centroids[i][j] = new_val;
                    }
                }
            }
            if !changed { break; }
        }

        centroids
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_crack_ivf_basic() {
        let mut idx = CrackIvfIndex::new(CrackIvfConfig {
            dim: 3,
            metric: DistanceMetric::L2,
            max_partitions: 8,
            split_threshold: 5,
            nprobe: 2,
        });

        // 鎻掑叆涓€浜涘悜閲忥紙鏃犻渶璁粌锛?        for i in 0..30u64 {
            let x = (i % 3) as f32;
            let y = (i / 3) as f32 * 0.1;
            idx.insert(i, vec![x, y, 0.0]);
        }

        // 绔嬪嵆鍙悳绱紙闆剁储寮曞欢杩燂級
        let r = idx.search(&[0.0, 0.0, 0.0], 5);
        assert!(!r.is_empty());
        assert_eq!(r[0].0, 0); // 鏈€杩戠殑搴旇鏄?(0,0,0)

        // 鎼滅储鍚庡簲瑙﹀彂瑁傚紑
        assert!(idx.num_partitions() > 1, "鏌ヨ鍚庡簲瑁傚紑鍒嗗尯");
    }

    #[test]
    fn test_crack_ivf_adaptive() {
        let mut idx = CrackIvfIndex::new(CrackIvfConfig {
            dim: 2,
            metric: DistanceMetric::L2,
            max_partitions: 16,
            split_threshold: 3,
            nprobe: 4,
        });

        // 鐢熸垚涓や釜鑱氱被
        for i in 0..20u64 {
            idx.insert(i, vec![0.0 + (i as f32) * 0.01, 0.0]);
        }
        for i in 20..40u64 {
            idx.insert(i, vec![10.0 + ((i - 20) as f32) * 0.01, 0.0]);
        }

        // 鎼滅储绗竴涓仛绫?        let r1 = idx.search(&[0.0, 0.0], 5);
        assert!(!r1.is_empty());

        // 澶氭鏌ヨ瑙﹀彂鏇村瑁傚紑
        for _ in 0..5 {
            idx.search(&[0.0, 0.0], 3);
            idx.search(&[10.0, 0.0], 3);
        }

        // 搴旇宸茬粡瑁傚紑鎴愬涓垎鍖?        assert!(idx.num_partitions() >= 2, "澶氭鏌ヨ鍚庡簲鏈夊涓垎鍖?);
    }

    #[test]
    fn test_crack_ivf_recall() {
        let mut idx = CrackIvfIndex::new(CrackIvfConfig {
            dim: 3,
            metric: DistanceMetric::Cosine,
            max_partitions: 16,
            split_threshold: 2,
            nprobe: 4,
        });

        // 鎻掑叆 100 涓悜閲?        for i in 0..100u64 {
            let angle = (i as f32 / 100.0) * std::f32::consts::PI * 2.0;
            idx.insert(i, vec![angle.cos(), angle.sin(), 0.0]);
        }

        // 澶氭鎼滅储浠ヨЕ鍙戣寮€
        for _ in 0..10 {
            idx.search(&[1.0, 0.0, 0.0], 5);
        }

        // 楠岃瘉鍙洖
        let r = idx.search(&[1.0, 0.0, 0.0], 5);
        assert!(!r.is_empty());
        // id=0 鐨勫悜閲忔槸 (1,0,0)锛屽簲璇ュ緢杩?        let found_top = r[0].0;
        assert!(found_top == 0 || found_top == 100 - 1, "搴旇鎵惧埌鎺ヨ繎 (1,0,0) 鐨勫悜閲?);
    }
}
