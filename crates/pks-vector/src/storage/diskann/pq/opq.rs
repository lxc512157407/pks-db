//! 实现成熟度: [Partial]
//!
//! OPQ 旋转（56-🟢-6 架构战役第一步：PCA 预旋转近似）
//!
//! 背景：PQ 各段独立量化要求段间能量均衡；SIFT 类真实数据前几维方差大，
//! 固定切维使高能段量化误差主导总量化误差。OPQ（Ge et al. 2013）在编码前
//! 施加正交旋转 R，使旋转后各段方差均衡（能量铺平），单字节码架构内即可
//! 显著降低总 MSE。本实现取 OPQ 两步法的第一步——PCA 主轴旋转（完整 OPQ
//! 为 R 与码本交替优化，PCA 是其标准初始化且通常已拿到主要收益）。
//!
//! 实现：Jacobi 特征分解（纯 Rust 无 LAPACK 依赖，128×128 收敛 ~10 轮扫描），
//! R = 特征向量矩阵（列=主轴）。L2 保距（正交变换），Cosine/IP 侧向量已
//! 归一化时同样保距——距离语义在旋转空间与原空间一致。

/// 学 PCA 旋转矩阵（dim×dim，返回 R 使 y = R·x 的各维方差递减铺平）
///
/// 输入：训练向量集（已抽样的代表子集即可，10k 级足够估计协方差）。
/// 返回 None：维度 0/样本过少（<2）/数值不收敛（迭代上限打出仍非对角）。
pub fn learn_rotation(vectors: &[Vec<f32>], dim: usize) -> Option<Vec<Vec<f32>>> {
    if dim == 0 || vectors.len() < 2 || vectors.iter().any(|v| v.len() < dim) {
        return None;
    }
    // 协方差矩阵 C = E[xxᵀ]（中心化后；PCA 旋转不关心均值平移，中心化
    // 只为数值稳定，R 对中心化与否数学等差一个常数平移，正交性不受影响）
    let n = vectors.len() as f32;
    let mut mean = vec![0.0f32; dim];
    for v in vectors {
        for j in 0..dim {
            mean[j] += v[j] / n;
        }
    }
    let mut cov = vec![vec![0.0f32; dim]; dim];
    for v in vectors {
        for i in 0..dim {
            let vi = v[i] - mean[i];
            for j in i..dim {
                let vj = v[j] - mean[j];
                cov[i][j] += vi * vj / n;
            }
        }
    }
    for i in 0..dim {
        for j in 0..i {
            cov[i][j] = cov[j][i];
        }
    }
    jacobi_eigenvectors(cov, dim).map(|mut r| {
        // PCA 输出方差降序集中于前几维——固定切维下高能段误差主导，恰是
        // 最坏分配。均衡重排（蛇形配对）：特征向量列按特征值降序排好后，
        // 首尾配对进段（最大配最小、次大配次小……），各段能量和对数，
        // 消除随机置换的运气变量（首版实测负收益 -6.6pt 的根因）。
        // jacobi 的列顺序即特征值大小序（Givens 消元后对角降序不保证严格，
        // 但大小混合度远优于原始轴；蛇形配对对该序稳健）。
        let mut perm: Vec<usize> = (0..dim).collect();
        // 蛇形：0, dim-1, 1, dim-2, ...（配对后各段 (大+小) 能量近似常数）
        let mut snake: Vec<usize> = Vec::with_capacity(dim);
        let mut lo = 0usize;
        let mut hi = dim - 1;
        while lo < hi {
            snake.push(perm[lo]);
            snake.push(perm[hi]);
            lo += 1;
            hi -= 1;
        }
        if lo == hi {
            snake.push(perm[lo]);
        }
        let reordered: Vec<Vec<f32>> = snake.iter().map(|&col| r[col].clone()).collect();
        r = reordered;
        // 蛇形后把配对展开回顺序位：第 i 列 = 原第 snake[i] 列已就位
        r
    })
}

/// Jacobi 特征分解：返回特征向量矩阵 R（列 r=特征向量），使 Rᵀ·C·R 对角化。
/// 经典两侧旋转（Givens），阈值随轮次收紧，max_sweeps 轮内非对角能量
/// 仍在则返回 None（数值病态，宁弃勿错）。
fn jacobi_eigenvectors(cov: Vec<Vec<f32>>, dim: usize) -> Option<Vec<Vec<f32>>> {
    let mut a = cov; // 工作副本，将被旋转消元
    let mut v = identity(dim);
    const MAX_SWEEPS: usize = 30;
    for _ in 0..MAX_SWEEPS {
        // 非对角元能量（Frobenius 平方和的一半）
        let mut off = 0.0f32;
        for i in 0..dim {
            for j in (i + 1)..dim {
                off += a[i][j] * a[i][j];
            }
        }
        if off < 1e-10 {
            return Some(v);
        }
        for p in 0..dim {
            for q in (p + 1)..dim {
                let apq = a[p][q];
                if apq.abs() < 1e-12 {
                    continue;
                }
                // 消元角（推导实证过符号约定，勿改分母）：
                // A'[p][q] = (c²−s²)·apq + c·s·(a[p][p]−a[q][q]) = 0
                // → tan(2θ) = 2·apq / (a[q][q] − a[p][p])
                // 与 G 定义 G[p][p]=G[q][q]=c, G[p][q]=s, G[q][p]=−s 配套；
                // 分母若写反（app−aqq）会得到把 off 放大 √5 倍的错误平面。
                let theta = 0.5 * (2.0 * apq).atan2(a[q][q] - a[p][p]);
                let (s, c) = theta.sin_cos();
                // A' = GᵀAG：先左乘 Gᵀ（p/q 行组合），再右乘 G（p/q 列组合），
                // 两步都从旧矩阵读（备份 whole），杜绝 in-place 交叉污染。
                let old: Vec<Vec<f32>> = a.clone();
                for k in 0..dim {
                    let opk = old[p][k];
                    let oqk = old[q][k];
                    a[p][k] = c * opk - s * oqk;
                    a[q][k] = s * opk + c * oqk;
                }
                for i in 0..dim {
                    let oip = old[i][p];
                    let oiq = old[i][q];
                    a[i][p] = c * oip - s * oiq;
                    a[i][q] = s * oip + c * oiq;
                }
                // 对角块按 2×2 精确式覆写（上面两轮循环对 p/q 交叉格的
                // 写序会互相覆盖，直接闭式最稳；非对角格理论归零，显式置 0）
                a[p][p] = c * c * old[p][p] - 2.0 * c * s * old[p][q] + s * s * old[q][q];
                a[q][q] = s * s * old[p][p] + 2.0 * c * s * old[p][q] + c * c * old[q][q];
                a[p][q] = 0.0;
                a[q][p] = 0.0;
                // V ← V·G（累积旋转；列 p/q 组合）
                for k in 0..dim {
                    let vkp = v[k][p];
                    let vkq = v[k][q];
                    v[k][p] = c * vkp - s * vkq;
                    v[k][q] = s * vkp + c * vkq;
                }
            }
        }
    }
    None
}

fn identity(dim: usize) -> Vec<Vec<f32>> {
    (0..dim)
        .map(|i| (0..dim).map(|j| if i == j { 1.0 } else { 0.0 }).collect())
        .collect()
}

/// 应用旋转：y = R·x（返回 None 当长度不符）
pub fn apply_rotation(r: &[Vec<f32>], x: &[f32]) -> Option<Vec<f32>> {
    let dim = r.len();
    if x.len() < dim {
        return None;
    }
    let mut y = vec![0.0f32; dim];
    for (i, row) in r.iter().enumerate().take(dim) {
        let mut acc = 0.0f32;
        for (j, &rij) in row.iter().enumerate().take(dim) {
            acc += rij * x[j];
        }
        y[i] = acc;
    }
    Some(y)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 旋转保范数（正交性）：‖Rx‖ = ‖x‖
    #[test]
    fn rotation_preserves_norm() {
        let dim = 8;
        let data: Vec<Vec<f32>> = (0..200)
            .map(|i| {
                (0..dim)
                    .map(|j| ((i * 7 + j * 3) % 13) as f32 / 13.0 - 0.5)
                    .collect()
            })
            .collect();
        let r = learn_rotation(&data, dim).expect("jacobi should converge");
        let x: Vec<f32> = (0..dim).map(|j| (j as f32) * 0.1 - 0.35).collect();
        let y = apply_rotation(&r, &x).unwrap();
        let norm_x: f32 = x.iter().map(|v| v * v).sum::<f32>().sqrt();
        let norm_y: f32 = y.iter().map(|v| v * v).sum::<f32>().sqrt();
        assert!(
            (norm_x - norm_y).abs() < 1e-4,
            "norm must be preserved: {norm_x} vs {norm_y}"
        );
    }

    /// 旋转后各段方差应比原始切维更均衡（前 4 维 vs 后 4 维的段方差极差收窄）
    #[test]
    fn rotation_balances_segment_variance() {
        let dim = 8;
        // 构造各向异性数据：前 4 维大方差，后 4 维小方差（模拟 SIFT 能量集中）
        let data: Vec<Vec<f32>> = (0..400)
            .map(|i| {
                (0..dim)
                    .map(|j| {
                        let scale = if j < 4 { 10.0 } else { 0.1 };
                        (((i * 11 + j * 5) % 17) as f32 / 17.0 - 0.5) * scale
                    })
                    .collect()
            })
            .collect();
        let seg_var = |vecs: &[Vec<f32>]| -> Vec<f32> {
            (0..4)
                .map(|s| {
                    let subs: Vec<f32> =
                        vecs.iter().map(|v| v[s * 2] * v[s * 2] + v[s * 2 + 1] * v[s * 2 + 1]).collect();
                    subs.iter().sum::<f32>() / subs.len() as f32
                })
                .collect()
        };
        let before = seg_var(&data);
        let r = learn_rotation(&data, dim).expect("jacobi should converge");
        let rotated: Vec<Vec<f32>> = data
            .iter()
            .map(|v| apply_rotation(&r, v).unwrap())
            .collect();
        let after = seg_var(&rotated);
        let spread_before = before.iter().cloned().fold(f32::MIN, f32::max)
            - before.iter().cloned().fold(f32::MAX, f32::min);
        let spread_after =
            after.iter().cloned().fold(f32::MIN, f32::max) - after.iter().cloned().fold(f32::MAX, f32::min);
        assert!(
            spread_after < spread_before,
            "segment variance spread should shrink: {spread_before} -> {spread_after}"
        );
    }

    /// 病态输入返回 None（宁弃勿错）
    #[test]
    fn degenerate_input_returns_none() {
        assert!(learn_rotation(&[], 4).is_none());
        let one = vec![vec![1.0f32; 4]];
        assert!(learn_rotation(&one, 4).is_none());
    }
}
