//! TurboQuant 数据无关向量量化器
//!
//! 实现成熟度: [Partial]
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
        // BUG-FIX: NaN/Inf 范数绕过 `< 1e-10` 检查（NaN < x 恒为 false），
        // 导致返回 NaN 范数污染下游 dequantize/asymmetric_distance。
        if !norm.is_finite() || norm < 1e-10 {
            return (vec![0; self.dim], 0.0);
        }

        let normalized: Vec<f32> = vector.iter().map(|x| x / norm).collect();
        let rotated = Self::apply_rotation(&self.rotation_matrix, &normalized);
        let codes: Vec<u8> = rotated.iter().map(|&v| self.quantize_scalar(v)).collect();

        (codes, norm)
    }

    /// 从量化码重建向量（近似）
    pub fn dequantize(&self, codes: &[u8], norm: f32) -> Vec<f32> {
        // BugHunt-10 FIX: 越界码值导致 index out of bounds panic（codebook 仅 8 元素）
        let max_code = self.codebook.len() as u8;
        // #100: 检测到非法码值时记一次 warn（此前静默返回 0.0，损坏不可观测）。
        // 签名返回 Vec<f32> 无法返回 Result，故保留 0.0 映射，仅让其可观测。
        if let Some(&bad) = codes.iter().find(|&&c| c >= max_code) {
            tracing::warn!(
                bad_code = bad,
                max_code,
                codebook_len = self.codebook.len(),
                "dequantize: illegal quantization code encountered (≥ codebook length); that code maps to 0.0"
            );
        }
        let rotated: Vec<f32> = codes
            .iter()
            .map(|&c| {
                if c >= max_code {
                    0.0
                } else {
                    self.codebook[c as usize]
                }
            })
            .collect();
        let normalized = Self::apply_rotation_inv(&self.rotation_matrix, &rotated);
        normalized.iter().map(|x| x * norm).collect()
    }

    /// 计算量化向量与查询的距离（近似）
    pub fn asymmetric_distance(&self, query: &[f32], codes: &[u8], norm: f32) -> f32 {
        let max_code = self.codebook.len() as u8;
        if codes.iter().any(|&c| c >= max_code) {
            tracing::error!(
                codebook_len = self.codebook.len(),
                "B100: illegal quantization code, returning f32::MAX (corrupted vector excluded from NN)"
            );
            return f32::MAX;
        }
        let reconstructed = self.dequantize(codes, norm);
        // B101: 维度不匹配返回最大距离（最不相似），而非截断计算错误距离
        if query.len() != reconstructed.len() {
            tracing::warn!(
                query_dim = query.len(),
                recon_dim = reconstructed.len(),
                "B101: query/reconstructed vector dimension mismatch, returning f32::MAX (max distance)"
            );
            return f32::MAX;
        }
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
        // #100: 生产端防御——确保产出的码值始终落在 codebook 范围 [0, max_val] 内
        // （含 NaN 等 FP 边界；float→u8 在 Rust 中饱和转换，NaN→0），从源头杜绝
        // dequantize / asymmetric_distance 的越界码。codebook.len() == max_val + 1。
        let code = ((normalized * max_val as f32).round() as u8).min(max_val as u8);
        debug_assert!(
            (code as usize) < self.codebook.len(),
            "quantize_scalar produced out-of-range code {} (codebook len {})",
            code,
            self.codebook.len()
        );
        code
    }

    fn generate_rotation(dim: usize) -> Vec<Vec<f32>> {
        if dim == 0 {
            return vec![];
        }
        let scale = (1.0 / dim as f32).sqrt();
        // TQ1: 统一使用 Sylvester-Hadamard 构造，消除非 2 幂维度退化为单位矩阵的问题。
        // 对 2 幂维度严格正交（R×Rᵀ = I）；对非 2 幂维度提供实际旋转混合效果（远优于单位矩阵）。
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

// ============================================================================
// plan41.1 §3.2 P2：TurboQuant 量化属性测试（proptest）
//
// 属性面（3-bit 数据无关量化契约）：
// 1. quantize 产出码全部落在 codebook 范围 [0, 8)（#100 生产端防御的属性化）
// 2. norm 非负有限；零/近零向量 → 全零码 + 0 范数
// 3. dequantize(quantize(v)) 长度守恒 == dim 且值有限（[Partial] 近似性不保范数）
// 4. 非法码（≥ codebook len）dequantize 映射 0.0 不 panic（BugHunt-10）
// 5. asymmetric_distance：维度匹配时有限非负；维度不匹配 → f32::MAX（B101）
// ============================================================================
#[cfg(test)]
mod quantizer_proptests {
    use super::*;
    use proptest::prelude::*;

    fn vec_strategy(dim: usize) -> impl Strategy<Value = Vec<f32>> {
        proptest::collection::vec(-10.0f32..10.0, dim)
    }

    fn dim_and_vec() -> impl Strategy<Value = (usize, Vec<f32>)> {
        // 2 幂（Hadamard 严格正交）与非 2 幂（近似旋转）都覆盖
        (1usize..=17).prop_flat_map(|dim| (Just(dim), vec_strategy(dim)))
    }

    proptest! {
        /// 属性 1：合法向量量化码恒在 codebook 范围内
        #[test]
        fn prop_tq_codes_within_codebook((dim, v) in dim_and_vec()) {
            let q = TurboQuantizer::new(dim);
            let (codes, norm) = q.quantize(&v);
            prop_assert_eq!(codes.len(), dim);
            for &c in &codes {
                prop_assert!((c as usize) < q.codebook.len(),
                    "code {c} outside codebook len {}", q.codebook.len());
            }
            prop_assert!(norm.is_finite() && norm >= 0.0, "norm {norm}");
        }

        /// 属性 3：往返长度守恒 + 值有限（不保范数——[Partial] 近似性）
        #[test]
        fn prop_tq_roundtrip_shape_and_finiteness((dim, v) in dim_and_vec()) {
            let q = TurboQuantizer::new(dim);
            let (codes, norm) = q.quantize(&v);
            let recon = q.dequantize(&codes, norm);
            prop_assert_eq!(recon.len(), dim);
            for &x in &recon {
                prop_assert!(x.is_finite(), "reconstructed value {x}");
            }
        }

        /// 属性 5：自身码距离有限非负；维度错配 → f32::MAX（B101）
        #[test]
        fn prop_tq_asymmetric_distance_bounded((dim, v) in dim_and_vec()) {
            let q = TurboQuantizer::new(dim);
            let (codes, norm) = q.quantize(&v);
            let d = q.asymmetric_distance(&v, &codes, norm);
            prop_assert!(d.is_finite() && d >= 0.0, "self distance {d}");

            let mismatched = q.asymmetric_distance(&vec![0.0; dim + 1], &codes, norm);
            prop_assert_eq!(mismatched, f32::MAX, "B101 dimension mismatch");
        }
    }

    /// 属性 2：零向量/近零向量 → 全零码 + 0 范数（NaN/Inf 防御分支）
    /// scale 上界取 1e-10/√16=2.5e-11：保证 norm=scale·√dim < 1e-10 阈值
    #[test]
    fn prop_tq_zero_vector_maps_to_zero_code() {
        proptest!(|(dim in 1usize..=16, scale in 0f32..2e-11)| {
            let q = TurboQuantizer::new(dim);
            let (codes, norm) = q.quantize(&vec![scale; dim]);
            proptest::prop_assert!(codes.iter().all(|&c| c == 0));
            proptest::prop_assert_eq!(norm, 0.0);
        });
    }

    /// 属性 4：非法码 dequantize 映射 0.0 不 panic（BugHunt-10 契约）
    #[test]
    fn prop_tq_illegal_code_maps_zero() {
        proptest!(|(dim in 1usize..=8, bad in 8u8..=255)| {
            let q = TurboQuantizer::new(dim);
            let recon = q.dequantize(&vec![bad; dim], 1.0);
            proptest::prop_assert!(recon.iter().all(|x| *x == 0.0));
            // 非法码 → asymmetric_distance f32::MAX（B100）
            proptest::prop_assert_eq!(q.asymmetric_distance(&vec![0.0; dim], &vec![bad; dim], 1.0), f32::MAX);
        });
    }
}
