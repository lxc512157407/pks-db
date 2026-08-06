# crypto/remaining (sm2/sm3/core) 审核报告  2026-08-07  单审  基线 637797c

## 0. 范围与基线

**审了什么**：`src/crypto/` 下未在 viewcodes INDEX.md 中单独注册的 21 个生产文件，涵盖：
- 顶层辅助：`mod.rs`、`kdf.rs`、`rng.rs`、`retry.rs`、`safegcd.rs`、`hedged_nonce.rs`、`constant_time.rs`
- SM2 子模块：`sm2/mod.rs`、`sm2/der_util.rs`、`sm2/encrypt.rs`、`sm2/gpu_verify.rs`、`sm2/key.rs`、`sm2/pkcs8.rs`、`sm2/sign.rs`、`sm2/spki.rs`
- SM3 子模块：`sm3/mod.rs`、`sm3/avx2.rs`、`sm3/core.rs`、`sm3/hash.rs`、`sm3/hash_helpers.rs`、`sm3/optimization.rs`

**没审什么**：测试文件（`#[cfg(test)]` 模块）、已单独注册的 crypto 子模块（ec-module、big_int、field-core、field-montgomery、sm4、sm9）。

**代码基线**：commit `637797c7e7e2e71e2e0e3e821e3e38e327c8e4b7`

**核验方式**：单人自审 + 自证伪，逐条 grep 全仓引用点，对每条 🟠/🟡 结论做反证尝试。

---

## 1. 保留勿动（经典组件）

| 组件 | file:line | 为什么是对的，不要动 |
|------|-----------|---------------------|
| `hedged_nonce::generate_hedged_nonce` | `hedged_nonce.rs:40-60` | 实现 IETF draft-irtf-cfrg-det-sigs-with-noise 标准 hedged nonce；确定性前缀 + 32 字节 CSPRNG 扰动；k=0 时用 1 替代（概率 2⁻²⁵⁶）；调用方 `sign.rs:68-86` 已有 16 次重抽兜底。 |
| `rng::fill_random` | `rng.rs:11-51` | 跨平台 CSPRNG：Windows BCryptGenRandom / Unix /dev/urandom；双端均失败时返回 Err 而非 panic 或静默降级；设计正确。 |
| `retry::crypto_retry` | `retry.rs:32-48` | 统一密码学重试框架：有限重试 + `crypto_retry_backoff` 指数退避 + `Option<PksError>` 区分可重试/致命错误；被 SM2/SM9 签名/加密复用。 |
| `constant_time::constant_time_eq` | `constant_time.rs:36-41` | 委托给 `subtle::ConstantTimeEq`（dalek-cryptography 维护），避免手写 XOR-OR 循环被编译器短路优化破坏；正确。 |
| `safegcd::safegcd_modinv` | `safegcd.rs:55-73` | crypto-bigint 0.7 Bernstein-Yang safegcd thin wrapper；已审计上游实现；自研替代方案已废弃（设计文档 safegcd-design.md）。 |
| `sm3/core.rs` compress | `core.rs:111-146` | SM3 压缩函数（GB/T 32905-2016）：前 16/后 48 轮拆分消除 FF/GG 分支；W'[j] 即时计算省栈；ROTATED_T_J 编译期预计算；实现正确。 |
| `sm3/optimization.rs` ROTATED_T_J | `optimization.rs:24-39` | `const fn` 编译期构造 64 项旋转常量表；8 项变异攻击测试覆盖（含 j=0/16/31/32/63 边界）。 |
| `sm3/hash_helpers.rs` HMAC-SM3 | `hash_helpers.rs:11-42` | RFC 2104 HMAC 标准实现，SM3 作底层哈希；ipad/opad 正确构造；实现正确。 |
| `sm3/avx2.rs` compress_8_blocks | `avx2.rs:228-274` | Intel SHA-256 multi-buffer 风格 SM3 AVX2；`#[target_feature(enable = "avx2")]` + 运行时 `is_x86_feature_detected!` 双重保护；SIMD 宏设计避免 target_feature 传播链。 |
| `sm2/encrypt.rs` invalid-curve 防御 | `encrypt.rs:92-109` | 解密前 `c1.is_infinity() || !curve.is_on_curve(&c1)` 双重检查；注释含完整反证尝试（Montgomery ladder 不验证点、MAC 成功/失败即预言机、U256 不 panic）；正确。 |
| `sm2/pkcs8.rs` OID 验证 | `pkcs8.rs:118-130` | PKCS#8 导入时 `parse_algorithm_identifier` 解析 AlgorithmIdentifier 并严格比较 OID == SM2_OID_DER；防止跨算法密钥混淆；已修复。 |
| `sm2/spki.rs` OID 验证 | `spki.rs:84-96` | SPKI 导入时同理验证 OID；已修复。 |
| `sm2/key.rs` ZeroizeOnDrop + has_private | `key.rs:21-55` | `ZeroizeOnDrop` 自动擦除私钥；`has_private` 标志防止 SPKI public-only keypair 误用于签名；`OnceLock` 缓存 ZA/(1+d)⁻¹/-d/P 表。 |
| `sm2/sign.rs` compute_r_s | `sign.rs:160-206` | 纯函数签名核心数学：k∈[1,n-1]、r≠0、r+d≠0、s≠0 四次合法性检查；CSE 消除 (1+d)⁻¹ 和 -d；实现正确。 |

---

## 2. 必须修 (🔴)

无。

---

## 3. 应该修 (🟠)

### 🟠-1：KDF 输入缓冲区未零化，共享秘密明文残留堆上

**现象**（代码）：

```rust
// kdf.rs:28-31
let mut input = Vec::with_capacity(key_material.len() + 4);
input.extend_from_slice(key_material);   // key_material = Sx || Sy（共享秘密）
input.extend_from_slice(&counter.to_be_bytes());
```

`input` 在 KDF 循环结束后通过 `Vec::default Drop` 释放，不保证内存内容被覆盖。共享秘密 Sx||Sy 在堆上明文残留，直到分配器复用该内存页。同理 `sm2/encrypt.rs:41`：

```rust
// encrypt.rs:41
let kdf_input = [s.x.v.to_bytes_be().to_vec(), s.y.v.to_bytes_be().to_vec()].concat();
```

**根因**：`kdf()` 是纯函数（参数 `&[u8]`，返回 `Vec<u8>`），不持有任何生命周期约束。调用方在 `kdf()` 返回后无法再接触 `input` 缓冲区，故调用方也无法零化它。当前无任何机制（`Zeroizing<Vec<u8>>`、`zeroize` trait、手动 `fill(0)`）清除共享秘密。

**影响面**：

- **触发条件**：常规 SM2 加密/解密/ECDH 操作即触发，每次调用都会在堆上残留 64 字节（Sx||Sy）。
- **攻击面**：cold boot 攻击（内存物理残留）、进程内存 dump、同一进程内恶意 crate 通过 allocator 重用读取。概率低但对安全关键场景（数据库静态加密密钥派生链路）不可接受。
- **当前可达性**：✅ 常规 SM2 加密/解密/密钥交换路径直接触发。

**修复方向**：

方案 A（推荐）：`kdf()` 内部用 `zeroize::Zeroizing<Vec<u8>>` 包裹 `input`，Drop 时自动清零；或至少在 `result.truncate` 后、返回前调用 `input.fill(0)`。

方案 B：API 改为接受 `impl zeroize::ZeroizeOnDrop + AsRef<[u8]>`，但会引入泛型复杂度，与当前简洁 API 设计不符。

**工作量**：小（2 处修改 + 引入 `zeroize` 依赖已存在）。

**副作用**：无功能变化；`fill(0)` 增加 O(n) 开销但 n ≤ 36 字节，可忽略。

**反证尝试**：

| 反证动作 | 结果 |
|----------|------|
| `Vec<u8>` 的 Drop 实现是否调用 `dealloc` 前清零？查 Rust std `vec.rs` Drop impl | 推翻失败 → Vec Drop 仅调用 `dealloc`，不写零 |
| `s.x.v` 和 `s.y.v`（`U256`）是否在 `encrypt.rs` 函数返回前被零化？ | 推翻失败 → `s` 是局部变量，函数返回时栈帧弹出，但 `kdf_input` 是堆上 Vec，不受影响 |
| `Sm2KeyPair` 的 `ZeroizeOnDrop` 是否覆盖 `s`？ | 推翻失败 → `s` 是 `EcPoint`，不在 `Sm2KeyPair` 内，是 `scalar_mul_ct` 的返回值 |

---

## 4. 可以修 (🟡)

### 🟡-1：`gpu_verify.rs` GPU 结果数组索引缺少前置边界校验

**现象**：

```rust
// gpu_verify.rs:108-109
let x = U256::from_u32_slice(&result_x[i * 8..i * 8 + 8]).ok()?;
let y = U256::from_u32_slice(&result_y[i * 8..i * 8 + 8]).ok()?;
// gpu_verify.rs:105
if result_inf[i] != 0 { return None; }
```

三次索引操作（`result_x[i*8..]`、`result_y[i*8..]`、`result_inf[i]`）均依赖 GPU shader 返回数组长度恰好为 `n * 8` / `n`。若 shader 实现有 bug 或被恶意构造的输入影响，返回更短的数组会触发 panic（`index out of bounds`），而非优雅返回 `None`。

**影响面**：当前 GPU shader `sm2_scalar_mul.comp` 控制输出长度，且输入 `s_scalars`/`t_scalars` 长度已预检（`push_invalid_slot` 占位），实际不会越界。但作为防御性编程，应在切片前校验 `result_x.len() >= (i+1)*8` 等。

**修复方向**：在 `gpu_result_to_point` 入口增加：
```rust
if (i + 1) * 8 > result_x.len() || (i + 1) * 8 > result_y.len() || i >= result_inf.len() {
    return None;
}
```

**工作量**：小（1 处修改）。

**反证尝试**：

| 反证动作 | 结果 |
|----------|------|
| `batch_sm2_scalar_mul` 返回结构体的字段长度是否固定为 `n*8`？ | 推翻失败 → shader 输出长度由输入 `s_scalars.len()` 决定，为 `n*8`，但 `gpu_result_to_point` 本身不校验此不变量 |
| `push_invalid_slot` 是否保证无效签名也占满 8 个 u32？ | 确认 → `s_scalars.extend_from_slice(&[0u32; 8])`，无效签名仍占位 |

---

### 🟡-2：`avx2.rs:95-103` `store_lane_xor` 内部存在冗余 `unsafe` 块

**现象**：

```rust
// avx2.rs:93-103
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn store_lane_xor(...) {
    unsafe {          // ← 冗余：外层已是 unsafe fn
        let orig = load_lane(states, idx);   // load_lane 也是 unsafe fn
        let result = _mm256_xor_si256(v, orig);
        ...
    }
}
```

`store_lane_xor` 本身已是 `unsafe fn`，内部无需再包 `unsafe { ... }`。这不是功能 bug，但 `load_lane` 和 `_mm256_storeu_si256` 等 intrinsic 调用在 `unsafe fn` 体内天然合法，冗余块降低可读性且可能误导审核者认为有额外安全边界。

**影响面**：无功能影响；纯代码质量问题。

**修复方向**：移除内层 `unsafe { ... }`，直接写：
```rust
let orig = load_lane(states, idx);
let result = _mm256_xor_si256(v, orig);
...
```

**工作量**： trivial（删除一对花括号）。

---

### 🟡-3：`core.rs:pad` 与 `hash.rs:pad_message` 填充逻辑重复，维护风险

**现象**：

- `core.rs:153-178` `pad(tail: &[u8], total_len: u64) -> [[u8; 64]; 2]`：单消息哈希 `finalize()` 路径使用。
- `hash.rs:331-361` `pad_message(msg: &[u8]) -> Vec<u8>`：AVX2 批量哈希 `batch_hash_avx2()` 路径使用。

两函数实现相同的 SM3 填充算法（0x80 标记 + 零填充 + 64 位大端长度），但代码独立维护。当前两者语义等价（已验证：`(msg_len % 64) < 56` 分支逻辑一致，长度字段 `total_len * 8` 均使用 `checked_mul`），但若将来修改填充算法（例如改用 SHA-3 式填充），很容易只改一处、遗漏另一处，导致单消息哈希与批量哈希结果不一致。

**影响面**：静默数据损坏风险（哈希值不同步）。

**修复方向**：提取共享的 `pad_message_to_blocks(msg: &[u8]) -> Vec<u8>` 函数，两处调用统一入口；或至少添加测试验证两函数对相同输入输出一致。

**工作量**：小（提取函数 + 2 处调用点修改 + 1 个一致性测试）。

---

### 🟡-4：`der_util.rs:122-128` `skip_der_field` 不校验返回位置是否越界

**现象**：

```rust
// der_util.rs:122-128
pub(super) fn skip_der_field(data: &[u8], pos: usize) -> Option<usize> {
    if pos >= data.len() { return None; }
    let (len, len_bytes) = decode_der_length(&data[pos + 1..])?;
    Some(pos + 1 + len_bytes + len)   // ← 可能 > data.len()
}
```

若恶意 DER 声明长度超过实际数据（如测试 `bug_skip_der_field_returns_out_of_bounds_pos` 中的 `length=4096`），返回 `Some(越界位置)`。当前所有已知调用方将返回值传入 `der_field_content`，后者有 `pos > der.len() { return None; }` 防护，不触发 panic。但 `skip_der_field` 本身不保证返回有效位置，若未来有调用方直接用返回值做切片索引（如 `&der[pos..]`），将触发 panic。

**影响面**：当前不可达（所有调用方通过 `der_field_content` 中转）；但 `pub(super)` 可见性允许同 crate 其他模块调用，存在未来误用风险。

**修复方向**：在 `skip_der_field` 内部增加 `if result_pos > data.len() { return None; }`，使函数本身成为完整的边界守卫。

**工作量**： trivial（增加 1 行）。

---

## 5. 系统性观察（上帝视角）

### 观察 1：SM2/SM3 密码学代码整体质量高，安全修复历史完整

各文件注释中保留了审计修复记录（如 `🟠-8 修复`、`🟠-2 修复`、`🟠-1 修复`、`H48 修复`、`L35 修复`、`S2.14` 等），涵盖：
- invalid-curve 防御（encrypt.rs）
- OID 跨算法混淆（pkcs8.rs, spki.rs, der_util.rs）
- d=0 无私钥签名拒绝（key.rs, sign.rs）
- sign_deterministic 生产误用 gate（sign.rs）
- export_private_key Zeroizing 返回（key.rs）
- KDF 全零块拒绝（kdf.rs）

这些修复说明前序审计（09-crypto）的结论已被充分吸收，当前代码安全基线良好。

### 观察 2：内存安全是唯一系统性薄弱环节

21 个文件中唯一的 🟠  finding（KDF 输入未零化）属于密码学操作中敏感数据生命周期管理，非算法正确性问题。这反映出自研国密算法实现已成熟，但"密钥/共享秘密在内存中的驻留时间"这一横切关注点缺少统一机制。

建议：引入 `zeroize::Zeroizing` 或 `zeroize::Secret` 作为 SM2/SM9 密码学操作的统一接口约定，对 KDF 输入、共享秘密、临时 nonce 等中间敏感值自动零化。

### 观察 3：GPU 路径防御性编程风格与 CPU 路径不完全一致

CPU 路径（`verify_single_cpu`）使用 `U256::from_bytes_be(...).ok()?` 优雅处理解码失败，GPU 路径（`gpu_result_to_point`）使用同名函数但不做前置长度校验。两者风格应统一。

---

## 6. 优先级矩阵

| ID | 严重度 | 发现 | 工作量 | ROI | 依赖 |
|----|--------|------|--------|-----|------|
| 🟠-1 | 🟠 | KDF 输入共享秘密未零化 | 小 | 高（安全修复） | 无 |
| 🟡-1 | 🟡 | gpu_verify 切片缺少边界校验 | 小 | 中（防御性） | 无 |
| 🟡-2 | 🟡 | avx2 store_lane_xor 冗余 unsafe |  trivial | 低（代码质量） | 无 |
| 🟡-3 | 🟡 | pad / pad_message 逻辑重复 | 小 | 中（防静默损坏） | 无 |
| 🟡-4 | 🟡 | skip_der_field 不校验越界返回 |  trivial | 中（防御性） | 无 |

---

## 附：反证尝试记录

| 结论编号 | file:line | 反证动作（具体） | 结果 |
|----------|-----------|-----------------|------|
| 🟠-1 | `kdf.rs:28-31` | `grep -rn "kdf(" src/crypto/` 查调用点，确认 input 均含敏感共享秘密；查 `zeroize` crate 是否在 deps | 推翻失败 → Vec<u8> Drop 不清零，依赖已引入但未使用 |
| 🟠-1 | `encrypt.rs:41` | 追踪 `s` 生命周期：`scalar_mul_ct` 返回 EcPoint，函数返回前未 Drop/zeroize | 推翻失败 → s.x.v / s.y.v 在栈帧弹出前残留明文 |
| 🟡-1 | `gpu_verify.rs:108-109` | `grep -rn "batch_sm2_scalar_mul"` 查 shader 输出长度约定 | 推翻失败 → shader 输出 n*8，但 gpu_result_to_point 不校验 |
| 🟡-3 | `core.rs:153` vs `hash.rs:331` | 对 msg_len = 0 / 32 / 56 / 64 / 100 代入两函数，比较输出字节序列 | 推翻失败 → 输出一致，但代码独立维护 |
| 🟡-4 | `der_util.rs:122-128` | `grep -rn "skip_der_field" src/crypto/sm2/` 查所有调用方是否都经过 der_field_content | 部分推翻 → 当前 3 处调用（pkcs8.rs:115, :143; spki.rs 未直接调用）均经过 der_field_content，但函数本身不保证 |
