//! CAMAL Cost Model 边界/异常驱动测试 — ROUND-BugHunt-04
//!
//! 目标：测出 cost_model.rs 中的除零→inf 污染 + u32 加法溢出 bug。
//! 核心不变量：cost model 对合理输入应返回有限 (finite) 的成本估计，不应 panic。

use pks_db::storage::camal_tuner::cost_model::CostModel;
use pks_db::storage::camal_tuner::params::{CostWeights, WorkloadProfile};

// 获取 BitcaskConfig 的辅助函数
fn make_params(
    region_mb: u64,
    gc_threshold: usize,
    batch_buffer_kb: u64,
) -> pks_db::config::BitcaskConfig {
    pks_db::config::BitcaskConfig {
        region_size_mb: region_mb,
        gc_threshold_regions: gc_threshold,
        flush_interval_ms: 10,
        batch_buffer_kb,
        ..Default::default()
    }
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·除零）：batch_buffer_kb=0 → inf 污染
// ══════════════════════════════════════════════════════════════

/// estimate_write_amp 中 `256.0 / batch_buffer_kb as f64`，当 batch_buffer_kb=0 时
/// 产生 f64::INFINITY，使 batch_efficiency=inf，进而 write_amp=inf，total_cost=inf。
///
/// 不变量：成本模型的输出必须是有限值（finite），inf 意味着调优器无法比较方案。
#[test]
fn bughunt04_batch_buffer_zero_produces_infinite_cost() {
    let model = CostModel::new(CostWeights::default());
    let params = make_params(64, 4, 0); // batch_buffer_kb = 0
    let wl = WorkloadProfile::default();

    let estimate = model.estimate(&params, &wl);

    // BUG: total_cost 应为有限值，实际为 inf
    assert!(
        estimate.total_cost.is_finite(),
        "batch_buffer_kb=0 时 total_cost 应为有限值，实际为 {}（inf 污染）",
        estimate.total_cost
    );
}

/// batch_buffer_kb=0 时 write_amp 应为有限值。
#[test]
fn bughunt04_batch_buffer_zero_write_amp_finite() {
    let model = CostModel::new(CostWeights::default());
    let params = make_params(64, 4, 0);
    let wl = WorkloadProfile::default();

    let estimate = model.estimate(&params, &wl);

    assert!(
        estimate.write_amp.is_finite(),
        "batch_buffer_kb=0 时 write_amp 应为有限值，实际为 {}",
        estimate.write_amp
    );
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·整数溢出）：key_size + value_size + 16 u32 溢出
// ══════════════════════════════════════════════════════════════

/// estimate_read_amp 中 `(wl.key_size + wl.value_size + 16) as u64`，
/// key_size 和 value_size 都是 u32，加法在 u32 域进行，大值溢出。
///
/// 不变量：大 key/value 不应导致 record_size 溢出 panic（debug）或回绕（release）。
#[test]
fn bughunt04_large_key_value_sizes_no_overflow() {
    let model = CostModel::new(CostWeights::default());
    let params = make_params(64, 4, 256);
    let wl = WorkloadProfile {
        key_size: u32::MAX,
        value_size: u32::MAX,
        ..Default::default()
    };

    // 在 debug 模式下应 panic（u32 溢出），release 模式下回绕产生错误 record_size
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        model.estimate(&params, &wl)
    }));

    // 不变量：不应 panic
    assert!(
        result.is_ok(),
        "大 key_size/value_size 不应导致 u32 加法溢出 panic，实际 panic: {:?}",
        result.err()
    );

    let estimate = result.unwrap();
    assert!(
        estimate.read_amp.is_finite() && estimate.read_amp >= 0.0,
        "read_amp 应为有限非负值，实际为 {}",
        estimate.read_amp
    );
}

/// key_size=u32::MAX, value_size=0 → key_size + 0 + 16 应不溢出。
#[test]
fn bughunt04_max_key_size_zero_value_no_overflow() {
    let model = CostModel::new(CostWeights::default());
    let params = make_params(64, 4, 256);
    let wl = WorkloadProfile {
        key_size: u32::MAX,
        value_size: 0,
        ..Default::default()
    };

    // u32::MAX + 0 + 16 = u32::MAX + 16 → 溢出！
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        model.estimate(&params, &wl)
    }));

    assert!(result.is_ok(), "key_size=u32::MAX 不应导致溢出 panic");
}

// ══════════════════════════════════════════════════════════════
// 维度 B（边界·正常路径回归）
// ══════════════════════════════════════════════════════════════

/// 默认参数下成本估计应为有限正值。
#[test]
fn bughunt04_default_params_finite_positive_cost() {
    let model = CostModel::new(CostWeights::default());
    let params = make_params(64, 4, 256);
    let wl = WorkloadProfile::default();

    let estimate = model.estimate(&params, &wl);

    assert!(estimate.total_cost > 0.0, "total_cost 应为正值");
    assert!(estimate.total_cost.is_finite(), "total_cost 应为有限值");
    assert!(estimate.write_amp > 0.0, "write_amp 应为正值");
    assert!(estimate.read_amp > 0.0, "read_amp 应为正值");
    assert!(estimate.space_amp > 0.0, "space_amp 应为正值");
}

/// region_size_mb=0 时不应 panic（region_bytes=0 被 guard 接住）。
#[test]
fn bughunt04_zero_region_size_no_panic() {
    let model = CostModel::new(CostWeights::default());
    let params = make_params(0, 4, 256);
    let wl = WorkloadProfile::default();

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        model.estimate(&params, &wl)
    }));

    assert!(result.is_ok(), "region_size_mb=0 不应 panic");
}

/// gc_threshold_regions=0 时的行为验证。
#[test]
fn bughunt04_zero_gc_threshold_no_panic() {
    let model = CostModel::new(CostWeights::default());
    let params = make_params(64, 0, 256);
    let wl = WorkloadProfile::default();

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        model.estimate(&params, &wl)
    }));

    assert!(result.is_ok(), "gc_threshold_regions=0 不应 panic");
}

/// data_size=0 时成本估计不应 panic。
#[test]
fn bughunt04_zero_data_size_no_panic() {
    let model = CostModel::new(CostWeights::default());
    let params = make_params(64, 4, 256);
    let wl = WorkloadProfile {
        data_size: 0,
        ..Default::default()
    };

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        model.estimate(&params, &wl)
    }));

    assert!(result.is_ok(), "data_size=0 不应 panic");
}
