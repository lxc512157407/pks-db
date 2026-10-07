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
    // SAFETY: 见函数级 `# 安全性`：调用方已确认运行时有 AVX2 支持；主循环
    // `while i + 8 <= n`（n = bytes.len()/8）保证 `_mm256_loadu_si256` 读取的
    // i*8..i*8+32 字节恒在 `bytes` 范围内，storeu 仅写本地 `buf`。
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
    // SAFETY: 见函数级 `# 安全性`：调用方已确认运行时有 AVX2 支持；主循环
    // `while i + 4 <= n`（n = bytes.len()/8）保证 `_mm256_loadu_si256` 读取的
    // i*8..i*8+32 字节恒在 `bytes` 范围内，storeu 仅写本地 `buf`。
    unsafe {
        use std::arch::x86_64::*;

        let n = bytes.len() / 8;
        let mut i = 0;

        while i + 4 <= n {
            let chunk = _mm256_loadu_si256(bytes.as_ptr().add(i * 8) as *const __m256i);

            // 逆编码掩码：MSB=1 的 lane 仅翻转符号位（原正数），
            // MSB=0 的 lane 翻转所有位（原负数）
            // mask = !sign | 0x8000000000000000，其中 sign = chunk < 0 的全 1 掩码。
            // sign 掩码用 VPCMPGTQ（0 > chunk）构造——纯 AVX2 指令；
            // 不可用 _mm256_srai_epi64：那是 AVX-512VL intrinsic（VPSRAQ），
            // AVX2 检测通过但无 AVX-512 的 CPU 上执行即 SIGILL（CI runner 实锤）。
            // 语义等价：srai(chunk,63) 负数→全 1 / 非负→全 0 == cmpgt(0,chunk)。
            let all_ones = _mm256_set1_epi64x(!0u64 as i64);
            let sign = _mm256_cmpgt_epi64(_mm256_setzero_si256(), chunk);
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

#[cfg(all(test, target_arch = "x86_64"))]
mod tests {
    use super::*;

    /// AVX2 不可用时跳过（测试机护栏，与 safe wrapper 的运行时检测同口径）
    fn avx2_available() -> bool {
        is_x86_feature_detected!("avx2")
    }

    /// 镜像 encode_i64_ordered（encoding.rs）：XOR 符号位做有序编码
    fn encode_i64(v: i64) -> [u8; 8] {
        ((v as u64) ^ 0x8000000000000000u64).to_le_bytes()
    }

    /// 镜像 batch_decode.rs:86 的 f64 有序编码逆运算
    fn encode_f64(v: f64) -> [u8; 8] {
        let bits = v.to_bits();
        let signed_bits = bits ^ (((bits >> 63) * 0xFFFF_FFFF_FFFF_FFFF) | (1u64 << 63));
        signed_bits.to_le_bytes()
    }

    // ── i64 SIMD 解码 ───────────────────────────────────────────

    #[test]
    fn simd_i64_decodes_full_vector_lanes() {
        if !avx2_available() {
            return;
        }
        // 8 个元素：向量 lane 与尾部标量混合覆盖（循环条件按 8 元素窗口对齐）
        let values: Vec<i64> = vec![0, 1, -1, i64::MIN, i64::MAX, 42, -42, 1 << 40];
        let mut bytes = Vec::new();
        for v in &values {
            bytes.extend_from_slice(&encode_i64(*v));
        }

        let mut results = Vec::new();
        unsafe { decode_batch_i64_simd(&bytes, &mut results) };
        assert_eq!(results.len(), values.len(), "8 元素输入必须产出 8 个解码值");
        assert_eq!(results, values, "XOR 有序编码往返必须精确恢复（含 i64::MIN/MAX）");
    }

    #[test]
    fn simd_i64_tail_scalar_path_matches_vector_path() {
        if !avx2_available() {
            return;
        }
        // 6 个元素：4 个走向量 lane，2 个走尾部标量循环
        let values: Vec<i64> = vec![5, -6, 1 << 62, -(1 << 62), 7, -8];
        let mut bytes = Vec::new();
        for v in &values {
            bytes.extend_from_slice(&encode_i64(*v));
        }

        let mut results = Vec::new();
        unsafe { decode_batch_i64_simd(&bytes, &mut results) };
        assert_eq!(results, values, "尾部标量路径与向量路径结果必须一致");
    }

    #[test]
    fn simd_i64_rejects_trailing_partial_element() {
        if !avx2_available() {
            return;
        }
        // 8 字节 = 1 个完整元素 + 3 字节残尾：残尾必须被丢弃（n = bytes.len()/8）
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&encode_i64(99));
        bytes.extend_from_slice(&[0xAA, 0xBB, 0xCC]);

        let mut results = Vec::new();
        unsafe { decode_batch_i64_simd(&bytes, &mut results) };
        assert_eq!(results, vec![99], "残尾 3 字节不得产出垃圾值");
    }

    #[test]
    fn simd_i64_empty_input_yields_empty() {
        if !avx2_available() {
            return;
        }
        let mut results = Vec::new();
        unsafe { decode_batch_i64_simd(&[], &mut results) };
        assert!(results.is_empty());
    }

    // ── f64 SIMD 解码 ───────────────────────────────────────────

    #[test]
    fn simd_f64_decodes_full_vector_lanes() {
        if !avx2_available() {
            return;
        }
        // 4 个元素 = 1 个 256 位寄存器；正负混合覆盖两个掩码分支
        let values: Vec<f64> = vec![1.5, -2.5, 0.0, -0.5];
        let mut bytes = Vec::new();
        for v in &values {
            bytes.extend_from_slice(&encode_f64(*v));
        }

        let mut results = Vec::new();
        unsafe { decode_batch_f64_simd(&bytes, &mut results) };
        assert_eq!(results.len(), 4);
        for (got, want) in results.iter().zip(values.iter()) {
            assert_eq!(got.to_bits(), want.to_bits(), "f64 往返必须位精确（±0 语义保留）");
        }
    }

    #[test]
    fn simd_f64_extremes_roundtrip_bit_exact() {
        if !avx2_available() {
            return;
        }
        let values: Vec<f64> = vec![f64::MAX, f64::MIN, f64::INFINITY, f64::NEG_INFINITY];
        let mut bytes = Vec::new();
        for v in &values {
            bytes.extend_from_slice(&encode_f64(*v));
        }

        let mut results = Vec::new();
        unsafe { decode_batch_f64_simd(&bytes, &mut results) };
        for (got, want) in results.iter().zip(values.iter()) {
            assert_eq!(got.to_bits(), want.to_bits(), "极值/无穷必须位精确往返");
        }
    }

    #[test]
    fn simd_f64_tail_scalar_path_matches_vector_path() {
        if !avx2_available() {
            return;
        }
        // 6 个元素：4 走向量 + 2 走尾部标量
        let values: Vec<f64> = vec![1.0, -1.0, 3.14159, -2.71828, 1e300, -1e-300];
        let mut bytes = Vec::new();
        for v in &values {
            bytes.extend_from_slice(&encode_f64(*v));
        }

        let mut results = Vec::new();
        unsafe { decode_batch_f64_simd(&bytes, &mut results) };
        assert_eq!(results.len(), 6);
        for (got, want) in results.iter().zip(values.iter()) {
            assert_eq!(got.to_bits(), want.to_bits());
        }
    }

    #[test]
    fn simd_f64_decode_preserves_total_order() {
        if !avx2_available() {
            return;
        }
        // 有序编码的核心契约：解码结果的 f64 总序与编码输入的总序一致
        let values: Vec<f64> = vec![-100.0, -1.5, 0.0, 2.5, 77.0];
        let mut bytes = Vec::new();
        for v in &values {
            bytes.extend_from_slice(&encode_f64(*v));
        }

        let mut results = Vec::new();
        unsafe { decode_batch_f64_simd(&bytes, &mut results) };
        for w in results.windows(2) {
            assert!(w[0] <= w[1], "有序编码解码后必须保持升序: {} <= {}", w[0], w[1]);
        }
    }

    #[test]
    fn simd_f64_empty_input_yields_empty() {
        if !avx2_available() {
            return;
        }
        let mut results = Vec::new();
        unsafe { decode_batch_f64_simd(&[], &mut results) };
        assert!(results.is_empty());
    }
}
