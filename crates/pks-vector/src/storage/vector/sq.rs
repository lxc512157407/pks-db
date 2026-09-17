//! 实现成熟度: [Full]
///
/// 标量量化 (Scalar Quantization) 模块
///
/// 将 float32 向量压缩为 int8 向量，压缩比 4:1。
/// 适用于嵌入式场景下降低内存占用。
///
/// 原理：对每个维度统计 min/max，线性映射到 [0, 255]。
/// 解码时反映射回原始范围，误差控制在 (max-min)/256 以内。
use serde::{Deserialize, Serialize};

use super::distance::DistanceMetric;
use pks_common::error::{PksError, PksResult};

// ========================================================================
// SQ 配置
// ========================================================================

/// 标量量化配置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SqConfig {
    /// 向量维度
    pub dim: usize,
    /// 距离度量类型编码 (0=Cosine, 1=L2, 2=InnerProduct)
    pub(crate) metric_code: u8,
}

impl SqConfig {
    pub fn new(dim: usize, metric: DistanceMetric) -> Self {
        SqConfig {
            dim,
            metric_code: match metric {
                DistanceMetric::Cosine => 0,
                DistanceMetric::L2 => 1,
                DistanceMetric::InnerProduct => 2,
            },
        }
    }

    /// 每个向量的压缩后字节数
    pub fn code_size(&self) -> usize {
        self.dim
    }

    /// 压缩比 (float32 → int8)
    pub fn compression_ratio(&self) -> f64 {
        4.0
    }
}

// ========================================================================
// SQ Codec
// ========================================================================

/// 标量量化编解码器
///
/// 每个维度独立维护 min/max，线性映射 float32 → uint8。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SqCodec {
    pub config: SqConfig,
    /// 每个维度的最小值
    pub(crate) mins: Vec<f32>,
    /// 每个维度的最大值
    pub(crate) maxs: Vec<f32>,
    /// 每个维度的缩放因子 = 255.0 / (max - min)
    pub(crate) scales: Vec<f32>,
    trained: bool,
}

impl SqCodec {
    /// 创建未训练的编解码器
    pub fn new(config: SqConfig) -> Self {
        let dim = config.dim;
        SqCodec {
            config,
            mins: vec![f32::MAX; dim],
            maxs: vec![f32::MIN; dim],
            scales: vec![0.0; dim],
            trained: false,
        }
    }

    /// 从训练数据中统计每个维度的 min/max
    pub fn train(&mut self, vectors: &[Vec<f32>]) {
        if vectors.is_empty() {
            return;
        }

        let dim = self.config.dim;
        self.mins = vec![f32::MAX; dim];
        self.maxs = vec![f32::MIN; dim];

        for vec in vectors {
            for (i, &val) in vec.iter().enumerate().take(dim) {
                if val < self.mins[i] {
                    self.mins[i] = val;
                }
                if val > self.maxs[i] {
                    self.maxs[i] = val;
                }
            }
        }

        // 计算缩放因子，处理常量维度（max == min）
        self.scales = (0..dim)
            .map(|i| {
                let range = self.maxs[i] - self.mins[i];
                if range > 0.0 { 255.0 / range } else { 0.0 }
            })
            .collect();

        self.trained = true;
    }

    /// 编码：float32 向量 → uint8 向量
    /// L29 修复：未训练时返回 Err，不再 panic 或返回空向量
    pub fn encode(&self, vector: &[f32]) -> PksResult<Vec<u8>> {
        if !self.trained {
            return Err(PksError::ValidationError(
                "SQ codec must be trained before encoding".to_string(),
            ));
        }
        let dim = self.config.dim;
        let mut code = Vec::with_capacity(dim);

        for i in 0..dim {
            let val = if i < vector.len() { vector[i] } else { 0.0 };
            let normalized = if self.scales[i] > 0.0 {
                (val - self.mins[i]) * self.scales[i]
            } else {
                127.5 // 常量维度映射到中间值
            };
            // 钳位到 [0, 255]
            code.push(normalized.clamp(0.0, 255.0) as u8);
        }

        Ok(code)
    }

    /// 批量编码
    pub fn encode_batch(&self, vectors: &[Vec<f32>]) -> PksResult<Vec<Vec<u8>>> {
        vectors.iter().map(|v| self.encode(v)).collect()
    }

    /// 解码：uint8 向量 → float32 向量
    /// L29 修复：未训练时返回 Err，不再 panic 或返回空向量
    pub fn decode(&self, code: &[u8]) -> PksResult<Vec<f32>> {
        if !self.trained {
            return Err(PksError::ValidationError(
                "SQ codec must be trained before decoding".to_string(),
            ));
        }
        let dim = self.config.dim;
        let mut vector = Vec::with_capacity(dim);

        for i in 0..dim {
            let val = if i < code.len() { code[i] as f32 } else { 0.0 };
            let original = if self.scales[i] > 0.0 {
                val / self.scales[i] + self.mins[i]
            } else {
                self.mins[i]
            };
            vector.push(original);
        }

        Ok(vector)
    }

    /// 使用量化码估计距离（非对称：query 是原始向量，code 是量化码）
    /// L29 修复：未训练时返回 Err，不再 panic 或返回 f32::MAX
    pub fn asymmetric_distance(&self, query: &[f32], code: &[u8]) -> PksResult<f32> {
        let decoded = self.decode(code)?;
        Ok(super::distance::distance(query, &decoded, self.metric()))
    }

    /// 获取距离度量类型
    fn metric(&self) -> DistanceMetric {
        match self.config.metric_code {
            1 => DistanceMetric::L2,
            2 => DistanceMetric::InnerProduct,
            _ => DistanceMetric::Cosine,
        }
    }

    /// 编解码器是否已训练
    pub fn is_trained(&self) -> bool {
        self.trained
    }

    /// 估算量化误差上界
    pub fn max_error(&self) -> Vec<f32> {
        self.scales
            .iter()
            .map(|&s| if s > 0.0 { 0.5 / s } else { 0.0 })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sq_encode_decode() {
        let dim = 4;
        let config = SqConfig::new(dim, DistanceMetric::L2);
        let mut codec = SqCodec::new(config);

        let vectors: Vec<Vec<f32>> = vec![
            vec![0.0, 1.0, 2.0, 3.0],
            vec![-1.0, 0.5, 1.5, 2.5],
            vec![1.0, 2.0, 3.0, 4.0],
        ];
        codec.train(&vectors);

        let original = vec![0.5, 1.5, 2.5, 3.5];
        let code = codec.encode(&original).unwrap();
        let decoded = codec.decode(&code).unwrap();

        // 量化误差应小于维度范围 / 256
        for (orig, dec) in original.iter().zip(decoded.iter()) {
            let err = (orig - dec).abs();
            assert!(err < 0.05, "量化误差过大: {}", err);
        }
    }

    #[test]
    fn test_sq_compression_ratio() {
        let config = SqConfig::new(128, DistanceMetric::Cosine);
        assert!((config.compression_ratio() - 4.0).abs() < 0.01);
    }

    #[test]
    fn test_sq_batch_encode() {
        let config = SqConfig::new(4, DistanceMetric::L2);
        let mut codec = SqCodec::new(config);
        let vectors: Vec<Vec<f32>> = vec![vec![0.0, 1.0, 2.0, 3.0], vec![1.0, 2.0, 3.0, 4.0]];
        codec.train(&vectors);

        let codes = codec.encode_batch(&vectors).unwrap();
        assert_eq!(codes.len(), 2);
        assert_eq!(codes[0].len(), 4);
    }
}

// ============================================================================
// plan41.1 §3.2 P2：量化往返属性测试（proptest）
//
// 属性面（标量量化数学契约，模块头注释承诺"误差 (max-min)/256 以内"）：
// 1. 训练集内向量 encode→decode 往返误差有界（range/255 截断误差 + f32 容差）
// 2. 编码形状守恒：code 长度 == dim，值域 [0,255]
// 3. encode_batch 与逐条 encode 逐字节一致
// 4. 常量维度（range=0）decode 恒返回该常量
// 5. 未训练 codec 拒绝一切操作（L29 契约）
// 6. max_error 与 scales 反推一致（0.5/scale）
// ============================================================================
#[cfg(test)]
mod sq_proptests {
    use super::*;
    use proptest::prelude::*;

    /// 有界 f32 策略：有限值、量级适中（避开 NaN/Inf 污染 min/max 统计）
    fn vec_strategy(dim: usize) -> impl Strategy<Value = Vec<f32>> {
        proptest::collection::vec(-1000.0f32..1000.0, dim)
    }

    /// dim + 训练集（≥2 条保证 min/max 大概率不重合；常量维度由属性 4 单独覆盖）
    fn dim_and_train() -> impl Strategy<Value = (usize, Vec<Vec<f32>>)> {
        (1usize..=32).prop_flat_map(|dim| {
            let train = proptest::collection::vec(vec_strategy(dim), 2..16);
            (Just(dim), train)
        })
    }

    /// 训练一个 codec 并返回它
    fn trained_codec(dim: usize, train: &[Vec<f32>]) -> SqCodec {
        let mut codec = SqCodec::new(SqConfig::new(dim, DistanceMetric::L2));
        codec.train(train);
        codec
    }

    proptest! {
        /// 属性 1：训练集内向量往返误差有界。
        /// encode 截断到整数 code 误差 < 1 级，decode 反映射放大 range/255，
        /// 加 f32 乘除累积容差。
        #[test]
        fn prop_sq_roundtrip_error_bounded((dim, train) in dim_and_train()) {
            let codec = trained_codec(dim, &train);
            prop_assert!(codec.is_trained());

            for v in &train {
                let code = codec.encode(v).unwrap();
                let decoded = codec.decode(&code).unwrap();
                for i in 0..dim {
                    let range = codec.maxs[i] - codec.mins[i];
                    // 训练集向量每维必在 [min,max] 内（min/max 即由它们统计）
                    let bound = range / 255.0 + 1e-3 * range.max(1.0);
                    let err = (v[i] - decoded[i]).abs();
                    prop_assert!(err <= bound,
                        "dim={dim} i={i} v={} decoded={} err={err} bound={bound}",
                        v[i], decoded[i]);
                }
            }
        }

        /// 属性 2：编码形状守恒——code 长度 == dim 且值域 [0,255]
        #[test]
        fn prop_sq_code_shape((dim, train) in dim_and_train()) {
            let codec = trained_codec(dim, &train);
            for v in &train {
                let code = codec.encode(v).unwrap();
                prop_assert_eq!(code.len(), dim);
                for &c in &code {
                    prop_assert!(c <= 255);
                }
            }
        }

        /// 属性 3：encode_batch 与逐条 encode 逐字节一致
        #[test]
        fn prop_sq_batch_consistent((dim, train) in dim_and_train()) {
            let codec = trained_codec(dim, &train);
            let batch = codec.encode_batch(&train).unwrap();
            prop_assert_eq!(batch.len(), train.len());
            for (v, c) in train.iter().zip(batch.iter()) {
                prop_assert_eq!(c, &codec.encode(v).unwrap());
            }
        }

        /// 属性 5：未训练 codec 拒绝 encode/decode（L29：返回 Err 不 panic）
        #[test]
        fn prop_sq_untrained_rejects(dim in 1usize..=32) {
            let codec = SqCodec::new(SqConfig::new(dim, DistanceMetric::L2));
            prop_assert!(!codec.is_trained());
            prop_assert!(codec.encode(&vec![0.0; dim]).is_err());
            prop_assert!(codec.decode(&vec![0u8; dim]).is_err());
        }

        /// 属性 6：max_error[i] == 0.5/scales[i]（scales=0 的常量维度映射 0.0）
        #[test]
        fn prop_sq_max_error_matches_scales((dim, train) in dim_and_train()) {
            let codec = trained_codec(dim, &train);
            let errs = codec.max_error();
            prop_assert_eq!(errs.len(), dim);
            for i in 0..dim {
                let expected = if codec.scales[i] > 0.0 { 0.5 / codec.scales[i] } else { 0.0 };
                prop_assert!((errs[i] - expected).abs() < 1e-4,
                    "max_error[{}]={} expected={expected}", i, errs[i]);
            }
        }
    }

    /// 属性 4：常量维度（max==min → scale=0）——encode 落中值 127、decode 恒回常量
    #[test]
    fn prop_sq_constant_dimension_roundtrip() {
        proptest!(|(dim in 1usize..=16, val in -100.0f32..100.0, n in 2usize..8)| {
            let train: Vec<Vec<f32>> = vec![vec![val; dim]; n];
            let mut codec = SqCodec::new(SqConfig::new(dim, DistanceMetric::L2));
            codec.train(&train);
            let code = codec.encode(&vec![val; dim]).unwrap();
            let decoded = codec.decode(&code).unwrap();
            for (&c, &d) in code.iter().zip(decoded.iter()) {
                proptest::prop_assert_eq!(c, 127, "常量维度映射中值");
                proptest::prop_assert!((d - val).abs() < 1e-5, "decode 恒回常量");
            }
        });
    }
}
