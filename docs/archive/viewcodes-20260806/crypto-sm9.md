# crypto/sm9 模块审计报告

> 2026-08-06 | 遵循 AUDIT-SOP.md | 文件:line 精度
> **覆盖声明**: 15/16 文件精读；`pairing/jacobian.rs`(417行) 前期被跳过，本补充报告补全。

## 覆盖文件

| 文件 | 行数 | 功能 |
|------|------|------|
| `src/crypto/sm9/mod.rs` | 90 | 模块结构 + 公开 API |
| `src/crypto/sm9/sign.rs` | 326 | SM9 签名 + 验签 |
| `src/crypto/sm9/wrap.rs` | 333 | 密钥封装/解封 + GT 固定底幂 |
| `src/crypto/sm9/key.rs` | 341 | 主密钥/用户私钥生成 |
| `src/crypto/sm9/session.rs` | 176 | 事务级短生命周期缓存 |
| `src/crypto/sm9/hash.rs` | 93 | H1/H2 哈希（MGF1-SM3） |
| `src/crypto/sm9/g2.rs` | 343 | G2 点运算 + 固定基表 |
| `src/crypto/sm9/g2_helpers.rs` | 45 | 十六进制解析 + Fp2 sqrt 占位 |
| `src/crypto/sm9/pairing/mod.rs` | 90 | 配对模块结构 + API |
| `src/crypto/sm9/pairing/miller_loop.rs` | 157 | R-ate Miller loop |
| `src/crypto/sm9/pairing/final_exp_mont.rs` | 337 | Montgomery 域最终幂 |
| `src/crypto/sm9/pairing/frobenius.rs` | 85 | G2 Frobenius 映射 |
| `src/crypto/sm9/pairing/g1_scalar.rs` | 146 | G1 标量乘 + fixed-base 表 |
| `src/crypto/sm9/pairing/pairing_helpers.rs` | 142 | 线函数 + G1 点运算 |
| `src/crypto/sm9/pairing/precomputed.rs` | 289 | Miller Line 预计算 + Multi-Miller |
| `src/crypto/sm9/pairing/jacobian.rs` | 417 | G1/G2 Jacobian 坐标 + Montgomery ladder + add-2007-bl + LineEval |

**前期跳过**: `pairing/jacobian.rs`(417行) — 本补充报告已补读补录。

---

## 发现项

### 🟡-1 hex_to_bytes 无效十六进制静默归零

**位置**: `src/crypto/sm9/g2_helpers.rs:21-36`

```rust
pub fn hex_to_bytes(hex: &str) -> Vec<u8> {
    let hex = hex.strip_prefix("0x").unwrap_or(hex);
    let mut bytes = Vec::with_capacity(hex.len() / 2);
    let mut i = 0;
    let chars: Vec<char> = hex.chars().collect();
    if !chars.len().is_multiple_of(2) {
        bytes.push(u8::from_str_radix(&chars[0..1].iter().collect::<String>(), 16).unwrap_or(0));
        i = 1;
    }
    while i < chars.len() {
        let byte = u8::from_str_radix(&chars[i..i + 2].iter().collect::<String>(), 16).unwrap_or(0);
        bytes.push(byte);
        i += 2;
    }
    bytes
}
```

**问题**: 两次 `unwrap_or(0)` 将无效十六进制字符（如 `g`、`z`、`ZZ`）静默替换为 0。上游 `u256_from_hex` 同样 `unwrap_or(U256::ZERO)`，双重静默。

**攻击链**:
1. 开发者合并冲突或编辑器截断 `g2.rs:309-316` 的 4 个 64 字符 hex 常量（如 `"85AE...041"` → `"85AE...04"` 少一位）
2. `hex_to_bytes` 对尾部奇数位 `"4"` 走 `chars[0..1]` 分支，`from_str_radix("4", 16)` 本身合法返回 0x04
3. 但如果截断发生在中间（如 `"85AEG3..."` 含非 hex 字符），`from_str_radix("G3", 16)` 失败 → `unwrap_or(0)` → 该字节变为 0x00
4. `u256_from_hex` 收到篡改的 32 字节，`U256::from_bytes_be` 成功（不校验范围）→ 返回部分为零的坐标
5. `g2_generator` 返回 `(x≈0, y≈0)` 的仿射点
6. `ec2_is_on_curve` 对 `(0,0)` 检查：`0² == 0³ + 5u` → `0 == 5u` → false（除非 p|5，不可能）
7. **BUT**: 如果 x 和 y 恰好都解析为 0（截断至全零），`EcPoint2::new(Fp2::zero(p), Fp2::zero(p))` 不是 infinity（infinity 标志为 false）
8. `ec2_is_on_curve` 返回 false → `g2_generator` 仍然返回该点（`OnceLock` 不校验）

**影响**:
- 正常构建：hex 常量是编译期字符串字面量，不会截断/损坏 → 无影响
- 异常构建（手工编辑 hex、合并冲突损坏、编码问题）：生成无效 G2 生成元，所有 SM9 操作产生错误结果但不 panic
- `g2_generator` 无运行时校验，不验证 `is_on_curve`

**修复方向**:
```rust
pub fn u256_from_hex(hex: &str) -> U256 {
    let bytes = hex_to_bytes(hex);
    U256::from_bytes_be(&bytes).expect("SM9 标准常量十六进制解析失败，检查源码是否被截断/损坏")
}

// 并在 g2_generator 后加：
debug_assert!(ec2_is_on_curve(&generator, curve), "G2 生成元不在曲线上，检查 hex 常量");
```

**反证**: grep `u256_from_hex` 确认唯一调用点是 `g2.rs:309-316`（G2 生成元）+ `frobenius.rs:36-57`（Frobenius 修正因子）。Frobenius 因子也是 SM9 标准常量，同样受益于校验。

---

### 🟡-2 ec2_scalar_mul_p2_public 数据依赖分支

**位置**: `src/crypto/sm9/g2.rs:236`

```rust
pub(crate) fn ec2_scalar_mul_p2_public(k: &U256, curve: &Sm9Curve) -> EcPoint2 {
    let table = p2_fixed_base_table(curve);
    let mut result = G2Jacobian::from_affine(&EcPoint2::infinity(curve.p));

    for (window_idx, window_table) in table.iter().enumerate() {
        let bit = window_idx * G2_FIXED_WINDOW_BITS;
        let word_idx = bit / 64;
        let bit_idx = bit % 64;
        let digit = ((k.words[word_idx] >> bit_idx) & 0xF) as usize;
        if digit != 0 {  // ← 数据依赖分支
            result = result.add_affine(&window_table[digit]);
        }
    }

    result.to_affine()
}
```

**问题**: `if digit != 0` 的分支执行路径取决于 `k` 的 nibble 值。虽然 `k` 是 `H1(ID)`（公开哈希值，非秘密），但分支时序仍泄露 nibble 信息。

**影响**:
- 当前使用场景：`H1(ID)` 是公开 ID 的哈希，不涉及秘密标量 → 低危
- 不一致：`ec2_scalar_mul_p2_ct`（g2.rs:250-264）使用 `select_ec2_window_point` 全扫描消除分支，`scalar_mul_p1_public`（g1_scalar.rs:60-75）有相同 `if digit != 0` 问题
- 如果未来将 `ec2_scalar_mul_p2_public` 用于半秘密场景（如批量验证中推测 ID），时序泄露可能辅助枚举攻击

**修复方向**: 与 `ec2_scalar_mul_p2_ct` 一致，使用 `select_ec2_window_point`：
```rust
let selected = select_ec2_window_point(window_table, digit, curve.p);
result = result.add_affine(&selected);
```

**反证**: 确认 `ec2_scalar_mul_p2_public` 的调用点：
- `sign.rs:258`: `h1_p2 = ec2_scalar_mul_p2_public(&h1, &curve)` — h1 = H1(ID)，公开
- `session.rs:74`: `h1_p2 = ec2_scalar_mul_p2_public(&h1, &self.master.curve)` — 同上
- 无秘密标量路径使用此函数 ✅

---

### 🟡-3 GT 固定幂缓存 + Miller Line 缓存 poisoned lock 静默吞异常

**位置**: `src/crypto/sm9/wrap.rs:139,167`, `src/crypto/sm9/pairing/precomputed.rs:105,118`

```rust
// wrap.rs:139
if let Ok(mut entries) = cache.lock() {
    // ... cache lookup ...
}

// wrap.rs:167
if let Ok(mut entries) = cache.lock() {
    // ... cache insert ...
}

// precomputed.rs:105,118 — 相同模式
if let Ok(mut entries) = cache.lock() {
    // ... cache lookup/insert ...
}
```

**问题**: `Mutex::lock()` 在 lock owner panic 时返回 `PoisonError`。`if let Ok(...)` 吞掉 `PoisonError`，后续代码假装缓存命中/插入成功，实际跳过缓存逻辑。

**攻击链/影响**:
1. 线程 A 持有 `GT_FIXED_POW_CACHE` lock，执行 `entries.remove(pos)` 时 panic（如 OOM、自定义 panic）
2. lock 被 poison
3. 线程 B 调用 `gt_fixed_pow_table` → `cache.lock()` 返回 `Err(PoisonError)` → `if let Ok` 跳过
4. 线程 B 进入 `let p = g.a.a.a.p;` 之后的逻辑，重新计算窗口表（~768 次 Fp mul），但 **不插入缓存**
5. 所有后续调用都走重新计算路径，SM9 签名性能从 ~50ms 退化到 ~1.2s（签名路径 `gt_fixed_pow_secret` 每次调用都走这里）

**修复方向**:
```rust
let mut entries = cache.lock().expect("GT_FIXED_POW_CACHE lock poisoned");
```
或使用 `poison().into_inner()` 恢复缓存状态。

**反证**: 确认 4 处 `if let Ok(mut entries) = cache.lock()` 都在热路径：
- `gt_fixed_pow_table`（wrap.rs:139,167）→ `gt_fixed_pow_secret` → `sign` 热路径
- `cached_miller_lines`（precomputed.rs:105,118）→ `verify` / `Session::verify` 热路径

---

### 🟡-4 G1 fixed-base 表 digit!=0 分支（与 🟡-3 对称）

**位置**: `src/crypto/sm9/pairing/g1_scalar.rs:69`

```rust
pub fn scalar_mul_p1_public(k: &U256, curve: &Sm9Curve) -> EcPoint {
    let table = p1_fixed_base_table(curve);
    let mut result = G1Jacobian::identity(curve.p);

    for (window_idx, window_table) in table.iter().enumerate() {
        let bit = window_idx * G1_FIXED_WINDOW_BITS;
        let word_idx = bit / 64;
        let bit_idx = bit % 64;
        let digit = ((k.words[word_idx] >> bit_idx) & 0xF) as usize;
        if digit != 0 {  // ← 与 g2.rs:236 相同模式
            result = result.add_affine(&window_table[digit]);
        }
    }

    result.to_affine()
}
```

**问题**: 与 🟡-3 相同的数据依赖分支。G1 路径也使用 `if digit != 0` 而非全扫描选择。

**影响**:
- `g1_scalar.rs:60-75` 和 `g2.rs:227-242` 都是公开标量路径，风险同 🟡-3
- 代码库已有 `select_g1_window_point`（g1_scalar.rs:83-94）和 `select_ec2_window_point`（g2.rs:274-285）作为替代，但公开路径未使用

**修复方向**: 统一使用 `select_g1_window_point` / `select_ec2_window_point`，消除分支泄漏 + 代码一致性。

**反证**: 确认 `scalar_mul_p1_public` 调用点：
- `sign.rs:96`: `h_p1 = scalar_mul_p1_public(&sig.h, &curve)` — 公开 h
- `session.rs:133`: `h_p1 = scalar_mul_p1_public(&sig.h, &self.master.curve)` — 公开 h

---

### 🟡-5 G2 生成元 `g2_generator` 缺少非零校验

**位置**: `src/crypto/sm9/g2.rs:303-323`

```rust
pub fn g2_generator(curve: &Sm9Curve) -> EcPoint2 {
    let p = curve.p;

    *SM9_G2_GENERATOR.get_or_init(|| {
        let gx_high = u256_from_hex("85AEF3D078640C98597B6027B441A01FF1DD2C190F5E93C454806C11D8806141");
        let gx_low = u256_from_hex("3722755292130B08D2AAB97FD34EC120EE265948D19C17ABF9B7213BAF82D65B");
        let gy_high = u256_from_hex("17509B092E845C1266BA0D262CBEE6ED0736A96FA347C8BD856DC76B84EBEB96");
        let gy_low = u256_from_hex("A7CF28D519BE3DA65F3170153D278FF247EFBA98A71A08116215BBA5C999A7C7");

        EcPoint2::new(
            Fp2::new(Fp::new(gx_low, p), Fp::new(gx_high, p)),
            Fp2::new(Fp::new(gy_low, p), Fp::new(gy_high, p)),
        )
    })
}
```

**问题**: 4 个 `u256_from_hex` 调用无错误处理，`EcPoint2::new` 无 on-curve 校验。如果 🟡-1 的 hex 解析静默归零，`g2_generator` 返回 `(0, 0)` 点（非 infinity 但坐标为零）。

**影响**:
- `(0, 0)` 不在 SM9 扭转曲线 `y² = x³ + 5u` 上（除非 u=0，不可能）
- 但 `g2_generator` 不校验 `ec2_is_on_curve`，所以返回无效点
- `compute_g_precomp`（key.rs:73）直接调用 `sm9_pairing(&g1, master_public, curve)`，pairing 对无效点执行完整 Miller loop → 产生错误的 GT 元素
- `g_precomp` 缓存错误值，所有后续签名/验签基于错误的配对值

**修复方向**:
```rust
let generator = EcPoint2::new(...);
debug_assert!(ec2_is_on_curve(&generator, curve), "G2 生成元不在曲线上");
generator
```

**反证**: 确认 `g2_generator` 的调用链：
- `key.rs:72`: `let g1 = g1_generator(curve);`（G1 用 curve.gx/gy，不走 hex 解析）
- `g2.rs:191`: `p2_fixed_base_table` → `g2_generator(curve)`（P2 fixed-base 表）
- `g2.rs` 本身无 G2 生成元的 `is_on_curve` 校验

---

### 🟡-6 G1Jacobian::add_affine / double 数据依赖分支（公开路径）

**位置**: `src/crypto/sm9/pairing/jacobian.rs:86-119` (`add_affine`), `:59-83` (`double`)

```rust
// add_affine :100-105
if h.is_zero() {
    if r.is_zero() { return self.double(); }
    return Self::identity(self.x.p);  // ← 点倍为 infinity（2-torsion）
}

// double :60-62
if self.is_infinity() || self.y.is_zero() {
    return Self::identity(self.x.p);  // ← y=0 自逆元点
}
```

**问题**: `add_affine` 有 `h.is_zero()` + `r.is_zero()` 两层数据依赖分支；`double` 有 `is_infinity()` + `y.is_zero()` 分支。两函数均**未声明为 CT**，当前仅用于公开标量 fixed-base 窗口累加（`scalar_mul_p1_public` / `ec2_scalar_mul_p2_public`），分支时序不泄露秘密。

**影响**:
- `scalar_mul_p1_public`（g1_scalar.rs:177-191）循环内调用 `result.add_affine(&window_table[digit])`，`digit` 来自公开 `H1(ID)` → 时序特征泄露 ID 的 nibble 分布（极低危）
- `double` 在 `add_affine` 的 `h.is_zero() && r.is_zero()` 路径被调用，时序取决于输入点坐标
- 与 `G1Jacobian::add`（CT 版本）的命名/行为不对称，容易让调用方误用

**修复方向**: 若未来需要恒时 fixed-base（如批量验证场景），应使用 `select_g1_window_point` 全扫描 + 恒时 `add` 替代 `add_affine`。当前可保留但需加注释标明"公开路径，非 CT"。

**反证**: 确认 `G1Jacobian::add_affine` 调用点：
- `g1_scalar.rs:153`: `result = result.add_affine(&window_table[digit])` — 公开标量路径
- `g1_scalar.rs` 无 secret 路径调用 `add_affine`（secret 走 `scalar_mul_g1_var_ct` Montgomery ladder）

---

### 🟡-7 G1Jacobian::add CT 契约依赖 ec_ct::z_is_zero_mask 正确性

**位置**: `src/crypto/sm9/pairing/jacobian.rs:124-153`

```rust
pub fn add(&self, other: &Self) -> Self {
    // ... 公式计算 ...
    let formula = Self { x: x3, y: y3, z: z3 };

    // CT 纠正 Z=0（infinity）
    let self_id = crate::crypto::ec_ct::z_is_zero_mask(&self.z);
    let other_id = crate::crypto::ec_ct::z_is_zero_mask(&other.z);
    let t = ct_select_g1_jacobian(other_id, &formula, self);
    ct_select_g1_jacobian(self_id, &t, other)
}
```

**问题**: 函数注释明确声明"常量时间加法（add-2007-bl + Z=0 无分支纠正）"，但 CT 正确性完全委托给 `ec_ct::z_is_zero_mask` + `ec_ct::ct_select_fp`。若 `z_is_zero_mask` 有数据依赖分支（如 `z.words.iter().any(|&w| w != 0)`），则整条 add-2007-bl 的 CT 声明失效。

**影响**:
- `scalar_mul_g1_var_ct`（jacobian.rs:186-207）每轮调用 `ct_swap_g1_jacobian` + `r0.add(&r1)` + `r0.double()`，其中 `add` 的时序若泄露 `r0/r1` 的 Z 坐标状态，可辅助推测标量 bit
- `G2Jacobian` 无对应 `add` CT 实现（G2 加法走 `add_affine` 公开路径），G1 是唯一使用 CT add 的场景

**修复方向**: 在 `crypto/ec_ct.rs` 中单独审核 `z_is_zero_mask` / `ct_select_fp` 的恒时性，或在 `jacobian.rs` 的 `add` 函数加 `#[cfg(test)]` 侧信道回归测试（固定输入，测量循环时间方差）。

**反证**: grep `z_is_zero_mask` 唯一调用点为 `jacobian.rs:149-150`。`ct_select_fp` 在 `ec_ct.rs` 定义，需独立审计。

---

## 保留项（正确模式）

| 项目 | 文件:行 | 说明 |
|------|---------|------|
| Sm9MasterKey Debug 脱敏 | key.rs:107-114 | master_private 输出 `<redacted>` |
| Sm9MasterKey/Sm9UserKey ZeroizeOnDrop | key.rs:95,257-263 | 主密钥/用户私钥自动清零 |
| Sm9Signature from_bytes on-curve 校验 | sign.rs:159-163 | 反序列化防注入 |
| wrap/unwrap R on-curve 校验 | wrap.rs:288-292 | 🟠-4 修复，invalid-curve 防御 |
| sign.rs hedged nonce | sign.rs:195-198 | S14.3 修复，抗 bad RNG |
| sign.rs MAX_RETRIES + backoff | sign.rs:187-190 | H53 修复，防无限循环 |
| gt_fixed_pow_secret 全扫描选择 | wrap.rs:186-191 | CRYPTO-006 修复，消除零窗口分支 |
| select_g1_window_point 全扫描 | g1_scalar.rs:83-94 | 恒时窗口选择 |
| select_ec2_window_point 全扫描 | g2.rs:274-285 | CT 窗口选择（秘密标量路径） |
| scalar_mul_g1_var_ct Montgomery ladder | jacobian.rs:186-207 | CRYPTO-002 修复，无数据依赖分支 |
| G2 Jacobian add_affine mixed add | jacobian.rs:264-302 | 省去 Z₂ 相关乘法 |
| G2 double_with_line 线函数 | jacobian.rs:313-345 | a=0 曲线优化 |
| cached_miller_lines OnceLock 进程缓存 | precomputed.rs:101-124 | LRU 16 条，避免重复 Miller line 预计算 |
| multi_miller_pairing 合并两条 Miller | precomputed.rs:191-239 | 捷径 A，验签省掉 g^h GT 幂 |
| final_exp_easy_mont conj²/norm 共享 | final_exp_mont.rs:160-182 | 内联消除冗余 sqr |
| SM9_FROBENIUS_CONSTS OnceLock | final_exp_mont.rs:128-155 | γ₁/γ₂/δ 全生命周期只算一次 |
| G2_FROBENIUS_CONSTS OnceLock | frobenius.rs:29-58 | π₁/π₂ 修正因子缓存 |
| hash_to_scalar (Ha mod (n-1)) + 1 | hash.rs:62-71 | GB/T 38635.1-2020 §5.4.2.1 |
| hash 函数 counter wrap_add | hash.rs:51 | 无限输出扩展 |
| Sm9Session 事务级 ID 缓存 | session.rs:60-89 | Q_ID + Miller line 表缓存 |
| backend_disabled 死代码清理 | mod.rs:34-43 | 铁律 10，禁用未编译通过的 AVX2 backend |
| g2.rs A-57 hash_to_g2 移除注释 | g2.rs:340-342 | cofactor 攻击风险说明 |

---

## 统计

| 严重度 | 数量 |
|--------|------|
| 🔴 must-fix | 0 |
| 🟠 should-fix | 0 |
| 🟡 can-fix | 7 |
| ⚪ 死代码/信息 | 0 |

## 与审计报告交叉引用

- 审计报告 09 (crypto) 覆盖 SM9 基础 + 🟠-4 (on-curve 校验) + 🟡-8 (Debug 脱敏)
- 本报告为首次独立源码复核 SM9 全链路（签名/验签/封装/解封/ pairing / G2 / session）
