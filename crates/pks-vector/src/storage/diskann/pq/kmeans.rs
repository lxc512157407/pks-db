//! K-Means 聚类算法，用于 PQ 子空间量化
//!
//! 实现成熟度: [Partial]

/// Simple K-Means clustering for PQ subspaces
/// K-Means 聚类算法，用于 PQ 子空间量化。
///
/// 暴露为 pub 以供 tests/ 集成测试直接验证边界行为。
#[doc(hidden)]
pub fn kmeans(data: &[&[f32]], dim: usize, k: usize, max_iters: usize) -> Vec<Vec<f32>> {
    // BugHunt-18 FIX (BUG-18-1 / BUG-18-1b)：
    // 1) k=0 时 update_step 中 counts[0] 越界 panic，需与空数据一并提前返回；
    // 2) 原 `let k = k.min(n)` 遮蔽了入参 k，导致下方 `while centroids.len() < k`
    //    补齐循环成为死代码（k>n 时永远只返回 n 个质心，无法补齐到 k）。
    //    修复：初始化用 k_init=min(k,n)，补齐循环用原始入参 k。
    //
    // --- 审计备注（BATCH10-🟠-4 k>n 补齐循环已修复） ---
    // 该 while 循环在修复前确为死代码：遮蔽后的 k 恒等于 n，
    // centroids.len() 经 init_centroids(k_init) 后恒为 n，条件 `centroids.len() < k`
    // 永远为假。BugHunt-18 引入 k_init 变量保留原始 k 后，循环变为可达：
    //   当 k > n 时，init_centroids 返回 n 个质心，循环补齐剩余 k-n 个零质心，
    //   保证返回值长度严格等于入参 k，满足 PQ 子空间量化器固定子集数目的契约。
    if data.is_empty() || k == 0 {
        return vec![vec![0.0; dim]; k];
    }

    let n = data.len();
    let k_init = k.min(n);
    let mut centroids = init_centroids(data, n, k_init);
    let mut assignments = vec![0usize; n];

    for _ in 0..max_iters {
        // Lloyd 算法两步交替：先分配，再更新质心
        assign_step(data, &centroids, &mut assignments);
        update_step(data, &mut centroids, &assignments);
    }

    while centroids.len() < k {
        centroids.push(vec![0.0; dim]);
    }
    centroids
}

/// H57: 均匀间隔采样 + 确定性微扰初始化质心，避免质心重复
///
/// 间隔采样降低相邻相似点碰撞概率；微扰确保即使源数据完全相同质心也不同。
fn init_centroids(data: &[&[f32]], n: usize, k: usize) -> Vec<Vec<f32>> {
    let step = n.checked_div(k).unwrap_or(1);
    (0..k)
        .map(|i| {
            let idx = if n > 0 { (i * step).min(n - 1) } else { 0 };
            let mut v = data.get(idx).map(|d| d.to_vec()).unwrap_or_default();
            if v.is_empty() {
                v = vec![0.0; data.first().map(|d| d.len()).unwrap_or(0)];
            }
            perturb_centroid(&mut v, i);
            v
        })
        .collect()
}

/// 基于质心索引和维度的确定性扰动，幅度 ~1e-5 远小于典型向量范数
fn perturb_centroid(v: &mut [f32], centroid_idx: usize) {
    for (d, val) in v.iter_mut().enumerate() {
        *val += ((centroid_idx * 7 + d * 13 + 1) as f32) * 1e-5;
    }
}

/// Assignment step: 将每个点分配到欧氏距离平方最近的质心
fn assign_step(data: &[&[f32]], centroids: &[Vec<f32>], assignments: &mut [usize]) {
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
        if let Some(slot) = assignments.get_mut(i) {
            *slot = best_c;
        }
    }
}

/// Update step: 根据分配结果按簇求均值，重新计算质心位置
fn update_step(data: &[&[f32]], centroids: &mut [Vec<f32>], assignments: &[usize]) {
    let k = centroids.len();
    let dim = centroids.first().map(|c| c.len()).unwrap_or(0);
    let mut sums = vec![vec![0.0f32; dim]; k];
    let mut counts = vec![0usize; k];
    for (i, point) in data.iter().enumerate() {
        let Some(&c) = assignments.get(i) else {
            continue;
        };
        if let Some(count) = counts.get_mut(c) {
            *count += 1;
        }
        if let Some(sum) = sums.get_mut(c) {
            for (j, val) in sum.iter_mut().zip(point.iter()) {
                *j += val;
            }
        }
    }
    for c in 0..k {
        let Some(&cnt) = counts.get(c) else {
            continue;
        };
        if cnt > 0 {
            if let Some(sum) = sums.get_mut(c) {
                for val in sum.iter_mut() {
                    *val /= cnt as f32;
                }
                if let Some(centroid) = centroids.get_mut(c) {
                    *centroid = sum.clone();
                }
            }
        }
    }
}
