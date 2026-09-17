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
// 铁律 17 方案 2：集成测试需直接读写 engine 字段以验证实例隔离性，
// 公共 API 无法表达此场景，故通过 #[doc(hidden)] pub 暴露给 tests/
#[doc(hidden)]
pub struct TransqlEngineState {
    #[doc(hidden)]
    pub engine: RwLock<TransqlEngine>,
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
// 铁律 17 方案 2：TableLearningState 的 workload 字段需要外部可见类型
#[doc(hidden)]
pub struct WorkloadTunerState {
    #[doc(hidden)]
    pub tuner: WorkloadTuner,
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
    // 铁律 17 方案 2：集成测试需访问 transql.engine 验证实例隔离
    #[doc(hidden)]
    pub transql: TransqlEngineState,
    /// 负载调优器
    #[doc(hidden)]
    pub workload: WorkloadTunerState,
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

// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod learning_state_tests {
    use super::*;

    /// TransqlEngineState：new/Default 等价，engine 读锁可用
    #[test]
    fn transql_state_new_and_default() {
        let a = TransqlEngineState::new();
        let b = TransqlEngineState::default();
        assert!(a.engine.read().is_ok());
        assert!(b.engine.read().is_ok());
    }
}
