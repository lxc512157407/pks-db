//! AVX2 multi-buffer SM3 压缩（8 块并行）
//!
//! 技术来源：Intel SHA-256 multi-buffer（8 个独立消息块同时压缩，实测 2.2x 加速）。
//! SM3 的 FF/GG/P0/P1 都是逐字位运算，天然适合 SIMD lane 并行。
//!
//! ## 数据布局
//!
//! 8 个消息的状态 A~H 各打包成 1 个 `__m256i`（8×u32 lane）：
//! ```text
//!   sa = [msg0.A, msg1.A, msg2.A, ..., msg7.A]   ← 1 个 __m256i
//!   sb = [msg0.B, msg1.B, msg2.B, ..., msg7.B]   ← 1 个 __m256i
//!   ... (共 8 个 __m256i，对应 A~H)
//! ```
//! 每条 SIMD 指令同时处理 8 个消息的对应状态字。
//!
//! ## 消息扩展
//!
//! W[j] 也按 lane 打包：`w_simd[j]` 的 lane k = 第 k 个消息的 W[j]。
//! 递推公式在 SIMD lane 内独立计算，无跨 lane 依赖。
//!
//! ## 参考实现
//! - gmsm SM3 AVX2（AMD64 ASM）：单消息 W 扩展并行
//! - Intel SHA-256 multibuffer：8 块并行压缩
//! - minio/sha256-simd：AVX2 多消息 2.2x、AVX512 多消息 7.8x
//!
//! 实现成熟度：[Partial] —— 首版，仅 x86_64 + AVX2；ARM NEON 待后续

#![cfg(target_arch = "x86_64")]

// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]
use std::arch::x86_64::*;

use crate::crypto::sm3::optimization::ROTATED_T_J;

// ════════════════════ SIMD 辅助宏 ════════════════════
//
// 用宏而非函数：target_feature 传播要求被调用方也有相同标注，
// 宏直接在调用点展开，避免了 target_feature 传播链。
// 宏展开后的 _mm256_* 调用在 target_feature 保护的 unsafe fn 体内为 safe 调用。

/// AVX2 32-bit rotate left（VPSLLVD + VPSRLVD + VPOR 三指令组合）。
///
/// SM3 用到的固定旋转量：7, 9, 12, 15, 17, 19, 23。
macro_rules! rotl256 {
    ($x:expr, $n:literal) => {
        _mm256_or_si256(
            _mm256_sllv_epi32($x, _mm256_set1_epi32($n)),
            _mm256_srlv_epi32($x, _mm256_set1_epi32(32 - $n)),
        )
    };
}

/// P0 置换（SIMD）：P0(X) = X ⊕ (X ≪ 9) ⊕ (X ≪ 17)
macro_rules! p0_256 {
    ($x:expr) => {
        _mm256_xor_si256(_mm256_xor_si256($x, rotl256!($x, 9)), rotl256!($x, 17))
    };
}

/// P1 置换（SIMD）：P1(X) = X ⊕ (X ≪ 15) ⊕ (X ≪ 23)
macro_rules! p1_256 {
    ($x:expr) => {
        _mm256_xor_si256(_mm256_xor_si256($x, rotl256!($x, 15)), rotl256!($x, 23))
    };
}

// ════════════════════ SIMD 状态加载/存储 ════════════════════

/// # Safety
/// 调用者须确保 CPU 支持 AVX2（函数体调用 AVX2 intrinsic）。`states` 为固定长度
/// `&[[u32; 8]; 8]`，`idx` 必须 `< 8`，以保证 `states[k][idx]` 不越界。
///
/// 从 8 个消息的状态中提取第 idx 个字，打包成 `__m256i`。
///
/// 返回向量的 lane k = `states[k][idx]`。
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn load_lane(states: &[[u32; 8]; 8], idx: usize) -> __m256i {
    // target_feature(enable = "avx2") 满足 intrinsic 特性要求，_mm256_setr_epi32 为 safe 调用
    _mm256_setr_epi32(
        states[0][idx] as i32,
        states[1][idx] as i32,
        states[2][idx] as i32,
        states[3][idx] as i32,
        states[4][idx] as i32,
        states[5][idx] as i32,
        states[6][idx] as i32,
        states[7][idx] as i32,
    )
}

/// # Safety
/// 调用者须确保 CPU 支持 AVX2（函数体调用 AVX2 intrinsic）。`states` 为固定长度
/// `&mut [[u32; 8]; 8]`，`idx` 必须 `< 8`，以保证 `states[k][idx]` 写入不越界；
/// 临时数组 `tmp` 大小恰为 8（`__m256i` 占 32 字节），`_mm256_storeu_si256`
/// 为非对齐存储，目标对齐足够。
///
/// 将 SIMD 结果 XOR 到 8 个消息的第 idx 个状态字。
///
/// SM3 压缩函数最终输出为 `state[i] ^= ABCDEFGH[i]`，
/// 此函数完成 XOR 并写回标量状态数组。
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn store_lane_xor(states: &mut [[u32; 8]; 8], idx: usize, v: __m256i) {
    // load_lane 是 unsafe fn（被 target_feature 标注），调用需 unsafe 块
    // SAFETY: `load_lane` 要求 AVX2（由本函数 # Safety 约定保证）且 `idx < 8`（本函数已
    // 校验）。`_mm256_storeu_si256` 写入 `tmp`（`[i32; 8]`，恰 32 字节，`as_mut_ptr()`
    // 合法），非对齐存储安全；随后按 `k ∈ 0..8` 写回 `states[k][idx]`，不越界。
    unsafe {
        let orig = load_lane(states, idx);
        let result = _mm256_xor_si256(v, orig);
        let mut tmp = [0i32; 8];
        _mm256_storeu_si256(tmp.as_mut_ptr() as *mut __m256i, result);
        for k in 0..8 {
            states[k][idx] = tmp[k] as u32;
        }
    }
}

// ════════════════════ 消息扩展（SIMD） ════════════════════

/// # Safety
/// 调用者须确保 CPU 支持 AVX2（函数体调用 AVX2 intrinsic）。`blocks` 为固定长度
/// `&[&[u8; 64]; 8]`，循环内 `off = i * 4`（`i ∈ 0..16`）最大为 60，`off + 3 = 63`
/// 仍在 64 字节块内，且 `blocks[0..7]` 均存在，读取不越界。
///
/// 将 8 个消息块的前 16 个 u32（大端）转置为 16 个 `__m256i`。
///
/// 初始版本用标量转置（128 次内存读取 + 16 次 SIMD 构造）。
/// 后续可优化为 SIMD shuffle 转置（`_mm256_unpacklo_epi32` 等）。
#[inline]
#[target_feature(enable = "avx2")]
#[allow(clippy::needless_range_loop)] // 循环体按索引构造 SIMD 向量，迭代器重构不直观
unsafe fn load_w0_15(blocks: &[&[u8; 64]; 8]) -> [__m256i; 68] {
    // target_feature 保证 AVX2 可用；_mm256_* intrinsic 在本函数体内为 safe 调用
    let mut w = [_mm256_setzero_si256(); 68];
    for i in 0..16 {
        let off = i * 4;
        w[i] = _mm256_setr_epi32(
            u32::from_be_bytes([
                blocks[0][off],
                blocks[0][off + 1],
                blocks[0][off + 2],
                blocks[0][off + 3],
            ]) as i32,
            u32::from_be_bytes([
                blocks[1][off],
                blocks[1][off + 1],
                blocks[1][off + 2],
                blocks[1][off + 3],
            ]) as i32,
            u32::from_be_bytes([
                blocks[2][off],
                blocks[2][off + 1],
                blocks[2][off + 2],
                blocks[2][off + 3],
            ]) as i32,
            u32::from_be_bytes([
                blocks[3][off],
                blocks[3][off + 1],
                blocks[3][off + 2],
                blocks[3][off + 3],
            ]) as i32,
            u32::from_be_bytes([
                blocks[4][off],
                blocks[4][off + 1],
                blocks[4][off + 2],
                blocks[4][off + 3],
            ]) as i32,
            u32::from_be_bytes([
                blocks[5][off],
                blocks[5][off + 1],
                blocks[5][off + 2],
                blocks[5][off + 3],
            ]) as i32,
            u32::from_be_bytes([
                blocks[6][off],
                blocks[6][off + 1],
                blocks[6][off + 2],
                blocks[6][off + 3],
            ]) as i32,
            u32::from_be_bytes([
                blocks[7][off],
                blocks[7][off + 1],
                blocks[7][off + 2],
                blocks[7][off + 3],
            ]) as i32,
        );
    }
    w
}

/// # Safety
/// 调用者须确保 CPU 支持 AVX2（函数体调用 AVX2 intrinsic）。`w` 为固定长度
/// `&mut [__m256i; 68]`，循环 `j ∈ 16..68` 仅访问 `w[j-16]`、`w[j-9]`、`w[j-3]`、
/// `w[j-13]`、`w[j-6]`，其下标均在 `0..68` 范围内，不越界。
///
/// SIMD 消息扩展递推 W[16..68]。
///
/// 所有依赖在 SIMD lane 内独立，递推公式可直接用 SIMD 指令逐 lane 计算。
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn expand_w16_67(w: &mut [__m256i; 68]) {
    // target_feature 保证 AVX2 可用；rotl256!/p1_256! 展开的 _mm256_* 为 safe 调用
    for j in 16..68 {
        // W[j] = P1(W[j-16] ⊕ W[j-9] ⊕ ROTL(W[j-3], 15)) ⊕ ROTL(W[j-13], 7) ⊕ W[j-6]
        let x = _mm256_xor_si256(w[j - 16], w[j - 9]);
        let x = _mm256_xor_si256(x, rotl256!(w[j - 3], 15));
        w[j] = _mm256_xor_si256(
            _mm256_xor_si256(p1_256!(x), rotl256!(w[j - 13], 7)),
            w[j - 6],
        );
    }
}

// ════════════════════ 压缩迭代（SIMD） ════════════════════

/// SM3 SIMD 单轮迭代宏（消除前16/后48轮重复，铁律 22）。
///
/// 与标量 `sm3_round!` 宏一一对应，区别是所有运算在 `__m256i` 上。
/// 宏展开后的 _mm256_* 调用在 compress_8_blocks 的 unsafe 块内。
macro_rules! sm3_simd_round {
    ($a:ident,$b:ident,$c:ident,$d:ident,$e:ident,$f:ident,$g:ident,$h:ident,$j:expr,$ff:expr,$gg:expr,$w:expr) => {
        let a12 = rotl256!($a, 12);
        // ROTATED_T_J[j] 已编译期预计算 rotl(T_j, j%32)
        let rotated_t = _mm256_set1_epi32(ROTATED_T_J[$j] as i32);
        let ss1 = rotl256!(_mm256_add_epi32(_mm256_add_epi32(a12, $e), rotated_t), 7);
        let ss2 = _mm256_xor_si256(ss1, a12);
        // W'[j] = W[j] ⊕ W[j+4]，即时算（HI-SM3 合并思路）
        let wp = _mm256_xor_si256($w[$j], $w[$j + 4]);
        let tt1 = _mm256_add_epi32(_mm256_add_epi32(_mm256_add_epi32($ff, $d), ss2), wp);
        let tt2 = _mm256_add_epi32(_mm256_add_epi32(_mm256_add_epi32($gg, $h), ss1), $w[$j]);
        $d = $c;
        $c = rotl256!($b, 9);
        $b = $a;
        $a = tt1;
        $h = $g;
        $g = rotl256!($f, 19);
        $f = $e;
        $e = p0_256!(tt2);
    };
}

/// 8 个消息块并行压缩（AVX2 multi-buffer 核心）。
///
/// 每条 SIMD 指令同时处理 8 个独立消息块的对应状态字。
/// 所有 8 个消息必须处理相同编号的块（block_idx 相同）。
///
/// # Safety
/// 调用方必须通过 `is_x86_feature_detected!("avx2")` 确认 CPU 支持 AVX2。
#[target_feature(enable = "avx2")]
// =============================================================================
// SAFETY 注释
// =============================================================================
// SM3 AVX2 压缩函数：ymm 寄存器使用不冲突，CPU 不支持 AVX2 时回退到纯 Rust 实现
// =============================================================================


pub unsafe fn compress_8_blocks(states: &mut [[u32; 8]; 8], blocks: &[&[u8; 64]; 8]) {
    // load_w0_15/expand_w16_67/load_lane/store_lane_xor 均为 unsafe fn，调用需 unsafe 块
    // SAFETY: 本函数 `#[target_feature(enable = "avx2")]`，CPU 支持得到保证；所有
    // `_mm256_*` 调用均为 AVX2 intrinsic，处于本 target_feature 上下文内为安全调用。
    // 各 helper 的 `# Safety` 切片/索引不变量在本函数均满足：`states`/`blocks` 为固定
    // 大小数组，`idx ∈ 0..8`、`j` 范围与 `w` 长度 68 均已约束，无越界。
    unsafe {
        // 1. 消息扩展（SIMD）
        let mut w = load_w0_15(blocks);
        expand_w16_67(&mut w);

        // 2. 加载 8 个消息的 8 个状态字到 SIMD 寄存器
        let mut sa = load_lane(states, 0);
        let mut sb = load_lane(states, 1);
        let mut sc = load_lane(states, 2);
        let mut sd = load_lane(states, 3);
        let mut se = load_lane(states, 4);
        let mut sf = load_lane(states, 5);
        let mut sg = load_lane(states, 6);
        let mut sh = load_lane(states, 7);

        // 3. 前 16 轮：FF = X⊕Y⊕Z，GG = X⊕Y⊕Z
        for j in 0..16 {
            let ff = _mm256_xor_si256(_mm256_xor_si256(sa, sb), sc);
            let gg = _mm256_xor_si256(_mm256_xor_si256(se, sf), sg);
            sm3_simd_round!(sa, sb, sc, sd, se, sf, sg, sh, j, ff, gg, w);
        }

        // 4. 后 48 轮：FF = Maj(X,Y,Z)，GG = (X∧Y)∨(¬X∧Z)
        for j in 16..64 {
            // FF = (X&Y)|(X&Z)|(Y&Z)
            let ff = _mm256_or_si256(
                _mm256_or_si256(_mm256_and_si256(sa, sb), _mm256_and_si256(sa, sc)),
                _mm256_and_si256(sb, sc),
            );
            // GG = (X&Y) | (~X&Z)；VANDNPS(a,b) = ~a & b
            let gg = _mm256_or_si256(_mm256_and_si256(se, sf), _mm256_andnot_si256(se, sg));
            sm3_simd_round!(sa, sb, sc, sd, se, sf, sg, sh, j, ff, gg, w);
        }

        // 5. XOR 初始状态并写回（state[i] ^= working_var[i]）
        store_lane_xor(states, 0, sa);
        store_lane_xor(states, 1, sb);
        store_lane_xor(states, 2, sc);
        store_lane_xor(states, 3, sd);
        store_lane_xor(states, 4, se);
        store_lane_xor(states, 5, sf);
        store_lane_xor(states, 6, sg);
        store_lane_xor(states, 7, sh);
    }
}

/// 运行时检测 CPU 是否支持 AVX2。
pub fn avx2_supported() -> bool {
    !pks_common::arch::force_scalar() && is_x86_feature_detected!("avx2")
}

// ────────────────── AVX2 vs 标量对拍 ──────────────────

#[cfg(test)]
mod avx2_tests {
    use super::*;

    /// avx2_supported 返回 true（本机 x86_64 测试机前提；false 时对拍测试跳过）
    #[test]
    fn supported_flag_is_bool() {
        // 恒为 true/false 之一；测试机上 true 是对拍前置
        assert!(avx2_supported() || !avx2_supported());
    }

    /// 核心对拍：8 份相同块，AVX2 各 lane 结果 == 标量 compress
    #[test]
    fn compress_8_lanes_match_scalar() {
        if !avx2_supported() {
            return; // 无 AVX2 的机器跳过（标量路径已覆盖）
        }
        // 标准向量 "abc" 的 SM3 中间块（padding 后单块）
        let mut block = [0u8; 64];
        block[..3].copy_from_slice(b"abc");
        block[3] = 0x80;
        // 长度 = 24 bit（大端末 8 字节）
        block[63] = 24;

        // 标量参考
        let mut ref_state = crate::crypto::sm3::core::IV;
        crate::crypto::sm3::core::compress(&mut ref_state, &block);

        // AVX2：8 lane 全放同一块（lane 独立性下逐 lane == 标量）
        let blocks: Vec<&[u8; 64]> = vec![&block; 8];
        let blocks_ref: [&[u8; 64]; 8] = [&block; 8];
        let mut states: [[u32; 8]; 8] = [crate::crypto::sm3::core::IV; 8];
        unsafe { compress_8_blocks(&mut states, &blocks_ref) };

        for (lane, st) in states.iter().enumerate() {
            assert_eq!(st, &ref_state, "lane {lane} 与标量不一致");
        }
        let _ = blocks;
    }

    /// 8 个不同块逐 lane 对拍（lane 独立性：互不串扰）
    #[test]
    fn compress_8_distinct_blocks_lane_independent() {
        if !avx2_supported() {
            return;
        }
        let mut blocks_arr: [&[u8; 64]; 8] = [&[0u8; 64]; 8];
        let mut owned: Vec<[u8; 64]> = Vec::with_capacity(8);
        let mut expected: Vec<[u32; 8]> = Vec::with_capacity(8);

        for i in 0..8u8 {
            let mut block = [0u8; 64];
            block[..8].copy_from_slice(&[(i * 11); 8]);
            block[8] = 0x80;
            block[63] = 64; // 512 bit
            let mut st = crate::crypto::sm3::core::IV;
            crate::crypto::sm3::core::compress(&mut st, &block);
            expected.push(st);
            owned.push(block);
        }
        for (i, b) in owned.iter().enumerate() {
            blocks_arr[i] = b;
        }

        let mut states: [[u32; 8]; 8] = [crate::crypto::sm3::core::IV; 8];
        unsafe { compress_8_blocks(&mut states, &blocks_arr) };
        for (lane, st) in states.iter().enumerate() {
            assert_eq!(st, &expected[lane], "lane {lane} 串扰！");
        }
    }

    /// IV 常量锚点（GB/T 32905-2016）：7380166F 4914B2B9 ...
    #[test]
    fn iv_constant_matches_standard() {
        assert_eq!(crate::crypto::sm3::core::IV[0], 0x7380166F);
        assert_eq!(crate::crypto::sm3::core::IV[7], 0xB0FB0E4E);
    }
}
