//! SM4 T-table 优化实现（S-box + L 变换合并预计算）
//!
//! # 原理
//!
//! SM4 每轮计算：X[i+4] = X[i] ^ T(X[i+1] ^ X[i+2] ^ X[i+3] ^ RK[i])
//! 其中 T(x) = L(τ(x))，τ 是 S-box 替换，L 是线性变换。
//!
//! 预计算 4 个 1KB 表（共 4KB），将 S-box + L 合并为一次查表：
//!   T_j[b] = L(SBOX[b] << (j*8))   j=0,1,2,3
//!
//! 这样 T(x) = T_0[b0] ^ T_1[b1] ^ T_2[b2] ^ T_3[b3]
//! 每轮从 ~48 条指令降到 ~7 条指令（4 次查表 + 3 次异或）。
//!
//! # 性能预期
//!
//! 从查表 S-box 的 128.8 MB/s → ~300-400 MB/s（~2-3x 提升）
//!
//! # 安全性
//!
//! ⚠️ 与查表 S-box 相同，存在缓存时序侧信道风险。
//! 表更大（4KB vs 256B），但仍在 L1 缓存中。
//!
//! # Feature Gate
//!
//! 需要启用 `sm4-table-sbox` feature。

/// GB/T 32907-2016 SM4 标准 S-box
const SM4_SBOX: [u8; 256] = [
    0xd6, 0x90, 0xe9, 0xfe, 0xcc, 0xe1, 0x3d, 0xb7, 0x16, 0xb6, 0x14, 0xc2, 0x28, 0xfb, 0x2c, 0x05,
    0x2b, 0x67, 0x9a, 0x76, 0x2a, 0xbe, 0x04, 0xc3, 0xaa, 0x44, 0x13, 0x26, 0x49, 0x86, 0x06, 0x99,
    0x9c, 0x42, 0x50, 0xf4, 0x91, 0xef, 0x98, 0x7a, 0x33, 0x54, 0x0b, 0x43, 0xed, 0xcf, 0xac, 0x62,
    0xe4, 0xb3, 0x1c, 0xa9, 0xc9, 0x08, 0xe8, 0x95, 0x80, 0xdf, 0x94, 0xfa, 0x75, 0x8f, 0x3f, 0xa6,
    0x47, 0x07, 0xa7, 0xfc, 0xf3, 0x73, 0x17, 0xba, 0x83, 0x59, 0x3c, 0x19, 0xe6, 0x85, 0x4f, 0xa8,
    0x68, 0x6b, 0x81, 0xb2, 0x71, 0x64, 0xda, 0x8b, 0xf8, 0xeb, 0x0f, 0x4b, 0x70, 0x56, 0x9d, 0x35,
    0x1e, 0x24, 0x0e, 0x5e, 0x63, 0x58, 0xd1, 0xa2, 0x25, 0x22, 0x7c, 0x3b, 0x01, 0x21, 0x78, 0x87,
    0xd4, 0x00, 0x46, 0x57, 0x9f, 0xd3, 0x27, 0x52, 0x4c, 0x36, 0x02, 0xe7, 0xa0, 0xc4, 0xc8, 0x9e,
    0xea, 0xbf, 0x8a, 0xd2, 0x40, 0xc7, 0x38, 0xb5, 0xa3, 0xf7, 0xf2, 0xce, 0xf9, 0x61, 0x15, 0xa1,
    0xe0, 0xae, 0x5d, 0xa4, 0x9b, 0x34, 0x1a, 0x55, 0xad, 0x93, 0x32, 0x30, 0xf5, 0x8c, 0xb1, 0xe3,
    0x1d, 0xf6, 0xe2, 0x2e, 0x82, 0x66, 0xca, 0x60, 0xc0, 0x29, 0x23, 0xab, 0x0d, 0x53, 0x4e, 0x6f,
    0xd5, 0xdb, 0x37, 0x45, 0xde, 0xfd, 0x8e, 0x2f, 0x03, 0xff, 0x6a, 0x72, 0x6d, 0x6c, 0x5b, 0x51,
    0x8d, 0x1b, 0xaf, 0x92, 0xbb, 0xdd, 0xbc, 0x7f, 0x11, 0xd9, 0x5c, 0x41, 0x1f, 0x10, 0x5a, 0xd8,
    0x0a, 0xc1, 0x31, 0x88, 0xa5, 0xcd, 0x7b, 0xbd, 0x2d, 0x74, 0xd0, 0x12, 0xb8, 0xe5, 0xb4, 0xb0,
    0x89, 0x69, 0x97, 0x4a, 0x0c, 0x96, 0x77, 0x7e, 0x65, 0xb9, 0xf1, 0x09, 0xc5, 0x6e, 0xc6, 0x84,
    0x18, 0xf0, 0x7d, 0xec, 0x3a, 0xdc, 0x4d, 0x20, 0x79, 0xee, 0x5f, 0x3e, 0xd7, 0xcb, 0x39, 0x48,
];

/// 循环左移
#[inline(always)]
const fn rotl32(x: u32, n: u32) -> u32 {
    x.rotate_left(n)
}

/// 线性变换 L（加密用）
#[inline(always)]
const fn linear_l(b: u32) -> u32 {
    b ^ rotl32(b, 2) ^ rotl32(b, 10) ^ rotl32(b, 18) ^ rotl32(b, 24)
}

/// 线性变换 L'（密钥扩展用）
#[inline(always)]
const fn linear_l_prime(b: u32) -> u32 {
    b ^ rotl32(b, 13) ^ rotl32(b, 23)
}

// ============================================================
// T-table 预计算（编译期常量）
// ============================================================

/// T-table 0：处理最低字节（byte 0）
/// T0[b] = L(SBOX[b])
pub(crate) const T0: [u32; 256] = build_t_table(0);

/// T-table 1：处理次低字节（byte 1）
/// T1[b] = L(SBOX[b] << 8)
pub(crate) const T1: [u32; 256] = build_t_table(1);

/// T-table 2：处理次高字节（byte 2）
/// T2[b] = L(SBOX[b] << 16)
pub(crate) const T2: [u32; 256] = build_t_table(2);

/// T-table 3：处理最高字节（byte 3）
/// T3[b] = L(SBOX[b] << 24)
pub(crate) const T3: [u32; 256] = build_t_table(3);

/// T'-table 0：密钥扩展用
const TP0: [u32; 256] = build_tp_table(0);
const TP1: [u32; 256] = build_tp_table(1);
const TP2: [u32; 256] = build_tp_table(2);
const TP3: [u32; 256] = build_tp_table(3);

/// 编译期构建 T-table
const fn build_t_table(byte_pos: usize) -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let sbox_val = SM4_SBOX[i] as u32;
        let shifted = sbox_val << (byte_pos * 8);
        table[i] = linear_l(shifted);
        i += 1;
    }
    table
}

/// 编译期构建 T'-table（密钥扩展用）
const fn build_tp_table(byte_pos: usize) -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let sbox_val = SM4_SBOX[i] as u32;
        let shifted = sbox_val << (byte_pos * 8);
        table[i] = linear_l_prime(shifted);
        i += 1;
    }
    table
}

// ============================================================
// T-table 加速的变换函数
// ============================================================

/// T-table 加速的合成变换 T(x) = L(τ(x))
///
/// 将 4 次 S-box + L 变换合并为 4 次查表 + 3 次异或
#[inline(always)]
pub fn transform_t_ttable(a: u32) -> u32 {
    let b0 = (a & 0xFF) as usize;
    let b1 = ((a >> 8) & 0xFF) as usize;
    let b2 = ((a >> 16) & 0xFF) as usize;
    let b3 = ((a >> 24) & 0xFF) as usize;

    T0[b0] ^ T1[b1] ^ T2[b2] ^ T3[b3]
}

/// T-table 加速的密钥扩展变换 T'(x) = L'(τ(x))
#[inline(always)]
pub fn transform_t_prime_ttable(a: u32) -> u32 {
    let b0 = (a & 0xFF) as usize;
    let b1 = ((a >> 8) & 0xFF) as usize;
    let b2 = ((a >> 16) & 0xFF) as usize;
    let b3 = ((a >> 24) & 0xFF) as usize;

    TP0[b0] ^ TP1[b1] ^ TP2[b2] ^ TP3[b3]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 验证 T-table 结果与分步计算一致
    #[test]
    fn ttable_matches_step_by_step() {
        for &test_val in &[
            0x01234567u32,
            0x89ABCDEF,
            0xFFFFFFFF,
            0x00000000,
            0xdeadbeef,
        ] {
            // T-table 结果
            let ttable_result = transform_t_ttable(test_val);

            // 分步计算：先 τ 再 L
            let b0 = SM4_SBOX[(test_val & 0xFF) as usize] as u32;
            let b1 = SM4_SBOX[((test_val >> 8) & 0xFF) as usize] as u32;
            let b2 = SM4_SBOX[((test_val >> 16) & 0xFF) as usize] as u32;
            let b3 = SM4_SBOX[((test_val >> 24) & 0xFF) as usize] as u32;
            let tau_val = (b3 << 24) | (b2 << 16) | (b1 << 8) | b0;
            let step_result = linear_l(tau_val);

            assert_eq!(
                ttable_result, step_result,
                "T-table 与分步计算不一致 at {:#010x}",
                test_val
            );
        }
    }

    /// 验证 T'-table 结果与分步计算一致
    #[test]
    fn tprime_ttable_matches_step_by_step() {
        for &test_val in &[0x01234567u32, 0x89ABCDEF, 0xFFFFFFFF, 0x00000000] {
            let ttable_result = transform_t_prime_ttable(test_val);

            let b0 = SM4_SBOX[(test_val & 0xFF) as usize] as u32;
            let b1 = SM4_SBOX[((test_val >> 8) & 0xFF) as usize] as u32;
            let b2 = SM4_SBOX[((test_val >> 16) & 0xFF) as usize] as u32;
            let b3 = SM4_SBOX[((test_val >> 24) & 0xFF) as usize] as u32;
            let tau_val = (b3 << 24) | (b2 << 16) | (b1 << 8) | b0;
            let step_result = linear_l_prime(tau_val);

            assert_eq!(ttable_result, step_result);
        }
    }
}
