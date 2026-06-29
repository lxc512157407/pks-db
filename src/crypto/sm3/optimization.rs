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
