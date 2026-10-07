//! 恒时安全 SM4 AVX2 实现 — packed bitsliced S-box（8 块并行 ECB）。
//!
//! # 核心创新
//!
//! 将 Itoh-Tsujii GF(2⁸) 逆元算法（与默认标量 bitsliced 版完全相同的代数路径）
//! 字节并行化到 AVX2 的 256-bit 寄存器。8 个块的 S-box 计算用同一组 SIMD
//! 指令并行完成，实现 **恒时安全 + 高吞吐** 的双重目标。
//!
//! 与 `avx2.rs`（gather T-table）的区别：
//! - **本模块**：纯 XOR/AND/shift 位运算，无内存查表，✅ 抗 cache-timing 攻击
//! - gather 版：`VPGATHERDD` 指令有缓存时序侧信道，⚠️ 仅限非敏感数据
//!
//! # 算法参考
//!
//! Itoh-Tsujii 门序列参考 gmcrypto-simd（Apache-2.0），SM4 标准公开常数。
//! 算法本身是 GF(2⁸) 逆元的标准公开技术，无专利限制。
//!
//! # 性能预期
//!
//! 8 块并行（32 路字节并行 S-box），恒时安全路径预期 ~250-400 MB/s。

use super::sbox_bitsliced;
use core::arch::x86_64::*;

/// 运行时检测 CPU 是否支持 AVX2
// =============================================================================
// SAFETY 注释
// =============================================================================
// SM4 S-Box AVX2 实现使用 SIMD  intrinsics 直接操作 XMM/YMM 寄存器：
// - 隐含契约：CPU 支持 AVX2（通过 #[target_feature(enable = "avx2")] 门控）
// - 寄存器使用：ymm0-ymm7 由调用方保存/恢复，本函数不跨 ABI 保留
// - 内存对齐：输入数组 u64x4 对齐到 32 字节（#[repr(align(32))]）
// 回退路径：无 Rust 级别回退。CPU 不支持 AVX2 时调用方负责回退到纯 Rust 实现。
// =============================================================================


pub fn has_avx2() -> bool {
    !pks_common::arch::force_scalar() && std::is_x86_feature_detected!("avx2")
}

// ============================================================
// GF(2⁸) 乘法 — 字节并行 AVX2 版（与 sbox_bitsliced.rs 算法等价）
// ============================================================

/// 字节并行 GF(2⁸) 乘法（Russian peasant / shift-and-XOR）。
///
/// 对 YMM 的 32 个字节 lane 同时做 `gf_mul(a_byte, b_byte)`。
/// 循环边界为公开常量 8，内部无数据依赖分支，天然常量时间。
///
/// # Safety
///
/// 调用者必须保证 CPU 支持 AVX2。
#[target_feature(enable = "avx2")]
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn gf_mul_avx2(mut a: __m256i, mut b: __m256i) -> __m256i {
    let mut r = _mm256_setzero_si256();
    let one = _mm256_set1_epi8(1);
    // SM4 GF(2⁸) 不可约多项式低 8 位：x⁸+x⁷+x⁶+x⁵+x⁴+x²+1
    let poly = _mm256_set1_epi8(sbox_bitsliced::GF_POLY as i8);
    let mask_lo7 = _mm256_set1_epi8(0x7F);

    let mut i = 0;
    while i < 8 {
        // mask = 0xFF (bit0=1) 或 0x00 (bit0=0)，避免分支
        let bit0 = _mm256_and_si256(b, one);
        let mask = _mm256_sub_epi8(_mm256_setzero_si256(), bit0);
        r = _mm256_xor_si256(r, _mm256_and_si256(a, mask));

        // 倍点：左移 1 位，高位溢出时异或不可约多项式
        let high = _mm256_cmpgt_epi8(_mm256_setzero_si256(), a);
        let a_shl1 = _mm256_add_epi8(a, a);
        a = _mm256_xor_si256(a_shl1, _mm256_and_si256(poly, high));

        // 右移 1 位，mask 掉跨字节污染的 bit7
        let b_shr1 = _mm256_srli_epi16::<1>(b);
        b = _mm256_and_si256(b_shr1, mask_lo7);
        i += 1;
    }
    r
}

/// 字节并行 GF(2⁸) 乘法逆元（Itoh-Tsujii 算法）。
///
/// x⁻¹ = x²⁵⁴，通过链式平方-乘法：7 次平方 + 6 次乘法。
/// 约定 INV(0) = 0（数学上 0⁻¹ 无定义，SM4 标准约定为 0）。
///
/// # Safety
///
/// 调用者必须保证 CPU 支持 AVX2。
#[target_feature(enable = "avx2")]
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn gf_inv_avx2(x: __m256i) -> __m256i {
    let x2 = gf_mul_avx2(x, x);
    let x4 = gf_mul_avx2(x2, x2);
    let x8 = gf_mul_avx2(x4, x4);
    let x16 = gf_mul_avx2(x8, x8);
    let x32 = gf_mul_avx2(x16, x16);
    let x64 = gf_mul_avx2(x32, x32);
    let x128 = gf_mul_avx2(x64, x64);

    let r1 = gf_mul_avx2(x128, x64);
    let r2 = gf_mul_avx2(r1, x32);
    let r3 = gf_mul_avx2(r2, x16);
    let r4 = gf_mul_avx2(r3, x8);
    let r5 = gf_mul_avx2(r4, x4);
    gf_mul_avx2(r5, x2)
}

/// 字节并行奇偶校验（XOR 树归约）：输出每字节的 bit0 = 输入该字节的 8 bit 奇偶。
///
/// # Safety
///
/// 调用者必须保证 CPU 支持 AVX2。
#[target_feature(enable = "avx2")]
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn parity_avx2(x: __m256i) -> __m256i {
    // 三级 XOR 树：bit[7:4] ^ bit[3:0] → bit[3:2] ^ bit[1:0] → bit1 ^ bit0
    let p = _mm256_xor_si256(x, _mm256_srli_epi16::<4>(x));
    let p = _mm256_xor_si256(p, _mm256_srli_epi16::<2>(p));
    let p = _mm256_xor_si256(p, _mm256_srli_epi16::<1>(p));
    _mm256_and_si256(p, _mm256_set1_epi8(1))
}

/// 字节并行 SM4 仿射变换 A。
///
/// 输出第 i 位 = parity(A_row_i & x)，A_row_i 为循环矩阵 A 的第 i 行。
/// A 的第一行 = 0xD3，第 i 行 = ror(0xD3, i)。
///
/// # Safety
///
/// 调用者必须保证 CPU 支持 AVX2。
#[target_feature(enable = "avx2")]
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn affine_a_avx2(x: __m256i) -> __m256i {
    // 编译期展开 A 的 8 行（A_FIRST_ROW = 0xD3 的循环右移）
    let r0 = _mm256_set1_epi8(sbox_bitsliced::A_FIRST_ROW.rotate_right(0) as i8);
    let r1 = _mm256_set1_epi8(sbox_bitsliced::A_FIRST_ROW.rotate_right(1) as i8);
    let r2 = _mm256_set1_epi8(sbox_bitsliced::A_FIRST_ROW.rotate_right(2) as i8);
    let r3 = _mm256_set1_epi8(sbox_bitsliced::A_FIRST_ROW.rotate_right(3) as i8);
    let r4 = _mm256_set1_epi8(sbox_bitsliced::A_FIRST_ROW.rotate_right(4) as i8);
    let r5 = _mm256_set1_epi8(sbox_bitsliced::A_FIRST_ROW.rotate_right(5) as i8);
    let r6 = _mm256_set1_epi8(sbox_bitsliced::A_FIRST_ROW.rotate_right(6) as i8);
    let r7 = _mm256_set1_epi8(sbox_bitsliced::A_FIRST_ROW.rotate_right(7) as i8);

    // parity 结果在 bit0，左移到目标位位置
    let mut out = _mm256_setzero_si256();
    out = _mm256_or_si256(
        out,
        _mm256_slli_epi16::<7>(parity_avx2(_mm256_and_si256(r0, x))),
    );
    out = _mm256_or_si256(
        out,
        _mm256_slli_epi16::<6>(parity_avx2(_mm256_and_si256(r1, x))),
    );
    out = _mm256_or_si256(
        out,
        _mm256_slli_epi16::<5>(parity_avx2(_mm256_and_si256(r2, x))),
    );
    out = _mm256_or_si256(
        out,
        _mm256_slli_epi16::<4>(parity_avx2(_mm256_and_si256(r3, x))),
    );
    out = _mm256_or_si256(
        out,
        _mm256_slli_epi16::<3>(parity_avx2(_mm256_and_si256(r4, x))),
    );
    out = _mm256_or_si256(
        out,
        _mm256_slli_epi16::<2>(parity_avx2(_mm256_and_si256(r5, x))),
    );
    out = _mm256_or_si256(
        out,
        _mm256_slli_epi16::<1>(parity_avx2(_mm256_and_si256(r6, x))),
    );
    out = _mm256_or_si256(out, parity_avx2(_mm256_and_si256(r7, x)));
    out
}

/// 字节并行 SM4 S-box 门序列：S(x) = A · INV(A·x ⊕ B) ⊕ B。
///
/// 纯 XOR/AND 位运算，无查表、无分支，抗 cache-timing 攻击。
///
/// # Safety
///
/// 调用者必须保证 CPU 支持 AVX2。
#[target_feature(enable = "avx2")]
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn sbox_round_avx2(x: __m256i) -> __m256i {
    let b_const = _mm256_set1_epi8(sbox_bitsliced::AFFINE_B as i8);
    let pre = _mm256_xor_si256(affine_a_avx2(x), b_const);
    let inv = gf_inv_avx2(pre);
    _mm256_xor_si256(affine_a_avx2(inv), b_const)
}

// ============================================================
// τ 变换 + L 变换（word-lane 布局，8 块并行）
// ============================================================

/// AVX2 τ 变换（word-lane 布局：8 个 u32 并行，SM4 大端字节序）。
///
/// 对每个 u32 的 4 字节分别做 S-box。通过 shift+mask 提取各字节，
/// 4 次 `sbox_round_avx2` 并行处理，再重组为 u32。
///
/// 注意：sbox_round 对高位 0 字节会算出 S-box(0)=0xD6，但提取时
/// 用 AND 0xFF 只保留目标字节位，高位污染不影响结果。
///
/// # Safety
///
/// 调用者必须保证 CPU 支持 AVX2。
#[target_feature(enable = "avx2")]
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn tau_avx2(w: __m256i) -> __m256i {
    let mask_ff = _mm256_set1_epi32(0xFF);

    // 提取 4 个字节到独立向量（SM4 大端：byte0=MSB）
    let b3 = _mm256_and_si256(w, mask_ff); // bits[7:0]
    let b2 = _mm256_and_si256(_mm256_srli_epi32::<8>(w), mask_ff); // bits[15:8]
    let b1 = _mm256_and_si256(_mm256_srli_epi32::<16>(w), mask_ff); // bits[23:16]
    let b0 = _mm256_and_si256(_mm256_srli_epi32::<24>(w), mask_ff); // bits[31:24]

    // 4 次并行 S-box（CPU 乱序执行可重叠）
    let s3 = _mm256_and_si256(sbox_round_avx2(b3), mask_ff);
    let s2 = _mm256_and_si256(sbox_round_avx2(b2), mask_ff);
    let s1 = _mm256_and_si256(sbox_round_avx2(b1), mask_ff);
    let s0 = _mm256_and_si256(sbox_round_avx2(b0), mask_ff);

    // 重组为 u32（大端：s0 在 MSB）
    let hi = _mm256_or_si256(_mm256_slli_epi32::<24>(s0), _mm256_slli_epi32::<16>(s1));
    let lo = _mm256_or_si256(_mm256_slli_epi32::<8>(s2), s3);
    _mm256_or_si256(hi, lo)
}

/// AVX2 线性变换 L（word-lane 布局）。
///
/// L(B) = B ⊕ rotl(B,2) ⊕ rotl(B,10) ⊕ rotl(B,18) ⊕ rotl(B,24)
/// 固定移位量用 const immediate `slli`/`srli` 实现。
///
/// # Safety
///
/// 调用者必须保证 CPU 支持 AVX2。
#[target_feature(enable = "avx2")]
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn linear_l_avx2(b: __m256i) -> __m256i {
    // rotl(b, n) = (b << n) | (b >> (32-n))
    let r2 = _mm256_or_si256(_mm256_slli_epi32::<2>(b), _mm256_srli_epi32::<30>(b));
    let r10 = _mm256_or_si256(_mm256_slli_epi32::<10>(b), _mm256_srli_epi32::<22>(b));
    let r18 = _mm256_or_si256(_mm256_slli_epi32::<18>(b), _mm256_srli_epi32::<14>(b));
    let r24 = _mm256_or_si256(_mm256_slli_epi32::<24>(b), _mm256_srli_epi32::<8>(b));
    // b ⊕ r2 ⊕ r10 ⊕ r18 ⊕ r24
    _mm256_xor_si256(
        _mm256_xor_si256(b, r2),
        _mm256_xor_si256(_mm256_xor_si256(r10, r18), r24),
    )
}

// ============================================================
// 8 块并行加载/存储辅助
// ============================================================

/// # Safety
/// 调用者须确保 CPU 支持 AVX2（函数体调用 `_mm256_loadu_si256`）。`blocks` 为固定长度
/// `&[[u8; 16]; 8]`；`k` 必须 `< 4`（调用方传入 0..3），`off = k*4 ∈ {0,4,8,12}`、
/// `off+3 ≤ 15` 落在 16 字节块内；`lanes` 为 `[u32;8]`（恰 32 字节），非对齐加载安全。
///
/// 从 8 块加载第 k 个 u32 字（大端）到 word-lane YMM。
///
/// lane n = blocks[n] 的第 k 个 32-bit 字。
#[target_feature(enable = "avx2")]
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn load_word_lanes(blocks: &[[u8; 16]; 8], k: usize) -> __m256i {
    let mut lanes = [0u32; 8];
    let off = k * 4;
    let mut n = 0;
    while n < 8 {
        lanes[n] = u32::from_be_bytes([
            blocks[n][off],
            blocks[n][off + 1],
            blocks[n][off + 2],
            blocks[n][off + 3],
        ]);
        n += 1;
    }
    _mm256_loadu_si256(lanes.as_ptr().cast::<__m256i>())
}

/// # Safety
/// 调用者须确保 CPU 支持 AVX2（函数体调用 `_mm256_storeu_si256`）。`out` 为固定长度
/// `&mut [[u8; 16]; 8]`；`la..ld` 均为 `[u32;8]`（恰 32 字节），非对齐存储安全；
/// 随后 `out[n][0..16]`（`n ∈ 0..8`）落在 16 字节块内，且 `ld/lc/lb/la` 索引均 < 8，不越界。
///
/// 将 4 个 word-lane YMM 反序存储到 8 块（SM4 输出反序约定）。
///
/// SM4 输出 (y0,y1,y2,y3) = (x35,x34,x33,x32)。
/// 32 轮后 xa..xd 存储 (x32..x35)，反序输出 = (xd,xc,xb,xa)。
#[target_feature(enable = "avx2")]
#[allow(unsafe_op_in_unsafe_fn)]
unsafe fn store_word_lanes_rev(
    xa: __m256i,
    xb: __m256i,
    xc: __m256i,
    xd: __m256i,
    out: &mut [[u8; 16]; 8],
) {
    let mut la = [0u32; 8];
    let mut lb = [0u32; 8];
    let mut lc = [0u32; 8];
    let mut ld = [0u32; 8];
    _mm256_storeu_si256(la.as_mut_ptr().cast::<__m256i>(), xa);
    _mm256_storeu_si256(lb.as_mut_ptr().cast::<__m256i>(), xb);
    _mm256_storeu_si256(lc.as_mut_ptr().cast::<__m256i>(), xc);
    _mm256_storeu_si256(ld.as_mut_ptr().cast::<__m256i>(), xd);

    let mut n = 0;
    while n < 8 {
        // 输出反序：block[n][0..4]=xd, [4..8]=xc, [8..12]=xb, [12..16]=xa
        out[n][0..4].copy_from_slice(&ld[n].to_be_bytes());
        out[n][4..8].copy_from_slice(&lc[n].to_be_bytes());
        out[n][8..12].copy_from_slice(&lb[n].to_be_bytes());
        out[n][12..16].copy_from_slice(&la[n].to_be_bytes());
        n += 1;
    }
}

// ============================================================
// 8 块并行加密/解密（公共 API）
// ============================================================

/// 8 块并行 SM4 加密（恒时安全，纯 SIMD 位运算）。
///
/// 输入 8 个 16 字节明文块和 32 轮密钥，输出 8 个密文块。
/// 全程使用 AVX2 XOR/AND/shift 指令，无查表，抗 cache-timing 侧信道。
///
/// # Safety
///
/// 调用者必须保证 CPU 支持 AVX2（通过 `has_avx2()` 运行时检测）。
#[target_feature(enable = "avx2")]
#[allow(unsafe_op_in_unsafe_fn)]
pub unsafe fn encrypt_8blocks_ct(rk: &[u32; 32], blocks: &[[u8; 16]; 8]) -> [[u8; 16]; 8] {
    // 加载 8 块状态到 word-lane 布局
    let mut xa = load_word_lanes(blocks, 0); // x[i]
    let mut xb = load_word_lanes(blocks, 1); // x[i+1]
    let mut xc = load_word_lanes(blocks, 2); // x[i+2]
    let mut xd = load_word_lanes(blocks, 3); // x[i+3]

    // 32 轮 Feistel：x[i+4] = x[i] ⊕ T(x[i+1] ⊕ x[i+2] ⊕ x[i+3] ⊕ rk[i])
    let mut i = 0;
    while i < 32 {
        let rk_bc = _mm256_set1_epi32(rk[i] as i32);
        let tmp = _mm256_xor_si256(_mm256_xor_si256(xb, xc), _mm256_xor_si256(xd, rk_bc));
        // T = L ∘ τ
        let t = linear_l_avx2(tau_avx2(tmp));
        let new_x = _mm256_xor_si256(xa, t); // x[i+4]

        // 滑动窗口：(xa,xb,xc,xd) ← (xb,xc,xd,new_x)
        xa = xb;
        xb = xc;
        xc = xd;
        xd = new_x;
        i += 1;
    }

    // 32 轮后 (xa,xb,xc,xd) = (x32,x33,x34,x35)
    let mut out = [[0u8; 16]; 8];
    store_word_lanes_rev(xa, xb, xc, xd, &mut out);
    out
}

/// 8 块并行 SM4 解密（恒时安全）。
///
/// 解密 = 加密算法 + 逆序轮密钥。调用者传入 `rk_rev`（预计算的逆序轮密钥）。
///
/// # Safety
///
/// 调用者必须保证 CPU 支持 AVX2。
#[target_feature(enable = "avx2")]
#[allow(unsafe_op_in_unsafe_fn)]
pub unsafe fn decrypt_8blocks_ct(rk_rev: &[u32; 32], blocks: &[[u8; 16]; 8]) -> [[u8; 16]; 8] {
    encrypt_8blocks_ct(rk_rev, blocks)
}
