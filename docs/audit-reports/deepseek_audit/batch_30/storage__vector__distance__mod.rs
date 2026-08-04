/// 向量距离计算模块
///
/// 支持三种距离度量：
/// - Cosine: 余弦距离 = 1 - cos(a,b)
/// - L2: 欧几里得距离
/// - InnerProduct: 内积距离 = -dot(a,b)（负内积，越小越相似）
///
/// 性能优化：
/// - x86_64 平台自动使用 AVX2+FMA SIMD 指令
/// - aarch64 平台自动使用 NEON SIMD 指令（OPT-3，嵌入式 ARM 优化）
/// - 其他平台回退到标量实现
mod distance_simd;

use std::cmp::Ordering;

/// 距离度量类型
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum DistanceMetric {
    /// 余弦距离 = 1 - cos(a,b)
    Cosine,
    /// L2 欧几里得距离
    L2,
    /// 内积距离 = -dot(a,b)，适用于已归一化的最大内积搜索
    InnerProduct,
}

/// 计算两个向量之间的距离（SIMD 优化）
pub fn distance(a: &[f32], b: &[f32], metric: DistanceMetric) -> f32 {
    // BugHunt-13 FIX: 长度不匹配时 AVX2 用 a.len() 读 b 会 OOB，
    // 标量路径 zip() 截断。统一截断到 min_len 保证一致性。
    let n = a.len().min(b.len());
    let a = &a[..n];
    let b = &b[..n];
    match metric {
        DistanceMetric::Cosine => distance_simd::distance_cosine_simd(a, b),
        DistanceMetric::L2 => distance_simd::distance_l2_simd(a, b),
        DistanceMetric::InnerProduct => distance_simd::distance_ip_simd(a, b),
    }
}

/// 归一化向量到单位长度
pub fn normalize(vec: &mut [f32]) {
    let norm: f32 = vec.iter().map(|x| x * x).sum::<f32>().sqrt();
    // BugHunt-13 FIX: norm=Inf 时 x/Inf=0, Inf/Inf=NaN → 污染向量。
    // 仅当 norm 为有限正数时才归一化。
    if norm > 0.0 && norm.is_finite() {
        for v in vec.iter_mut() {
            *v /= norm;
        }
    }
}

// ========================================================================
// 优先队列辅助类型（HNSW 内部使用）
// ========================================================================

/// 最大堆节点（距离最大在顶），用于 result 集合，保留最近的 ef 个
#[derive(Debug, Clone, Copy)]
pub(crate) struct DistNode {
    pub(crate) dist: f32,
    pub(crate) node_id: u32,
}
impl PartialEq for DistNode {
    fn eq(&self, o: &Self) -> bool {
        self.dist == o.dist && self.node_id == o.node_id
    }
}
impl Eq for DistNode {}
impl PartialOrd for DistNode {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for DistNode {
    fn cmp(&self, o: &Self) -> Ordering {
        self.dist
            .partial_cmp(&o.dist)
            .unwrap_or(Ordering::Equal)
            .then_with(|| self.node_id.cmp(&o.node_id))
    }
}

/// 最小堆节点（距离最小在顶），用于候选集合，优先探索最近邻
#[derive(Debug, Clone, Copy)]
pub(crate) struct DistNodeMin {
    pub(crate) dist: f32,
    pub(crate) node_id: u32,
}
impl PartialEq for DistNodeMin {
    fn eq(&self, o: &Self) -> bool {
        self.dist == o.dist && self.node_id == o.node_id
    }
}
impl Eq for DistNodeMin {}
impl PartialOrd for DistNodeMin {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for DistNodeMin {
    fn cmp(&self, o: &Self) -> Ordering {
        o.dist
            .partial_cmp(&self.dist)
            .unwrap_or(Ordering::Equal)
            .then_with(|| o.node_id.cmp(&self.node_id))
    }
}
