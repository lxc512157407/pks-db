//! SIMD 加速的批量解码
//!
//! 使用 AVX2 指令集加速 i64/f64 的批量解码。
//! 在不支持 AVX2 的平台上，回退到标量实现（由 batch_decode 模块提供）。
//!
//! # unsafe 使用说明
//! 本模块中的 `unsafe fn` 由 `#[target_feature(enable = "avx2")]` 属性引起，
//! Rust 编译器要求此类函数必须标记为 `unsafe`。所有函数均由
//! `batch_decode` 模块中的 safe wrapper 通过 `is_x86_feature_detected!("avx2")`
//! 运行时检测后调用，确保安全性。

/// 使用 AVX2 指令批量解码 i64
///
/// 将 XOR 编码的字节序列批量转换为 i64 值，
/// 每次处理 4 个元素（256 位寄存器宽度）。
///
/// # 安全性
/// 调用方必须确保 CPU 支持 AVX2 指令集（通过 `is_x86_feature_detected!` 检测）。
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
pub(crate) unsafe fn decode_batch_i64_simd(bytes: &[u8], results: &mut Vec<i64>) {
    unsafe {
        use std::arch::x86_64::*;

        let n = bytes.len() / 8;
        let mut i = 0;

        while i + 8 <= n {
            let chunk = _mm256_loadu_si256(bytes.as_ptr().add(i * 8) as *const __m256i);
            let mask = _mm256_set1_epi64x(0x8000000000000000u64 as i64);
            let decoded = _mm256_xor_si256(chunk, mask);

            let mut buf: [i64; 4] = [0; 4];
            _mm256_storeu_si256(buf.as_mut_ptr() as *mut __m256i, decoded);
            results.extend_from_slice(&buf);

            i += 4;
        }

        // 处理剩余不足 4 个的元素
        while i < n {
            let start = i * 8;
            // chunks_exact 校验后恒有足够字节，安全切片
            let chunk = bytes.get(start..start + 8).unwrap_or(&[0u8; 8]);
            let mut buf = [0u8; 8];
            buf.copy_from_slice(chunk);
            let encoded = u64::from_le_bytes(buf);
            results.push((encoded ^ 0x8000000000000000) as i64);
            i += 1;
        }
    }
}

/// 使用 AVX2 指令批量解码 f64
///
/// 将符号翻转编码的字节序列批量转换为 f64 值，
/// 利用 XOR 操作恢复 IEEE 754 浮点数的正确位模式。
///
/// # 安全性
/// 调用方必须确保 CPU 支持 AVX2 指令集（通过 `is_x86_feature_detected!` 检测）。
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
pub(crate) unsafe fn decode_batch_f64_simd(bytes: &[u8], results: &mut Vec<f64>) {
    unsafe {
        use std::arch::x86_64::*;

        let n = bytes.len() / 8;
        let mut i = 0;

        while i + 4 <= n {
            let chunk = _mm256_loadu_si256(bytes.as_ptr().add(i * 8) as *const __m256i);

            // 逆编码掩码：MSB=1 的 lane 仅翻转符号位（原正数），
            // MSB=0 的 lane 翻转所有位（原负数）
            // mask = !sign | 0x8000000000000000，其中 sign = arith_shift(chunk, 63)
            let all_ones = _mm256_set1_epi64x(!0u64 as i64);
            let sign = _mm256_srai_epi64(chunk, 63);
            let not_sign = _mm256_xor_si256(sign, all_ones);
            let sign_bit = _mm256_set1_epi64x(0x8000000000000000u64 as i64);
            let mask = _mm256_or_si256(not_sign, sign_bit);
            let decoded = _mm256_xor_si256(chunk, mask);

            let bits = _mm256_castsi256_pd(decoded);

            let low = _mm256_extractf128_pd(bits, 0);
            let high = _mm256_extractf128_pd(bits, 1);

            let mut buf_low: [f64; 2] = [0.0; 2];
            let mut buf_high: [f64; 2] = [0.0; 2];

            _mm_storeu_pd(buf_low.as_mut_ptr(), low);
            _mm_storeu_pd(buf_high.as_mut_ptr(), high);

            results.push(buf_low[0]);
            results.push(buf_low[1]);
            results.push(buf_high[0]);
            results.push(buf_high[1]);

            i += 4;
        }

        // 处理剩余不足 4 个的元素
        while i < n {
            let start = i * 8;
            // chunks_exact 校验后恒有足够字节，安全切片
            let chunk = bytes.get(start..start + 8).unwrap_or(&[0u8; 8]);
            let mut buf = [0u8; 8];
            buf.copy_from_slice(chunk);
            let signed_bits = u64::from_le_bytes(buf);
            // 逆编码：MSB=1 则只翻转符号位（原正数），MSB=0 则翻转所有位（原负数）
            let bits = signed_bits ^ (((signed_bits >> 63).wrapping_sub(1)) | 0x8000000000000000);
            results.push(f64::from_bits(bits));
            i += 1;
        }
    }
}
