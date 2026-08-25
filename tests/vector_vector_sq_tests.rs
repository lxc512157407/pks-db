//! storage::vector::sq 标量量化器（Scalar Quantization）覆盖测试
//!
//! 覆盖 `src/storage/vector/sq.rs` 全部 pub API：
//!   - `SqConfig::{new, code_size, compression_ratio}` + `dim` 字段
//!   - `SqCodec::{new, train, encode, encode_batch, decode,
//!      asymmetric_distance, is_trained, max_error}` + `config` 字段
//!
//! 覆盖维度：
//!   1. SqConfig 元信息（dim/code_size/compression_ratio）
//!   2. SqCodec 初始未训练状态（is_trained/max_error 初始值）
//!   3. train 分支（正常/空输入/常量维度/多维度独立/超长截断）
//!   4. encode 错误路径（未训练）+ 正常路径（钳位[0,255]/常量维度127/短向量补0）
//!   5. encode_batch（空/正常/错误传播）
//!   6. decode 错误路径（未训练）+ 正常路径（往返误差/常量维度/短码补0）
//!   7. asymmetric_distance 三度量路径（Cosine/L2/InnerProduct）精确不变量
//!   8. Clone 等价性
//!   9. proptest 不变量（往返误差上界 / 输出恒在 uint8 范围）

use pks_db::error::PksError;
use pks_db::storage::vector::{DistanceMetric, SqCodec, SqConfig, distance};
use proptest::prelude::*;
use proptest::test_runner::TestCaseError;

// =============================================================================
// 辅助：构造已训练 codec 的常见 fixture
// =============================================================================

/// 构造单维度 codec，训练范围 [0.0, 10.0]，scale = 25.5。
fn trained_dim1_range_0_10() -> SqCodec {
    let mut c = SqCodec::new(SqConfig::new(1, DistanceMetric::L2));
    c.train(&[vec![0.0_f32], vec![10.0_f32]]);
    c
}

/// 构造双维度 codec：
///   dim0 = 常量（5.0），scale = 0（常量维度）
///   dim1 = 范围 [1.0, 3.0]，scale = 127.5
fn trained_dim2_mixed_constant_and_range() -> SqCodec {
    let mut c = SqCodec::new(SqConfig::new(2, DistanceMetric::L2));
    c.train(&[vec![5.0_f32, 1.0_f32], vec![5.0_f32, 3.0_f32]]);
    c
}

// =============================================================================
// 一、SqConfig 元信息
// =============================================================================

/// SqConfig::new 应将 dim 写入 pub 字段，三种度量均可构造。
#[test]
fn sqconfig_new_preserves_dim_field() {
    for dim in [1usize, 128, 1024] {
        let cfg = SqConfig::new(dim, DistanceMetric::Cosine);
        assert_eq!(cfg.dim, dim, "dim 字段应保留输入值");
    }
}

/// code_size 应等于 dim（uint8 每维度一字节）。
#[test]
fn sqconfig_code_size_equals_dim() {
    let cfg = SqConfig::new(256, DistanceMetric::L2);
    assert_eq!(cfg.code_size(), 256, "code_size 应等于 dim");
}

/// compression_ratio 应固定为 4.0（float32→int8 = 4 字节→1 字节）。
#[test]
fn sqconfig_compression_ratio_is_four() {
    let cfg = SqConfig::new(64, DistanceMetric::InnerProduct);
    let r = cfg.compression_ratio();
    assert!(
        (r - 4.0).abs() < f64::EPSILON,
        "compression_ratio 应为 4.0, 实际 {}",
        r
    );
}

// =============================================================================
// 二、SqCodec 初始未训练状态
// =============================================================================

/// 新建的 codec 应处于未训练状态（is_trained == false）。
#[test]
fn sqcodec_new_is_untrained() {
    let codec = SqCodec::new(SqConfig::new(4, DistanceMetric::L2));
    assert!(!codec.is_trained(), "新建 codec 应未训练");
}

/// 新建 codec 的 max_error 应全为 0.0（因 scales 初始全 0）。
#[test]
fn sqcodec_new_max_error_all_zero() {
    let codec = SqCodec::new(SqConfig::new(3, DistanceMetric::L2));
    let me = codec.max_error();
    assert_eq!(me.len(), 3, "max_error 长度应等于 dim");
    assert!(
        me.iter().all(|&e| e == 0.0),
        "初始 max_error 应全为 0, 实际 {:?}",
        me
    );
}

// =============================================================================
// 三、train 分支
// =============================================================================

/// 正常训练后 is_trained 应变为 true。
#[test]
fn train_normal_sets_trained_flag() {
    let mut codec = SqCodec::new(SqConfig::new(2, DistanceMetric::L2));
    assert!(!codec.is_trained(), "训练前应为 false");
    codec.train(&[vec![1.0, 2.0], vec![3.0, 4.0]]);
    assert!(codec.is_trained(), "训练后应为 true");
}

/// 空向量训练应早返回，不改变 trained 状态（锁定边界契约）。
/// 源码 train 开头 `if vectors.is_empty() { return; }`，故 new+train([]) 后仍 false。
#[test]
fn train_empty_vectors_keeps_untrained() {
    let mut codec = SqCodec::new(SqConfig::new(2, DistanceMetric::L2));
    codec.train(&[]);
    assert!(
        !codec.is_trained(),
        "空向量训练后应保持未训练状态（train 早返回）"
    );
}

/// 常量维度（max==min）应产生 scale==0，对应 max_error==0。
/// 通过 max_error 间接观测 pub(crate) 的 scales 字段。
#[test]
fn train_constant_dimension_yields_zero_scale() {
    let codec = trained_dim2_mixed_constant_and_range();
    let me = codec.max_error();
    // dim0 常量（5.0）→ scale==0 → max_error==0
    assert_eq!(me[0], 0.0, "常量维度 max_error 应为 0");
    // dim1 范围 [1.0, 3.0] → scale=127.5 → max_error=0.5/127.5 ≈ 0.003922
    assert!(
        (me[1] - 0.5_f32 / 127.5_f32).abs() < 1e-6,
        "范围维度 max_error 应为 0.5/127.5, 实际 {}",
        me[1]
    );
}

/// 多维度应独立追踪各自的 min/max。
/// 通过 encode/decode 行为间接验证：dim0 常量返回 127，dim1 范围正常映射。
#[test]
fn train_multiple_dimensions_track_independent_min_max() {
    let codec = trained_dim2_mixed_constant_and_range();
    // dim0 常量（5.0）→ encode 必为 127（127.5 截断）
    // dim1 范围 [1.0, 3.0]，encode(1.0) → (1-1)*127.5 = 0 → 0
    let code = codec.encode(&[5.0, 1.0]).expect("已训练 encode 不应失败");
    assert_eq!(code, vec![127, 0], "dim0 常量=127, dim1 最小值=0");
}

/// 训练数据维度超过 dim 时，应通过 take(dim) 截断（锁定契约）。
/// 额外维度不应影响 codec 状态（不 panic、不越界）。
#[test]
fn train_truncates_extra_dimensions_via_take() {
    let mut codec = SqCodec::new(SqConfig::new(1, DistanceMetric::L2));
    // 向量含 3 个元素，但 dim=1，应只取第 0 维
    codec.train(&[vec![1.0, 99.0, 99.0], vec![5.0, 99.0, 99.0]]);
    assert!(codec.is_trained());
    // 验证只用了第 0 维 [1.0, 5.0]，scale = 255/4 = 63.75
    let code = codec.encode(&[1.0]).expect("encode 失败");
    assert_eq!(code, vec![0], "min 值应映射到 0");
}

// =============================================================================
// 四、encode 错误路径 + 正常路径
// =============================================================================

/// 未训练时 encode 应返回 ValidationError（L29 修复契约：不 panic）。
#[test]
fn encode_untrained_returns_validation_error() {
    let codec = SqCodec::new(SqConfig::new(2, DistanceMetric::L2));
    let result = codec.encode(&[1.0, 2.0]);
    let err = result.expect_err("未训练 encode 应返回 Err");
    assert!(
        matches!(err, PksError::ValidationError(_)),
        "应为 ValidationError, 实际 {:?}",
        err
    );
}

/// 已训练 encode 应返回长度为 dim 的 Vec<u8>。
#[test]
fn encode_normal_returns_dim_bytes() {
    let codec = trained_dim1_range_0_10();
    let code = codec.encode(&[5.0]).expect("encode 失败");
    assert_eq!(code.len(), 1, "dim=1 应返回 1 字节");
    // (5-0)*25.5 = 127.5 → as u8 = 127
    assert_eq!(code[0], 127, "中点值应映射到 127");
}

/// 常量维度 encode 应返回 127（127.5 clamp 后截断）。
#[test]
fn encode_constant_dimension_emits_midpoint_127() {
    let codec = trained_dim2_mixed_constant_and_range();
    // dim0 常量，无论输入何值都返回 127（scale==0 → 127.5 → 127）
    let code = codec.encode(&[999.0, 2.0]).expect("encode 失败");
    assert_eq!(code[0], 127, "常量维度应映射到 127");
}

/// 低于 min 的值应钳位到 0。
#[test]
fn encode_clamps_below_min_to_zero() {
    let codec = trained_dim1_range_0_10();
    // (-5-0)*25.5 = -127.5 → clamp(0,255) = 0
    let code = codec.encode(&[-5.0]).expect("encode 失败");
    assert_eq!(code[0], 0, "低于 min 的值应钳位到 0");
}

/// 高于 max 的值应钳位到 255。
#[test]
fn encode_clamps_above_max_to_255() {
    let codec = trained_dim1_range_0_10();
    // (15-0)*25.5 = 382.5 → clamp(0,255) = 255
    let code = codec.encode(&[15.0]).expect("encode 失败");
    assert_eq!(code[0], 255, "高于 max 的值应钳位到 255");
}

/// 短向量（len < dim）应补 0 后编码。
#[test]
fn encode_short_vector_pads_missing_dimensions_with_zero() {
    let mut codec = SqCodec::new(SqConfig::new(2, DistanceMetric::L2));
    codec.train(&[vec![0.0, 0.0], vec![10.0, 10.0]]);
    // 只提供 1 个元素，dim1 应按 0.0 编码 → (0-0)*25.5 = 0
    let code = codec.encode(&[5.0]).expect("encode 失败");
    assert_eq!(code.len(), 2, "应返回 dim=2 字节");
    assert_eq!(code[1], 0, "缺失维度应按 0.0 编码 → 0");
}

// =============================================================================
// 五、encode_batch
// =============================================================================

/// 空批次应返回 Ok([])。
#[test]
fn encode_batch_empty_returns_empty_ok() {
    let codec = trained_dim1_range_0_10();
    let result = codec.encode_batch(&[]).expect("空批次不应失败");
    assert!(result.is_empty(), "空批次应返回空 Vec");
}

/// 正常批次应保留数量与每个 code 长度。
#[test]
fn encode_batch_normal_preserves_count_and_lengths() {
    let codec = trained_dim1_range_0_10();
    let inputs = vec![vec![0.0], vec![5.0], vec![10.0]];
    let codes = codec.encode_batch(&inputs).expect("批量编码失败");
    assert_eq!(codes.len(), 3, "批次数量应一致");
    assert!(
        codes.iter().all(|c| c.len() == 1),
        "每个 code 长度应为 dim=1"
    );
}

/// 未训练时批量编码应传播错误（任一 encode 失败 → 整批 Err）。
#[test]
fn encode_batch_propagates_error_when_untrained() {
    let codec = SqCodec::new(SqConfig::new(1, DistanceMetric::L2));
    let result = codec.encode_batch(&[vec![1.0]]);
    assert!(result.is_err(), "未训练批量编码应失败");
    assert!(
        matches!(result.unwrap_err(), PksError::ValidationError(_)),
        "应传播 ValidationError"
    );
}

// =============================================================================
// 六、decode 错误路径 + 正常路径
// =============================================================================

/// 未训练时 decode 应返回 ValidationError（L29 修复契约）。
#[test]
fn decode_untrained_returns_validation_error() {
    let codec = SqCodec::new(SqConfig::new(2, DistanceMetric::L2));
    let result = codec.decode(&[0, 0]);
    let err = result.expect_err("未训练 decode 应返回 Err");
    assert!(
        matches!(err, PksError::ValidationError(_)),
        "应为 ValidationError, 实际 {:?}",
        err
    );
}

/// 正常 decode 应近似反演 encode，误差不超过 1/scale = range/255。
#[test]
fn decode_normal_inverts_encode_within_error_bound() {
    let codec = trained_dim1_range_0_10();
    let original = 5.0_f32;
    let code = codec.encode(&[original]).expect("encode 失败");
    let decoded = codec.decode(&code).expect("decode 失败");
    assert_eq!(decoded.len(), 1);
    // scale=25.5, 误差上界 = 1/25.5 ≈ 0.0392
    let err = (decoded[0] - original).abs();
    assert!(
        err < 1.0_f32 / 25.5_f32 + 1e-6,
        "往返误差应 < 1/scale, 实际 {}",
        err
    );
}

/// 常量维度 decode 应返回 mins[i]（scale==0 分支）。
#[test]
fn decode_constant_dimension_returns_min_value() {
    let codec = trained_dim2_mixed_constant_and_range();
    // dim0 常量 5.0，decode 任意 code 都应返回 5.0
    let decoded = codec.decode(&[200, 0]).expect("decode 失败");
    assert!(
        (decoded[0] - 5.0_f32).abs() < 1e-6,
        "常量维度 decode 应返回 mins[0]=5.0, 实际 {}",
        decoded[0]
    );
}

/// 短码（len < dim）应补 0 后解码。
#[test]
fn decode_short_code_pads_missing_dimensions() {
    let mut codec = SqCodec::new(SqConfig::new(2, DistanceMetric::L2));
    codec.train(&[vec![0.0, 0.0], vec![10.0, 10.0]]);
    // 只提供 1 字节，dim1 应按 code=0 解码 → 0/25.5+0 = 0.0
    let decoded = codec.decode(&[0]).expect("decode 失败");
    assert_eq!(decoded.len(), 2);
    assert!(
        (decoded[1] - 0.0_f32).abs() < 1e-6,
        "缺失维度应按 code=0 解码 → mins[1]=0.0, 实际 {}",
        decoded[1]
    );
}

// =============================================================================
// 七、asymmetric_distance（三度量精确不变量）
// =============================================================================

/// 未训练时 asymmetric_distance 应返回错误（通过 decode? 传播）。
#[test]
fn asymmetric_distance_untrained_returns_error() {
    let codec = SqCodec::new(SqConfig::new(2, DistanceMetric::L2));
    let result = codec.asymmetric_distance(&[1.0, 0.0], &[0, 0]);
    assert!(result.is_err(), "未训练应返回错误");
}

/// asymmetric_distance(query, code) 应精确等于
/// distance(query, &decode(code), Cosine)（Cosine 度量路径）。
#[test]
fn asymmetric_distance_cosine_equals_distance_on_decoded() {
    let mut codec = SqCodec::new(SqConfig::new(2, DistanceMetric::Cosine));
    codec.train(&[vec![1.0, 0.0], vec![0.0, 1.0]]);
    let query = vec![0.7, 0.3];
    let code = codec.encode(&[0.4, 0.6]).expect("encode 失败");
    let decoded = codec.decode(&code).expect("decode 失败");

    let actual = codec
        .asymmetric_distance(&query, &code)
        .expect("asymmetric_distance 失败");
    let expected = distance(&query, &decoded, DistanceMetric::Cosine);
    assert!(
        (actual - expected).abs() < 1e-5,
        "Cosine: asymmetric_distance {} 应等于 distance {} ",
        actual,
        expected
    );
}

/// L2 度量路径的精确不变量验证。
#[test]
fn asymmetric_distance_l2_equals_distance_on_decoded() {
    let mut codec = SqCodec::new(SqConfig::new(2, DistanceMetric::L2));
    codec.train(&[vec![0.0, 0.0], vec![10.0, 10.0]]);
    let query = vec![3.0, 4.0];
    let code = codec.encode(&[6.0, 8.0]).expect("encode 失败");
    let decoded = codec.decode(&code).expect("decode 失败");

    let actual = codec
        .asymmetric_distance(&query, &code)
        .expect("asymmetric_distance 失败");
    let expected = distance(&query, &decoded, DistanceMetric::L2);
    assert!(
        (actual - expected).abs() < 1e-5,
        "L2: asymmetric_distance {} 应等于 distance {}",
        actual,
        expected
    );
}

/// InnerProduct 度量路径的精确不变量验证。
#[test]
fn asymmetric_distance_inner_product_equals_distance_on_decoded() {
    let mut codec = SqCodec::new(SqConfig::new(2, DistanceMetric::InnerProduct));
    codec.train(&[vec![1.0, 1.0], vec![2.0, 2.0]]);
    let query = vec![1.5, 0.5];
    let code = codec.encode(&[1.0, 2.0]).expect("encode 失败");
    let decoded = codec.decode(&code).expect("decode 失败");

    let actual = codec
        .asymmetric_distance(&query, &code)
        .expect("asymmetric_distance 失败");
    let expected = distance(&query, &decoded, DistanceMetric::InnerProduct);
    assert!(
        (actual - expected).abs() < 1e-4,
        "InnerProduct: asymmetric_distance {} 应等于 distance {}",
        actual,
        expected
    );
}

// =============================================================================
// 八、状态转移与 Clone 等价性
// =============================================================================

/// is_trained 应在 train 前为 false、train 后为 true。
#[test]
fn is_trained_transitions_false_to_true_after_train() {
    let mut codec = SqCodec::new(SqConfig::new(1, DistanceMetric::L2));
    assert!(!codec.is_trained());
    codec.train(&[vec![0.0], vec![1.0]]);
    assert!(codec.is_trained());
}

/// max_error：范围维度非零，常量维度为零。
#[test]
fn max_error_nonzero_for_range_zero_for_constant() {
    let codec = trained_dim2_mixed_constant_and_range();
    let me = codec.max_error();
    assert_eq!(me[0], 0.0, "常量维度 max_error 应为 0");
    assert!(me[1] > 0.0, "范围维度 max_error 应 > 0");
}

/// Clone 后的 codec 应与原 codec 编解码行为完全一致。
#[test]
fn clone_preserves_encoding_and_decoding_behavior() {
    let codec = trained_dim2_mixed_constant_and_range();
    let cloned = codec.clone();

    let input = vec![5.0, 2.0];
    let code_orig = codec.encode(&input).expect("原 codec encode 失败");
    let code_clone = cloned.encode(&input).expect("clone encode 失败");
    assert_eq!(code_orig, code_clone, "Clone 后 encode 结果应一致");

    let dec_orig = codec.decode(&code_orig).expect("原 codec decode 失败");
    let dec_clone = cloned.decode(&code_orig).expect("clone decode 失败");
    assert_eq!(dec_orig, dec_clone, "Clone 后 decode 结果应一致");
}

// =============================================================================
// 九、proptest 不变量
// =============================================================================

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// encode→decode 往返误差应严格小于 1/scale（截断误差上界）。
    #[test]
    fn proptest_encode_decode_roundtrip_error_bounded(x in -100f32..100f32) {
        let mut codec = SqCodec::new(SqConfig::new(1, DistanceMetric::L2));
        // 训练范围 [-100, 100]，scale = 255/200 = 1.275
        codec.train(&[vec![-100.0_f32], vec![100.0_f32]]);

        let original = vec![x];
        let code = codec
            .encode(&original)
            .map_err(|e| TestCaseError::fail(format!("encode 不应失败: {:?}", e)))?;
        let decoded = codec
            .decode(&code)
            .map_err(|e| TestCaseError::fail(format!("decode 不应失败: {:?}", e)))?;
        prop_assert_eq!(decoded.len(), 1);

        // 截断误差上界 = 1/scale = 200/255 ≈ 0.7843
        let err = (decoded[0] - x).abs();
        let bound = 200.0_f32 / 255.0_f32 + 1e-5;
        prop_assert!(
            err < bound,
            "往返误差 {} 应 < 1/scale ≈ {}, x={}",
            err, bound, x
        );
    }

    /// encode 输出应恒在 [0, 255] uint8 范围内（钳位契约）。
    #[test]
    fn proptest_encode_output_within_uint8_range(
        x in -1000f32..1000f32
    ) {
        let mut codec = SqCodec::new(SqConfig::new(1, DistanceMetric::L2));
        codec.train(&[vec![0.0_f32], vec![10.0_f32]]);

        let code = codec
            .encode(&[x])
            .map_err(|e| TestCaseError::fail(format!("encode 不应失败: {:?}", e)))?;
        prop_assert_eq!(code.len(), 1);
        // code 为 Vec<u8>，元素类型本身保证在 [0,255] 范围内，
        // 此处无需重复断言上限（否则触发 unused_comparisons，铁律 17 禁止无意义断言）。
    }
}
