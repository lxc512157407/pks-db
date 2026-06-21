//! K-Means 聚类算法，用于 PQ 子空间量化
//!
//! 实现成熟度: [Partial]

/// Simple K-Means clustering for PQ subspaces
pub(crate) fn kmeans(data: &[&[f32]], dim: usize, k: usize, max_iters: usize) -> Vec<Vec<f32>> {
    if data.is_empty() {
        return vec![vec![0.0; dim]; k];
    }

    let n = data.len();
    let k = k.min(n);
    // H57: 均匀间隔采样 + 确定性微扰，避免质心重复
    // 间隔采样降低相邻相似点碰撞概率；微扰确保即使源数据完全相同质心也不同
    let step = n.checked_div(k).unwrap_or(1);
    let mut centroids: Vec<Vec<f32>> = (0..k)
        .map(|i| {
            let idx = (i * step).min(n - 1);
            let mut v = data[idx].to_vec();
            // 基于质心索引和维度的确定性扰动，幅度 ~1e-5 远小于典型向量范数
            for (d, val) in v.iter_mut().enumerate() {
                *val += ((i * 7 + d * 13 + 1) as f32) * 1e-5;
            }
            v
        })
        .collect();
    let mut assignments = vec![0usize; n];

    for _ in 0..max_iters {
        // Assignment step
        for (i, point) in data.iter().enumerate() {
            let mut best_c = 0;
            let mut best_d = f32::MAX;
            for (c, centroid) in centroids.iter().enumerate() {
                let d: f32 = point
                    .iter()
                    .zip(centroid.iter())
                    .map(|(a, b)| (a - b) * (a - b))
                    .sum();
                if d < best_d {
                    best_d = d;
                    best_c = c;
                }
            }
            assignments[i] = best_c;
        }

        // Update step
        let mut sums = vec![vec![0.0f32; dim]; k];
        let mut counts = vec![0usize; k];
        for (i, point) in data.iter().enumerate() {
            let c = assignments[i];
            counts[c] += 1;
            for (j, val) in sums[c].iter_mut().zip(point.iter()) {
                *j += val;
            }
        }
        for c in 0..k {
            if counts[c] > 0 {
                for val in sums[c].iter_mut() {
                    *val /= counts[c] as f32;
                }
                centroids[c] = sums[c].clone();
            }
        }
    }

    while centroids.len() < k {
        centroids.push(vec![0.0; dim]);
    }
    centroids
}
