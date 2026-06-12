/// CrackIVF: 自适应分区索引（Cracking Vector Index — VLDB 2025）
///
/// 核心思想：传统 IVF 需要预先训练聚类中心，冷启动时无法搜索。
/// CrackIVF 将"数据库 cracking"思想引入向量索引：
/// 1. 初始状态：不训练，直接暴力搜索（零索引延迟）
/// 2. 每次搜索后，根据查询位置"裂开"（crack）空间，形成自适应分区
/// 3. 随着查询量增加，分区越来越精细，搜索越来越快
/// 4. 最终收敛到接近预训练 IVF 的性能
///
/// 效果：
/// - 零索引初始化时间（vs IVF 的 k-means 训练时间）
/// - 10-1000x 加速冷启动查询
/// - 最终查询性能接近预训练 IVF
///
/// 适用场景：
/// - 冷启动 / 即时查询（数据刚加载就需搜索）
/// - 查询分布不均匀（热点区域自动优化）
/// - 与 LAI 自适应索引理念完美契合

use std::collections::HashMap;

use super::distance::{distance, DistanceMetric};
use super::hnsw::VectorId;

/// CrackIVF 配置
#[derive(Debug, Clone)]
pub struct CrackIvfConfig {
    /// 向量维度
    pub dim: usize,
    /// 距离度量
    pub metric: DistanceMetric,
    /// 最大分区数（达到后不再裂开）
    pub max_partitions: usize,
    /// 分裂阈值：分区中向量数超过此值才考虑裂开
    pub split_threshold: usize,
    /// 搜索时扫描的分区数
    pub nprobe: usize,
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

/// 自适应分区
#[derive(Debug, Clone)]
struct CrackPartition {
    /// 分区中心（所有向量的均值）
    centroid: Vec<f32>,
    /// 分区内的向量 ID
    members: Vec<VectorId>,
    /// 是否已达到分裂阈值
    splittable: bool,
}

/// CrackIVF 索引
pub struct CrackIvfIndex {
    config: CrackIvfConfig,
    /// 自适应分区列表
    partitions: Vec<CrackPartition>,
    /// 原始向量存储
    vectors: HashMap<VectorId, Vec<f32>>,
    /// 是否已初始化（至少有一个分区）
    initialized: bool,
    /// 总查询次数（用于追踪自适应进度）
    query_count: usize,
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

    /// 插入向量（无需训练，直接存储）
    ///
    /// 与传统 IVF 不同，CrackIVF 不需要预先训练即可插入。
    /// 初始时所有向量放入一个全局分区，查询时逐步裂开。
    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>) {
        if vector.len() != self.config.dim { return; }

        self.vectors.insert(id, vector);

        if !self.initialized {
            // 创建第一个分区，包含所有向量
            self.partitions.push(CrackPartition {
                centroid: vec![0.0; self.config.dim],
                members: vec![id],
                splittable: false,
            });
            self.initialized = true;
        } else {
            // 添加到最近的分区
            let vector_ref = self.vectors.get(&id).unwrap();
            let cid = self.nearest_partition(vector_ref);
            self.partitions[cid].members.push(id);
            // 更新中心
            self.update_centroid(cid);
        }
    }

    /// 搜索 top-K 最近邻
    ///
    /// 自适应行为：
    /// 1. 找最近的 nprobe 个分区
    /// 2. 在这些分区中暴力搜索
    /// 3. 搜索后尝试裂开被查询的分区（自适应优化）
    pub fn search(&mut self, query: &[f32], k: usize) -> Vec<(VectorId, f32)> {
        if self.vectors.is_empty() {
            return vec![];
        }

        self.query_count += 1;

        if self.partitions.len() <= 1 && self.partitions.get(0).map_or(true, |p| p.members.len() < self.config.split_threshold) {
            // 全局暴力搜索（尚未裂开）
            let mut results: Vec<(VectorId, f32)> = self.vectors.iter()
                .map(|(id, vec)| (*id, distance(query, vec, self.config.metric)))
                .collect();
            results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
            results.truncate(k);

            // 第一次查询后触发初始裂开
            if self.query_count == 1 && self.vectors.len() >= self.config.split_threshold {
                self.crack_all();
            }

            return results;
        }

        // 找最近的 nprobe 个分区
        let probe_ids = self.find_probe_partitions(query);

        // 在这些分区中搜索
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

        // 搜索后尝试裂开被查询的分区（自适应优化核心）
        for &pid in &probe_ids {
            self.try_crack_partition(pid);
        }

        candidates
    }

    /// 返回已插入向量数量
    pub fn len(&self) -> usize {
        self.vectors.len()
    }

    /// 返回是否为空
    pub fn is_empty(&self) -> bool {
        self.vectors.is_empty()
    }

    /// 返回当前分区数
    pub fn num_partitions(&self) -> usize {
        self.partitions.len()
    }

    /// 返回总查询次数
    pub fn query_count(&self) -> usize {
        self.query_count
    }

    // ────────────────── 内部方法 ──────────────────

    /// 找最近的 nprobe 个分区
    fn find_probe_partitions(&self, query: &[f32]) -> Vec<usize> {
        let mut dists: Vec<(usize, f32)> = self.partitions.iter().enumerate()
            .map(|(i, p)| (i, distance(query, &p.centroid, self.config.metric)))
            .collect();
        dists.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        dists[..self.config.nprobe.min(dists.len())].iter().map(|(i, _)| *i).collect()
    }

    /// 找最近的分区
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

    /// 更新分区中心（均值）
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

    /// 尝试裂开分区（CrackIVF 核心操作）
    ///
    /// 条件：分区向量数 > split_threshold 且总分区数 < max_partitions
    /// 方法：用 k-means (k=2) 将分区一分为二
    fn try_crack_partition(&mut self, pid: usize) {
        if self.partitions.len() >= self.config.max_partitions { return; }

        let members = self.partitions[pid].members.clone();
        if members.len() < self.config.split_threshold * 2 { return; }

        // 获取分区内的向量
        let vectors: Vec<&Vec<f32>> = members.iter()
            .filter_map(|vid| self.vectors.get(vid))
            .collect();
        if vectors.len() < 4 { return; }

        // k=2 k-means 裂开
        let dim = self.config.dim;
        let (centroid_a, centroid_b) = self.bisect_kmeans(&vectors, dim);

        // 重新分配成员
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

        // 如果裂开无效（一边为空），跳过
        if group_a.is_empty() || group_b.is_empty() { return; }

        // 替换原分区为 group_a，新增 group_b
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

    /// 初始裂开：将全局分区快速分成多个分区
    fn crack_all(&mut self) {
        if self.vectors.is_empty() { return; }

        let target_partitions = self.config.max_partitions.min(
            (self.vectors.len() / self.config.split_threshold).max(2)
        );

        // 收集所有向量和 ID
        let all_data: Vec<(VectorId, Vec<f32>)> = self.vectors.iter()
            .map(|(id, vec)| (*id, vec.clone()))
            .collect();
        let vectors_only: Vec<&Vec<f32>> = all_data.iter().map(|(_, v)| v).collect();

        // k-means 聚类
        let centroids = self.kmeans(&vectors_only, target_partitions, 5);

        // 分配到最近中心
        let mut new_partitions: Vec<CrackPartition> = centroids.iter()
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

        // 移除空分区
        self.partitions = new_partitions.into_iter()
            .filter(|p| !p.members.is_empty())
            .collect();
    }

    /// k=2 k-means（bisect k-means）
    fn bisect_kmeans(&self, vectors: &[&Vec<f32>], dim: usize) -> (Vec<f32>, Vec<f32>) {
        // 用最远两点作为初始中心
        let mut max_dist = 0.0f32;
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

        // 迭代 3 次（轻量级）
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

    /// 简易 k-means
    fn kmeans(&self, data: &[&Vec<f32>], k: usize, max_iters: usize) -> Vec<Vec<f32>> {
        let dim = self.config.dim;
        let n = data.len().min(k * 2);
        if n == 0 || data.is_empty() { return vec![vec![0.0; dim]; k]; }

        // stride 采样初始化
        let step = data.len() / k;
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

        // 插入一些向量（无需训练）
        for i in 0..30u64 {
            let x = (i % 3) as f32;
            let y = (i / 3) as f32 * 0.1;
            idx.insert(i, vec![x, y, 0.0]);
        }

        // 立即可搜索（零索引延迟）
        let r = idx.search(&[0.0, 0.0, 0.0], 5);
        assert!(!r.is_empty());
        assert_eq!(r[0].0, 0); // 最近的应该是 (0,0,0)

        // 搜索后应触发裂开
        assert!(idx.num_partitions() > 1, "查询后应裂开分区");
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

        // 生成两个聚类
        for i in 0..20u64 {
            idx.insert(i, vec![0.0 + (i as f32) * 0.01, 0.0]);
        }
        for i in 20..40u64 {
            idx.insert(i, vec![10.0 + ((i - 20) as f32) * 0.01, 0.0]);
        }

        // 搜索第一个聚类
        let r1 = idx.search(&[0.0, 0.0], 5);
        assert!(!r1.is_empty());

        // 多次查询触发更多裂开
        for _ in 0..5 {
            idx.search(&[0.0, 0.0], 3);
            idx.search(&[10.0, 0.0], 3);
        }

        // 应该已经裂开成多个分区
        assert!(idx.num_partitions() >= 2, "多次查询后应有多个分区");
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

        // 插入 100 个向量
        for i in 0..100u64 {
            let angle = (i as f32 / 100.0) * std::f32::consts::PI * 2.0;
            idx.insert(i, vec![angle.cos(), angle.sin(), 0.0]);
        }

        // 多次搜索以触发裂开
        for _ in 0..10 {
            idx.search(&[1.0, 0.0, 0.0], 5);
        }

        // 验证召回
        let r = idx.search(&[1.0, 0.0, 0.0], 5);
        assert!(!r.is_empty());
        // id=0 的向量是 (1,0,0)，应该很近
        let found_top = r[0].0;
        assert!(found_top == 0 || found_top == 100 - 1, "应该找到接近 (1,0,0) 的向量");
    }
}
