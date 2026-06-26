//! 表级学习状态管理模块
//!
//! 职责：
//! 1. 定义 TableLearningState — 聚合每表的学习组件状态
//! 2. 提供 TransQL 引擎和 WorkloadTuner 的实例级管理
//!
//! 设计目标（Plan 4 Phase 3）：
//! - 将散落在子模块 static 中的学习状态迁移到 DsqpExecutor 实例
//! - 支持多实例隔离和测试可重复性
//! - 语义缓存组件（SmartCacheManager / SemanticCacheOptimizer）标记为 Tier 2 冻结

use crate::storage::vector::self_learning::workload::WorkloadTuner;
use crate::storage::vector::transql::{TransqlConfig, TransqlEngine};
use std::sync::RwLock;

/// TransQL+ 引擎包装器（持久化 RL 学习状态，跨请求累积优化）
pub(crate) struct TransqlEngineState {
    pub(crate) engine: RwLock<TransqlEngine>,
}

impl TransqlEngineState {
    /// 创建默认配置的 TransQL 引擎状态
    pub(crate) fn new() -> Self {
        Self {
            engine: RwLock::new(TransqlEngine::new(TransqlConfig::default())),
        }
    }
}

impl Default for TransqlEngineState {
    fn default() -> Self {
        Self::new()
    }
}

/// WorkloadTuner 状态包装器（A77: 避免每次请求重复创建）
pub(crate) struct WorkloadTunerState {
    pub(crate) tuner: WorkloadTuner,
}

impl WorkloadTunerState {
    /// 创建默认 WorkloadTuner
    pub(crate) fn new() -> Self {
        Self {
            tuner: WorkloadTuner::new(),
        }
    }
}

impl Default for WorkloadTunerState {
    fn default() -> Self {
        Self::new()
    }
}

/// 表级学习状态聚合
///
/// 封装与特定表关联的学习组件状态快照。
/// 当前包含 Tier 1 的 TransQL 引擎和 WorkloadTuner。
/// Tier 2 组件（SmartCacheManager / SemanticCacheOptimizer）预留接口，冻结实现。
pub struct TableLearningState {
    /// TransQL+ 数据库内推理引擎
    pub(crate) transql: TransqlEngineState,
    /// 负载调优器
    pub(crate) workload: WorkloadTunerState,
}

impl TableLearningState {
    /// 创建默认学习状态
    pub fn new() -> Self {
        Self {
            transql: TransqlEngineState::new(),
            workload: WorkloadTunerState::new(),
        }
    }
}

impl Default for TableLearningState {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_table_learning_state_creation() {
        let state = TableLearningState::new();
        // 验证 TransQL 引擎可读
        let mut engine = state.transql.engine.write().unwrap();
        let _ = engine.classify_query(&crate::storage::vector::transql::QueryFeatures {
            query_norm: 1.0,
            filter_count: 0,
            top_k: 10,
            dataset_size: 100,
            dimensions: 128,
        });
        drop(engine);
    }

    #[test]
    fn test_table_learning_state_isolation() {
        // 两个独立实例不应共享状态
        let state1 = TableLearningState::new();
        let state2 = TableLearningState::new();

        // 修改 state1 的 TransQL 引擎
        {
            let mut engine1 = state1.transql.engine.write().unwrap();
            engine1.index_needs_rebuild = true;
        }

        // state2 不应受影响
        let engine2 = state2.transql.engine.read().unwrap();
        assert!(!engine2.index_needs_rebuild);
    }
}
