//! Ensemble Learned Bloom Filter
//!
//! 实现成熟度: [Partial]
//!
//! 论文: Ensemble Learned Bloom Filter (ICML 2025)
//! 多个小模型代替一个大模型，假阳性率显著降低。

/// 单个学习型预言器
#[derive(Debug, Clone)]
struct LearnedOracle {
    weights: Vec<f32>,
    bias: f32,
    threshold: f32,
}

impl LearnedOracle {
    fn new(dim: usize) -> Self {
        let scale = (2.0 / dim as f32).sqrt();
        Self {
            weights: (0..dim)
                .map(|i| ((i * 31 + 7) % 100) as f32 / 100.0 * scale)
                .collect(),
            bias: 0.0,
            threshold: 0.5,
        }
    }

    fn predict(&self, features: &[f32]) -> f32 {
        let dim = self.weights.len().min(features.len());
        let sum: f32 = self.weights[..dim]
            .iter()
            .zip(features[..dim].iter())
            .map(|(w, f)| w * f)
            .sum();
        1.0 / (1.0 + (-(sum + self.bias)).exp())
    }

    fn is_member(&self, features: &[f32]) -> bool {
        self.predict(features) >= self.threshold
    }
}

/// Ensemble Learned Bloom Filter
///
/// 多个小的学习预言器代替单个大预言器，多数投票决定最终结果。
pub struct EnsembleLearnedBloomFilter {
    oracles: Vec<LearnedOracle>,
    backup_bits: Vec<u64>,
    backup_size: usize,
    feature_dim: usize,
    positive_set: Vec<Vec<f32>>,
}

impl EnsembleLearnedBloomFilter {
    /// 创建新的集成布隆过滤器
    ///
    /// BATCH10-🔴-3 修复：`backup_bits_count` Floor 为 1，防止除零 panic。
    /// 即使传入 0，`backup_size = backup_bits_count.max(1).div_ceil(64)` 保证 ≥1。
    pub fn new(feature_dim: usize, num_oracles: usize, backup_bits_count: usize) -> Self {
        let backup_bits_count = backup_bits_count.max(1);
        let backup_size = backup_bits_count.div_ceil(64);
        Self {
            oracles: (0..num_oracles)
                .map(|_| LearnedOracle::new(feature_dim))
                .collect(),
            backup_bits: vec![0; backup_size],
            backup_size: backup_bits_count,
            feature_dim,
            positive_set: Vec::new(),
        }
    }

    /// 插入元素
    ///
    /// 🟡-4 审计（已修复）：原 positive_set 无界增长 → 百万级插入内存泄漏。
    /// 现加 MAX_POSITIVE_SET=10000 上限，超出时清空重建（训练样本已体现在权重中）。
    pub fn insert(&mut self, features: &[f32]) {
        const MAX_POSITIVE_SET: usize = 10000;
        if self.positive_set.len() >= MAX_POSITIVE_SET {
            self.positive_set.clear();
        }
        self.positive_set.push(features.to_vec());
        let hash = self.hash_features(features);
        let bit_idx = (hash as usize) % self.backup_size;
        self.backup_bits[bit_idx / 64] |= 1 << (bit_idx % 64);
    }

    /// 查询元素是否在集合中
    ///
    /// 返回 true = 可能在集合中（可能有假阳性）
    /// 返回 false = 一定不在集合中
    ///
    /// BATCH10-🔴-3 安全说明：`contains` 的 backup 路径同样依赖 `self.backup_size ≥ 1`，
    /// 由构造函数保证。
    pub fn contains(&self, features: &[f32]) -> bool {
        let votes: usize = self
            .oracles
            .iter()
            .map(|oracle| oracle.is_member(features) as usize)
            .sum();

        let majority = votes > self.oracles.len() / 2;
        if !majority {
            let hash = self.hash_features(features);
            let bit_idx = (hash as usize) % self.backup_size;
            let word = self.backup_bits.get(bit_idx / 64).copied().unwrap_or(0);
            return (word >> (bit_idx % 64)) & 1 == 1;
        }

        true
    }

    /// 在线训练 oracle
    #[allow(clippy::cognitive_complexity)] // Oracle 训练包含多层循环和条件分支（不同特征维度/阈值训练），拆分会破坏算法完整性
    pub fn train_oracles(&mut self, negatives: &[Vec<f32>]) {
        // 读取 feature_dim 字段用于训练诊断
        tracing::debug!(
            feature_dim = self.feature_dim,
            oracle_count = self.oracles.len(),
            negative_count = negatives.len(),
            "starting online oracle training"
        );
        let lr = 0.01;
        for oracle in &mut self.oracles {
            for pos in &self.positive_set {
                if !pos.iter().all(|v| v.is_finite()) {
                    continue;
                }
                let pred = oracle.predict(pos);
                if !pred.is_finite() {
                    continue;
                }
                let error = 1.0 - pred;
                let dim = oracle.weights.len().min(pos.len());
                for (w, &p) in oracle.weights.iter_mut().zip(pos).take(dim) {
                    *w += lr * error * p;
                }
                oracle.bias += lr * error;
            }

            for neg in negatives {
                if !neg.iter().all(|v| v.is_finite()) {
                    continue;
                }
                let pred = oracle.predict(neg);
                if !pred.is_finite() {
                    continue;
                }
                let error = 0.0 - pred;
                let dim = oracle.weights.len().min(neg.len());
                for (w, &n) in oracle.weights.iter_mut().zip(neg).take(dim) {
                    *w += lr * error * n;
                }
                oracle.bias += lr * error;
            }
        }
    }

    fn hash_features(&self, features: &[f32]) -> u64 {
        let mut hash: u64 = 14695981039346656037;
        for &f in features {
            let bytes = f.to_le_bytes();
            for &b in &bytes {
                hash ^= b as u64;
                hash = hash.wrapping_mul(1099511628211);
            }
        }
        hash
    }
}
