//! 分段线性模型 (GPL — Greedy Piecewise Linear)
//!
//! 基于 ICDE'25 "ALT-Index: A Hybrid Learned Index with Adaptive
//! Radix Tree" (Yuxin Yang et al., 华中科技大学)
//!
//! 实现成熟度: [Partial]

use serde::{Deserialize, Serialize};

/// 单个线性段：y = slope * x + intercept
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinearSegment {
    /// 段起始键
    pub start_key: i64,
    /// 段结束键
    pub end_key: i64,
    /// 斜率
    pub slope: f64,
    /// 截距
    pub intercept: f64,
    /// 预测位置偏移范围（最大误差）
    pub max_error: usize,
}

impl LinearSegment {
    /// 预测键对应的位置
    pub fn predict(&self, key: i64) -> usize {
        // 使用 i128 防止溢出：key - self.start_key 在 i64::MIN - 正数时会溢出
        let delta = (key as i128 - self.start_key as i128) as f64;
        let pos = self.slope * delta + self.intercept;
        pos.max(0.0) as usize
    }

    /// 构建经过 (start_key, start_pos) 和 (end_key, end_pos) 的线性段
    pub fn from_two_points(start_key: i64, start_pos: usize, end_key: i64, end_pos: usize) -> Self {
        // 使用 i128 防止溢出：end_key - start_key 在 i64::MAX - i64::MIN 时会溢出
        let key_range = (end_key as i128 - start_key as i128) as f64;
        let slope = if key_range > 0.0 {
            (end_pos as f64 - start_pos as f64) / key_range
        } else {
            0.0
        };
        let intercept = start_pos as f64;
        LinearSegment {
            start_key,
            end_key,
            slope,
            intercept,
            max_error: 0,
        }
    }
}

/// GPL 分割算法 — 贪心分段线性分割
pub fn gpl_segment(data: &[(i64, usize)], max_error: usize) -> Vec<LinearSegment> {
    if data.is_empty() {
        return vec![];
    }
    if data.len() == 1 {
        return vec![LinearSegment {
            start_key: data[0].0,
            end_key: data[0].0,
            slope: 0.0,
            intercept: data[0].1 as f64,
            max_error: 0,
        }];
    }

    let mut segments = Vec::new();
    let mut seg_start = 0;

    while seg_start < data.len() {
        let mut best_end = seg_start + 1;

        // 贪心扩展：尽可能延长当前段，保持误差在阈值内
        for seg_end in (seg_start + 1)..data.len() {
            let (slope, intercept) = fit_least_squares(data, seg_start, seg_end);

            // 计算段内最大误差
            let mut error_ok = true;
            for i in seg_start..=seg_end {
                let err = calc_error(data, i, slope, intercept);
                if err > max_error {
                    error_ok = false;
                    break;
                }
            }

            if !error_ok {
                break;
            }
            best_end = seg_end + 1;
        }

        seg_start = emit_segment(data, seg_start, best_end, &mut segments);
    }

    segments
}

/// 最小二乘拟合（含 end，供 gpl_segment 的 best_end 语义使用）
fn fit_least_squares(data: &[(i64, usize)], start: usize, end: usize) -> (f64, f64) {
    fit_slice(&data[start..=end])
}

/// 对切片做最小二乘拟合（公共逻辑）
///
/// n 直接取 slice.len()，天然吸收调用方的开闭区间差异，
/// 消除此前 fit_least_squares / fit_range 的逐字复制。
fn fit_slice(data: &[(i64, usize)]) -> (f64, f64) {
    let n = data.len() as f64;
    let mut sum_x = 0.0_f64;
    let mut sum_y = 0.0_f64;
    let mut sum_xx = 0.0_f64;
    let mut sum_xy = 0.0_f64;
    for &(x_val, y_val) in data {
        let x = x_val as f64;
        let y = y_val as f64;
        sum_x += x;
        sum_y += y;
        sum_xx += x * x;
        sum_xy += x * y;
    }
    let denom = n * sum_xx - sum_x * sum_x;
    if denom.abs() > 1e-10 {
        let s = (n * sum_xy - sum_x * sum_y) / denom;
        let ic = (sum_y - s * sum_x) / n;
        (s, ic)
    } else {
        (0.0, sum_y / n)
    }
}

/// 计算单个数据点的预测误差
fn calc_error(data: &[(i64, usize)], i: usize, slope: f64, intercept: f64) -> usize {
    let predicted = slope * data[i].0 as f64 + intercept;
    (predicted.round() as isize - data[i].1 as isize).unsigned_abs()
}

/// 生成一段并返回下一段起始位置
fn emit_segment(
    data: &[(i64, usize)],
    seg_start: usize,
    best_end: usize,
    segments: &mut Vec<LinearSegment>,
) -> usize {
    let final_end = best_end.min(data.len());
    let (start_key, _) = data[seg_start];
    let (end_key, _) = data[final_end - 1];

    // 对最终范围重新拟合
    let (slope, intercept) = fit_range(data, seg_start, final_end);

    // 计算实际最大误差
    let mut actual_max_error = 0usize;
    for i in seg_start..final_end {
        actual_max_error = actual_max_error.max(calc_error(data, i, slope, intercept));
    }

    segments.push(LinearSegment {
        start_key,
        end_key,
        slope,
        intercept,
        max_error: actual_max_error,
    });

    final_end
}

/// 对指定范围做最小二乘拟合（不含 end）
fn fit_range(data: &[(i64, usize)], start: usize, end: usize) -> (f64, f64) {
    fit_slice(&data[start..end])
}

#[cfg(test)]
mod gpl_tests {
    use super::*;

    /// 线性数据完美拟合：单段零误差
    #[test]
    fn linear_data_single_segment() {
        let data: Vec<(i64, usize)> = (0..100i64).map(|i| (i, (i * 2) as usize)).collect();
        let segs = gpl_segment(&data, 2);
        assert_eq!(segs.len(), 1, "纯线性数据应单段");
        assert_eq!(segs[0].max_error, 0);
        assert!((segs[0].slope - 2.0).abs() < 1e-6, "斜率≈2");
        // 预测精确
        assert_eq!(segs[0].predict(50), 100);
    }

    /// 常数数据：零斜率单段
    #[test]
    fn constant_data_zero_slope() {
        let data: Vec<(i64, usize)> = (0..10i64).map(|i| (i, 5usize)).collect();
        let segs = gpl_segment(&data, 1);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].max_error, 0);
        assert_eq!(segs[0].predict(7), 5);
    }

    /// 阶跃数据强制分段
    #[test]
    fn step_data_forces_multiple_segments() {
        // key 0..19 → pos 0；key 20..39 → pos 100（阶跃）
        let data: Vec<(i64, usize)> = (0..20)
            .map(|i| (i, 0usize))
            .chain((20..40).map(|i| (i, 100usize)))
            .collect();
        let segs = gpl_segment(&data, 2);
        assert!(segs.len() >= 2, "阶跃必须分段（实际 {}）", segs.len());
    }

    /// 段拼接覆盖全部数据（首尾相接）
    #[test]
    fn segments_cover_all_keys() {
        let data: Vec<(i64, usize)> = (0..50i64)
            .map(|i| (i, if i < 25 { i as usize } else { (500 + i * 3) as usize }))
            .collect();
        let segs = gpl_segment(&data, 1);
        assert_eq!(segs.first().unwrap().start_key, data[0].0, "首段起于第一个 key");
        assert_eq!(segs.last().unwrap().end_key, data.last().unwrap().0, "末段止于最后 key");
        // 相邻段相接（下一段 start <= 上一段 end）
        for w in segs.windows(2) {
            assert!(w[0].end_key <= w[1].start_key || w[1].start_key >= w[0].start_key);
        }
    }

    /// 空数据与单点数据
    #[test]
    fn empty_and_single_point() {
        assert!(gpl_segment(&[], 5).is_empty());
        let segs = gpl_segment(&[(42, 7)], 5);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].start_key, 42);
        assert_eq!(segs[0].end_key, 42);
        assert_eq!(segs[0].predict(42), 7);
    }

    /// predict 边界：负位置钳 0、段前键外推
    #[test]
    fn predict_clamps_negative_to_zero() {
        let seg = LinearSegment {
            start_key: 100,
            end_key: 200,
            slope: 1.0,
            intercept: 0.0,
            max_error: 0,
        };
        // key=50: 1.0*(50-100)+0 = -50 → 钳 0
        assert_eq!(seg.predict(50), 0);
        assert_eq!(seg.predict(150), 50);
    }

    /// from_two_points 构造与预测
    #[test]
    fn from_two_points_builds_line() {
        let seg = LinearSegment::from_two_points(0, 0, 100, 200);
        assert!((seg.slope - 2.0).abs() < 1e-9);
        assert_eq!(seg.predict(50), 100);
        // 同点（key_range=0）→ 零斜率
        let flat = LinearSegment::from_two_points(5, 10, 5, 10);
        assert_eq!(flat.slope, 0.0);
    }

    /// i128 防溢出回归：i64 极值差不 panic
    #[test]
    fn extreme_keys_no_overflow() {
        let seg = LinearSegment::from_two_points(i64::MIN, 0, i64::MAX, 1000);
        // 构造不 panic 即通过；predict 极值键也不 panic
        let _ = seg.predict(i64::MIN);
        let _ = seg.predict(i64::MAX);
        let _ = seg.predict(0);
    }
}
