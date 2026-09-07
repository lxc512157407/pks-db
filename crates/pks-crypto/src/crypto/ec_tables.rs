//! 固定基 G 的预计算表（plan21 §6½ R7：8-bit 窗口）。
//!
//! 与 ec_jacobian.rs 的 4-bit 表独立存放，避免 ec_jacobian.rs 超出铁律 2 的
//! 400 行限制。本文件仅存预计算常量表，不含运算逻辑。
//!
//! **安全**：G 是公开标准常量，预计算无侧信道风险。表仅供固定基标量乘使用，
//! 秘密标量必须走 CT（常量时间）查表路径。

// 密码学核心模块：循环边界恒定（0..4 等），文件级豁免
#![allow(clippy::indexing_slicing)]
use super::ec::{EcPoint, Sm2Curve};
use super::ec_jacobian::JacobianPoint;
use std::sync::LazyLock;

/// 固定基 G 的 8-bit 窗口预计算表：table[i] = i*G（i=0..256，仿射坐标）。
///
/// 256 项 × 64 字节 = 16 KB，刚好卡在典型 L1 cache（32 KB）内。
/// 标量乘从 4-bit 的 64 次 add 降到 32 次 add，预期 kG 加速 ~1.5x。
///
/// 初始化成本：256 次 Jacobian mixed-add + 1 次 to_affine 批量转换。
/// 用单次累加 + 每步转仿射，避免维护 batch invert 的复杂度。
static SM2_G_TABLE_8BIT: LazyLock<[EcPoint; 256]> = LazyLock::new(|| {
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let p = curve.p;
    let mut table = [EcPoint::infinity(p); 256];

    // table[0] = O（无穷远点，CT 查表时映射为 Jacobian Z=0）
    table[0] = EcPoint::infinity(p);
    // table[1] = G
    table[1] = g;

    // table[i] = i*G（i=2..255），用 Jacobian 累加 + 每步转仿射
    // 每步 1 次 add_affine + 1 次 inv（256 次 inv 总开销 ~256μs，仅初始化一次）
    let mut acc = JacobianPoint::from_affine(&g);
    for i in 2..256u16 {
        acc = acc.add_affine(&g);
        table[i as usize] = acc.to_affine().unwrap_or_else(|| EcPoint::infinity(p));
    }

    table
});

/// 获取 8-bit 表的只读引用（LazyLock 触发首次初始化）。
pub(crate) fn g_table_8bit() -> &'static [EcPoint; 256] {
    &SM2_G_TABLE_8BIT
}

// ─────────────────────────────────────────────────────────────────
// SoA (Structure of Arrays) 静态表（plan21 §6½ R7 优化：消除每次调用
// ct_select_table_8bit 的栈分配 + EcPoint 解包开销）
// ─────────────────────────────────────────────────────────────────
//
// **优化 2**：用 [[u64; 4]; 256]（只存 v.words）替代 [Fp; 256]（v + p）。
// Fp 的 p 字段对所有 256 项都相同（SM2 素数），是冗余存储。
// 去掉 p 后：每项 64B → 32B，总 working set 2×256×32B = 16KB，完全装入 L1。
//
// **优化 1**：去掉 zs 数组（zs[i] 仅 i==0 时为 0，其余为 1）。
// 调用方用 ct_eq(idx, 0) 在末尾推导 z，节省 256 × 64B = 16KB cache 占用。
static SM2_G_TABLE_8BIT_SOA_X: LazyLock<[[u64; 4]; 256]> = LazyLock::new(|| {
    let table = g_table_8bit();
    let mut xs = [[0u64; 4]; 256];
    for i in 0..256 {
        xs[i] = table[i].x.v.words;
    }
    xs
});

static SM2_G_TABLE_8BIT_SOA_Y: LazyLock<[[u64; 4]; 256]> = LazyLock::new(|| {
    let table = g_table_8bit();
    let mut ys = [[0u64; 4]; 256];
    for i in 0..256 {
        ys[i] = table[i].y.v.words;
    }
    ys
});

/// 获取 8-bit SoA 表的两个数组只读引用（xs, ys），每项是 [u64; 4]（Fp.v.words）。
///
/// 一次性预计算后多次调用复用，避免每次 ct_select 重新构造 [Fp; 256] 拷贝。
/// 二分树折叠直接读 SoA 静态数组，cache 局部性优于每次构造栈数组。
///
/// **优化 1+2**：去掉 zs 数组 + 去掉冗余 p 字段。
/// SoA working set：3×256×64B = 48KB（超 L1）→ 2×256×32B = 16KB（完全装 L1）。
pub(crate) fn g_table_8bit_soa() -> (&'static [[u64; 4]; 256], &'static [[u64; 4]; 256]) {
    (&SM2_G_TABLE_8BIT_SOA_X, &SM2_G_TABLE_8BIT_SOA_Y)
}

// ═══════════════════════════════════════════════════════════════
// 单元测试（仅验证表初始化正确性，铁律 16：不依赖外部资源的私有测试可内嵌）
// ═══════════════════════════════════════════════════════════════
#[cfg(test)]
mod tests {
    use super::*;

    /// 验证 table[1] == G（生成元）
    #[test]
    fn g_table_8bit_index_1_is_generator() {
        let curve = Sm2Curve::params();
        let g = curve.generator();
        let table = g_table_8bit();
        assert_eq!(table[1].x.v, g.x.v, "table[1] 应等于生成元 G");
        assert_eq!(table[1].y.v, g.y.v, "table[1] 应等于生成元 G");
    }

    /// 验证 table[0] 是无穷远点
    #[test]
    fn g_table_8bit_index_0_is_infinity() {
        let table = g_table_8bit();
        assert!(table[0].is_infinity(), "table[0] 应为无穷远点");
    }

    /// 验证 table[2] == 2G（与 Jacobian double 一致）
    #[test]
    fn g_table_8bit_index_2_is_double_g() {
        let curve = Sm2Curve::params();
        let g = curve.generator();
        let p = curve.p;
        let dbl = JacobianPoint::from_affine(&g).double().to_affine();
        let table = g_table_8bit();
        let expected = dbl.unwrap_or_else(|| EcPoint::infinity(p));
        assert_eq!(table[2].x.v, expected.x.v, "table[2] 应等于 2G");
    }
}
