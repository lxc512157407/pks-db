//! Quake 自适应向量索引 + LAI v2 查询预测索引 + UTune 不确定性索引调优
//!
//! - Quake (SIGMOD 2026): 自适应向量索引 — 按查询负载自动 split/merge 分区
//! - LAI v2 (arXiv 2025, UNB): 学习型自适应索引 + 查询负载预测
//! - UTune (arXiv 2026, 复旦 + MSRA): 不确定性感知的在线索引调优
//!
//! 设计原则：纯 Rust，零外部依赖，嵌入式友好

mod partition;
mod predictor;
mod selector;

pub use partition::{PartitionAction, QuakePartitionManager};
pub use predictor::{QueryRange, QueryWorkloadPredictor};
pub use selector::{IndexCandidate, UTuneIndexSelector};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_quake_partition() {
        let mut qpm = QuakePartitionManager::new();
        qpm.update_size(0, 50000);
        for _ in 0..100 {
            qpm.record_query(0, 1);
        }
        qpm.update_size(1, 50);
        qpm.record_query(1, 1);

        let actions = qpm.decide_actions();
        let split_actions: Vec<_> = actions
            .iter()
            .filter(|(_, a)| *a == PartitionAction::Split)
            .collect();
        let merge_actions: Vec<_> = actions
            .iter()
            .filter(|(_, a)| *a == PartitionAction::Merge)
            .collect();

        assert!(!split_actions.is_empty(), "应该有分区被 split");
        assert!(!merge_actions.is_empty(), "应该有分区被 merge");
    }

    #[test]
    fn test_lai_predictor() {
        let mut pred = QueryWorkloadPredictor::new();
        for i in 0..10 {
            pred.record_query(QueryRange {
                low: i as f32 * 10.0,
                high: i as f32 * 10.0 + 50.0,
            });
        }
        let prediction = pred.predict();
        assert!(prediction.is_some());
        pred.check_prediction(QueryRange {
            low: 100.0,
            high: 150.0,
        });
    }

    #[test]
    fn test_utune_selector() {
        let mut sel = UTuneIndexSelector::new();
        sel.record_result(IndexCandidate::Hnsw, 100, 0.95);
        sel.record_result(IndexCandidate::Hnsw, 120, 0.93);
        sel.record_result(IndexCandidate::IvfPq, 200, 0.85);

        let (choice, _) = sel.select();
        assert!(
            choice == IndexCandidate::Hnsw
                || choice == IndexCandidate::IvfPq
                || choice == IndexCandidate::Flat
        );
    }
}
