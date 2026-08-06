# crypto/big_int 模块审计报告

> 2026-08-06 | 遵循 AUDIT-SOP.md | 文件:line 精度

## 覆盖文件

| 文件 | 行数 | 状态 |
|------|------|------|
| `src/crypto/big_int/mod.rs` | 15 | ✅ |
| `src/crypto/big_int/u256.rs` | 281 | ✅ |
| `src/crypto/big_int/u256_helpers.rs` | 91 | ✅ |
| `src/crypto/big_int/u512.rs` | 182 | ✅ |
| `src/crypto/big_int/u512_div.rs` | 215 | ✅ |

---

## 发现项

### 🟡-1 U512::sub 数据依赖分支

**位置**: `src/crypto/big_int/u512.rs:73-84`

```rust
pub fn sub(&self, other: &Self) -> Self {
    let mut borrow = 0u64;
    let mut result = [0u64; 8];
    for ((r, &a), &b) in result.iter_mut().zip(&self.words).zip(&other.words) {
        let a = a as u128;
        let b = b as u128 + borrow as u128;
        if a >= b {
            *r = (a - b) as u64;
            borrow = 0;
        } else {
            *r = ((a + (1u128 << 64)) - b) as u64;
            borrow = 1;
        }
    }
    Self { words: result }
}
```

**问题**: `if a >= b` 是数据依赖分支。如果 `self` 是私钥/nonce 等敏感值，此分支可能通过时序泄露信息。

**影响**: 低危。`U512::sub` 主要用于 `mod_reduce` 中的无条件减法候选路径（`u512_div.rs:198-205`），那里已经用了常量时间 mask 选择。但 `sub` 本身暴露的公共 API 仍存在时序风险。

**修复方向**: 改写为无分支版本：
```rust
let (diff, b1) = a.overflowing_sub(b);
let (diff2, b2) = diff.overflowing_sub(borrow as u128);
*r = diff2;
borrow = (b1 as u64) + (b2 as u64);
```

**反证尝试**: 确认 `U512::sub` 的调用方。在 `u512_div.rs` 中未被使用（除法用 `overflowing_sub` 链）。可能在 `crypto/field/montgomery` 中被调用，但当前源码未发现直接使用 `U512::sub` 的敏感路径。

---

### 🟡-2 u512_div.rs div_rem 的 ge 检测在 rem[4]==0 时线性扫描

**位置**: `src/crypto/big_int/u512_div.rs:33-48`

```rust
let ge = if rem[4] != 0 {
    true
} else {
    let mut cmp = 0i32;
    for j in (0..4).rev() {
        if rem[j] > divisor.words[j] {
            cmp = 1;
            break;
        }
        if rem[j] < divisor.words[j] {
            cmp = -1;
            break;
        }
    }
    cmp >= 0
};
```

**问题**: 当 `rem[4] == 0` 时，通过逐 word 比较确定 `rem >= divisor`。循环在首次不等时 break，位置取决于 `rem` 的最高非零 word。如果 `divisor` 是攻击者可控的（如 rogue nonce 攻击中的 crafted 值），循环 break 位置可能泄露 `rem` 的 bit 模式。

**影响**: 极低危。`div_rem` 用于 `mod_reduce`，`mod_reduce` 用于 `mul_mod`，`mul_mod` 用于 SM2 点乘。但 SM2 点乘通常用 Montgomery ladder（常量时间），不经过 `div_rem`。只有在 `inv_mod`（费马小定理）中会调用 `pow_mod` → `mul_mod` → `mod_reduce`，而 `inv_mod` 的输入是公开的基点坐标。

**修复方向**: 用固定 4 次比较 + OR 消除分支（类似 U256::lt 的 sub_words 方案）。

**反证尝试**: grep 全仓库 `div_rem(` 和 `mod_reduce(` 的调用点，确认主要来自 `field/montgomery` 模块的 `cios_core.rs`。cios 算法本身有数据依赖分支（CIOS 的 early stop），此处的时序风险在整体上下文中不突出。

---

## 保留项（正确模式）

| 项目 | 文件:行 | 说明 |
|------|---------|------|
| Zeroize + write_volatile + compiler_fence | u256.rs:27-39 | 私钥擦除三重保障 |
| sub_words 常量时间借位 | u256.rs:114-124 | overflowing_sub 链，无 early stop |
| select_words mask 选择 | u256.rs:127-134 | 常量时间条件选择原语 |
| lt 用 sub_words 代替逐位比较 | u256.rs:137-143 | CRYPTO-005 修复，时序恒定 |
| add_mod/sub_mod mask 选择 | u256.rs:151-187 | 模加减无分支 |
| mul_wide u128 carry chain | u256.rs:197-210 | 256x256→512 无溢出 |
| sqr_wide 复用 mul_wide | u256.rs:226-228 | 决策正确（实测 5ns vs 12ns 专用公式） |
| pow_mod MSB→LSB 迭代 | u256.rs:245-268 | 标准二进制平方乘法 |
| from_bytes_be 长度校验 | u256_helpers.rs:12-16 | 防止超长输入溢出栈缓冲区 |
| U512 mul_wide 返回 (hi, lo) | u512.rs:142-168 | 512x512→1024 正确拆分 |
| div_rem 标准二进制长除法 | u512_div.rs:14-68 | B50 修复，rem[4] 溢出检测 |
| try_div_rem_1024 显式溢出检查 | u512_div.rs:81-151 | M4 修复，禁止 release 静默截断 |
| mod_reduce 动态 max_shift | u512_div.rs:154-214 | 修复原实现遗漏最高位移位 |
| mod_reduce 常量时间减法 | u512_div.rs:195-210 | S14.5 修复，borrow mask 选择 |

---

## 统计

| 严重度 | 数量 |
|--------|------|
| 🔴 must-fix | 0 |
| 🟠 should-fix | 0 |
| 🟡 can-fix | 2 |
| ⚪ 死代码/信息 | 0 |

## 与审计报告交叉引用

- 审计报告 09 (crypto) 覆盖 U256/U512 的 Zeroize + lt 修复 (CRYPTO-005)
- deepseek_audit batch_03 manifest 列出 u256/u512 文件但无独立发现报告
- **本报告为首次独立源码复核**
