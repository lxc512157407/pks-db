//! 实现成熟度: [Partial]
///
/// IVF² — 融合经典 IVF 与空间倒排索引的过滤 ANNS (ICML 2025)
///
/// 核心思想：
/// 将经典 IVF（按聚类分区）与属性倒排索引（按属性值分区）融合，
/// 在搜索时只扫描两个索引的交集，大幅减少候选向量数量。
///
/// 实现方式：
/// 1. 经典 IVF：按向量相似度分区（已有 IvfPqIndex）
/// 2. 属性倒排索引：按元数据属性（如 tag/category）分区
/// 3. 搜索时：先通过属性过滤缩小候选集，再在候选集内做 ANN 搜索
///
/// 优势：
/// - 过滤 ANNS 比标准方法快 1.97x（ICML 2025 报告）
/// - 属性过滤在索引层面完成，不需要后过滤
/// - 与现有 FAVOR + NaviX 形成三重过滤优化
use std::collections::HashMap;

use super::distance::{DistanceMetric, distance};
use super::hnsw::VectorId;

/// 属性值类型
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AttrValue {
    Str(String),
    Int(i64),
    Bool(bool),
}

/// 属性过滤条件
#[derive(Debug, Clone)]
pub enum AttrFilter {
    /// 等于
    Eq(String, AttrValue),
    /// 集合包含
    In(String, Vec<AttrValue>),
    /// 范围（用于整数属性）
    Range(String, i64, i64),
}

/// IVF² 融合索引配置
#[derive(Debug, Clone)]
pub struct Ivf2Config {
    /// 向量维度
    pub dim: usize,
    /// 聚类数量
    pub nlist: usize,
    /// 搜索时扫描的聚类数
    pub nprobe: usize,
    /// 距离度量
    pub metric: DistanceMetric,
}

impl Default for Ivf2Config {
    fn default() -> Self {
        Self {
            dim: 128,
            nlist: 256,
            nprobe: 8,
            metric: DistanceMetric::Cosine,
        }
    }
}

/// IVF² 融合索引
///
/// 双索引结构：
/// - vector_index: 向量 ID → 向量数据
/// - attr_index: 属性名 → 属性值 → 向量 ID 集合（倒排索引）
/// - cluster_index: 聚类 ID → 向量 ID 列表（IVF 分区）
///
/// P4.2 连续存储优化：向量数据存放在连续的 `vector_data: Vec<f32>` 中，
/// 搜索时按聚类批量读取，提升 CPU cache 命中率。
pub struct Ivf2Index {
    config: Ivf2Config,
    /// 向量存储: id → vector（保留用于兼容和单向量查找）
    vectors: HashMap<VectorId, Vec<f32>>,
    /// P4.2 连续存储：所有向量数据平铺在一块连续内存中
    vector_data: Vec<f32>,
    /// P4.2 偏移表： id → (offset, len)（len == config.dim）
    vector_offsets: HashMap<VectorId, usize>,
    /// 属性存储： id → (attr_name → attr_value)
    attributes: HashMap<VectorId, HashMap<String, AttrValue>>,
    /// 属性倒排索引: attr_name → attr_value → Set<id>
    attr_inverted: HashMap<String, HashMap<AttrValue, Vec<VectorId>>>,
    /// 聚类中心
    centroids: Vec<Vec<f32>>,
    /// 聚类分区: cluster_id → Vec<id>
    clusters: Vec<Vec<VectorId>>,
    /// 向量 → 聚类分配
    vector_cluster: HashMap<VectorId, usize>,
}

impl Ivf2Index {
    pub fn new(config: Ivf2Config) -> Self {
        Self {
            config,
            vectors: HashMap::new(),
            vector_data: Vec::new(),
            vector_offsets: HashMap::new(),
            attributes: HashMap::new(),
            attr_inverted: HashMap::new(),
            centroids: Vec::new(),
            clusters: Vec::new(),
            vector_cluster: HashMap::new(),
        }
    }

    /// 插入向量（带属性）
    pub fn insert(&mut self, id: VectorId, vector: Vec<f32>, attrs: HashMap<String, AttrValue>) {
        // 维度校验：维度不匹配时拒绝插入
        if vector.len() != self.config.dim {
            tracing::warn!(
                "IVF2 insert dimension mismatch: expected {}, got {}, skipping vector {}",
                self.config.dim,
                vector.len(),
                id
            );
            return;
        }

        // P4.2 连续存储：追加到平铺数组，记录偏移
        let offset = self.vector_data.len();
        self.vector_data.extend_from_slice(&vector);
        self.vector_offsets.insert(id, offset);

        // 存储向量（兼容路径）
        self.vectors.insert(id, vector.clone());

        // 更新属性倒排索引
        for (attr_name, attr_value) in &attrs {
            self.attr_inverted
                .entry(attr_name.clone())
                .or_default()
                .entry(attr_value.clone())
                .or_default()
                .push(id);
        }

        // 存储属性
        self.attributes.insert(id, attrs);

        // 简易聚类分配：找到最近的聚类中心，如果无中心则创建
        if self.centroids.is_empty() {
            self.centroids.push(vector);
            self.clusters.push(vec![id]);
            self.vector_cluster.insert(id, 0);
        } else {
            let nearest = self.find_nearest_centroid(&vector);
            self.clusters[nearest].push(id);
            self.vector_cluster.insert(id, nearest);

            // 如果聚类数不够，偶尔分裂新聚类
            // L27 修复：split_threshold 设置上限，防止随数据量无限增长导致聚类过多
            let raw_threshold = (self.vectors.len() * 2).div_ceil(self.centroids.len().max(1));
            // 每个聚类最多容纳 nlist 的平均分配量的 2 倍，上限 1024 防止退化
            let avg_per_cluster = self.config.nlist.max(1);
            let split_threshold = raw_threshold.min(avg_per_cluster * 2).max(64);
            if self.centroids.len() < self.config.nlist
                && self.clusters[nearest].len() > split_threshold
            {
                let new_id = self.centroids.len();
                self.centroids.push(vector);
                self.clusters.push(vec![id]);
                // 从旧聚类移除
                self.clusters[nearest].retain(|&x| x != id);
                self.vector_cluster.insert(id, new_id);
            }
        }
    }

    /// P4.2 从连续存储读取向量（cache 友好），fallback 到 HashMap
    ///
    /// 搜索热路径调用此方法，避免每向量一次 HashMap 查找 + Vec<f32> 解引用
    fn get_vector(&self, id: VectorId) -> Option<&[f32]> {
        let offset = *self.vector_offsets.get(&id)?;
        let end = offset + self.config.dim;
        if end <= self.vector_data.len() {
            Some(&self.vector_data[offset..end])
        } else {
            self.vectors.get(&id).map(|v| v.as_slice())
        }
    }

    /// 找到最近的聚类中心
    fn find_nearest_centroid(&self, vector: &[f32]) -> usize {
        let mut best = 0;
        let mut best_dist = f32::MAX;
        for (i, centroid) in self.centroids.iter().enumerate() {
            let dist = distance(vector, centroid, self.config.metric);
            if dist < best_dist {
                best_dist = dist;
                best = i;
            }
        }
        best
    }

    /// 索引是否已准备好搜索（至少有一个聚类中心）
    ///
    /// B66: 提供显式的就绪状态检查，供调用方判断是否可以搜索
    pub fn is_ready(&self) -> bool {
        !self.centroids.is_empty()
    }

    /// 获取聚类数量
    pub fn cluster_count(&self) -> usize {
        self.centroids.len()
    }

    /// IVF² 核心搜索：融合 IVF 分区 + 属性倒排索引
    ///
    /// 搜索流程：
    /// 1. 属性过滤：通过倒排索引获取满足属性的向量集合
    /// 2. IVF 过滤：找到最近的 nprobe 个聚类
    /// 3. 取交集：只搜索同时满足属性和聚类的向量
    /// 4. 精确排序
    pub fn search(&self, query: &[f32], k: usize, filters: &[AttrFilter]) -> Vec<(VectorId, f32)> {
        // 步骤 1: 属性过滤：收集满足所有过滤条件的向量集合
        let attr_candidates = super::ivf2_helpers::apply_filters(&self.attr_inverted, filters);

        // 步骤 2: IVF 过滤：找到最近的 nprobe 个聚类
        let mut cluster_dists: Vec<(usize, f32)> = self
            .centroids
            .iter()
            .enumerate()
            .map(|(i, c)| (i, distance(query, c, self.config.metric)))
            .collect();
        cluster_dists.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        let probe_clusters: std::collections::HashSet<usize> = cluster_dists
            .iter()
            .take(self.config.nprobe)
            .map(|(id, _)| *id)
            .collect();

        // 步骤 3: 取交集：同时满足属性 + 聚类的向量
        let mut results = Vec::new();

        if let Some(candidates) = attr_candidates {
            // 有属性过滤：只搜索交集
            for &id in &candidates {
                let cluster = match self.vector_cluster.get(&id) {
                    Some(&c) => c,
                    None => continue,
                };
                if !probe_clusters.contains(&cluster) {
                    continue;
                }

                // P4.2：从连续存储读取向量（cache 友好）
                if let Some(v) = self.get_vector(id) {
                    let dist = distance(query, v, self.config.metric);
                    results.push((id, dist));
                }
            }
        } else {
            // 无属性过滤：只做 IVF 搜索
            for &cluster_id in &probe_clusters {
                for &id in self.clusters.get(cluster_id).unwrap_or(&vec![]) {
                    // P4.2：从连续存储读取向量（cache 友好）
                    if let Some(v) = self.get_vector(id) {
                        let dist = distance(query, v, self.config.metric);
                        results.push((id, dist));
                    }
                }
            }
        }

        // 步骤 4: 精确排序
        results.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        results.truncate(k);
        results
    }

    /// 索引统计
    pub fn stats(&self) -> Ivf2Stats {
        Ivf2Stats {
            vector_count: self.vectors.len(),
            cluster_count: self.centroids.len(),
            attr_count: self.attr_inverted.len(),
            avg_cluster_size: if self.clusters.is_empty() {
                0.0
            } else {
                self.clusters.iter().map(|c| c.len()).sum::<usize>() as f32
                    / self.clusters.len() as f32
            },
        }
    }
}

/// IVF² 统计
#[derive(Debug, Clone)]
pub struct Ivf2Stats {
    pub vector_count: usize,
    pub cluster_count: usize,
    pub attr_count: usize,
    pub avg_cluster_size: f32,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// P4.2 连续存储：插入后 vector_data 应包含所有向量数据
    #[test]
    fn test_contiguous_storage_after_insert() {
        let mut idx = Ivf2Index::new(Ivf2Config {
            dim: 4,
            nlist: 4,
            nprobe: 1,
            metric: DistanceMetric::L2,
        });
        idx.insert(1, vec![1.0, 2.0, 3.0, 4.0], HashMap::new());
        idx.insert(2, vec![5.0, 6.0, 7.0, 8.0], HashMap::new());
        // 连续存储应有 8 个 f32
        assert_eq!(idx.vector_data.len(), 8);
        assert_eq!(&idx.vector_data[..4], &[1.0, 2.0, 3.0, 4.0]);
        assert_eq!(&idx.vector_data[4..8], &[5.0, 6.0, 7.0, 8.0]);
    }

    /// P4.2 get_vector 从连续存储返回正确切片
    #[test]
    fn test_get_vector_from_contiguous() {
        let mut idx = Ivf2Index::new(Ivf2Config {
            dim: 3,
            nlist: 2,
            nprobe: 1,
            metric: DistanceMetric::L2,
        });
        idx.insert(10, vec![0.1, 0.2, 0.3], HashMap::new());
        idx.insert(20, vec![0.4, 0.5, 0.6], HashMap::new());
        assert_eq!(idx.get_vector(10), Some(&[0.1_f32, 0.2, 0.3][..]));
        assert_eq!(idx.get_vector(20), Some(&[0.4_f32, 0.5, 0.6][..]));
        assert_eq!(idx.get_vector(99), None);
    }

    /// P4.2 搜索结果与连续存储前的行为一致
    #[test]
    fn test_search_with_contiguous_storage() {
        let mut idx = Ivf2Index::new(Ivf2Config {
            dim: 2,
            nlist: 2,
            nprobe: 2,
            metric: DistanceMetric::L2,
        });
        idx.insert(1, vec![0.0, 0.0], HashMap::new());
        idx.insert(2, vec![1.0, 1.0], HashMap::new());
        idx.insert(3, vec![0.1, 0.1], HashMap::new());

        let results = idx.search(&[0.0, 0.0], 2, &[]);
        assert_eq!(results.len(), 2);
        // 最近的应是 id=1 (0,0) 和 id=3 (0.1,0.1)
        assert_eq!(results[0].0, 1);
        assert_eq!(results[1].0, 3);
    }
}
