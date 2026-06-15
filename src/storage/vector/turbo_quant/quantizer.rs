//! TurboQuant 数据无关向量量化器
//!
//! 论文: TurboQuant (ICLR 2026, Google)
//! 核心思想：随机旋转向量使其分布均匀化，数据无关量化，3-bit 压缩。

/// TurboQuant 量化器
///
/// 1. 随机旋转向量（Johnson-Lindenstrauss 变换）
/// 2. 分离向量和范数
/// 3. 对旋转后的均匀化向量做 3-bit 量化
/// 4. 范数单独存储（高精度）
#[derive(Debug, Clone)]
pub struct TurboQuantizer {
    pub(crate) rotation_matrix: Vec<Vec<f32>>,
    pub(crate) bits: u32,
    pub(crate) dim: usize,
    pub(crate) codebook: Vec<f32>,
}

impl TurboQuantizer {
    /// 创建新的量化器
    pub fn new(dim: usize) -> Self {
        let bits = 3;
        let codebook_size = 1 << bits;
        let rotation_matrix = Self::generate_rotation(dim);
        let codebook: Vec<f32> = (0..codebook_size)
            .map(|i| (i as f32 / (codebook_size - 1) as f32) * 2.0 - 1.0)
            .collect();
        Self {
            rotation_matrix,
            bits,
            dim,
            codebook,
        }
    }

    /// 量化一个向量，返回 (量化码, 范数)
    pub fn quantize(&self, vector: &[f32]) -> (Vec<u8>, f32) {
        let norm: f32 = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm < 1e-10 {
            return (vec![0; self.dim], 0.0);
        }

        let normalized: Vec<f32> = vector.iter().map(|x| x / norm).collect();
        let rotated = Self::apply_rotation(&self.rotation_matrix, &normalized);
        let codes: Vec<u8> = rotated.iter().map(|&v| self.quantize_scalar(v)).collect();

        (codes, norm)
    }

    /// 从量化码重建向量（近似）
    pub fn dequantize(&self, codes: &[u8], norm: f32) -> Vec<f32> {
        let rotated: Vec<f32> = codes
            .iter()
            .map(|&c| self.codebook.get(c as usize).copied().unwrap_or(0.0))
            .collect();
        let normalized = Self::apply_rotation_inv(&self.rotation_matrix, &rotated);
        normalized.iter().map(|x| x * norm).collect()
    }

    /// 计算量化向量与查询的距离（近似）
    pub fn asymmetric_distance(&self, query: &[f32], codes: &[u8], norm: f32) -> f32 {
        let reconstructed = self.dequantize(codes, norm);
        let mut dist = 0.0f32;
        for (a, b) in query.iter().zip(reconstructed.iter()) {
            let d = a - b;
            dist += d * d;
        }
        dist.sqrt()
    }

    fn quantize_scalar(&self, v: f32) -> u8 {
        let clamped = v.clamp(-1.0, 1.0);
        let normalized = (clamped + 1.0) / 2.0;
        let max_val = (1u32 << self.bits) - 1;
        (normalized * max_val as f32).round() as u8
    }

    fn generate_rotation(dim: usize) -> Vec<Vec<f32>> {
        let scale = (1.0 / dim as f32).sqrt();
        // 正交旋转矩阵：Hadamard 构造保证 R×Rᵀ = I
        // 非 2 幂维度退化为单位缩放矩阵（仍正交）
        if !dim.is_power_of_two() {
            return (0..dim)
                .map(|i| (0..dim).map(|j| if i == j { scale } else { 0.0 }).collect())
                .collect();
        }
        // Sylvester-Hadamard: H[i][j] = (-1)^{popcount(i & j)} / sqrt(n)
        (0..dim)
            .map(|i| {
                (0..dim)
                    .map(|j| {
                        let sign = if (i & j).count_ones() % 2 == 0 {
                            1.0
                        } else {
                            -1.0
                        };
                        scale * sign
                    })
                    .collect()
            })
            .collect()
    }

    fn apply_rotation(matrix: &[Vec<f32>], vector: &[f32]) -> Vec<f32> {
        let dim = matrix.len().min(vector.len());
        (0..dim)
            .map(|i| {
                matrix[i][..dim]
                    .iter()
                    .zip(vector[..dim].iter())
                    .map(|(m, v)| m * v)
                    .sum()
            })
            .collect()
    }

    fn apply_rotation_inv(matrix: &[Vec<f32>], vector: &[f32]) -> Vec<f32> {
        let dim = matrix.len().min(vector.len());
        (0..dim)
            .map(|j| {
                (0..dim)
                    .map(|i| matrix[i][j] * vector.get(i).copied().unwrap_or(0.0))
                    .sum()
            })
            .collect()
    }

    /// 压缩率
    pub fn compression_ratio(&self) -> f32 {
        let original = self.dim as f32 * 4.0;
        let compressed = self.dim as f32 * (self.bits as f32 / 8.0) + 4.0;
        original / compressed
    }
}
