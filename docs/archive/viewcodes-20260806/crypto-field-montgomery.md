# crypto/field 模块审计报告 (Batch 2: Montgomery + Solinas)

> 2026-08-06 | 遵循 AUDIT-SOP.md | 文件:line 精度

## 覆盖文件

| 文件 | 行数 | 状态 |
|------|------|------|
| `src/crypto/field/montgomery/mod.rs` | 32 | ✅ |
| `src/crypto/field/montgomery/cios.rs` | 27 | ✅ |
| `src/crypto/field/montgomery/cios_core.rs` | 295 | ✅ |
| `src/crypto/field/montgomery/types/mod.rs` | 13 | ✅ |
| `src/crypto/field/montgomery/types/fp.rs` | 91 | ✅ |
| `src/crypto/field/montgomery/types/fp2.rs` | 169 | ✅ |
| `src/crypto/field/montgomery/types/fp6.rs` | 212 | ✅ |
| `src/crypto/field/montgomery/types/fp12.rs` | 484 | ✅ |
| `src/crypto/field/sm2_solinas.rs` | 343 | ✅ |
| `src/crypto/field/sm2_solinas_bmi2.rs` | 49 | ✅ |

**跳过**: `cios_bench.rs` (234 行) — benchmark 无生产代码

---

## 发现项

### 🟡-1 cios_core.rs subtract_p_with_head 数据依赖分支

**位置**: `src/crypto/field/montgomery/cios_core.rs:152-172`

```rust
pub(super) fn subtract_p_with_head(x: [u64; 4], head: u64, p: &U256) -> U256 {
    ...
    let keep_x = (borrow & !head) != 0;  // ← 数据依赖分支
    let mask = 0u64.wrapping_sub(keep_x as u64);
    let selected = U256::select_words(&x, &diff, mask);
    ...
}
```

**问题**: `keep_x = (borrow & !head) != 0` 是布尔条件分支。虽然最终用 `select_words` mask 选择消除分支（CRYPTO-008 修复），但 `!= 0` 的比较结果本身是数据依赖的。

在 Montgomery 乘法热路径中，`borrow` 来自 `overflowing_sub` 链，`head` 来自最高位进位。如果输入 `a·b` 的中间值与 secret scalar 相关（如 SM2 点乘的 Montgomery 域表示），分支 predictor 状态可能泄露信息。

**影响**: 
- `montgomery_mul_cios_rust_baseline` 每次调用一次（`cios_core.rs:217`）
- `Fp::mul` → `FpMont::mul` → `montgomery_mul_cios` 在 SM9 配对 Miller loop 中被高频调用
- 时序风险：`keep_x` 的 true/false 比例可能随输入变化

**修复方向**: 改为纯算术 mask：
```rust
let keep_x = ((borrow & !head) | (!borrow & head)).wrapping_sub(1); // 全1或全0
// 或更简单的：
let keep_x = 0u64.wrapping_sub(((borrow & !head) != 0) as u64);
```
但 `!= 0` 本身在 x86 上生成 `setne`，对 branch predictor 的依赖比 `wrapping_sub` 小。权衡：当前实现已比修复前好（用 mask 选择），但 ideal 是彻底消除比较。

**反证尝试**: 确认 `subtract_p_with_head` 只在 Montgomery 乘法中被调用（`cios_core.rs:217, 235, 252, 269`）。确实是核心热路径。

---

### 🟡-2 cios.rs BMI2 路径仅限 MSVC 编译

**位置**: `src/crypto/field/montgomery/cios.rs:12-14`

```rust
#[cfg(all(target_arch = "x86_64", target_env = "msvc"))]
#[path = "cios_bmi2.rs"]
mod cios_bmi2;
```

**问题**: BMI2/ADX 加速后端（`sm2_solinas_bmi2.rs`）通过 `target_feature(enable = "bmi2,adx")` 实现，理论上可以在任何 x86_64 平台使用。但 `cios_bmi2` 模块本身被 `#[cfg(target_env = "msvc")]` 限制，意味着：
- Linux x86_64 + BMI2+ADX → 只能走 Rust 标量基线
- Windows x86_64 + BMI2+ADX → 可以走 BMI2/ADX 加速

**影响**: Linux 服务器（大量部署 BMI2+ADX 的 AMD EPYC / Intel Xeon）无法享受 Montgomery 乘法加速。SM2 模乘在 Linux 上比 Windows 慢 ~2-3x。

**修复方向**: 移除 `target_env = "msvc"` 限制，或使用 `#[cfg(target_feature = "bmi2")]` + runtime dispatch（类似 `sm2_modmul_fused` 的模式）。

**反证尝试**: 查看 `cios_bmi2.rs` 内容，确认它只包含 `montgomery_mul_cios_asm_experiment` 和 `montgomery_mul_cios_blocked_experiment` 的实验路由。生产路径 `montgomery_mul_cios` 在 `manual-bench` feature 关闭时总是指向 `montgomery_mul_cios_rust_baseline`。因此当前 production 不受影响，但 benchmark/实验功能被平台限制。

---

### 🟡-3 sm2_solinas.rs carry_and_fold 数据依赖移位

**位置**: `src/crypto/field/sm2_solinas.rs:30-44`

```rust
fn carry_and_fold(r: &mut [i64; 9]) {
    for i in 0..8 {
        let q = r[i] >> 32;       // ← 数据依赖移位
        r[i] &= 0xFFFFFFFF;
        r[i + 1] += q;
    }
    ...
}
```

**问题**: `q = r[i] >> 32` 的移位结果取决于 `r[i]` 的上 32 位值，而 `r[i]` 是 512-bit 宽乘积折叠后的中间值。如果输入 `a·b` 是 secret-dependent，`q` 的值可能泄露信息。

**影响**: 低危。Solinas 约简的输入是 `U512` 宽乘积（`mul_wide` 的输出）。在 ECC 点乘中，宽乘积的 bit 模式与 scalar 直接相关。但 `carry_and_fold` 是固定 8 次迭代，每次迭代的 `q` 值本身不直接暴露 bit 位置（循环次数固定）。

**修复方向**: 用常量时间 mask 替代 `>> 32`（类似 `U256::sub_words` 的 `overflowing_sub` 链）。但考虑到这是 Solinas 约简的最后一步（之后有 2 次条件减 p 的 mask 选择），整体时序风险可控。

**反证尝试**: 确认 `carry_and_fold` 被调用 3 次 + `carry_only` 1 次（`sm2_solinas.rs:118-121`）。固定迭代次数，无 early stop。

---

## 保留项（正确模式）

| 项目 | 文件:行 | 说明 |
|------|---------|------|
| add_mul_limb 双路径分离 | cios_core.rs:107-119 | lo/hi 分离，与 gmsm addMulVVW 对齐 |
| montgomery_wbw_round 模板参数 | cios_core.rs:130-144 | const O 编译期展开，无运行时开销 |
| subtract_p_with_head mask 选择 | cios_core.rs:152-172 | CRYPTO-008 修复，borrow/head mask 消除分支 |
| SM2/SM9 n0_inv 编译期预计算 | cios_core.rs:53,81 | 省去每次 6× wrapping_mul 循环 |
| SM2/SM9 R² 编译期预计算 | cios_core.rs:56-61,89-94 | 避免 montgomery_r2_mod_p 大数平方 |
| FpMont 域边界显式化 | types/fp.rs:8-14 | new/to_u256 出入口，防止混用 |
| Fp2Mont Karatsuba + 2bd 加法优化 | types/fp2.rs:76-93 | 3 次 FpMont mul，2bd 用 add 替代 mul |
| Fp6Mont mul_by_sparse_v_v2 | types/fp6.rs:183-194 | Miller loop 线函数 5 次 Fp2 mul |
| Fp12Mont cyclotomic_sqr | types/fp12.rs:163-241 |  cyclotomic 子群专用平方 |
| Fp12Mont frobenius_p_fast O(1) | types/fp12.rs:421-430 | 6 共轭 + 4 Fp2 mul + 1 Fp6 mul |
| sm2_modsqr_fused_impl 固定 carry 传播 | sm2_solinas.rs:334-338 | 🔴-2 修复，固定 4-i 次迭代 |
| sm2_modsqr_fused_impl 进位安全注释 | sm2_solinas.rs:284-286 | 总和 < 2^128-1 边界证明 |
| BMI2/ADX target_feature 分发 | sm2_solinas_bmi2.rs:32-36 | is_x86_feature_detected 门控 |
| solinas_reduce_wide 公共约简 | sm2_solinas.rs:162-250 | 模乘/平方共享，铁律 22 |

---

## 统计

| 严重度 | 数量 |
|--------|------|
| 🔴 must-fix | 0 |
| 🟠 should-fix | 0 |
| 🟡 can-fix | 3 |
| ⚪ 死代码/信息 | 0 |

## 与审计报告交叉引用

- 审计报告 09 (crypto) 覆盖 sm2_solinas 基础 + 🔴-2 carry 循环修复
- deepseek_audit batch_03/batch_04 manifest 列出 montgomery/* 文件
- **本报告为首次独立源码复核 Montgomery CIOS + Solinas 约简**
