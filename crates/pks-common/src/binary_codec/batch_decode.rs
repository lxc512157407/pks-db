//! 批量解码公共接口
//!
//! 提供 i64/f64 的批量解码函数，在支持 AVX2 的平台上自动使用 SIMD 加速，
//! 否则回退到标量实现。

use super::simd;

/// 批量解码 i64 数组
///
/// 将 XOR 编码的字节序列解码为 i64 向量。
/// 编码方案：`encoded = value ^ 0x8000000000000000`，
/// 使得负数的编码值在字节序上仍然保持正确排序。
pub fn decode_batch_i64(bytes: &[u8], results: &mut Vec<i64>) {
    results.clear();
    results.reserve(bytes.len() / 8);

    #[cfg(target_arch = "x86_64")]
    {
        if !crate::arch::force_scalar() && is_x86_feature_detected!("avx2") {
            // SAFETY: 已通过 is_x86_feature_detected!("avx2") 确认运行时有 AVX2 支持；
            // 被调 simd 函数仅按整 8 字节块读取，不会越界。
            unsafe {
                simd::decode_batch_i64_simd(bytes, results);
                return;
            }
        }
    }

    // 标量回退实现（chunks_exact(8) 保证块恒为 8 字节；try_into 失败时按 0 兜底，不 panic）
    for chunk in bytes.chunks_exact(8) {
        let encoded = u64::from_le_bytes(chunk.try_into().unwrap_or([0u8; 8]));
        results.push((encoded ^ 0x8000000000000000) as i64);
    }
}

/// 批量解码 f64 数组
///
/// 将符号翻转编码的字节序列解码为 f64 向量。
/// 编码方案：翻转最高位以保持浮点数的排序语义。
pub fn decode_batch_f64(bytes: &[u8], results: &mut Vec<f64>) {
    results.clear();
    results.reserve(bytes.len() / 8);

    #[cfg(target_arch = "x86_64")]
    {
        if !crate::arch::force_scalar() && is_x86_feature_detected!("avx2") {
            // SAFETY: 已通过 is_x86_feature_detected!("avx2") 确认运行时有 AVX2 支持；
            // 被调 simd 函数仅按整 8 字节块读取，不会越界。
            unsafe {
                simd::decode_batch_f64_simd(bytes, results);
                return;
            }
        }
    }

    // 标量回退实现（chunks_exact(8) 保证块恒为 8 字节；try_into 失败时按 0 兜底，不 panic）
    for chunk in bytes.chunks_exact(8) {
        let signed_bits = u64::from_le_bytes(chunk.try_into().unwrap_or([0u8; 8]));
        // 逆编码：MSB=1 则只翻转符号位（原正数），MSB=0 则翻转所有位（原负数）
        let bits = signed_bits ^ (((signed_bits >> 63).wrapping_sub(1)) | 0x8000000000000000);
        results.push(f64::from_bits(bits));
    }
}

#[cfg(test)]
mod batch_decode_tests {
    use super::*;

    #[test]
    fn decode_batch_i64_roundtrip() {
        let vals = vec![i64::MIN, -100, 0, 42, i64::MAX];
        // 手动编码
        let mut bytes = Vec::new();
        for v in &vals {
            let enc = (*v as u64) ^ 0x8000000000000000;
            bytes.extend_from_slice(&enc.to_le_bytes());
        }
        let mut out = Vec::new();
        decode_batch_i64(&bytes, &mut out);
        assert_eq!(out, vals, "i64 批量往返");
    }

    #[test]
    fn decode_batch_f64_roundtrip() {
        let vals = vec![f64::MIN, -1.5, -0.0, 0.0, 1.5, f64::MAX, f64::NAN];
        // 手动编码：翻转最高位
        let mut bytes = Vec::new();
        for v in &vals {
            let bits = v.to_bits();
            let signed_bits = bits ^ (((bits >> 63) * 0xFFFFFFFFFFFFFFFF) | (1u64 << 63));
            bytes.extend_from_slice(&signed_bits.to_le_bytes());
        }
        let mut out = Vec::new();
        decode_batch_f64(&bytes, &mut out);
        // NaN 比较恒 false，用 bits 验证
        for (a, b) in vals.iter().zip(out.iter()) {
            if a.is_nan() {
                assert!(b.is_nan(), "NaN 往返");
            } else {
                assert_eq!(a, b, "f64 往返: {a} vs {b}");
            }
        }
    }

    #[test]
    fn decode_batch_handles_odd_length() {
        // 奇数长度：截断多余字节
        let vals = vec![1i64, 2, 3];
        let mut bytes = Vec::new();
        for v in &vals {
            let enc = (*v as u64) ^ 0x8000000000000000;
            bytes.extend_from_slice(&enc.to_le_bytes());
        }
        bytes.push(99); // 多余字节
        let mut out = Vec::new();
        decode_batch_i64(&bytes, &mut out);
        assert_eq!(out, vals, "多余字节截断");
    }

    #[test]
    fn decode_batch_empty_input() {
        let mut out_i64 = Vec::new();
        decode_batch_i64(&[], &mut out_i64);
        assert!(out_i64.is_empty());

        let mut out_f64 = Vec::new();
        decode_batch_f64(&[], &mut out_f64);
        assert!(out_f64.is_empty());
    }
}
