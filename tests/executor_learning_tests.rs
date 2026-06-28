//! 表级学习状态管理模块（TableLearningState）的集成测试
//!
//! 迁移自 src/executor/learning.rs 内嵌测试块（铁律 16：测试代码分离）。
//! 覆盖 TableLearningState 创建后 TransQL 引擎可访问、以及多实例间的状态隔离性。
//!
//! 注意：测试需直接读写 `transql.engine` 字段以验证实例级隔离，
//! 该字段通过 `#[doc(hidden)] pub` 暴露（铁律 17 方案 2）。

use pks_db::executor::learning::{
    TableLearningState, TransqlEngineState, WorkloadTunerState,
};
use pks_db::storage::vector::QueryFeatures;

/// 验证 TableLearningState::new() 后 TransQL 引擎可写且 classify_query 可调用
#[test]
fn executor_learning_state_transql_engine_accessible() {
    // Arrange
    let state = TableLearningState::new();

    // Act — 取出引擎写锁并执行一次意图分类
    let mut engine = state
        .transql
        .engine
        .write()
        .expect("TransQL 引擎写锁获取失败");
    let features = QueryFeatures {
        query_norm: 1.0,
        filter_count: 0,
        top_k: 10,
        dataset_size: 100,
        dimensions: 128,
    };
    let _intent = engine.classify_query(&features);

    // Assert — classify_query 调用本身不 panic 即代表引擎状态正常
    // （QueryIntent 字段较多且与本测试无关，此处不对其值做精确断言）
}

/// 验证两个 TableLearningState 实例不共享 TransQL 引擎状态
#[test]
fn executor_learning_state_instances_isolated() {
    // Arrange — 两个独立实例
    let state1 = TableLearningState::new();
    let state2 = TableLearningState::new();

    // Act — 在 state1 上设置漂移标记
    {
        let mut engine1 = state1.transql.engine.write().expect("state1 引擎写锁失败");
        engine1.index_needs_rebuild = true;
    }

    // Assert — state2 的引擎不应被污染
    let engine2 = state2.transql.engine.read().expect("state2 引擎读锁失败");
    assert!(
        !engine2.index_needs_rebuild,
        "实例隔离失败：state1 的修改不应影响 state2"
    );
}

// =========================================================================
// Default trait 实现 — 覆盖 3 个 default 函数（学习.rs L34-38/L57-61/L88-91）
// =========================================================================

/// `TableLearningState::default()` 应等价于 `new()`，构造后 TransQL 引擎可访问。
#[test]
fn table_learning_state_default_constructs_valid_state() {
    // Act — 通过 Default trait 构造
    let state = TableLearningState::default();

    // Assert — transql 引擎读锁可获取，说明 default 与 new 等价
    let engine = state.transql.engine.read().expect("default 引擎读锁失败");
    // classify_query 之前引擎应处于初始状态
    assert!(
        !engine.index_needs_rebuild,
        "default 构造的引擎应为初始状态"
    );
}

/// `TransqlEngineState::default()` 应构造可用引擎实例。
#[test]
fn transql_engine_state_default_engine_accessible() {
    // Act
    let state = TransqlEngineState::default();

    // Assert — engine 写锁可获取并能修改字段
    {
        let mut engine = state.engine.write().expect("default 引擎写锁失败");
        engine.index_needs_rebuild = true;
    }
    let engine = state.engine.read().expect("default 引擎二次读锁失败");
    assert!(
        engine.index_needs_rebuild,
        "写锁修改应持久化到读锁观察"
    );
}

/// `WorkloadTunerState::default()` 应构造可用 tuner 实例。
#[test]
fn workload_tuner_state_default_constructs() {
    // Act
    let state = WorkloadTunerState::default();

    // Assert — tuner 字段存在且可引用（构造不 panic 即代表 Default 实现正确）
    let _tuner_ref = &state.tuner;
}
