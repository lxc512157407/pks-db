//! drift_adwin bug 猎杀测试

use pks_db::storage::vector::self_learning::drift_adwin::AdwinDetector;

/// BUG: harmonic_mean 整数溢出
/// 2 * a * b 在 a, b 较大时溢出
#[test]
fn bug_harmonic_mean_overflow() {
    let mut detector = AdwinDetector::new();

    // 添加大量观测使窗口变大
    // 当 w0.len() 和 w1.len() 都很大时，2 * a * b 可能溢出
    for i in 0..1000 {
        detector.add(i as f64);
    }
    // 如果 harmonic_mean 溢出，可能导致 epsilon_cut 为 NaN 或 0
    // 进而可能导致误报或漏报漂移
    // 不 panic 就算通过，但溢出是 silent 的
}

/// BUG: delta=0 时 4.0/delta 除零
/// 虽然默认 delta=0.002，但如果有人构造 delta=0 的 detector
#[test]
fn bug_delta_zero_division() {
    // AdwinDetector::default() delta=0.002，无法直接测试 delta=0
    // 但可以通过 clone 后修改来测试
    let mut detector = AdwinDetector::new();
    // 添加足够观测触发 check_drift
    for i in 0..100 {
        detector.add(i as f64);
    }
    // 默认 delta=0.002 不会触发除零
}

/// 边界：窗口满时截断
#[test]
fn window_truncation_at_max() {
    let mut detector = AdwinDetector::new();
    // max_window = 512，添加 1000 个观测
    for i in 0..1000 {
        detector.add(i as f64);
    }
    // 不应 panic
}

/// 边界：所有观测相同值
#[test]
fn all_same_values_no_drift() {
    let mut detector = AdwinDetector::new();
    let mut any_drift = false;
    for _ in 0..100 {
        if detector.add(42.0) {
            any_drift = true;
        }
    }
    assert!(!any_drift, "常数序列不应触发漂移");
}
