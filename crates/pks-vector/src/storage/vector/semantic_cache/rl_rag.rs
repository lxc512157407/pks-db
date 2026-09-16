//! RL-RAG 检索优化与 vCache 动态阈值管理
//!
//! 实现成熟度: [Partial]
//!
//! - R3 (NeurIPS 2025): RL 训练检索器
//! - vCache (Berkeley): 每个缓存条目独立学习最优相似度阈值
//! - SmartCache (NeurIPS 2025): 上下文感知多轮对话缓存

use std::collections::VecDeque;

/// 简易 epsilon-greedy 随机决策（不依赖外部 rand 库）
///
/// B93: 使用 AtomicU64 保证线程安全；修正归一化使结果落在 [0, 1)。
pub(crate) fn rand_epsilon(epsilon: f32) -> bool {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEED: AtomicU64 = AtomicU64::new(12345);
    let val = SEED
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |s| {
            Some(
                s.wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407),
            )
        })
        .unwrap_or(12345);
    // 取高 32 位，除以 2^32 得到 [0, 1) 范围
    let normalized = ((val >> 32) as f64) / (u32::MAX as f64);
    normalized < epsilon as f64
}

/// vCache 动态阈值管理器 (Berkeley)
///
/// 每个缓存条目独立维护自己的相似度阈值。
/// 用户接受缓存结果 -> 降低阈值；用户拒绝 -> 提高阈值。
#[derive(Debug, Clone)]
pub struct VCacheThresholdManager {
    pub(crate) default_threshold: f32,
    pub(crate) step: f32,
    pub(crate) min_threshold: f32,
    pub(crate) max_threshold: f32,
}

impl Default for VCacheThresholdManager {
    fn default() -> Self {
        Self {
            default_threshold: 0.85,
            step: 0.02,
            min_threshold: 0.5,
            max_threshold: 0.99,
        }
    }
}

impl VCacheThresholdManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn adjust_threshold(&self, current: f32, accepted: bool) -> f32 {
        if accepted {
            (current - self.step).max(self.min_threshold)
        } else {
            (current + self.step).min(self.max_threshold)
        }
    }

    pub fn default_threshold(&self) -> f32 {
        self.default_threshold
    }
}

#[derive(Debug, Clone)]
pub struct SmartCacheManager {
    pub(crate) context_window: VecDeque<Vec<f32>>,
    pub(crate) context_size: usize,
    pub(crate) context_weight: f32,
}

impl Default for SmartCacheManager {
    fn default() -> Self {
        Self {
            context_window: VecDeque::new(),
            context_size: 5,
            context_weight: 0.3,
        }
    }
}

impl SmartCacheManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_context(&mut self, query: &[f32]) {
        self.context_window.push_back(query.to_vec());
        if self.context_window.len() > self.context_size {
            self.context_window.pop_front();
        }
    }

    pub fn context_aware_score(&self, query_similarity: f32, entry_context_age: usize) -> f32 {
        let base_score = query_similarity;
        let context_bonus = if entry_context_age < self.context_size {
            self.context_weight * (1.0 - entry_context_age as f32 / self.context_size as f32)
        } else {
            0.0
        };
        base_score + context_bonus
    }

    pub fn semantic_isolation(&self, entry_vector: &[f32], all_entries: &[Vec<f32>]) -> f32 {
        if all_entries.len() <= 1 {
            return 0.0;
        }
        let total_sim: f32 = all_entries
            .iter()
            .filter(|v| v.len() == entry_vector.len())
            .map(|v| {
                let dot: f32 = entry_vector.iter().zip(v.iter()).map(|(a, b)| a * b).sum();
                let norm_a: f32 = entry_vector.iter().map(|x| x * x).sum::<f32>().sqrt();
                let norm_b: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
                if norm_a > 0.0 && norm_b > 0.0 {
                    dot / (norm_a * norm_b)
                } else {
                    0.0
                }
            })
            .sum();
        let avg_sim = total_sim / all_entries.len().max(1) as f32;
        1.0 - avg_sim
    }
}

#[cfg(test)]
mod vcache_smart_cache_tests {
    use super::*;

    #[test]
    fn threshold_adjust_accept_lower_reject_higher() {
        let m = VCacheThresholdManager::new();
        let d = m.default_threshold();
        assert_eq!(d, 0.85);
        // 接受 → 阈值降（放宽命中）
        assert!((m.adjust_threshold(0.85, true) - 0.83).abs() < 1e-6);
        // 拒绝 → 阈值升（收紧）
        assert!((m.adjust_threshold(0.85, false) - 0.87).abs() < 1e-6);
    }

    #[test]
    fn threshold_bounds_clamped() {
        let m = VCacheThresholdManager::new();
        // 下界 0.5 / 上界 0.99
        assert_eq!(m.adjust_threshold(0.5, true), 0.5, "下界钳制");
        assert_eq!(m.adjust_threshold(0.99, false), 0.99, "上界钳制");
    }

    #[test]
    fn context_window_fifo_cap() {
        let mut m = SmartCacheManager::new();
        for i in 0..8 {
            m.push_context(&[i as f32]);
        }
        assert_eq!(m.context_window.len(), 5, "窗口容量 5（FIFO 淘汰）");
        // 最旧保留的是 i=3
        assert_eq!(m.context_window.front().unwrap()[0], 3.0);
    }

    #[test]
    fn context_aware_score_bonus_decays_with_age() {
        let m = SmartCacheManager::new();
        let s0 = m.context_aware_score(0.8, 0);
        let s2 = m.context_aware_score(0.8, 2);
        let s5 = m.context_aware_score(0.8, 5);
        assert!(s0 > s2, "年龄越大加成越小");
        assert!((s5 - 0.8).abs() < 1e-6, "age>=window 无加成");
        // age=0 加成 = context_weight=0.3
        assert!((s0 - 1.1).abs() < 1e-6, "s0={s0}");
    }

    #[test]
    fn semantic_isolation_singleton_zero() {
        let m = SmartCacheManager::new();
        assert_eq!(m.semantic_isolation(&[1.0, 0.0], &[vec![1.0, 0.0]]), 0.0, "单条目无隔离度");
    }

    #[test]
    fn semantic_isolation_orthogonal_max() {
        let m = SmartCacheManager::new();
        // 正交基向量集：彼此相似度 0 → 隔离度最大
        let entries = vec![vec![1.0, 0.0], vec![0.0, 1.0]];
        let iso = m.semantic_isolation(&entries[0], &entries);
        // 平均相似度（含自身=1）= 0.5 → 隔离度 1-0.5=0.5
        assert!((iso - 0.5).abs() < 1e-5, "iso={iso}");
    }

    #[test]
    fn rand_epsilon_bounds_semantics() {
        // epsilon=0 恒 false；epsilon=1 恒 true（[0,1) 归一化下）
        for _ in 0..50 {
            assert!(!rand_epsilon(0.0));
            assert!(rand_epsilon(1.0));
        }
    }
}
