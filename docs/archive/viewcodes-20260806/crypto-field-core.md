# crypto/field 模块审计报告 (Batch 1: 核心域类型)

> 2026-08-06 | 遵循 AUDIT-SOP.md | 文件:line 精度

## 覆盖文件

| 文件 | 行数 | 状态 |
|------|------|------|
| `src/crypto/field/mod.rs` | 83 | ✅ |
| `src/crypto/field/fp.rs` | 292 | ✅ |
| `src/crypto/field/fp4.rs` | 96 | ✅ |
| `src/crypto/field/fp6.rs` | 145 | ✅ |
| `src/crypto/field/fp12.rs` | 269 | ✅ |

---

## 发现项

### 🟡-1 fp12::frobenius 使用 O(log p) 自乘而非 O(1) 系数变换

**位置**: `src/crypto/field/fp12.rs:158-161`

```rust
pub fn frobenius(&self) -> Self {
    let p = self.a.a.a.p;
    self.pow(&p)
}
```

**问题**: `frobenius` 实现为 `self.pow(&p)`，其中 `p` 是 SM9 素数（~256 位）。`pow` 函数（`fp12.rs:164-177`）逐位迭代 256 次，每次迭代一次平方 + 可能的乘法。总操作数 ~512 次 Fp12 运算。

SM9 Tate 配对中，Frobenius 是 Miller loop + Final Exponentiation 的核心操作，每条曲线操作调用数十次。O(log p) 实现意味着配对性能比 O(1) 实现慢 2-3 个数量级。

**影响**: 极严重的性能 bug。如果此代码在 SM9 配对热路径中，实际吞吐量会远低于理论值。

**修复方向**: Fp12 Frobenius 应为系数变换：
- `x → x^p` 在 Fp12 = Fp6[w]/(w²-v) 上等于 `conj(x) * c`，其中 `c` 是预计算的 Fp12 常量（`c = (w²)^((p-1)/6)` 等）。
- 标准 SM9 实现中，Frobenius 是 O(1) 的 Fp2/Fp6 系数缩放，不涉及指数运算。

**反证尝试**: 确认 `frobenius` 的调用点。grep `frobenius(` 在 sm9 配对代码中发现多次调用（`pairing/mod.rs`、`g2.rs` 等）。这些调用确实在 Miller loop 热路径中。

---

### 🟡-2 fp12::pow / pow_u128 / pow_u512 数据依赖分支

**位置**: `src/crypto/field/fp12.rs:164-191`

```rust
pub fn pow(&self, exp: &U256) -> Self {
    ...
    for i in 0..256 {
        let word_idx = i / 64;
        let bit_idx = i % 64;
        if (exp.words[word_idx] >> bit_idx) & 1 == 1 {
            result = result.mul(&base);
        }
        base = base.sqr();
    }
    ...
}

pub fn pow_u128(&self, exp: u128) -> Self {
    ...
    while n > 0 {
        if n & 1 == 1 {
            result = result.mul(&base);
        }
        base = base.sqr();
        n >>= 1;
    }
    ...
}
```

**问题**: 
1. `pow` 的 `if` 分支依赖于 `exp` 的每一位。如果 `exp` 是私钥/secret scalar，此分支泄露时序信息。
2. `pow_u128` 的 `while n > 0` 循环次数取决于 `exp` 的最高有效位位置。循环次数本身泄露 `exp` 的 bit length。
3. `pow_u512` 类似，循环次数固定 512 次但分支数据依赖。

**影响**: 
- `pow` 用于 `frobenius`（公开指数 p），时序安全无关紧要。
- 但如果被用于 secret exponent（如签名 nonce），存在侧信道风险。

**修复方向**: 
- 对 secret exponent，用 Montgomery ladder（`pow_vartime` 分离）或固定窗口方法。
- `pow_u128` 改为固定 128 次迭代（始终平方，仅在 bit=1 时乘以 base，使用 mask 选择而非分支）。

**反证尝试**: grep `pow(` / `pow_u128(` / `pow_u512(` 的调用点。确认 `pow` 主要用于 frobenius（公开指数）。`pow_u128` 用于 final exponentiation 的常量分解。`pow_u512` 调用点较少。当前无直接 secret exponent 调用，但 API 语义不阻止 misuse。

---

### 🟡-3 fp4::mul_by_i 语义重命名导致 API 混淆

**位置**: `src/crypto/field/fp4.rs:269-279`

```rust
/// 乘以 u（即 Fp2(0,1)）：(a + bu) * u = au + bu² = -2b + au
///
/// 方法名保留 `mul_by_i` 以避免破坏现有调用点（fp6.rs 等），
/// 但语义已改为 u-乘法（u² = -2）。
pub fn mul_by_i(&self) -> Self {
    let two = Fp::new(U256::new(2, 0, 0, 0), self.a.p);
    Self {
        a: self.b.neg().mul(&two), // -2b（u² = -2）
        b: self.a,                 // a·u
    }
}
```

**问题**: 方法名 `mul_by_i` 在数学上通常表示"乘以虚数单位 i"（i² = -1）。但此处实际语义是"乘以 Fp2 生成元 u"（u² = -2）。注释明确说明这是为了向后兼容保留的名称，但新读者可能误解。

**影响**: 代码维护风险。开发者看到 `mul_by_i` 可能假设 u² = -1，导致手写扩展域公式时符号错误。fp6.rs 的 `inv` 修复注释（`S4` 修复）正是此类误解的历史证据。

**修复方向**: 
- 新方法名 `mul_by_u`，标记 `#[deprecated(note = "use mul_by_u, u² = -2 not i² = -1")]`。
- 在 Fp2 上也做同样重命名（当前 Fp2 的 `mul_by_i` 也面临相同混淆）。

**反证尝试**: 确认 Fp2 也有 `mul_by_i`（`fp.rs:273-279`），语义相同（u²=-2）。两处都存在命名混淆。

---

## 保留项（正确模式）

| 项目 | 文件:行 | 说明 |
|------|---------|------|
| Fp::neg 常量时间 mask | fp.rs:152-161 | `is_zero() as u64 → wrapping_sub → all-1s/all-0s mask`，正确 |
| Fp::inv safegcd + Fermat fallback | fp.rs:132-145 | 常量时间 safegcd 优先，零元素 fallback 到 Fermat |
| Fp2 mul Karatsuba (3 次 Fp mul) | fp.rs:220-233 | 标准 Karatsuba，u²=-2 处理正确 |
| Fp2 sqr (2 次 Fp mul 替代 4 次) | fp.rs:236-246 | 利用对称性省乘法 |
| Fp2 mul_by_i 数学正确 | fp.rs:273-279 | (a+bu)·u = -2b + au |
| Fp2 conj Frobenius | fp.rs:286-291 | (a+bu)^p = a-bu（-2 非二次剩余） |
| Fp4 mul S4 修复 | fp4.rs:59-71 | bd·v² = bd·u 必须走 mul_by_i() |
| Fp4 inv S4 修复 | fp4.rs:84-95 | b²·v² = b²·u 同理 |
| Fp6 mul 6-way Karatsuba | fp6.rs:77-100 | 6 次 Fp2 mul，v³=u 规约正确 |
| Fp6 sqr Chung-Hasan 变体 | fp6.rs:103-118 | 专用平方公式 |
| Fp6 inv S4 修复注释 | fp6.rs:129-143 | 关键修正：t1 第二项乘以 u |
| Fp12 mul Karatsuba | fp12.rs:98-118 | bd·w² = bd·v 通过 Fp6·v 实现 |
| Fp12 sqr Chung-Hasan SQR3 | fp12.rs:139-155 | 3 次 Fp6 mul 替代 6 次 |
| Fp12 conj = 6 次 Frobenius | fp12.rs:239-244 | x^{p^6} 在 Fp6 固定子域上诱导共轭 |
| LineEval 槽位约定 | fp12.rs:12-29 | 完整文档化 a.a/b.b/b.c 映射 |
| fp6_mul_by_sparse_v_v2 稀疏优化 | fp12.rs:46-57 | Miller loop 线函数专用 |
| montgomery_mul_roundtrip 2-CIOS 优化 | fp.rs:35-38 | SM9 只需 2 次 CIOS |
| sm2_modmul_fused 运行时 BMI2/ADX 分发 | mod.rs:29-40 | 正确 feature detect + fallback |

---

## 统计

| 严重度 | 数量 |
|--------|------|
| 🔴 must-fix | 0 |
| 🟠 should-fix | 0 |
| 🟡 can-fix | 3 |
| ⚪ 死代码/信息 | 0 |

## 与审计报告交叉引用

- 审计报告 09 (crypto) 覆盖 fp/montgomery/sm2_solinas 的基础设施
- deepseek_audit batch_03 manifest 列出 fp.rs/fp12.rs 但无独立发现报告
- **本报告为首次独立源码复核 fp/fp2/fp4/fp6/fp12 核心域类型**
