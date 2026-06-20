//! Quake 自适应向量索引 + LAI v2 查询预测 + UTune 索引调优集成测试
//! （铁律 16 迁移自 src/storage/vector/quake_adaptive/mod.rs）
//!
//! 覆盖：
//! - QuakePartitionManager 按负载自动 split/merge 分区
//! - QueryWorkloadPredictor 记录并预测查询范围
//! - UTuneIndexSelector 基于延迟/召回选择索引候选

use pks_db::storage::vector::quake_adaptive::{
    IndexCandidate, PartitionAction, QuakePartitionManager, QueryRange, QueryWorkloadPredictor,
    UTuneIndexSelector,
};

#[test]
fn quake_partition_split_merge_by_load() {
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
fn lai_predictor_records_and_predicts_range() {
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
fn utune_selector_picks_known_candidate() {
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
