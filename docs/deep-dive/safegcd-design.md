# Safegcd 模逆算法设计草稿（Plan 14 S14.6）

> **状态**：草稿（算法设计 + Rust 接口规范），等 S14.7 插件 crate 创建后落地实现。
> **位置**：`pks-plugin-sec-xinchuang/src/safegcd.rs`
> **算法来源**：Bernstein-Yang 2019（eprint 2019/266）
> **参考实现**：
> - [bitcoin-core/secp256k1 `src/modinv64_impl.h`](https://github.com/bitcoin-core/secp256k1/blob/master/src/modinv64_impl.h)（Peter Dettman 的实现，最权威）
> - [RustCrypto/crypto-bigint `modular/safegcd/`](https://docs.rs/crypto-bigint/latest/src/crypto_bigint/modular/safegcd/boxed.rs.html)
> - openHiTLS `crypto/bn/asm/safegcd`（国密合规对照源）

---

## 1. 为什么用 safegcd？

| 维度 | 当前 Fermat `pow(p-2)` | safegcd |
|------|----------------------|---------|
| 步数 | ~256 次平方+乘法 | **~724 divsteps**（分 12 轮，每轮 62 步） |
| 常量时间 | ✅（但慢） | ✅（**且快 4×**） |
| 抗时序攻击 | ✅ | ✅ |
| 信创加分 | ❌ 标配 | ✅ **加分项**（对标 openHiTLS） |

**学术依据**：Bernstein-Yang Theorem 11.2 证明 741 divsteps 对任意 256-bit 输入足够；secp256k1 实测 **724 步**即可（SM2 模数同量级）。

---

## 2. 算法核心思想

### 2.1 除法步骤（divstep）

传统的扩展欧几里得算法（EEA）每步做除法，商依赖输入大小 → **非常量时间**。

Bernstein-Yang 的洞察：只看 **最低有效位（LSB）** 和 **辅助状态 δ**，就能决定下一步操作。LSB 和 δ 的组合只有少数几种，**每种的处理都是固定常量时间**。

```
def divstep(f, g, delta):
    """单步 divstep，输入 f/g 的 LSB 和 delta"""
    if delta > 0 and g is odd:
        # 交换 + 减法：f, g = g, (g - f) / 2
        delta = 1 - delta
        # 条件取负基于 f 的低位
    else:
        # 只减法：g = (g + f*sign) / 2
        delta = 1 + delta
    return delta
```

关键性质：
- **无分支**：所有条件用位运算的"条件选择"实现（`ct_select`）
- **固定轮数**：256-bit 需要 `ceil(724 / 62) = 12` 轮，每轮 62 步
- **每步运算**：1 次条件交换 + 1 次条件加减 + 1 次右移（都是 O(1) 在 62-bit limb 上）

### 2.2 转换矩阵

每个 divstep 等价于一个 2×2 矩阵作用于 `(f, g)`。为了不每次更新大数 f/g，**累积矩阵**，最后一次性作用于原始输入。

12 轮后得到一个矩阵 `(u, v)`，其中 `u * 原始输入 ≡ ±2^744 (mod p)`。最后做：
1. 模 2^744 归约
2. 乘以 `2^744` 的模逆（预计算一次）
3. 条件取负（Jacobi 符号决定符号）

### 2.3 62-bit limb 表示

为了在 64-bit CPU 上用 `int64_t` 存储 + `u128` 做乘法，把 256-bit 拆为 5 个 62-bit limb：

```
value = sum(v[i] * 2^(62*i), i=0..4)
v[i] 是 int64_t（可为负，允许中间值溢出）
```

**为什么 62 而不是 64**：留 2 bit 给符号 + 加法进位，避免溢出处理。

---

## 3. Rust 接口设计

### 3.1 公开 API

```rust
//! safegcd 模逆实现（Bernstein-Yang 2019，eprint 2019/266）。
//!
//! 比 Fermat `pow(p-2)` 快约 4×，且天然常量时间。
//! 参考实现：bitcoin-core/secp256k1、RustCrypto/crypto-bigint、openHiTLS。

use pks_db::crypto::big_int::U256;
use pks_db::error::PksResult;

/// safegcd 模逆：计算 a^(-1) mod p。
///
/// ## 常量时间保证
/// - 迭代轮数固定为 12（256-bit 模数）
/// - 每步用条件选择（ct_select）替代分支
/// - 不依赖 a 的具体值，只读 LSB
///
/// ## 输入约束
/// - p 必须是奇素数（调用方保证，SM2/SM9 满足）
/// - a 在 [0, p) 范围内
/// - a = 0 时返回 0（与 Fermat 一致的行为）
///
/// ## 错误
/// - a >= p：返回 `PksError::CryptoError("输入超出模数范围")`
/// - p 为偶数：返回 `PksError::CryptoError("模数必须为奇素数")`
pub fn safegcd_modinv(a: &U256, p: &U256) -> PksResult<U256> {
    // 1. 预计算 p^(-1) mod 2^62
    // 2. 把 a 转为 62-bit limb 表示（5 个 int64）
    // 3. 12 轮 divstep（每轮 62 步）
    // 4. 矩阵作用于 a，得到结果 mod 2^744
    // 5. 归约 + 乘 2^(-744) mod p + 条件取负
    // 6. 返回 [0, p) 内的规范结果
    todo!("按 Bernstein-Yang §4 实现，见 docs/safegcd-design.md")
}
```

### 3.2 内部数据结构

```rust
/// 62-bit limb 表示的 256-bit 有符号整数。
/// 中间值允许为负，最终归约后保证非负。
#[derive(Clone, Copy, Debug)]
struct Signed62([i64; 5]);

/// 2×2 转换矩阵，作用于 (f, g) 向量。
/// 每轮 divstep 累积更新此矩阵。
#[derive(Clone, Copy, Debug)]
struct Matrix {
    u: Signed62,  // f 的系数
    v: Signed62,  // g 的系数
}

/// divstep 状态：(f, g, δ)
/// f/g 用低位追踪（高位的更新延迟到矩阵累积）
/// δ 是有符号偏移量
struct DivstepState {
    f: i64,       // 只追踪低 62 bit
    g: i64,
    delta: i64,   // 初始 1，范围 [-N, N]
    matrix: Matrix,
}
```

---

## 4. 实现分步（每步 ≤ 50 行，铁律 3）

### 步骤 1：预计算 `p^(-1) mod 2^62`

```rust
/// 计算 p^(-1) mod 2^62（Newton-Raphson 迭代，5 轮收敛）。
///
/// safegcd 每步需要这个逆元来把 f 的低位清零。
fn modinv_2_62(p: &U256) -> u64 {
    // Newton-Raphson 求 p 在 Z/(2^62) 中的乘法逆
    // 初始 x0 = p (mod 2^62)
    // 迭代 x_{n+1} = x_n * (2 - p * x_n) mod 2^62
    // 5 次迭代后 2^62 精度收敛
    todo!()
}
```

### 步骤 2：单轮 62-step divstep

```rust
/// 执行 62 个 divstep，更新转换矩阵。
///
/// 每步用条件选择（ct_select_i64）替代 if 分支：
/// - swap = (delta > 0) & (g 是奇数)：交换 (f, g) 和 (u, v)
/// - cond = -(f * g) & 1：决定 g 的更新方式
/// - g = (g + f * cond_sign) >> 1（右移，保持有符号）
/// - u, v 同步更新
///
/// 返回更新后的 state。
fn divstep_62(state: DivstepState, p_inv62: u64) -> DivstepState {
    // for _ in 0..62 {  // 展开为内联循环
    //     let swap = ct_select(1, 0, (state.delta > 0) & state.g.is_odd());
    //     ... 见 §4.1 完整伪代码
    // }
    todo!()
}
```

### 步骤 3：矩阵归约 + 最终修正

```rust
/// 把矩阵结果归约到 [0, p) 范围。
///
/// 步骤：
/// 1. 把 u（矩阵的 f 系数）转为标准 U256 表示
/// 2. 计算 u mod p（处理负数：加 p 直到非负）
/// 3. 乘以 2^(-744) mod p（预计算常量）
/// 4. 根据 Jacobi 符号条件取负
/// 5. 归约到 [0, p)
fn normalize_result(u: Signed62, p: &U256) -> U256 {
    todo!()
}
```

### 步骤 4：顶层组装

```rust
pub fn safegcd_modinv(a: &U256, p: &U256) -> PksResult<U256> {
    validate_inputs(a, p)?;

    // 特殊情况：a = 0 返回 0（与 Fermat 行为一致）
    if a.is_zero() {
        return Ok(U256::ZERO);
    }

    let p_inv62 = modinv_2_62(p);
    let mut state = DivstepState::new(a, p);
    let two_neg_744_inv = precompute_2_neg_744_inv(p);  // 可缓存

    // 固定 12 轮 × 62 步 = 744 divsteps（覆盖 724 理论上界 + 余量）
    for _ in 0..12 {
        state = divstep_62(state, p_inv62);
    }

    let result = normalize_result(state.matrix.u, p);
    Ok(result)
}
```

---

## 5. 常量时间关键点（防时序泄露）

| 操作 | 常量时间实现 | 禁止的反模式 |
|------|------------|-------------|
| 条件交换 | `ct_swap(a, b, mask)`（XOR-mask） | `if swap { swap(a, b) }` |
| 条件选择 | `ct_select(a, b, mask) = (a & ~mask) \| (b & mask)` | `if cond { a } else { b }` |
| 判断奇偶 | `g & 1` | `g % 2 == 0` |
| 右移 | `g >> 1`（算术右移，保持符号） | `g / 2` |
| 符号比较 | 位运算提取符号位 | `g >= 0`（编译器可能优化为分支） |

**铁律 9 红线**：禁止用 `if` / `match` 处理数据依赖的分支。所有条件用位运算的 mask 实现。

---

## 6. KAT 对照清单

| 测试名 | 输入 | 预期 | 对照源 |
|--------|------|------|--------|
| `safegcd_inv_1_matches_fermat` | a=1, p=SM2_P | 1 | Fermat `pow(p-2)` |
| `safegcd_inv_2_matches_fermat` | a=2, p=SM2_P | Fermat 结果 | Fermat |
| `safegcd_inv_generator_matches_fermat` | a=Gx, p=SM2_P | Fermat 结果 | Fermat |
| `safegcd_inv_random_1000_matches_fermat` | 1000 组随机 a, p=SM2_P | 全部匹配 | Fermat（≥1000 组） |
| `safegcd_inv_matches_openhitls_vector` | openHiTLS 公开测试向量 | openHiTLS 输出 | openHiTLS（S14.7 落地） |
| `safegcd_zero_input_returns_zero` | a=0, p=SM2_P | 0 | 行为一致 |
| `safegcd_inv_p_minus_1_matches_fermat` | a=p-1, p=SM2_P | Fermat 结果 | Fermat（边界） |

---

## 7. 与主 crate 集成方式

```rust
// src/crypto/field/fp.rs（修改，feature gate）
impl Fp {
    pub fn inv(&self) -> Self {
        #[cfg(feature = "sec-xinchuang")]
        {
            // 启用插件：走 safegcd（快 + 常量时间）
            crate::plugins::sec_xinchuang::safegcd::safegcd_modinv(&self.v, &self.p)
                .map(|v| Fp { v, p: self.p })
                .unwrap_or_else(|_| self.inv_fermat())  // 兜底（理论不会触发）
        }
        #[cfg(not(feature = "sec-xinchuang"))]
        {
            // 默认：Fermat 小定理（兼容老代码，行为不变）
            self.inv_fermat()
        }
    }

    /// Fermat 小定理模逆（保留为公开方法，供 fallback 和 KAT 对照）
    pub fn inv_fermat(&self) -> Self {
        Self {
            v: self.v.inv_mod(&self.p),
            p: self.p,
        }
    }
}
```

**铁律 23 防线**：
- 关闭 feature 时行为与改造前**完全一致**（Fermat 路径不变）
- 开启 feature 时走 safegcd，KAT 对照 Fermat 验证等价

---

## 8. 性能预期

| 操作 | Fermat (当前) | safegcd (预期) | 加速比 |
|------|-------------|---------------|--------|
| SM2 一次模逆 | ~256 次模乘 ≈ 180μs | ~744 divstep ≈ 45μs | **~4×** |
| SM2 一次签名 | 含 1 次模逆 | - | ~10% 总耗时降低 |
| SM9 一次配对 | 含多次模逆 | - | ~3-5% 总耗时降低 |

---

## 9. 落地检查清单（等 S14.7 插件 crate）

- [ ] `pks-plugin-sec-xinchuang/src/safegcd.rs` 实现
- [ ] `modinv_2_62` 预计算正确（KAT 对照 5 组模数）
- [ ] `divstep_62` 单轮实现，12 轮固定迭代
- [ ] `normalize_result` 归约到 [0, p)
- [ ] KAT 全部通过（见 §6 清单）
- [ ] dudect `|tau| < 0.20`（S14.5 bench 验证）
- [ ] `Fp::inv` feature gate 集成
- [ ] 关闭 feature 时 SM2/SM9 KAT 全量回归通过
- [ ] 函数长度 ≤ 50 行（铁律 3）
- [ ] 文件长度 ≤ 400 行（铁律 2）

---

## 10. 参考文献与版权

- **论文**：Bernstein, D. J.; Yang, A. "Fast constant-time gcd computation and modular inversion." IACR eprint 2019/266.
- **secp256k1 实现**：Peter Dettman, MIT License. [src/modinv64_impl.h](https://github.com/bitcoin-core/secp256k1/blob/master/src/modinv64_impl.h)
- **crypto-bigint 实现**：RustCrypto, Apache-2.0/MIT. [modular/safegcd/](https://docs.rs/crypto-bigint/latest/src/crypto_bigint/modular/safegcd/boxed.rs.html)
- **本项目实现**：不直接抄，按论文独立实现，KAT 对照 Fermat + openHiTLS
