//! 分段线性模型 (GPL — Greedy Piecewise Linear)
//!
//! 基于 ICDE'25 "ALT-Index: A Hybrid Learned Index with Adaptive
//! Radix Tree" (Yuxin Yang et al., 华中科技大学)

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
        let pos = self.slope * (key - self.start_key) as f64 + self.intercept;
        pos.max(0.0) as usize
    }

    /// 构建经过 (start_key, start_pos) 和 (end_key, end_pos) 的线性段
    pub fn from_two_points(
        start_key: i64,
        start_pos: usize,
        end_key: i64,
        end_pos: usize,
    ) -> Self {
        let key_range = (end_key - start_key) as f64;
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

/// 最小二乘拟合
fn fit_least_squares(data: &[(i64, usize)], start: usize, end: usize) -> (f64, f64) {
    let n = (end - start + 1) as f64;
    let mut sum_x = 0.0_f64;
    let mut sum_y = 0.0_f64;
    let mut sum_xx = 0.0_f64;
    let mut sum_xy = 0.0_f64;
    for &(x_val, y_val) in &data[start..=end] {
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
    let n = (end - start) as f64;
    let mut sum_x = 0.0_f64;
    let mut sum_y = 0.0_f64;
    let mut sum_xx = 0.0_f64;
    let mut sum_xy = 0.0_f64;
    for &(x_val, y_val) in &data[start..end] {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_linear_segment_predict() {
        let seg = LinearSegment {
            start_key: 0,
            end_key: 100,
            slope: 1.0,
            intercept: 0.0,
            max_error: 0,
        };
        assert_eq!(seg.predict(50), 50);
        assert_eq!(seg.predict(0), 0);
    }

    #[test]
    fn test_linear_segment_from_two_points() {
        let seg = LinearSegment::from_two_points(0, 0, 100, 200);
        assert_eq!(seg.predict(0), 0);
        assert_eq!(seg.predict(50), 100);
        assert_eq!(seg.predict(100), 200);
    }

    #[test]
    fn test_gpl_segment_empty() {
        let segs = gpl_segment(&[], 8);
        assert!(segs.is_empty());
    }

    #[test]
    fn test_gpl_segment_single() {
        let segs = gpl_segment(&[(42, 7)], 8);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].start_key, 42);
    }

    #[test]
    fn test_gpl_segment_linear() {
        let data: Vec<(i64, usize)> = (0..100).map(|i| (i, i as usize * 2)).collect();
        let segs = gpl_segment(&data, 0);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].start_key, 0);
        assert_eq!(segs[0].end_key, 99);
    }

    #[test]
    fn test_gpl_segment_nonlinear() {
        let data = vec![(0, 0), (1, 1), (2, 4), (3, 9), (4, 16)];
        let segs = gpl_segment(&data, 1);
        assert!(segs.len() >= 2);
    }

    #[test]
    fn test_gpl_segment_preserves_endpoints() {
        let data = vec![(0, 0), (10, 20), (20, 40)];
        let segs = gpl_segment(&data, 0);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].max_error, 0);
    }

    #[test]
    fn test_gpl_segment_error_bound() {
        let data = vec![(0, 10), (1, 11), (2, 13), (3, 12), (4, 14)];
        let segs = gpl_segment(&data, 2);
        for seg in &segs {
            assert!(seg.max_error <= 2);
        }
    }
}
