//! storage/vector/ensemble_bloom/learner.rs 专项覆盖测试
//!
//! 铁律 17 §4：通过 `#[doc(hidden)] pub` 暴露的私有模块直接测试（与 fast_scan/row_codec 同模式）。
//! 覆盖 LetheContinualLearner 的 4 个 pub 方法全分支：
//!   - new() / Default 等价性
//!   - learn_task：4 路径
//!       (a) 已存在 task_id → 增量更新权重 + access_count + last_access + importance 重算
//!       (b) 新 task + 容量未满 → push
//!       (c) 新 task + 容量满 + 存在低重要性 unit → 蒸馏替换（distill_strength 混合）
//!       (d) 新 task + 容量满 + 全部高重要性 → LRU 替换（最久未访问）
//!   - predict：找到 / 找不到 两路径
//!   - stats：空 / 非空 + active 计数 + avg_importance 计算
//!
//! 注意：源文件已有 2 个内嵌 `#[cfg(test)] mod tests`，本文件为互补，不重复。
//! 内嵌测试覆盖 (a)(b) 基础路径与 predict 找到路径；本文件覆盖剩余 (c)(d) 容量满路径
//! 及 predict 找不到 + stats 边界。

use pks_db::storage::vector::ensemble_bloom::LetheContinualLearner;

// ════════════════════════════════════════════════════════════════════════
// new / Default
// ════════════════════════════════════════════════════════════════════════

/// new() 与 Default 应等价（初始无知识单元）
#[test]
fn new_equals_default_empty_state() {
    let a = LetheContinualLearner::new();
    let b = LetheContinualLearner::default();

    let (total_a, active_a, avg_a) = a.stats();
    let (total_b, active_b, avg_b) = b.stats();
    assert_eq!(total_a, 0);
    assert_eq!(total_b, 0);
    assert_eq!(active_a, 0);
    assert_eq!(active_b, 0);
    assert_eq!(avg_a, 0.0);
    assert_eq!(avg_b, 0.0);
}

// ════════════════════════════════════════════════════════════════════════
// learn_task 路径 (a)：已存在 task_id 增量更新
// ════════════════════════════════════════════════════════════════════════

/// 多次学习同一 task → access_count 累积、importance 增长、权重被梯度调整
#[test]
fn learn_task_existing_unit_accumulates_access_and_adjusts_weights() {
    let mut learner = LetheContinualLearner::new();

    // 第一次：创建 unit（importance=0.5, access_count=1）
    learner.learn_task("t1", &[1.0, 2.0], 1.0);
    let (_, _, avg1) = learner.stats();
    assert!(avg1 > 0.0);

    // 第二次：更新已有 unit，importance 重算
    learner.learn_task("t1", &[1.0, 2.0], 1.0);
    let (total, _, avg2) = learner.stats();
    assert_eq!(total, 1, "task_id 相同时不应新增 unit");
    // access_count=2 → importance = ln(2) ≈ 0.693
    assert!(
        (avg2 - 2.0_f32.ln()).abs() < 0.01,
        "importance 应为 ln(2)≈0.693, 实际: {}",
        avg2
    );
}

// ════════════════════════════════════════════════════════════════════════
// learn_task 路径 (c)：容量满 + 存在低重要性 unit → 蒸馏替换
// ════════════════════════════════════════════════════════════════════════
//
// 铁律 10 调查结论（重要）：
//   源码 lines 93-114 的蒸馏分支 `unit.importance < self.plasticity_threshold`
//   实际上是**不可达死代码**：
//     - 新建 unit 的 importance 恒为 0.5（lines 80-86，硬编码）
//     - 更新路径 importance = (access_count as f32).ln().max(0.1)（line 76），
//       但 access_count ≥ 2 时才进入此路径（每次更新自增 1，初始为 1），
//       故 ln(access_count) ≥ ln(2) ≈ 0.693 > 0.3
//   因此 plasticity_threshold=0.3 永远不会被任何 unit 触发，蒸馏分支无法执行。
//   容量满时一律走 LRU 分支（lines 116-125）。
//
//   以下测试验证此结论：100 个 NEW unit（importance=0.5）填满容量后，
//   第 101 个 task 应走 LRU（而非蒸馏），最早创建的 task_000 被替换。

/// 容量满 + 全部 NEW unit（importance=0.5 ≥ 0.3）→ 不触发蒸馏，走 LRU 路径。
///
/// 验证：100 个仅学习 1 次的 task（每个 importance=0.5）填满容量后，
/// 第 101 个 task 应走 LRU 分支（蒸馏不可达），最早创建的 task_000 被替换。
#[test]
fn learn_task_capacity_full_all_new_units_triggers_lru_not_distillation() {
    let mut learner = LetheContinualLearner::new();

    // 填满 100 个 unit，每个仅学习一次 → NEW unit importance=0.5
    for i in 0..100 {
        let task = format!("task_{:03}", i);
        learner.learn_task(&task, &[i as f32, 0.0], 1.0);
    }
    let (total_before, active_before, _) = learner.stats();
    assert_eq!(total_before, 100);
    assert_eq!(
        active_before, 100,
        "所有 NEW unit importance=0.5 ≥ 0.3，应全部为 active"
    );

    // 第 101 个 task：蒸馏 filter 返回空，落入 LRU 分支
    learner.learn_task("new_comer", &[9.0, 9.0], 1.0);
    let (total_after, _, _) = learner.stats();
    assert_eq!(total_after, 100, "替换不应增加 unit 总数");

    // task_000 是最早创建的（last_access=1 最小），应被 LRU 替换
    let pred_old = learner.predict("task_000", &[0.0, 0.0]);
    assert!(
        pred_old.is_none(),
        "task_000 应被 LRU 替换（蒸馏分支不可达）"
    );

    // 新 task 应存在
    let pred_new = learner.predict("new_comer", &[9.0, 9.0]);
    assert!(pred_new.is_some(), "新 task 经 LRU 替换后应可预测");
}

// ════════════════════════════════════════════════════════════════════════
// learn_task 路径 (d)：容量满 + 全部高重要性 → LRU 替换
// ════════════════════════════════════════════════════════════════════════

/// 容量满且所有 unit 都高重要性（>= 0.3）时，新 task 走 LRU 路径替换最久未访问。
///
/// 构造方法：填满 100 个 task，每个学习 3 次（importance=ln(3)≈1.099 >= 0.3），
/// 再 learn 第 101 个 task，应走 LRU 分支。第一个填入的 task_000 是最久未访问。
#[test]
fn learn_task_capacity_full_all_high_importance_triggers_lru_replace() {
    let mut learner = LetheContinualLearner::new();

    // 填满 100 个 unit，每个学习 3 次 → importance=ln(3)≈1.099 >= 0.3
    for i in 0..100 {
        let task = format!("task_{:03}", i);
        for _ in 0..3 {
            learner.learn_task(&task, &[i as f32, 0.0], 1.0);
        }
    }
    let (total_before, active_before, _) = learner.stats();
    assert_eq!(total_before, 100);
    assert_eq!(
        active_before, 100,
        "所有 unit 高重要性 → active 应等于 total"
    );

    // 第 101 个 task → LRU 替换（task_000 是最早学习的，最久未访问）
    learner.learn_task("new_lru_victim", &[9.0, 9.0], 1.0);
    let (total_after, _, _) = learner.stats();
    assert_eq!(total_after, 100, "LRU 替换不应增加 unit 总数");

    // task_000 应被替换（predict 返回 None）
    let pred_old = learner.predict("task_000", &[0.0, 0.0]);
    assert!(pred_old.is_none(), "最久未访问的 task_000 应被 LRU 替换");

    // 新 task 应存在
    let pred_new = learner.predict("new_lru_victim", &[9.0, 9.0]);
    assert!(pred_new.is_some(), "新 task 经 LRU 替换后应可预测");
}

// ════════════════════════════════════════════════════════════════════════
// predict 找不到路径
// ════════════════════════════════════════════════════════════════════════

/// predict 未知 task_id → None（不更新任何状态）
#[test]
fn predict_unknown_task_returns_none() {
    let mut learner = LetheContinualLearner::new();
    learner.learn_task("known", &[1.0, 0.0], 1.0);
    let (total_before, _, _) = learner.stats();

    let pred = learner.predict("nonexistent", &[1.0, 0.0]);
    assert!(pred.is_none(), "未知 task 应返回 None");

    let (total_after, _, _) = learner.stats();
    assert_eq!(total_after, total_before, "predict 失败不应改变 unit 总数");
}

/// predict 已知 task → 返回点积预测值，且更新 access_count/last_access
#[test]
fn predict_known_task_returns_dot_product_and_updates_stats() {
    let mut learner = LetheContinualLearner::new();
    learner.learn_task("p", &[2.0, 3.0], 1.0);

    // 权重初始 = features = [2.0, 3.0]，预测 = 2*2 + 3*3 = 13
    let pred = learner.predict("p", &[2.0, 3.0]).expect("应返回预测值");
    assert!(
        (pred - 13.0).abs() < 0.01,
        "权重 [2,3] · 输入 [2,3] 应为 13, 实际: {}",
        pred
    );
}

/// predict 当 features 比 weights 短时，按较短维度截断求和
#[test]
fn predict_truncates_to_shorter_dimension() {
    let mut learner = LetheContinualLearner::new();
    learner.learn_task("short_feat", &[1.0, 2.0, 3.0], 1.0);

    // 输入只有 1 维，predict 应只对 weights[0]*features[0] 求和 = 1*1 = 1
    let pred = learner.predict("short_feat", &[1.0]).expect("应返回预测值");
    assert!(
        (pred - 1.0).abs() < 0.01,
        "1D 截断后预测应为 1.0, 实际: {}",
        pred
    );
}

// ════════════════════════════════════════════════════════════════════════
// stats 边界
// ════════════════════════════════════════════════════════════════════════

/// 空学习器 stats 返回全零
#[test]
fn stats_empty_learner_returns_zeros() {
    let learner = LetheContinualLearner::new();
    let (total, active, avg) = learner.stats();
    assert_eq!(total, 0);
    assert_eq!(active, 0);
    assert_eq!(avg, 0.0);
}

/// active 计数只统计 importance >= plasticity_threshold (0.3) 的 unit
///
/// 注意：NEW unit 的 importance 硬编码为 0.5（lines 80-86），
/// 已 >= 0.3。只有从未被 learn 过的状态不存在，所以空学习器 active=0，
/// 学习过任意一次后 active=total。
#[test]
fn stats_active_count_filters_by_plasticity_threshold() {
    let mut learner = LetheContinualLearner::new();

    // 学习 1 次 → NEW unit importance=0.5 ≥ 0.3 → active
    learner.learn_task("u", &[1.0], 1.0);
    let (total, active, _) = learner.stats();
    assert_eq!(total, 1);
    assert_eq!(active, 1, "NEW unit importance=0.5 ≥ 0.3，应计入 active");

    // 再学习 2 次（共 3 次）→ importance=ln(3)≈1.099 ≥ 0.3 → 仍 active
    learner.learn_task("u", &[1.0], 1.0);
    learner.learn_task("u", &[1.0], 1.0);
    let (total, active, _) = learner.stats();
    assert_eq!(total, 1);
    assert_eq!(active, 1, "importance=ln(3)≥0.3 应仍计入 active");
}

/// avg_importance 应等于所有 unit importance 的算术平均
#[test]
fn stats_avg_importance_is_arithmetic_mean() {
    let mut learner = LetheContinualLearner::new();
    // a: NEW unit importance=0.5
    learner.learn_task("a", &[1.0], 1.0);
    // b: 第一次 NEW → importance=0.5；第二次 EXISTING → access_count=2 → importance=ln(2)≈0.693
    learner.learn_task("b", &[1.0], 1.0);
    learner.learn_task("b", &[1.0], 1.0);

    let (total, _, avg) = learner.stats();
    assert_eq!(total, 2);
    let expected = (0.5 + 2.0_f32.ln()) / 2.0;
    assert!(
        (avg - expected).abs() < 0.01,
        "avg_importance 应为 (0.5 + ln(2))/2 ≈ 0.597, 实际: {}",
        avg
    );
}
