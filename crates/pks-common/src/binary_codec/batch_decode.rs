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
        if is_x86_feature_detected!("avx2") {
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
        if is_x86_feature_detected!("avx2") {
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
