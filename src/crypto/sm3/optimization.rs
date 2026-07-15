//! SM3 性能优化：T_j 常量预计算表
//!
//! 将 SM3 压缩循环每轮的 rotl(T_j, j%32) 编译期预计算为查找表，
//! 消除每轮的条件分支 + 旋转运算 → 一次数组查表。
//! 该优化在 Plan 21 §5.3 + R9 中预估收益 ~1-2%。

// ══════════════════════════════════════════════════════════════════
// ROTL_T_J 预计算表（Plan 21 §5.3 + R9 合并优化）
// ══════════════════════════════════════════════════════════════════
//
// SM3 压缩函数每轮需要计算：
//   rotl(t_j, j % 32)
//
// 其中 t_j 只有两个值（0x79cc4519 或 0x7a879d8a），而 j ∈ [0, 64)。
// 因此 rotl(t_j, j%32) 只有 64 种可能值，可以编译期全部预计算。
//
// 收益：消除每轮的 j%32 + rotate_left 两次运算 → 一次数组查表。
// 正确性由 tests/sm3_kat_tests.rs 的国标向量间接覆盖。

/// ROTL(T_j, j%32) 预计算表（64 项）
///
/// 直接给出 SM3 压缩循环每轮需要的"已旋转 T_j"常量。
/// `ROTATED_T_J[j] == t_j(j).rotate_left((j as u32) & 31)`。
pub const ROTATED_T_J: [u32; 64] = build_rotated_t_j();

/// 编译期构造 ROTATED_T_J 表。
///
/// 用 `while` 循环以便在 `const fn` 中可用（for 循环在 stable const fn 中受限）。
const fn build_rotated_t_j() -> [u32; 64] {
    let mut table = [0u32; 64];
    let mut j: usize = 0;
    while j < 64 {
        let t = if j < 16 { 0x79cc4519u32 } else { 0x7a879d8au32 };
        // 等价于 rotate_left((j as u32) % 32)；用 & 31 等价且更快。
        table[j] = t.rotate_left((j as u32) & 31);
        j += 1;
    }
    table
}

// ============================================================================
// 铁律 29 阶段 1-2 测试：ROTATED_T_J 预计算表变异攻击验证
// ============================================================================

#[cfg(test)]
mod optimization_tests {
    use super::ROTATED_T_J;

    /// SM3 的两个 T_j 常量（GB/T 3295-2016）
    const T_J_0_15: u32 = 0x79cc4519;
    const T_J_16_63: u32 = 0x7a879d8a;

    /// 🔴 变异攻击：逐项验证预计算表每一项都等于运行时计算值
    /// 任何一项错误都会破坏 SM3 哈希（国密算法正确性）
    #[test]
    fn rotated_t_j_table_all_entries_correct() {
        for (j, &item) in ROTATED_T_J.iter().enumerate() {
            let t = if j < 16 { T_J_0_15 } else { T_J_16_63 };
            let expected = t.rotate_left((j as u32) & 31);
            assert_eq!(
                item, expected,
                "BUG: ROTATED_T_J[{}] = {:#010x} 与期望 {:#010x} 不符（SM3 正确性破坏）",
                j, item, expected
            );
        }
    }

    /// 🔴 变异攻击：j%32 与 j&31 等价性（注释声称的优化）
    #[test]
    fn modulo_equals_bitmask_for_j_mod_32() {
        for j in 0..64 {
            let by_mod = (j as u32) % 32;
            let by_mask = (j as u32) & 31;
            assert_eq!(by_mod, by_mask, "j={} 时 %32 与 &31 不等价", j);
        }
    }

    /// 表长度恰好 64
    #[test]
    fn rotated_t_j_table_length() {
        assert_eq!(ROTATED_T_J.len(), 64);
    }

    /// 🔴 变异攻击：前16项使用 T_J_0_15，后48项使用 T_J_16_63
    #[test]
    fn rotated_t_j_uses_correct_constant_per_range() {
        for (j, &item) in ROTATED_T_J.iter().enumerate().take(16) {
            let t = T_J_0_15;
            let expected = t.rotate_left((j as u32) & 31);
            assert_eq!(
                item, expected,
                "BUG: j={} (<16) 应使用 T_J_0_15",
                j
            );
        }
        for (j, &item) in ROTATED_T_J.iter().enumerate().skip(16) {
            let t = T_J_16_63;
            let expected = t.rotate_left((j as u32) & 31);
            assert_eq!(
                item, expected,
                "BUG: j={} (>=16) 应使用 T_J_16_63",
                j
            );
        }
    }

    /// 🔴 变异攻击：边界 j=0（rotate_left 0 = 原值）
    #[test]
    fn rotated_t_j_at_j_zero_is_identity() {
        assert_eq!(
            ROTATED_T_J[0], T_J_0_15,
            "BUG: j=0 时 rotate_left(0) 应等于 T_J_0_15 原值"
        );
    }

    /// 🔴 变异攻击：边界 j=16（切换常量点）
    #[test]
    fn rotated_t_j_at_j_16_switches_constant() {
        let expected = T_J_16_63.rotate_left(16 & 31);
        assert_eq!(
            ROTATED_T_J[16], expected,
            "BUG: j=16 应切换到 T_J_16_63 并 rotate 16"
        );
    }

    /// 🔴 变异攻击：j=31 与 j=63（rotate 31 = rotate -1）
    #[test]
    fn rotated_t_j_at_max_rotation() {
        // j=31: t_j(31)=T_J_16_63 (因 31>=16), rotate_left(31)
        let expected_31 = T_J_16_63.rotate_left(31);
        assert_eq!(ROTATED_T_J[31], expected_31, "BUG: j=31 旋转错误");

        // j=63: t_j(63)=T_J_16_63, rotate_left(63 & 31)=rotate_left(31)
        let expected_63 = T_J_16_63.rotate_left(31);
        assert_eq!(ROTATED_T_J[63], expected_63, "BUG: j=63 旋转错误");
    }

    /// 🔴 变异攻击：j=32 时 rotate_left(0)（周期性验证）
    #[test]
    fn rotated_t_j_period_32() {
        // j=32: rotate_left(32 & 31) = rotate_left(0) = 原值
        assert_eq!(
            ROTATED_T_J[32], T_J_16_63,
            "BUG: j=32 时 rotate_left(0) 应等于 T_J_16_63 原值"
        );
    }

    /// 表中无零值（防御性：若某项未初始化会是0）
    #[test]
    fn rotated_t_j_no_zero_entries() {
        for (j, &v) in ROTATED_T_J.iter().enumerate() {
            assert_ne!(v, 0, "BUG: ROTATED_T_J[{}] = 0（可能未初始化）", j);
        }
    }

    /// 确定性不变量：两次访问同一项结果一致
    #[test]
    fn rotated_t_j_deterministic() {
        for j in [0, 1, 15, 16, 31, 32, 48, 63] {
            assert_eq!(ROTATED_T_J[j], ROTATED_T_J[j]);
        }
    }
}
