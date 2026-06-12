// ========================================================================
// Ensemble Learned Bloom Filter (ICML 2025)
// - 多个小模型代替一个大模型，假阳性率显著降低
// - 用于 membership testing 加速
//
// Lethe 可塑性持续学习 (KDD 2026)
// - 可塑性感知的在线持续学习
// - 设备端 AI：旧知识不被新知识覆盖
// - 与 MAML 互补：MAML 是快速适应，Lethe 是防止遗忘
//
// 设计原则：纯 Rust，零外部依赖，嵌入式友好
// ========================================================================

use std::collections::HashMap;

// ========================================================================
// 模块 1: Ensemble Learned Bloom Filter (ICML 2025)
// ========================================================================

/// 单个学习型预言器
#[derive(Debug, Clone)]
struct LearnedOracle {
    /// 权重向量
    weights: Vec<f32>,
    /// 偏置
    bias: f32,
    /// 阈值
    threshold: f32,
}

impl LearnedOracle {
    fn new(dim: usize) -> Self {
        let scale = (2.0 / dim as f32).sqrt();
        Self {
            weights: (0..dim).map(|i| ((i * 31 + 7) % 100) as f32 / 100.0 * scale).collect(),
            bias: 0.0,
            threshold: 0.5,
        }
    }

    fn predict(&self, features: &[f32]) -> f32 {
        let dim = self.weights.len().min(features.len());
        let sum: f32 = self.weights[..dim].iter()
            .zip(features[..dim].iter())
            .map(|(w, f)| w * f)
            .sum();
        1.0 / (1.0 + (-(sum + self.bias)).exp()) // sigmoid
    }

    fn is_member(&self, features: &[f32]) -> bool {
        self.predict(features) >= self.threshold
    }
}

/// Ensemble Learned Bloom Filter
///
/// 核心思想（ICML 2025）：
/// - 使用多个小的学习预言器（oracle）代替单个大预言器
/// - 每个 oracle 独立判断 membership
/// - 取多数投票决定最终结果
/// - 假阳性率显著降低，同时保持空间紧凑
pub struct EnsembleLearnedBloomFilter {
    /// 多个学习预言器
    oracles: Vec<LearnedOracle>,
    /// 备份布隆过滤器（处理 oracle 假阴性）
    backup_bits: Vec<u64>,
    /// 备份布隆过滤器大小（bits）
    backup_size: usize,
    /// 特征维度
    feature_dim: usize,
    /// 已知正例集合（用于 oracle 训练）
    positive_set: Vec<Vec<f32>>,
}

impl EnsembleLearnedBloomFilter {
    pub fn new(feature_dim: usize, num_oracles: usize, backup_bits_count: usize) -> Self {
        let backup_size = (backup_bits_count + 63) / 64;
        Self {
            oracles: (0..num_oracles).map(|_| LearnedOracle::new(feature_dim)).collect(),
            backup_bits: vec![0; backup_size],
            backup_size: backup_bits_count,
            feature_dim,
            positive_set: Vec::new(),
        }
    }

    /// 插入元素
    pub fn insert(&mut self, features: &[f32]) {
        self.positive_set.push(features.to_vec());

        // 更新备份布隆过滤器
        let hash = self.hash_features(features);
        let bit_idx = (hash as usize) % self.backup_size;
        self.backup_bits[bit_idx / 64] |= 1 << (bit_idx % 64);
    }

    /// 查询元素是否在集合中
    ///
    /// 返回 true = 可能在集合中（可能有假阳性）
    /// 返回 false = 一定不在集合中
    pub fn contains(&self, features: &[f32]) -> bool {
        // 1. Ensemble 投票
        let votes: usize = self.oracles.iter()
            .map(|oracle| oracle.is_member(features) as usize)
            .sum();

        // 多数投票
        let majority = votes > self.oracles.len() / 2;
        if !majority {
            // Oracle 说不在 → 检查备份布隆过滤器
            let hash = self.hash_features(features);
            let bit_idx = (hash as usize) % self.backup_size;
            let word = self.backup_bits.get(bit_idx / 64).copied().unwrap_or(0);
            return (word >> (bit_idx % 64)) & 1 == 1;
        }

        true
    }

    /// 在线训练 oracle
    pub fn train_oracles(&mut self, negatives: &[Vec<f32>]) {
        let lr = 0.01;
        for oracle in &mut self.oracles {
            // 正例训练
            for pos in &self.positive_set {
                let pred = oracle.predict(pos);
                let error = 1.0 - pred; // 目标 = 1
                let dim = oracle.weights.len().min(pos.len());
                for i in 0..dim {
                    oracle.weights[i] += lr * error * pos[i];
                }
                oracle.bias += lr * error;
            }

            // 负例训练
            for neg in negatives {
                let pred = oracle.predict(neg);
                let error = 0.0 - pred; // 目标 = 0
                let dim = oracle.weights.len().min(neg.len());
                for i in 0..dim {
                    oracle.weights[i] += lr * error * neg[i];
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

// ========================================================================
// 模块 2: Lethe 可塑性持续学习 (KDD 2026)
// ========================================================================

/// 知识单元
#[derive(Debug, Clone)]
struct KnowledgeUnit {
    /// 任务标识
    task_id: String,
    /// 知识向量
    weights: Vec<f32>,
    /// 重要性分数（高重要性 → 不容易被覆盖）
    importance: f32,
    /// 最后访问时间
    last_access: u64,
    /// 访问次数
    access_count: u64,
}

/// Lethe 可塑性持续学习器
///
/// 核心思想（KDD 2026）：
/// - 维护多个知识单元，每个对应一个已学习的任务
/// - 学习新任务时，保护高重要性的旧知识不被覆盖
/// - "主动遗忘"低重要性的旧知识，为新知识腾出空间
/// - 与 MAML 互补：MAML 快速适应，Lethe 防止灾难性遗忘
pub struct LetheContinualLearner {
    /// 知识库
    knowledge_units: Vec<KnowledgeUnit>,
    /// 最大知识单元数
    max_units: usize,
    /// 可塑性阈值（低于此值的旧知识可以被覆盖）
    plasticity_threshold: f32,
    /// 知识蒸馏强度
    distill_strength: f32,
    /// 当前时间步
    time_step: u64,
}

impl Default for LetheContinualLearner {
    fn default() -> Self {
        Self {
            knowledge_units: Vec::new(),
            max_units: 100,
            plasticity_threshold: 0.3,
            distill_strength: 0.5,
            time_step: 0,
        }
    }
}

impl LetheContinualLearner {
    pub fn new() -> Self { Self::default() }

    /// 学习新任务（带知识保护）
    pub fn learn_task(&mut self, task_id: &str, features: &[f32], target: f32) {
        self.time_step += 1;

        // 1. 检查是否已有该任务的知识
        if let Some(unit) = self.knowledge_units.iter_mut().find(|u| u.task_id == task_id) {
            // 更新现有知识
            let lr = 0.1;
            for (w, &f) in unit.weights.iter_mut().zip(features.iter()) {
                let pred = *w * f;
                let error = target - pred;
                *w += lr * error * f;
            }
            unit.access_count += 1;
            unit.last_access = self.time_step;
            unit.importance = (unit.access_count as f32).ln().max(0.1);
            return;
        }

        // 2. 新任务：创建知识单元
        let new_unit = KnowledgeUnit {
            task_id: task_id.to_string(),
            weights: features.to_vec(),
            importance: 0.5,
            last_access: self.time_step,
            access_count: 1,
        };

        // 3. 如果知识库未满，直接添加
        if self.knowledge_units.len() < self.max_units {
            self.knowledge_units.push(new_unit);
            return;
        }

        // 4. 知识库已满 → 知识蒸馏 + 主动遗忘
        // 找到最低重要性的旧知识
        let min_idx = self.knowledge_units.iter()
            .enumerate()
            .filter(|(_, u)| u.importance < self.plasticity_threshold)
            .min_by(|(_, a), (_, b)| a.importance.partial_cmp(&b.importance).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(i, _)| i);

        if let Some(idx) = min_idx {
            // 蒸馏：保留部分旧知识
            let old = &self.knowledge_units[idx];
            let mut distilled = new_unit;
            for (i, w) in distilled.weights.iter_mut().enumerate() {
                if i < old.weights.len() {
                    // 50% 新知识 + 50% 旧知识
                    *w = *w * (1.0 - self.distill_strength) + old.weights[i] * self.distill_strength;
                }
            }
            self.knowledge_units[idx] = distilled;
        } else {
            // 所有旧知识都很重要 → 找最不常用的
            let lru_idx = self.knowledge_units.iter()
                .enumerate()
                .min_by_key(|(_, u)| u.last_access)
                .map(|(i, _)| i);
            if let Some(idx) = lru_idx {
                self.knowledge_units[idx] = new_unit;
            }
        }
    }

    /// 使用已有知识预测
    pub fn predict(&mut self, task_id: &str, features: &[f32]) -> Option<f32> {
        let unit = self.knowledge_units.iter_mut().find(|u| u.task_id == task_id)?;
        unit.last_access = self.time_step;
        unit.access_count += 1;

        let dim = unit.weights.len().min(features.len());
        let pred: f32 = unit.weights[..dim].iter()
            .zip(features[..dim].iter())
            .map(|(w, f)| w * f)
            .sum();
        Some(pred)
    }

    /// 获取知识库统计
    pub fn stats(&self) -> (usize, usize, f32) {
        let total = self.knowledge_units.len();
        let active = self.knowledge_units.iter()
            .filter(|u| u.importance >= self.plasticity_threshold)
            .count();
        let avg_importance = if total > 0 {
            self.knowledge_units.iter().map(|u| u.importance).sum::<f32>() / total as f32
        } else {
            0.0
        };
        (total, active, avg_importance)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ensemble_bloom() {
        let mut bf = EnsembleLearnedBloomFilter::new(4, 3, 1024);

        // 插入元素
        bf.insert(&[1.0, 0.0, 0.0, 0.0]);
        bf.insert(&[0.0, 1.0, 0.0, 0.0]);

        // 查询已插入的
        assert!(bf.contains(&[1.0, 0.0, 0.0, 0.0]));
        assert!(bf.contains(&[0.0, 1.0, 0.0, 0.0]));
    }

    #[test]
    fn test_lethe() {
        let mut lethe = LetheContinualLearner::new();

        // 学习任务 A
        lethe.learn_task("A", &vec![1.0, 0.0, 0.0], 0.8);
        lethe.learn_task("A", &vec![1.0, 0.0, 0.0], 0.9);

        // 学习任务 B
        lethe.learn_task("B", &vec![0.0, 1.0, 0.0], 0.6);

        // 预测
        let pred_a = lethe.predict("A", &vec![1.0, 0.0, 0.0]);
        assert!(pred_a.is_some());

        let (total, active, _) = lethe.stats();
        assert_eq!(total, 2);
        assert!(active <= total);
    }
}
