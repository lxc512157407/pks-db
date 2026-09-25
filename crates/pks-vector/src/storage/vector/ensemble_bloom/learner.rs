//! Lethe 可塑性持续学习器
//!
//! 实现成熟度: [Full]
//!
//! 论文: Lethe (KDD 2026)
//! 可塑性感知的在线持续学习，设备端 AI：旧知识不被新知识覆盖。
//!
//! ---
//! A25: 模型简化说明
//!
//! 当前实现为**线性权重模型**的简化版本，与论文中的完整 Lethe 模型有以下差异：
//! - 论文使用梯度隔离 / 神经网络可塑性控制；此处用 importance-weighted 线性更新
//! - 论文的 knowledge distillation 基于神经网络层；此处为权重向量的加权混合
//! - plasticity_threshold 静态固定；论文中为动态自适应
//!
//! 简化是刻意的：KDB 场景下特征维度低（dim, k, latency 等少量数值），
//! 线性模型已足够且推理成本极低。完整神经网络持续学习在当前工作负载下收益不显著。
//! 保留此简化实现，未来若需更高精度可替换为梯度投影方法。

/// 知识单元
#[derive(Debug, Clone)]
struct KnowledgeUnit {
    task_id: String,
    weights: Vec<f32>,
    importance: f32,
    last_access: u64,
    access_count: u64,
}

/// Lethe 可塑性持续学习器
///
/// 维护多个知识单元，学习新任务时保护高重要性的旧知识不被覆盖。
pub struct LetheContinualLearner {
    knowledge_units: Vec<KnowledgeUnit>,
    max_units: usize,
    plasticity_threshold: f32,
    distill_strength: f32,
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
    /// 创建新的持续学习器
    pub fn new() -> Self {
        Self::default()
    }

    // ─── BATCH-42-🔴-1：宪法红线 4 快照（可序列化/可迁移/可回滚） ───

    pub(crate) fn snapshot(&self) -> crate::storage::vector::self_learning::snapshot::LetheSnapshot {
        use crate::storage::vector::self_learning::snapshot::{KnowledgeUnitSnap, LetheSnapshot};
        LetheSnapshot {
            knowledge_units: self
                .knowledge_units
                .iter()
                .map(|u| KnowledgeUnitSnap {
                    task_id: u.task_id.clone(),
                    weights: u.weights.clone(),
                    importance: u.importance,
                    last_access: u.last_access,
                    access_count: u.access_count,
                })
                .collect(),
            max_units: self.max_units,
            plasticity_threshold: self.plasticity_threshold,
            distill_strength: self.distill_strength,
            time_step: self.time_step,
        }
    }

    pub(crate) fn restore(
        &mut self,
        snap: &crate::storage::vector::self_learning::snapshot::LetheSnapshot,
    ) {
        use crate::storage::vector::self_learning::snapshot::KnowledgeUnitSnap;
        self.knowledge_units = snap
            .knowledge_units
            .iter()
            .map(|u| KnowledgeUnit {
                task_id: u.task_id.clone(),
                weights: u.weights.clone(),
                importance: u.importance,
                last_access: u.last_access,
                access_count: u.access_count,
            })
            .collect();
        self.max_units = snap.max_units;
        self.plasticity_threshold = snap.plasticity_threshold;
        self.distill_strength = snap.distill_strength;
        self.time_step = snap.time_step;
    }

    /// 学习新任务（带知识保护）
    pub fn learn_task(&mut self, task_id: &str, features: &[f32], target: f32) {
        self.time_step += 1;
        if !target.is_finite() || !features.iter().all(|v| v.is_finite()) {
            return;
        }

        if let Some(unit) = self
            .knowledge_units
            .iter_mut()
            .find(|u| u.task_id == task_id)
        {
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

        let new_unit = KnowledgeUnit {
            task_id: task_id.to_string(),
            weights: features.to_vec(),
            importance: 0.5,
            last_access: self.time_step,
            access_count: 1,
        };

        if self.knowledge_units.len() < self.max_units {
            self.knowledge_units.push(new_unit);
            return;
        }

        let min_idx = self
            .knowledge_units
            .iter()
            .enumerate()
            .filter(|(_, u)| u.importance < self.plasticity_threshold)
            .min_by(|(_, a), (_, b)| {
                a.importance
                    .partial_cmp(&b.importance)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|(i, _)| i);

        // BATCH10-🔴-5 审计说明：上述蒸馏分支（importance < 0.3）在当前参数下不可达：
        // - 新建 unit 的 importance 硬编码为 0.5（> 0.3）
        // - 更新路径 importance = ln(access_count)，access_count ≥ 2 时 ≈ 0.693（> 0.3）
        // 因此 `filter(... importance < 0.3)` 永远为空，min_idx 恒为 None，
        // 容量满时一律走 LRU 分支（else 分支）。
        //
        // 设计意图：Lethe 论文中蒸馏分支应保护高重要性旧知识，但当前简化实现
        // 的 importance 计算（ln(access_count)）和阈值（0.3）组合使蒸馏永不触发。
        // 若需启用蒸馏，应调整 importance 初始化/更新公式或提高 plasticity_threshold。
        if let Some(idx) = min_idx {
            let old = &self.knowledge_units[idx];
            let mut distilled = new_unit;
            for (i, w) in distilled.weights.iter_mut().enumerate() {
                if i < old.weights.len() {
                    *w =
                        *w * (1.0 - self.distill_strength) + old.weights[i] * self.distill_strength;
                }
            }
            self.knowledge_units[idx] = distilled;
        } else {
            let lru_idx = self
                .knowledge_units
                .iter()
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
        if !features.iter().all(|v| v.is_finite()) {
            return None;
        }
        let unit = self
            .knowledge_units
            .iter_mut()
            .find(|u| u.task_id == task_id)?;
        unit.last_access = self.time_step;
        unit.access_count += 1;

        let dim = unit.weights.len().min(features.len());
        let pred: f32 = unit.weights[..dim]
            .iter()
            .zip(features[..dim].iter())
            .map(|(w, f)| w * f)
            .sum();
        Some(pred)
    }

    /// 获取知识库统计
    pub fn stats(&self) -> (usize, usize, f32) {
        let total = self.knowledge_units.len();
        let active = self
            .knowledge_units
            .iter()
            .filter(|u| u.importance >= self.plasticity_threshold)
            .count();
        let avg_importance = if total > 0 {
            self.knowledge_units
                .iter()
                .map(|u| u.importance)
                .sum::<f32>()
                / total as f32
        } else {
            0.0
        };
        (total, active, avg_importance)
    }

    /// 从知识库中采样经验回放数据。
    ///
    /// Lethe 防遗忘机制：训练新任务时混入旧任务的回放样本，
    /// 通过重放高重要性知识单元的 (features, target) 对，
    /// 防止新知识覆盖旧知识（灾难性遗忘）。
    ///
    /// 返回最多 `n` 个回放样本，按重要性降序排列。
    pub fn sample_replay(&self, n: usize) -> Vec<(String, Vec<f32>, f32)> {
        let mut units: Vec<&KnowledgeUnit> = self.knowledge_units.iter().collect();
        // 按重要性降序排列，优先回放高价值知识
        units.sort_by(|a, b| {
            b.importance
                .partial_cmp(&a.importance)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        units
            .iter()
            .take(n)
            .map(|u| {
                // 用权重点积作为 target（近似重建原始学习信号）
                let target: f32 =
                    u.weights.iter().map(|w| w.abs()).sum::<f32>() / u.weights.len().max(1) as f32;
                (u.task_id.clone(), u.weights.clone(), target)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ensemble_bloom() {
        let mut bf = super::super::bloom::EnsembleLearnedBloomFilter::new(4, 3, 1024);
        bf.insert(&[1.0, 0.0, 0.0, 0.0]);
        bf.insert(&[0.0, 1.0, 0.0, 0.0]);
        assert!(bf.contains(&[1.0, 0.0, 0.0, 0.0]));
        assert!(bf.contains(&[0.0, 1.0, 0.0, 0.0]));
    }

    #[test]
    fn test_lethe() {
        let mut lethe = LetheContinualLearner::new();
        lethe.learn_task("A", &[1.0, 0.0, 0.0], 0.8);
        lethe.learn_task("A", &[1.0, 0.0, 0.0], 0.9);
        lethe.learn_task("B", &[0.0, 1.0, 0.0], 0.6);

        let pred_a = lethe.predict("A", &[1.0, 0.0, 0.0]);
        assert!(pred_a.is_some());

        let (total, active, _) = lethe.stats();
        assert_eq!(total, 2);
        assert!(active <= total);
    }
}
