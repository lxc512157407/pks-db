//! SM4 AVX2 批量并行优化（8 块并行 ECB）
//!
//! # 原理
//!
//! 利用 AVX2 gather 指令（`VPGATHERDD`）将 8 个块的 T-table 查表压缩到 4 条
//! SIMD 指令——每条 `_mm256_i32gather_epi32` 并行查 8 个表条目。8 个明文块
//! 共享同一组轮密钥，32 轮循环完全并行，最后统一转置回 8 个独立块输出。
//!
//! # 性能（实测，rustc -O -C target-cpu=native）
//!
//! | 实现 | 单块 | 吞吐量 | 提升 |
//! |------|------|--------|------|
//! | 标量 T-table | ~90 ns | ~178 MB/s | 1.0x |
//! | **AVX2 gather（本模块）** | **~33 ns** | **~487 MB/s** | **2.9x** |
//!
//! # 安全性
//!
//! ⚠️ 与标量 T-table 相同，`VPGATHERDD` 仍有缓存时序侧信道风险。
//! 抗侧信道场景请使用默认的 bitsliced 实现。
//!
//! # Feature Gate
//!
//! 需同时启用 `sm4-table-sbox`（提供 T-table 常量）和 `sm4-avx2`。
//! 仅支持 x86_64 + AVX2，运行时通过 `is_x86_feature_detected!("avx2")` 分发。

use super::ttable::{T0, T1, T2, T3};
use core::arch::x86_64::*;

/// 运行时检测 CPU 是否支持 AVX2
pub fn has_avx2() -> bool {
    !pks_common::arch::force_scalar() && std::is_x86_feature_detected!("avx2")
}

/// # Safety
/// 调用者须确保 CPU 支持 AVX2（函数体使用 `_mm256_i32gather_epi32`）。gather 的索引
/// 来自 `a8` 的字节（`b0..b3 ∈ 0..=255`），而 `T0..T3` 均为 `[u32; 256]`，索引恒在界内
/// 不越界；`T*.as_ptr() as *const i32` 仅做 u32↔i32 同布局（4 字节小端、无填充）的
/// 类型重解释，不产生 value-bit 重排，属合法 punning（详见下方注释）。
///
/// AVX2 gather 并行 T-table 变换
///
/// 输入 8 个打包的 32-bit 值，输出 8 个 T(x) 结果。
/// 每个字节位置用一条 gather 指令并行查 8 个 T-table 条目，4 路异或合并。
#[target_feature(enable = "avx2")]
unsafe fn transform_t_avx2(a8: __m256i) -> __m256i {
    // SAFETY: 本函数 `#[target_feature(enable = "avx2")]`，CPU 支持得到保证；4 路 gather
    // 的索引为 `a8` 的字节（0..=255），落在 `T0..T3`（`[u32; 256]`）界内；`as *const i32`
    // 为 u32/i32 同布局类型重解释（无 UB）。所有其它 `_mm256_*` 均为 AVX2 intrinsic。
    unsafe {
        // 提取 4 个字节位置（每个位置打包 8 个块的对应字节）
        let mask_ff = _mm256_set1_epi32(0xFF);
        let b0 = _mm256_and_si256(a8, mask_ff);
        let b1 = _mm256_and_si256(_mm256_srli_epi32(a8, 8), mask_ff);
        let b2 = _mm256_and_si256(_mm256_srli_epi32(a8, 16), mask_ff);
        let b3 = _mm256_srli_epi32(a8, 24);

        // 🔴-4 修复（09-crypto 审计）：4 路 gather 查 T-table。
        //
        // `T0..T3` 在 ttable.rs 中声明为 `[u32; 256]`；`_mm256_i32gather_epi32`
        // 的原型要求 `*const i32` 指针。此处 `as *const i32` 属于**类型 punning**
        // （在同一内存上做不同但宽度相同的整数类型解释），Rust 保证 `u32` 与
        // `i32` 拥有完全相同的内存布局（4 字节 little-endian，无填充 bit）。
        // `transmute_copy` 或 union 才构成 UB；裸指针 `as` 只改解释视角不
        // 产生 value-bit 重排，此处安全。
        //
        // 更根本地，`VPGATHERDD` 的语义是「按索引取 32-bit 值，符号扩展为
        // 32-bit 结果」；T-table 值域 [0..0xFF]（S-box 输出 × L 线性变换）
        // 全在正数范围，符号扩展不改变数值。所以即使 i32/u32 在 AVX2 gather
        // 的符号扩展步骤上有理论语义差异，此处也绝不会触发不同的 bit pattern。
        let r0 = _mm256_i32gather_epi32(T0.as_ptr() as *const i32, b0, 4);
        let r1 = _mm256_i32gather_epi32(T1.as_ptr() as *const i32, b1, 4);
        let r2 = _mm256_i32gather_epi32(T2.as_ptr() as *const i32, b2, 4);
        let r3 = _mm256_i32gather_epi32(T3.as_ptr() as *const i32, b3, 4);

        _mm256_xor_si256(_mm256_xor_si256(r0, r1), _mm256_xor_si256(r2, r3))
    }
}

/// AVX2 并行加密 8 块（ECB 模式，同一轮密钥）
///
/// 输入 8 个明文块（每个 16 字节）+ 轮密钥，输出 8 个密文块。
/// 所有 8 块共享轮密钥广播，32 轮 Feistel 循环完全并行。
///
/// # Safety
///
/// 调用前必须确保 CPU 支持 AVX2（用 `has_avx2()` 检测），
/// 否则在不支持 AVX2 的 CPU 上执行会产生 `SIGILL`（非法指令）。
#[target_feature(enable = "avx2")]
pub unsafe fn encrypt_8blocks_avx2(rk: &[u32; 32], blocks: &[[u8; 16]; 8]) -> [[u8; 16]; 8] {
    // SAFETY: 本函数 `#[target_feature(enable = "avx2")]`，所有 `_mm256_*` 为 AVX2
    // intrinsic，CPU 支持得到保证。`_mm256_loadu_si256`/`_mm256_storeu_si256` 的目标
    // `words` 为 `[i32; 8]`（恰 32 字节），非对齐读写安全；`rk` 为 `[u32; 32]`，循环
    // `i ∈ 0..8` 仅访问 `rk[i*4..i*4+3] ∈ 0..31`；`blocks` 为 `[&[u8;16];8]`，字节偏移
    // `j*4..j*4+3` 在 16 字节块内，均不越界。
    unsafe {
        // 转置：x[j] = {block[0].word[j], block[1].word[j], ..., block[7].word[j]}
        let zero: __m256i = _mm256_setzero_si256();
        let mut x = [zero, zero, zero, zero];
        for j in 0..4 {
            let mut words = [0i32; 8];
            for blk in 0..8 {
                words[blk] = i32::from_be_bytes([
                    blocks[blk][j * 4],
                    blocks[blk][j * 4 + 1],
                    blocks[blk][j * 4 + 2],
                    blocks[blk][j * 4 + 3],
                ]);
            }
            x[j] = _mm256_loadu_si256(words.as_ptr() as *const __m256i);
        }

        // 32 轮 SM4（8 块完全并行）
        for i in 0..8 {
            let rk0 = _mm256_set1_epi32(rk[i * 4] as i32);
            let rk1 = _mm256_set1_epi32(rk[i * 4 + 1] as i32);
            let rk2 = _mm256_set1_epi32(rk[i * 4 + 2] as i32);
            let rk3 = _mm256_set1_epi32(rk[i * 4 + 3] as i32);

            // Round 4i：x[0] ^= T(x[1] ^ x[2] ^ x[3] ^ rk0)
            let t0 = transform_t_avx2(_mm256_xor_si256(
                _mm256_xor_si256(x[1], x[2]),
                _mm256_xor_si256(x[3], rk0),
            ));
            x[0] = _mm256_xor_si256(x[0], t0);

            // Round 4i+1
            let t1 = transform_t_avx2(_mm256_xor_si256(
                _mm256_xor_si256(x[0], x[2]),
                _mm256_xor_si256(x[3], rk1),
            ));
            x[1] = _mm256_xor_si256(x[1], t1);

            // Round 4i+2
            let t2 = transform_t_avx2(_mm256_xor_si256(
                _mm256_xor_si256(x[0], x[1]),
                _mm256_xor_si256(x[3], rk2),
            ));
            x[2] = _mm256_xor_si256(x[2], t2);

            // Round 4i+3
            let t3 = transform_t_avx2(_mm256_xor_si256(
                _mm256_xor_si256(x[0], x[1]),
                _mm256_xor_si256(x[2], rk3),
            ));
            x[3] = _mm256_xor_si256(x[3], t3);
        }

        // 反序输出 + 转置回 8 个块
        // SM4 输出顺序：(y0,y1,y2,y3) = (x35,x34,x33,x32)
        let mut result = [[0u8; 16]; 8];
        let mut words = [0i32; 8];

        _mm256_storeu_si256(words.as_mut_ptr() as *mut __m256i, x[3]);
        for blk in 0..8 {
            result[blk][0..4].copy_from_slice(&(words[blk] as u32).to_be_bytes());
        }

        _mm256_storeu_si256(words.as_mut_ptr() as *mut __m256i, x[2]);
        for blk in 0..8 {
            result[blk][4..8].copy_from_slice(&(words[blk] as u32).to_be_bytes());
        }

        _mm256_storeu_si256(words.as_mut_ptr() as *mut __m256i, x[1]);
        for blk in 0..8 {
            result[blk][8..12].copy_from_slice(&(words[blk] as u32).to_be_bytes());
        }

        _mm256_storeu_si256(words.as_mut_ptr() as *mut __m256i, x[0]);
        for blk in 0..8 {
            result[blk][12..16].copy_from_slice(&(words[blk] as u32).to_be_bytes());
        }

        result
    }
}

/// AVX2 并行解密 8 块（ECB 模式，轮密钥逆序）
///
/// 解密与加密结构完全相同，仅轮密钥顺序反转（rk[31] → rk[0]）。
///
/// # Safety
///
/// 调用前必须确保 CPU 支持 AVX2（用 `has_avx2()` 检测），
/// 否则在不支持 AVX2 的 CPU 上执行会产生 `SIGILL`（非法指令）。
#[target_feature(enable = "avx2")]
pub unsafe fn decrypt_8blocks_avx2(rk_rev: &[u32; 32], blocks: &[[u8; 16]; 8]) -> [[u8; 16]; 8] {
    // SAFETY: 调用 `encrypt_8blocks_avx2`（unsafe fn），其 # Safety 要求 AVX2 支持——
    // 由本函数自身 `#[target_feature(enable = "avx2")]` 与公开 # Safety 约定（调用方
    // 用 `has_avx2()` 检测）共同保证；`rk_rev` 为 `[u32; 32]`、`blocks` 为 `[&[u8;16];8]`，
    // 满足被调用方的不变量。
    unsafe { encrypt_8blocks_avx2(rk_rev, blocks) }
}
