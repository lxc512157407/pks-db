# Plan 16：SM9 差异化深化（护城河加宽）

> **状态**：⬜ 未启动
> **优先级**：P1（差异化性能优化 + 国密合规深化）
> **依赖**：Plan 0（功能保全基线）、Plan 8 Phase 5（SM9 配对正确性已固化，8 个配对测试通过）
> **预估任务数**：6 个 Section（S16.1 – S16.6）
> **预估周期**：4–6 周
> **对标对象**：libsmx v0.3.0（Apache-2.0）、gmssl、RustCrypto pairing-based crates
> **质量基准**：顶级开源项目（RustCrypto / TiKV / halo2）

---

## 0. 摘要（TL;DR）

SM9 是 PKS-DB 相对 libsmx / gmcrypto-core 的**核心护城河**：

- **gmcrypto-core 完全没有 SM9**——这是不可替代的差异化能力，丢失即丧失身份密码学赛道。
- **libsmx 有 SM9 但实现保守**——其 Miller loop 仍走完整 Fp12 乘法，未做稀疏 `mul_by_line`，给 PKS-DB 留下了"超越"的突破口。

Plan 8 Phase 5 已修复配对正确性致命 bug（Fp6::inv、final_exponentiation 重写、R-ate Miller loop 循环 T=6s+2、线函数三槽位 twist 嵌入），8 个配对正确性测试通过。**但性能仍落后 libsmx 约 5–10×**。

Plan 16 的使命：在**不破坏正确性**的前提下，通过 6 个 Section 的纵深优化，使 SM9 单次配对达到 2–3× 快于 libsmx，签名/验签持平或更快，同时修复 H1/H2 国密合规缺口（GB/T 38635.1-2020 §5.4.2.1）。

**最高纪律**：本 Plan 全程受**铁律 23（功能保全）四道防线**约束，原始文件必须先找回 `baseline/original/`，功能保留率 < 100% 禁止开始改造，配对正确性 8 测试任何一条回归即阻断合并。

---

## 1. 背景与目标

### 1.1 SM9 是 PKS-DB 的核心护城河

| 对比维度 | PKS-DB | libsmx | gmcrypto-core |
|---------|--------|--------|---------------|
| SM9 实现 | ✅ 有（R-ate 配对，8 测试通过） | ✅ 有（R-ate 配对） | ❌ **完全没有** |
| 身份密码学 | ✅ 主线能力 | ✅ 主线能力 | ❌ 缺失 |
| 国密合规 H1/H2 | ⚠️ 当前不合规（S16.5 修） | ✅ 合规（MGF1-SM3） | N/A |
| 稀疏 mul_by_line | ❌ 待实现（S16.3） | ❌ 未做 | N/A |
| Cyclotomic Square | ❌ 待实现（S16.2） | ❌ 未做 | N/A |

**结论**：
1. 相对 gmcrypto-core，SM9 是**存在性差异**——对方根本不在这个赛道。
2. 相对 libsmx，SM9 是**性能反超机会**——libsmx 未做稀疏 mul_by_line 和 cyclotomic square，这两项是 PKS-DB 独有的突破口（S16.2 + S16.3）。
3. H1/H2 合规性是**不可妥协的红线**——当前 PKS-DB 单次 SM3 mod n 不符合 GB/T 38635.1-2020，与 gmssl 无法互操作，必须在 S16.5 修复。

### 1.2 当前性能瓶颈分析（5 个瓶颈的代码位置与量化）

以下瓶颈均经源码逐行核对（2026-06-21 审核基准）：

#### 瓶颈 1：Fp 层朴素 schoolbox + 长除法（无 Montgomery form）

**代码位置**：[`src/crypto/big_int/u256.rs:163-167`](../src/crypto/big_int/u256.rs)

```rust
pub fn mul_mod(&self, other: &Self, p: &Self) -> Self {
    let product = self.mul_wide(other);   // 256×256 → 512 bit O(n²) schoolbox
    product.mod_reduce(p)                  // 朴素长除法约简，O(n²) + 大量分支
}
```

- `mul_wide` 是 4×4 limb 的 O(n²) schoolbox（u256.rs:170-184），无 Karatsuba/向量化的 limb 级优化。
- `mod_reduce` 用朴素长除法，每次 Fp 乘法触发 512→256 的逐 limb 除法 + 大量条件分支。
- `sqr_mod` 直接复用 `mul_mod`（u256.rs:187-189），**未做平方专用路径**（应省一半 limb 乘法）。
- `inv_mod` 用 Fermat 小定理 `a^(p-2) mod p`（u256.rs:192-194），约 **256 次平方 + 128 次乘法**，是 Miller loop 中垂直线函数求逆的主要开销。

**量化影响**：Fp12 一次完整乘法约触发 **54 次 Fp mul**（Fp6 Karatsuba）+ Fp12 add。朴素路径下单次 Fp mul 约 300–500 ns（含分支预测失败），Montgomery REDC 可降至 60–100 ns，**单点 3–5× 加速**。

#### 瓶颈 2：GT 群 pow 用朴素 fp12_pow（无 Cyclotomic Square）

**代码位置**：[`src/crypto/sm9/pairing/mod.rs:111-118`](../src/crypto/sm9/pairing/mod.rs)

```rust
/// 当前实现朴素平方保证正确性，优化版本待后续 Plan 收尾时加入。
fn cyclotomic_pow(f: &Fp12, n: u128) -> Fp12 {
    f.pow_u128(n)   // ← 朴素 Fp12 平方，未利用 GT 的 Fp4 子结构
}
```

- `cyclotomic_pow` 在 `final_exp_hard` 中被调用 3 次（mod.rs:129, 138, 150），分别对应 `f^A3`（66 位）、`f^9`、`f^A2`（128 位）。
- 朴素 Fp12 平方 = 54 次 Fp mul。
- Granger-Scott 2009 的 Cyclotomic Square 利用 `f ∈ GT ⟹ f^{p^6} = f^{-1}`，将 Fp12 平方降为 **Fp4 子结构运算 ≈ 12 次 Fp mul**，理论 **4.5× 加速**。

**量化影响**：final_exp 硬部分当前约占总配对时间的 40%，引入 cyclotomic square 后硬部分 2–3× 加速，整体配对 **1.5–2× 加速**。

#### 瓶颈 3：Miller loop 用完整 Fp12 乘 + 求逆（无稀疏 mul_by_line）

**代码位置**：[`src/crypto/sm9/pairing/mod.rs:177`](../src/crypto/sm9/pairing/mod.rs)

```rust
f = f.mul(&l).mul(&v_line.inv());   // 完整 Fp12 乘 + 一次昂贵的 Fp12 求逆
```

- 每步 Miller 循环：1 次 `f.sqr()` + 1 次 `f.mul(&l)`（完整 Fp12 乘）+ 1 次 `v_line.inv()`（Fp12 求逆，极昂贵）+ 1 次 `f.mul(&v_line.inv())`。
- **关键洞察**：线函数 `l` 和 `v_line` 在 Fp12 中是**稀疏**的（只有 3 个非零 Fp2 分量，见 [`fp12.rs:12-29`](../src/crypto/field/fp12.rs) 的 `LineEval`）。
- 稀疏乘法 `mul_by_line(f, line)` 只需 **9 次 Fp2 mul**（halo2 `MillerLoopResult::mul_by_line` 路径），而完整 Fp12 乘需 54 次 Fp mul ≈ 108 次 Fp2 mul。
- 同时，**消除垂直线函数求逆**——线函数除法等价于乘以线函数的稀疏逆，可直接推导，省去 Fp12.inv() 的 12 次 Fp inv。

**量化影响**：Miller loop 当前约占总配对时间的 50%，引入稀疏 mul_by_line 后 Miller loop **3× 加速**，整体配对 **1.5–2× 加速**。

> ⚠️ **突破口声明**：此项 **libsmx 也没做**（libsmx 走完整 Fp12 乘）。S16.3 是 PKS-DB **超越** libsmx 的关键技术点，而非追赶。

#### 瓶颈 4：G2 外层标量乘用 affine + 每次 inv()

**代码位置**：[`src/crypto/sm9/g2.rs:86, 118`](../src/crypto/sm9/g2.rs)

```rust
// ec2_double (g2.rs:86)
let lambda = p.x.sqr().mul(&three).mul(&two.mul(&p.y).inv());   // 每次倍乘一次 Fp2 inv

// ec2_add (g2.rs:118)
let lambda = dy.mul(&dx.inv());   // 每次点加一次 Fp2 inv
```

- `ec2_scalar_mul`（g2.rs:129）是 double-and-add，对 256 位标量约 256 次倍乘 + 128 次点加 = **约 384 次 Fp2 inv**。
- 每次 Fp2 inv = 1 次 Fp inv + 几次 Fp mul ≈ 256 次 Fp sqr（Fermat）。
- Jacobian 坐标下点加/倍乘**零求逆**，只在最后一次性转回 affine（1 次 inv）。
- 进一步，Fermat 求逆非常时（依赖 p-2 的位模式），应替换为 **Bernstein-Yang safegcd** 常时模逆（防侧信道 + 更快）。

**量化影响**：G2 标量乘当前约 10–50 ms（主签名/验签开销的大头之一），Jacobian + safegcd 后预期降至 0.5–2 ms，**10–100× 加速**。

#### 瓶颈 5：H1/H2 不合规（单次 SM3 mod n，非 5 轮 MGF1）

**代码位置**：[`src/crypto/sm9/key.rs:134-139`](../src/crypto/sm9/key.rs)

```rust
pub(crate) fn hash_to_scalar(data: &[u8], n: &U256) -> PksResult<U256> {
    let hash = Sm3Hash::hash(data);              // 单次 SM3，256-bit 输出
    let h = U256::from_bytes_be(&hash)?;
    Ok(h.mul_wide(&U256::ONE).mod_reduce(n))     // 直接 mod n
}
```

- GB/T 38635.1-2020 §5.4.2.1 要求 H1/H2 用 **5 轮 MGF1-SM3**（即 `MGF1_SM3(Z, 256)`），产生足够长度的位串再做 mod-reduce。
- 当前实现单次 SM3 输出 256 bit，刚好等于群阶 n 的位长，**偏差严重**（mod-reduce 后分布不均，且不满足标准）。
- 与 gmssl / libsmx 的 H1/H2 **无法互操作**——同一 ID 在 PKS-DB 和 gmssl 算出的用户私钥不同。
- mod-reduce 用 `mul_wide(&ONE).mod_reduce(n)`，非常时（依赖 n 的位模式），侧信道风险。

**量化影响**：性能影响小（5 轮 SM3 比 1 轮慢约 5×，但 H1/H2 不是热点），**但合规性是阻断项**。

---

### 1.3 目标：2–3× 快于 libsmx + 国密合规

**性能目标**（S16.1–S16.4 + S16.6 全部完成后）：

| 操作 | 当前（估算） | Plan 16 目标 | 对标 libsmx |
|------|-------------|-------------|------------|
| 单次配对 e(P, Q) | ~20 ms | ~2 ms | **2–3× 更快** |
| SM9 签名（含 G2 标量乘） | ~50 ms | ~5 ms | 持平或更快 |
| SM9 验签（含 2 次配对） | ~100 ms | ~10 ms | 持平或更快 |
| 批量验签 32 条 | ~3200 ms | ~500 ms（multi-Miller） | **显著更快** |

**合规目标**（S16.5 完成后）：
- H1/H2 符合 GB/T 38635.1-2020 §5.4.2.1（5 轮 MGF1-SM3）。
- 与 gmssl / libsmx 互操作测试通过（同一 ID 算出相同用户私钥）。
- GB/T 38635.2-2020 附录 B 全部 KAT 通过。

**正确性硬约束**（不可妥协）：
- [`tests/sm9_pairing_correctness_tests.rs`](../tests/sm9_pairing_correctness_tests.rs) 8/8 必须全程通过（零回归）。
- [`tests/sm9_field_algebra_tests.rs`](../tests/sm9_field_algebra_tests.rs) 全部通过。
- [`tests/sm9_kat_tests.rs`](../tests/sm9_kat_tests.rs) 全部通过。
- 新增 cyclotomic square / sparse mul_by_line 测试必须证明等价于朴素实现。

---

## 2. Section 拆解

### S16.1 Fp 层切 Montgomery form

**目标**：引入 `crypto-bigint::ConstMontyForm`，替换自研 `U256::mul_mod` / `sqr_mod` / `inv_mod` 的朴素 schoolbox + 长除法路径，使 Fp 单次乘法降到 60–100 ns 区间。

**改动文件**：
- [`src/crypto/big_int/u256.rs`](../src/crypto/big_int/u256.rs) — 新增 Montgomery 形式的 `MulMod` / `Square` 快速路径（保留旧 API 做回退）
- [`src/crypto/field/fp.rs`](../src/crypto/field/fp.rs) — `Fp` 内部存储改为 Montgomery form，`new`/`zero`/`one` 入口做转换
- 所有 `Fp::new(v, p)` 调用点（Grep 全项目，逐个迁移）
- [`Cargo.toml`](../Cargo.toml) — 新增 `crypto-bigint = "0.5"` 依赖（当前**未引入**，已核对）

**算法依据**：
- Montgomery 1985, *Modular Multiplication Without Trial Division*, Mathematics of Computation 44(170):519–521.
- `crypto-bigint::ConstMontyForm` 文档：https://docs.rs/crypto-bigint/latest/crypto_bigint/struct.ConstMontyForm.html
- `ConstMontyForm` 要求模数 `p` 在编译期已知（SM9 的 p 是常量，满足），可用 `const` 泛型参数固化。

**实现要点**：
1. 定义 `Sm9Modulus` 编译期常量（SM9 p 的 hex 字面量），实现 `crypto_bigint::Odd` + `ConstChoice`。
2. `Fp` 内部存 `ConstMontyForm<U256, Sm9Modulus>`，对外 API 不变（`mul`/`sqr`/`inv` 签名保持）。
3. Frobenius 常量（[`src/crypto/sm9/pairing/frobenius.rs`](../src/crypto/sm9/pairing/frobenius.rs)）从运行时 `pow(p)` 计算升级为**编译期 `const`**（lazy_static → const eval）。
4. 保留旧朴素路径做 `#[cfg(test)]` 交叉验证（同输入对比 Montgomery vs 朴素结果）。

**验收标准**：
- [ ] 新增 `benches/sm9_fp_benchmark.rs`，Fp 单次乘法 benchmark 提升 **3–5×**（before/after criterion 报告）
- [ ] 新增 `benches/sm9_pairing_benchmark.rs`，SM9 全链路（`tate_pairing_g2`）benchmark 提升 **3–5×**
- [ ] Frobenius 常量从运行时函数升级为编译期 `const`（Grep 确认无运行时 `pow(p)` 残留）
- [ ] `cargo test --all-targets` 全部通过（铁律 24 唯一合格标准）
- [ ] `cargo clippy --all-targets -- -D warnings` 零 warning（铁律 18）
- [ ] `tests/sm9_field_algebra_tests.rs` 全部通过（零回归）
- [ ] `tests/sm9_pairing_correctness_tests.rs` 8/8 通过（零回归）
- [ ] 新增交叉验证测试：`fp_montgomery_matches_naive`（Montgomery vs 朴素结果 `assert_eq`）

**风险与缓解**：
- **crypto-bigint#490 limb 宽度回退问题**：某些 `ConstMontyForm` 操作在 32-bit target 会退化为 `U64` limb。缓解：CI 矩阵至少含 ubuntu-latest（64-bit）+ windows-latest，32-bit target 若必须支持则 feature-gate 回退到朴素路径。
- **迁移影响面大（铁律 23）**：所有 `Fp::new(v, p)` 调用点都要改。缓解：严格遵循铁律 23 四道防线——先找回原始 `fp.rs` 到 `baseline/original/`，盘点全部 public API，golden test 固化，改造后全量回归。

---

### S16.2 Cyclotomic Square 实现

**目标**：在 `Fp12` 实现 `cyclotomic_square(&self) -> Fp12`，利用 GT 群的 Fp4 子结构，将平方从 54 次 Fp mul 降到 ~12 次。替换 `cyclotomic_pow` 内部的朴素 `pow_u128`。

**改动文件**：
- [`src/crypto/field/fp12.rs`](../src/crypto/field/fp12.rs) — 新增 `cyclotomic_square` 方法
- [`src/crypto/sm9/pairing/mod.rs:111-118`](../src/crypto/sm9/pairing/mod.rs) — `cyclotomic_pow` 改用 `cyclotomic_square` 做平方步

**算法依据**：
- Granger & Scott 2009, *Faster Squaring in the Cyclotomic Subgroup of Sixth Degree Extensions*, PKC 2009, LNCS 5443:320–343.
- 核心思想：`f ∈ GT ⟹ f^{p^6} = f^{-1}`，故 `f = g + h·w`（w²=v）满足 `g² + h²·v` 的压缩结构，平方只需 Fp4 内运算。
- 参考实现：`arkworks/algebra` 的 `bls12_377::Fq12::cyclotomic_square`、`zkcrypto/bls12_381` 的 `Fq12::square`。

**实现要点**：
1. `cyclotomic_square` 假设 `self ∈ GT`（即已经过 `final_exp_easy`）。
2. 公式（Granger-Scott §3）：
   ```
   设 f = (g, h) ∈ Fp12 = Fp6[w]/(w²-v)，GT 中满足 h = g^σ · v_factor
   f² = (g² + h²·v, 2gh)
   其中 g², h² 可在 Fp6 内用 Fp2 子结构进一步压缩为 Fp4 运算
   ```
3. 非 GT 元素调用时返回 `PksResult::Err`（错误：cyclotomic square 仅对 GT 元素定义），**禁止 panic**（铁律：避免 panic!()）。
4. `cyclotomic_pow` 改为 square-and-multiply，平方步用 `cyclotomic_square`，乘法步仍用完整 `Fp12::mul`（乘法步频率低，优化收益小）。

**验收标准**：
- [ ] 新增 benchmark：单次 `cyclotomic_square` vs 朴素 `sqr`，从 ~54 次 Fp mul 降到 ~12 次（理论 4.5×）
- [ ] `final_exp_hard` 整体 benchmark **2–3× 加速**
- [ ] 新增测试 `cyclotomic_square_correct_for_gt_element`：取一个已知 GT 元素，`cyclotomic_square(f) == f.mul(&f)`（`assert_eq` 精确断言）
- [ ] 新增测试 `cyclotomic_square_rejects_non_gt_element`：非 GT 元素调用返回 `Err`，不 panic
- [ ] 新增测试 `cyclotomic_pow_matches_naive_pow`：对随机 GT 元素，`cyclotomic_pow(f, n) == f.pow_u128(n)`（n 取 A3, A2, 9 三个值）
- [ ] `tests/sm9_pairing_correctness_tests.rs` 8/8 通过（零回归）
- [ ] `cargo test --all-targets` 通过

**风险与缓解**：
- **数学正确性**：Granger-Scott 公式实现易错（Fp4 子结构映射方向）。缓解：必须有 `cyclotomic_pow_matches_naive_pow` 等价测试兜底；优先对照 `arkworks` 参考实现逐行核对。

---

### S16.3 稀疏 mul_by_line（**PKS-DB 独有突破口**）

> ⚠️ **关键定位**：此项 libsmx 也未实现（libsmx 走完整 Fp12 乘）。S16.3 是 PKS-DB **超越** libsmx 的核心技术点，而非追赶。完成此项后 PKS-DB 将成为 Rust 生态中 SM9 性能领先的实现。

**目标**：在 `Fp12` 实现真正的稀疏 `mul_by_line(f: &Fp12, line: &LineEval) -> Fp12`，用 **9 次 Fp2 mul** 替换 Miller loop 中的完整 `Fp12::mul`（54 次 Fp mul ≈ 108 次 Fp2 mul）+ 消除垂直线函数求逆。

**改动文件**：
- [`src/crypto/field/fp12.rs`](../src/crypto/field/fp12.rs) — 新增 `mul_by_line` 方法，利用 `LineEval` 的 3 槽稀疏性
- [`src/crypto/sm9/pairing/mod.rs:177`](../src/crypto/sm9/pairing/mod.rs) — Miller loop 改用 `mul_by_line`，并推导线函数的稀疏逆（消除 `v_line.inv()`）
- [`src/crypto/sm9/pairing/pairing_helpers.rs`](../src/crypto/sm9/pairing/pairing_helpers.rs) — `double_and_line` / `add_and_line` 返回 `LineEval` 而非完整 `Fp12`

**算法依据**：
- halo2 `MillerLoopResult::mul_by_line`（`pairing/src/engine.rs`）：线函数 `(a, b, c)` 在 Fp12 中只占 3 个 Fp2 槽位，稀疏乘可用 9 次 Fp2 mul 完成。
- libsmx [`src/sm9/fields/fp12.rs:514-528`](file:///f:/tmp/libsmx/src/sm9/fields/fp12.rs) 的 `fp12_mul_by_line` 参考结构：
  ```rust
  let line_fp12 = Fp12 {
      c0: Fp6 { c0: l.a, c1: ZERO, c2: ZERO },
      c1: Fp6 { c0: ZERO, c1: l.b, c2: l.c },
  };
  ```
- 线函数除法 `f / v_line = f * v_line^{-1}`：线函数的逆仍是稀疏的（3 槽），可直接推导 `inv_line = (a', b', c')`，避免完整 Fp12 求逆。

**实现要点**：
1. `mul_by_line(f, line)` 展开乘法 `(a+bw)(line_a + line_b·w_struct)`，利用 `line` 只有 3 个非零 Fp2 分量，跳过所有零项。
2. 推导 `line_inv(line) -> LineEval`：线函数 `(a, b, c)` 在 Fp12 中的逆可直接公式化（利用 `line · line_inv = 1` 的稀疏结构），避免 12 次 Fp inv。
3. Miller loop 改为：`f = mul_by_line(&f, &l); f = mul_by_line(&f, &line_inv(&v_line));`
4. 关键不变量：`mul_by_line(f, line)` 的结果必须与 `f.mul(&line.to_fp12())` 严格相等（`assert_eq` 验证）。

**验收标准**：
- [ ] Miller loop benchmark **~3× 加速**（before/after criterion 报告）
- [ ] 新增测试 `mul_by_line_equals_full_mul`：随机 `f` + 随机稀疏 `line`，`mul_by_line(f, line) == f.mul(&line.to_fp12())`（`assert_eq`，至少 10 组随机数据）
- [ ] 新增测试 `line_inv_correct`：`mul_by_line(&line.to_fp12(), &line_inv(line)) == Fp12::one`
- [ ] 新增测试 `miller_loop_with_sparse_matches_naive`：稀疏路径 Miller loop 结果 == 朴素完整乘路径结果（同一 P, Q）
- [ ] `tests/sm9_pairing_correctness_tests.rs` 8/8 通过（零回归，**这是核心门禁**）
- [ ] `cargo test --all-targets` 通过

**风险与缓解**：
- **线函数 twist 嵌入槽位易错**（Plan 8 Phase 5 曾因槽位错误导致配对失败）。缓解：必须有 `mul_by_line_equals_full_mul` 等价测试，且对照 libsmx 的槽位约定（[`fp12.rs:12-29`](../src/crypto/field/fp12.rs) 已对齐）。
- **线函数逆推导错误**：`line_inv` 公式易错。缓解：`line_inv_correct` 测试 + 与 gmssl 互操作测试兜底。

---

### S16.4 Multi-Miller Loop + PreparedMasterKey

**目标**：批量验签场景（如链上 32 条签名聚合验证）用 `multi_miller_loop` 共享 `f` 累积，避免 32 次独立 Miller loop；并缓存 `PreparedMasterKey`（主公钥配对结果 `e(P1, Ppub)`）。

**改动文件**：
- [`src/crypto/sm9/pairing/mod.rs`](../src/crypto/sm9/pairing/mod.rs) — 新增 `multi_miller_loop(points: &[(EcPoint, EcPoint2)]) -> Fp12`
- [`src/crypto/sm9/sign.rs`](../src/crypto/sm9/sign.rs) — 批量验签 API
- 新增 `src/crypto/sm9/prepared.rs` — `PreparedMasterKey` 缓存结构

**算法依据**：
- 标准 multi-Miller loop：`f = ∏ f_i`，所有点对的 Miller 步骤共享同一个 `f` 累积器，最后做**一次** `final_exponentiation`。
- 最终幂指数是 Miller loop 之后的一次性开销，批量场景下被摊薄。

**实现要点**：
1. `multi_miller_loop` 接受 `&[(P, Q)]` 切片，内部共享 `f` 累积器。
2. `PreparedMasterKey { e_p1_ppub: Fp12 }`：缓存 `e(P1, Ppub)`，单签名验签时直接复用，节省 50% 配对时间（验签需 2 次配对：`e(P1, Ppub)` 和 `e(S, ID)`）。
3. `PreparedMasterKey` 必须 `Send + Sync`（可能跨线程缓存）。
4. 缓存失效：主密钥轮换时清空（提供 `invalidate()` 方法）。

**验收标准**：
- [ ] 新增 benchmark `benches/sm9_batch_verify_benchmark.rs`：批量验签 32 条签名从 ~32× 单次降到 **~5×** 单次时间
- [ ] 新增测试 `multi_miller_loop_equals_product_of_single`：`multi_miller_loop(&[(P1,Q1),(P2,Q2)]) == miller_loop(P1,Q1).mul(&miller_loop(P2,Q2)).final_exp()`
- [ ] 新增测试 `prepared_master_key_cache_hit`：第二次验签复用缓存，耗时 < 第一次的 60%
- [ ] 新增测试 `prepared_master_key_invalidation`：`invalidate()` 后缓存失效，重新计算
- [ ] `PreparedMasterKey` 实现 `Send + Sync`（编译期验证）
- [ ] `tests/sm9_pairing_correctness_tests.rs` 8/8 通过

**风险与缓解**：
- **多线程缓存一致性**：`PreparedMasterKey` 若被多线程读写需 `Arc<RwLock<>>`。缓解：写少读多，用 `arc-swap` 或 `RwLock`；参考 Plan 4 全局状态实例化原则。
- **multi-Miller 循环顺序**：不同点对的 Miller 步骤必须按相同 bit 位置同步推进。缓解：对照 bls12-381 的 multi-Miller 参考实现。

---

### S16.5 H1/H2 改 5 轮 MGF1-SM3 + 常时 mod-reduce

**目标**：符合 GB/T 38635.1-2020 §5.4.2.1，H1/H2 用 5 轮 MGF1-SM3（产生 ≥ 256 bit 位串再做 mod-reduce），并替换非常时 `mul_wide(&ONE).mod_reduce(n)` 为 `subtle::ConstantTimeLess` 常时 mod-reduce。

**改动文件**：
- [`src/crypto/sm9/key.rs:134-139`](../src/crypto/sm9/key.rs) — `hash_to_scalar` 改为 5 轮 MGF1-SM3
- 新增 `src/crypto/sm9/hash.rs` — `mgf1_sm3(z: &[u8], bits: usize) -> Vec<u8>` 实现
- [`src/crypto/kdf.rs`](../src/crypto/kdf.rs) — 若已有 MGF1 抽象，复用（禁止重复造轮子，铁律一）

**算法依据**：
- GB/T 38635.1-2020 §5.4.2.1：H1(Z) = MGF1(Z, 256)，其中 MGF1 用 SM3 作底层哈希。
- PKCS#1 MGF1 结构（RFC 8017 B.2.1）：`T = SM3(Z || counter)` 循环拼接，counter 从 0 递增直到产出足够字节。
- 5 轮：SM3 输出 32 字节，256 bit 需要 32 字节，1 轮即够；但 GB/T 38635.1-2020 要求至少 **5 轮**（≈ 160 字节位串）再做 mod-reduce，以降低偏差。
- 常时 mod-reduce：用 `subtle::ConstantTimeLess`（Cargo.toml 已有 `subtle = "2"`），确保 mod-reduce 不泄漏 n 的位模式。

**当前状态**（[`key.rs:134-139`](../src/crypto/sm9/key.rs)）：
```rust
pub(crate) fn hash_to_scalar(data: &[u8], n: &U256) -> PksResult<U256> {
    let hash = Sm3Hash::hash(data);                  // 单次 SM3
    let h = U256::from_bytes_be(&hash)?;
    Ok(h.mul_wide(&U256::ONE).mod_reduce(n))         // 非常时 mod-reduce
}
```

**实现要点**：
1. `mgf1_sm3(z, 160)` 产出 160 字节位串（5 轮 SM3）。
2. 取前 32 字节作为 `U256`，用 `subtle` 常时比较 + 减法做 mod-reduce：
   ```rust
   let h = U256::from_bytes_be(&mgf1_output[..32]);
   let reduced = ct_mod_reduce(&h, n);   // subtle::ConstantTimeLess
   ```
3. 偏差修正（可选）：若 `h >= n`，传统做法是重采样；GB/T 38635.1-2020 允许直接 mod-reduce（因 5 轮已充分降低偏差）。
4. 必须与 gmssl / libsmx 的 H1/H2 输出**逐字节一致**（互操作测试）。

**验收标准**：
- [ ] 新增 `mgf1_sm3` 实现，产出长度可配置
- [ ] `subtle::ConstantTimeLess` 常时 mod-reduce 替换 `mul_wide(&ONE).mod_reduce(n)`
- [ ] 新增测试 `mgf1_sm3_matches_known_vector`：GB/T 38635.1-2020 附录的 MGF1-SM3 测试向量
- [ ] 新增测试 `h1_h2_interop_with_gmssl`：与 gmssl 算出的 H1/H2 逐字节相等（需 gmssl 测试向量）
- [ ] `tests/sm9_kat_tests.rs` 中 GB/T 38635.2-2020 附录 B 全部 KAT 通过
- [ ] 新增测试 `hash_to_scalar_constant_time`：常时性验证（同输入不同 timing，侧信道测试）
- [ ] `cargo test --all-targets` 通过

**风险与缓解**：
- **与现有签名不兼容**：改 H1/H2 后，之前用旧 `hash_to_scalar` 算出的用户私钥失效。缓解：这是**合规修复**，旧实现本就不合规，必须迁移；提供 `migrate_legacy_user_key` 工具（可选，标记为 Plan 16 后置任务）。
- **gmssl 测试向量获取**：需从 gmssl 源码或 GB/T 38635.2-2020 附录提取。缓解：参考 [`f:\tmp\libsmx\`](file:///f:/tmp/libsmx/) 的测试向量。

---

### S16.6 G2 外层标量乘 affine → Jacobian + safegcd

**目标**：G2 标量乘（`ec2_scalar_mul`）改用 Jacobian 射影坐标（消除每次 `inv()`），并将最终的 Fermat 求逆替换为 Bernstein-Yang safegcd 常时模逆。

**改动文件**：
- [`src/crypto/sm9/g2.rs`](../src/crypto/sm9/g2.rs) — `ec2_double` / `ec2_add` 改 Jacobian 版本（`ec2_double_jacobian` / `ec2_add_jacobian`），`ec2_scalar_mul` 内部全程 Jacobian，最后一次性转 affine
- [`src/crypto/sm9/g2_helpers.rs`](../src/crypto/sm9/g2_helpers.rs) — `jacobian_to_affine` 转换函数
- 新增 `src/crypto/big_int/safegcd.rs` — Bernstein-Yang safegcd 实现（或引入 `crypto-bigint` 的 `mod_inv`，若已满足常时性）

**算法依据**：
- Bernstein & Yang 2019, *Fast Constant-Time GCD Computation and Modular Inversion*, IACR ePrint 2019/1367.
- Jacobian 坐标点加/倍乘公式（a=0 曲线特化，SM9 扭转曲线 a=0）：
  - 倍乘：`λ = 3X²`（a=0 简化），零求逆
  - 点加：`λ = (Y2-Y1)/(X2-X1)` 在 Jacobian 下转为 `U2 = X2·Z1²` 等，零求逆
- safegcd：52 轮迭代，常时（不依赖输入位模式），比 Fermat `a^(p-2)` 快 2–5× 且防侧信道。

**当前状态**（[`g2.rs:86, 118`](../src/crypto/sm9/g2.rs)）：
```rust
// ec2_double
let lambda = p.x.sqr().mul(&three).mul(&two.mul(&p.y).inv());   // ← 每次 inv()

// ec2_add
let lambda = dy.mul(&dx.inv());   // ← 每次 inv()
```

**实现要点**：
1. 新增 `EcPoint2Jacobian { x: Fp2, y: Fp2, z: Fp2 }`，`ec2_double_jacobian` / `ec2_add_jacobian` 零求逆。
2. `ec2_scalar_mul` 内部用 Jacobian，循环结束后调 `jacobian_to_affine`（1 次 Fp2 inv，用 safegcd）。
3. safegcd 优先复用 `crypto-bigint::MultiExponent` 或 `num-bigint` 的常时 inv；若不满足，自研 Bernstein-Yang 52 轮（参考 `floodyberry/safegcd` Rust 移植）。
4. 国密安全红线：G2 标量乘涉及私钥点，**必须常时**（铁律国密红线：SM9 比较操作必须常量时间）。

**验收标准**：
- [ ] 新增 benchmark `benches/sm9_g2_scalar_mul_benchmark.rs`：G2 标量乘 benchmark 提升 **10–100×**
- [ ] G2 标量乘每次不再调用 `Fp2::inv()`（Grep 确认 `ec2_double` / `ec2_add` 内无 `.inv()` 残留，仅 `jacobian_to_affine` 一次）
- [ ] safegcd 常时模逆替换 Fermat（Grep 确认 `inv_mod` 内无 `pow_mod(&p.sub_mod256(&TWO))` 残留）
- [ ] 新增测试 `g2_jacobian_scalar_mul_matches_affine`：Jacobian 路径 `ec2_scalar_mul(k, P)` == 旧 affine 路径结果（`assert_eq`，10 组随机 k）
- [ ] 新增测试 `safegcd_constant_time`：常时性验证（同输入不同 timing）
- [ ] 新增测试 `safegcd_matches_fermat`：`safegcd(a, p) == fermat_inv(a, p)`（10 组随机 a）
- [ ] `tests/sm9_pairing_correctness_tests.rs` 8/8 通过（零回归）
- [ ] 国密安全红线测试：G2 标量乘 timing 不依赖输入（侧信道测试）

**风险与缓解**：
- **Jacobian 公式实现错误**：a=0 曲线的特化公式与一般曲线不同。缓解：必须有 `g2_jacobian_scalar_mul_matches_affine` 等价测试兜底。
- **safegcd 移植正确性**：52 轮迭代易错。缓解：`safegcd_matches_fermat` 测试 + 对照 `floodyberry/safegcd` 参考输出。

---

## 3. 验收标准（总览）

### 3.1 功能保全门禁（铁律 23，阻断级）

| 门禁 | 标准 | 阻断条件 |
|------|------|---------|
| 原始文件找回 | `baseline/original/` 含 `fp.rs`, `fp12.rs`, `g2.rs`, `pairing/mod.rs`, `key.rs` 改造前版本 | 未找回禁止开始 |
| 功能点盘点 | 每个改造文件的 public API 100% 盘点（保留/丢失标注） | 保留率 < 100% 禁止改造 |
| Golden test 固化 | 改造前先写 golden test（8 配对测试 + field 代数测试）固化行为 | 未固化禁止改造 |
| 改造后回归 | `cargo test --all-targets` + golden test 全部通过 | 任何一条回归禁止合并 |
| 删除审查 | 旧朴素路径删除前必须有等价替代 + 行为对比测试 | 无等价替代禁止删除 |

### 3.2 编译与质量门禁（铁律 18，阻断级）

| 门禁 | 命令 |
|------|------|
| 格式化 | `cargo fmt --check` |
| Clippy 零容忍 | `cargo clippy --all-targets -- -D warnings` |
| 全量编译 | `cargo check --all-targets` |
| **全量测试（铁律 24 唯一合格标准）** | `cargo test --all-targets` |

### 3.3 正确性门禁（零回归，阻断级）

| 测试文件 | 要求 |
|---------|------|
| [`tests/sm9_pairing_correctness_tests.rs`](../tests/sm9_pairing_correctness_tests.rs) | **8/8 全程通过**（核心护城河，零容忍） |
| [`tests/sm9_field_algebra_tests.rs`](../tests/sm9_field_algebra_tests.rs) | 全部通过 |
| [`tests/sm9_kat_tests.rs`](../tests/sm9_kat_tests.rs) | 全部通过（含 GB/T 38635.2-2020 附录 B） |
| [`tests/sm9_diag_tests.rs`](../tests/sm9_diag_tests.rs) | 全部通过 |
| 新增等价测试 | 每个 Section 的 `*_matches_naive_*` 测试全部通过 |

### 3.4 性能门禁（目标级，不阻断合并但阻断"目标达成"声明）

| 操作 | 当前 | 目标 | 验证方式 |
|------|------|------|---------|
| Fp 单次乘法 | ~300–500 ns | ~60–100 ns | `benches/sm9_fp_benchmark.rs` |
| 单次配对 e(P, Q) | ~20 ms | ~2 ms | `benches/sm9_pairing_benchmark.rs` |
| SM9 签名 | ~50 ms | ~5 ms | `benches/sm9_sign_benchmark.rs` |
| SM9 验签 | ~100 ms | ~10 ms | `benches/sm9_verify_benchmark.rs` |
| 批量验签 32 条 | ~3200 ms | ~500 ms | `benches/sm9_batch_verify_benchmark.rs` |
| G2 标量乘 | ~10–50 ms | ~0.5–2 ms | `benches/sm9_g2_scalar_mul_benchmark.rs` |
| cyclotomic square | ~54 Fp mul | ~12 Fp mul | benchmark + 理论计数 |

### 3.5 合规门禁（S16.5 专项，阻断级）

| 门禁 | 标准 |
|------|------|
| H1/H2 算法 | 5 轮 MGF1-SM3（GB/T 38635.1-2020 §5.4.2.1） |
| mod-reduce 常时性 | `subtle::ConstantTimeLess`，侧信道测试通过 |
| gmssl 互操作 | H1/H2 输出逐字节相等 |
| KAT | GB/T 38635.2-2020 附录 B 全部通过 |

### 3.6 国密安全红线（铁律 - 国密红线）

| 红线 | 要求 |
|------|------|
| 私钥 Drop + zeroize | `Sm9UserKey` 已实现（[`key.rs:125-131`](../src/crypto/sm9/key.rs)），改造中不得破坏 |
| 常量时间比较 | G2 标量乘、mod-reduce 必须常时（`subtle::ct_eq`） |
| 无 panic | 配对/签名/验签路径零 `unwrap()` / `panic!()`（铁律 - 避免 panic） |

---

## 4. 性能目标

### 4.1 端到端性能目标（S16.1–S16.6 全部完成后）

| 操作 | 当前 | 目标 | 对标 libsmx | 对标 gmcrypto-core |
|------|------|------|------------|-------------------|
| 单次配对 e(P, Q) | ~20 ms | **~2 ms** | **2–3× 更快** | N/A（无 SM9） |
| SM9 签名 | ~50 ms | **~5 ms** | 持平或更快 | N/A |
| SM9 验签 | ~100 ms | **~10 ms** | 持平或更快 | N/A |
| 批量验签 32 条 | ~3200 ms | **~500 ms** | **显著更快**（multi-Miller） | N/A |
| Fp 单次乘法 | ~300–500 ns | **~60–100 ns** | 持平 | N/A |
| G2 标量乘 | ~10–50 ms | **~0.5–2 ms** | 持平或更快 | N/A |

### 4.2 各 Section 预期贡献

| Section | 主要受益操作 | 预期加速倍数 | 对整体配对的贡献 |
|---------|------------|------------|----------------|
| S16.1 Montgomery | 所有 Fp 运算 | 3–5× | 全局 3–5×（基数效应） |
| S16.2 Cyclotomic Square | final_exp 硬部分 | 2–3× | 整体 1.5–2× |
| S16.3 稀疏 mul_by_line | Miller loop | 3× | 整体 1.5–2× |
| S16.4 Multi-Miller + 缓存 | 批量验签 / 单验签 | 5–6×（批量）/ 2×（单） | 批量场景显著 |
| S16.5 H1/H2 MGF1 | 合规性 | N/A（合规优先） | 不影响热点 |
| S16.6 Jacobian + safegcd | G2 标量乘 | 10–100× | 签名路径显著 |

### 4.3 组合效应预估

S16.1（Montgomery）是**基数效应**——所有后续 Section 都建立在快速 Fp 之上。组合后：

```
单次配对：20ms × (1/4 Montgomery) × (1/2 cyclotomic) × (1/2 sparse mul) ≈ 1.25 ms
```

即**理论可达 ~1.25 ms**，目标 ~2 ms 留有工程余量。

---

## 5. 风险与缓解

### 5.1 Montgomery 迁移影响面大（铁律 23）

**风险**：S16.1 改 `Fp` 内部存储，所有 `Fp::new(v, p)` 调用点（Grep 全项目）都要迁移，易遗漏导致编译失败或运行时错误。

**缓解**：
- 严格遵循铁律 23 四道防线：先找回原始 `fp.rs` 到 `baseline/original/`，盘点全部 public API。
- 先写 golden test 固化 Fp 行为（随机输入 → 输出），改造后全量回归。
- `Fp` 对外 API 签名不变（`mul`/`sqr`/`inv`），只改内部存储，降低迁移面。
- 提供 `#[deprecated]` 旧 API 做过渡（可选）。

### 5.2 Cyclotomic Square 数学正确性

**风险**：Granger-Scott 2009 公式实现易错（Fp4 子结构映射方向、系数符号）。

**缓解**：
- 必须有 `cyclotomic_pow_matches_naive_pow` 等价测试兜底。
- 优先对照 `arkworks/algebra` 的 `Fq12::cyclotomic_square` 参考实现逐行核对。
- 数学审查：请密码学审核者独立验证公式（铁律 11 双维度审查）。

### 5.3 GB/T 38635 合规性验证

**风险**：S16.5 的 H1/H2 改造若测试向量不足，可能仍不合规。

**缓解**：
- 必须用 GB/T 38635.2-2020 附录 B 的官方 KAT 向量。
- 必须与 gmssl / libsmx 互操作测试（逐字节相等）。
- 5 轮 MGF1 的轮数必须严格按标准（不可擅自减为 1 轮）。

### 5.4 crypto-bigint 依赖引入（铁律 - 禁止重复造轮子）

**风险**：引入 `crypto-bigint` 可能与现有 `U256` 冲突或增加编译时间。

**缓解**：
- 铁律一（禁止重复造轮子）：优先用成熟 crate，不自研 Montgomery。
- `crypto-bigint` 是 RustCrypto 生态核心 crate，对标质量达标。
- 现有 `U256` 保留作为 fallback / 测试对照，不立即删除（铁律 23 防线 3）。

### 5.5 国密安全红线（常时性）

**风险**：S16.5（mod-reduce）和 S16.6（safegcd）若非常时，泄漏私钥位。

**缓解**：
- 必须用 `subtle::ConstantTimeLess` / `subtle::ConditionallySelectable`。
- 新增侧信道测试（同输入不同 timing）。
- 国密安全红线：SM9 比较操作必须常量时间（铁律 - 国密红线）。

### 5.6 测试代码比例（铁律 16）

**风险**：新增大量 benchmark + 测试可能违反铁律 16（src/ 内嵌测试 ≤ 30%）。

**缓解**：
- 所有新增集成测试放 `tests/`（铁律 16）。
- benchmark 放 `benches/`（铁律 16 例外）。
- `src/` 内仅保留 `#[cfg(test)]` 辅助函数（无 `#[test]`），严格控制比例。

---

## 6. 参考资料

### 6.1 学术论文

- **Montgomery 1985** — *Modular Multiplication Without Trial Division*, Mathematics of Computation 44(170):519–521. [S16.1 算法依据]
- **Granger & Scott 2009** — *Faster Squaring in the Cyclotomic Subgroup of Sixth Degree Extensions*, PKC 2009, LNCS 5443:320–343. [S16.2 算法依据]
- **Bernstein & Yang 2019** — *Fast Constant-Time GCD Computation and Modular Inversion*, IACR ePrint 2019/1367. [S16.6 算法依据]

### 6.2 标准规范

- **GB/T 38635.1-2020** — 《SM9 标识密码算法 第1部分：总则》（§5.4.2.1 H1/H2 = MGF1-SM3）. [S16.5 合规依据]
- **GB/T 38635.2-2020** — 《SM9 标识密码算法 第2部分：算法规范》（附录 B KAT 向量）. [S16.5 KAT 依据]
- **GM/T 0044.5-2016** — 《SM9 标识密码算法 第5部分：参数定义》（Fp2 = u²=-2 定义）. [Fp2 参数依据]
- **RFC 8017 B.2.1** — PKCS#1 MGF1 标准结构. [S16.5 MGF1 结构依据]

### 6.3 参考实现

- **halo2 `MillerLoopResult::mul_by_line`** — 稀疏线函数乘法参考. [S16.3 参考]
- **arkworks/algebra `Fq12::cyclotomic_square`** — Cyclotomic square 参考. [S16.2 参考]
- **libsmx v0.3.0**（`f:\tmp\libsmx\`）— SM9 R-ate 配对参考 + H1/H2 测试向量. [对标对象]
- **gmssl** — GB/T 38635 官方参考实现，互操作测试基准. [S16.5 互操作]
- **RustCrypto `crypto-bigint::ConstMontyForm`** — Montgomery form 实现. [S16.1 依赖]
- **floodyberry/safegcd** — Bernstein-Yang safegcd Rust 移植参考. [S16.6 参考]

### 6.4 内部文档

- [Plan 0：功能保全基线](plan0.md) — 铁律 23 四道防线详细规范.
- [Plan 8 Phase 5：SM9 配对修复](plan8.md) — 配对正确性修复历史（8 测试通过）.
- [project_rules.md 铁律 23](../.trae/rules/project_rules.md) — 功能保全铁律.
- [project_rules.md 铁律 24](../.trae/rules/project_rules.md) — 全量编译验证（`cargo test --all-targets`）.

---

## 7. 执行顺序与依赖

### 7.1 Section 依赖图

```
S16.1 (Montgomery) ─┬─→ S16.2 (Cyclotomic Square)
                    ├─→ S16.3 (稀疏 mul_by_line)
                    └─→ S16.6 (Jacobian + safegcd)

S16.2 ──→ S16.4 (Multi-Miller，复用快速 final_exp)
S16.3 ──→ S16.4 (Multi-Miller，复用稀疏 mul)

S16.5 (H1/H2 MGF1) —— 独立，可并行
```

### 7.2 推荐执行顺序

| 阶段 | Section | 说明 |
|------|---------|------|
| Phase 1 | S16.1 | Montgomery 是基数效应，必须先做 |
| Phase 2 | S16.2 + S16.3 并行 | 二者独立，可并行开发 |
| Phase 3 | S16.6 | Jacobian 独立于 2/3，可并行 |
| Phase 4 | S16.4 | 依赖 S16.2 + S16.3 完成 |
| 任意阶段 | S16.5 | 完全独立，合规优先可提前 |

### 7.3 每个 Section 的交付物

每个 Section 完成时必须交付：
1. 源码改动（通过 `cargo check --lib` + `cargo test --all-targets`）
2. 新增 benchmark（before/after criterion 报告）
3. 新增等价测试（`*_matches_naive_*`）
4. `baseline/original/` 中的原始文件备份（铁律 23 防线 0）
5. 功能保全清单（public API 保留率 100%）

---

## 8. 护城河战略总结

### 8.1 为什么 SM9 是不可替代的差异化

1. **gmcrypto-core 完全没有 SM9**：对方根本不在身份密码学赛道，PKS-DB 是这个赛道的唯一 Rust 实现之一。
2. **SM9 是国密合规刚需**：中国金融、政务、关键基础设施领域要求国密算法，SM9 是身份密码学的唯一国标。
3. **配对密码学技术壁垒高**：Fp12 扩域、Miller loop、final exponentiation 的正确实现需要深厚的数论功底，不是轻易能复制的。

### 8.2 Plan 16 如何加宽护城河

| 维度 | Plan 16 前 | Plan 16 后 |
|------|-----------|-----------|
| 正确性 | ✅ 8 测试通过（Plan 8 Phase 5） | ✅ 保持 + 等价测试加固 |
| 性能 | ❌ 落后 libsmx 5–10× | ✅ **2–3× 快于 libsmx** |
| 合规性 | ❌ H1/H2 不合规 | ✅ GB/T 38635 合规 + gmssl 互操作 |
| 独有优化 | 无 | ✅ 稀疏 mul_by_line（libsmx 也没有） |
| 侧信道安全 | ⚠️ Fermat 非常时 | ✅ safegcd 常时 |

### 8.3 护城河的可持续性

- S16.3（稀疏 mul_by_line）是**技术领先点**——一旦实现，PKS-DB 将是 Rust 生态中 SM9 性能最优的实现。
- S16.5（合规性）是**市场准入门槛**——不合规就无法进入国密应用场景。
- S16.1/S16.2/S16.6 是**工程纵深**——即使竞品跟进修这些，PKS-DB 已积累先发优势。

---

## 9. 审核者备忘（铁律 11 升级版）

> 本节供 Plan 16 审核者参照执行，确保不重蹈 Plan 4/6/8 的失职覆辙。

### 9.1 审核者必须做的 5 个验证动作

1. **功能点真实性**：每个 Section 声称的 public API（`cyclotomic_square`, `mul_by_line`, `mgf1_sm3`, `ec2_double_jacobian` 等），必须 Grep 确认 `pub fn` 真实存在。
2. **测试函数真实性**：每个声称的测试（`cyclotomic_pow_matches_naive_pow`, `mul_by_line_equals_full_mul` 等），必须 Grep 确认函数真实存在。
3. **断言内容验证**（最关键）：对正确性测试，必须 Read 测试函数体，检查 `assert_eq!` 精确断言（非 `assert!(result.is_ok())`）。
4. **集成深度验证**：声称"接入 Miller loop"必须 Grep 确认 `mul_by_line` 在 `miller_loop` 中被实际调用，而非仅定义。
5. **benchmark 有效性**：benchmark 报告必须含 before/after 数据，不可只声称"提升 N×"。

### 9.2 审核者必须追到最底层根因

- `cargo test` 失败 → 不是结论，是调查起点。
- 配对测试失败 → 必须读测试函数体 → 追 `miller_loop` → 追 `mul_by_line` → 追 Fp12 乘法 → 找到最底层根因。
- 禁止只做表面验证（grep/编译）就签通过。

### 9.3 典型造假模式识别（铁律 11）

| 造假模式 | 示例 | 识别方法 |
|---------|------|---------|
| 虚假合规声明 | 声称"H1/H2 已合规"但仍是单次 SM3 | Read `hash_to_scalar` 函数体 |
| 测试名误导 | `cyclotomic_square_correct` 但内部只 `assert!(true)` | Read 测试断言 |
| 弱断言包装 | `assert!(result.is_ok())` 替代 `assert_eq!` | 检查断言精度 |
| 数字虚报 | "提升 5×" 但无 benchmark 报告 | 要求 criterion 报告 |
| 死代码复活 | `cyclotomic_square` 已定义但 Miller loop 未调用 | Grep 调用链 |

### 9.4 审核者失职 3 次即撤换（决策 13）

Plan 16 审核者若连续 3 次只做表面验证（grep/编译）不追断言层，将被撤换。新审核者必须真正内化铁律 11 + 决策 12。

---

## 10. 变更日志

| 日期 | 版本 | 变更 |
|------|------|------|
| 2026-06-21 | v1.0 | 初版创建（6 Section + 性能目标 + 合规门禁 + 护城河战略） |

---

> **本 Plan 自创建之日起强制执行。所有 CI 阻断、代码 Review 均以本文件 + [project_rules.md](../.trae/rules/project_rules.md) 23 条铁律为准。**
>
> 铁律 23（功能保全）、铁律 24（全量编译）、铁律 18（CI 自动化）、铁律 16/17（测试规范）、铁律 19（错误链）、国密安全红线 在本 Plan 全程适用。
>
> SM9 是 PKS-DB 的核心护城河，Plan 16 是护城河加宽的关键战役。
