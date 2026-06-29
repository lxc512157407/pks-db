//! SM3 性能优化：T_j 常量预计算表
//!
//! 将 SM3 的 T_j 常量预计算为查找表，避免每次压缩循环都进行条件分支判断。
//! 此优化可带来约 1% 的性能提升（Plan 21）。

/// SM3 T_j 常量预计算表
///
/// T_j = 79cc4519 (0≤j≤15), 7a879d8a (16≤j≤63)
pub const T_J_TABLE: [u32; 64] = [
    0x79cc4519, 0x79cc4519, 0x79cc4519, 0x79cc4519, 0x79cc4519, 0x79cc4519, 0x79cc4519, 0x79cc4519,  // 0-7
    0x79cc4519, 0x79cc4519, 0x79cc4519, 0x79cc4519, 0x79cc4519, 0x79cc4519, 0x79cc4519, 0x79cc4519,  // 8-15
    0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a,  // 16-23
    0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a,  // 24-31
    0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a,  // 32-39
    0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a,  // 40-47
    0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a,  // 48-55
    0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a, 0x7a879d8a,  // 56-63
];

/// 优化的 T_j 查找函数（直接查表）
#[inline(always)]
pub(crate) const fn t_j_optimized(j: usize) -> u32 {
    // 安全性：j 在 0..63 范围内由调用方保证（压缩循环中）
    T_J_TABLE[j]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试优化版 T_j 与原始实现一致
    #[test]
    fn test_t_j_optimization() {
        use crate::crypto::sm3::core::t_j;

        for j in 0..64 {
            assert_eq!(
                t_j_optimized(j),
                t_j(j),
                "T_j[{}] 不一致：optimized={}, original={}",
                j,
                t_j_optimized(j),
                t_j(j)
            );
        }
    }

    /// 测试常量表数值正确性
    #[test]
    fn test_t_j_table_values() {
        // 前 16 个应该是 0x79cc4519
        for j in 0..16 {
            assert_eq!(T_J_TABLE[j], 0x79cc4519, "T_j[{}] 应该是 0x79cc4519", j);
        }

        // 后 48 个应该是 0x7a879d8a
        for j in 16..64 {
            assert_eq!(T_J_TABLE[j], 0x7a879d8a, "T_j[{}] 应该是 0x7a879d8a", j);
        }
    }
}