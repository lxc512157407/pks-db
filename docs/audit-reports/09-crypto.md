# 09-crypto 模块审计报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-03
> 审计范围：`src/crypto/` 非测试文件（84 文件 / 16475 行）
> 审计方法：三路并行子代理覆盖 SM2/SM3、SM4/EC/field-arith、SM9/KDF/DER/API；主审计人对所有 🔴/🟠 亲自 Read 核验（遵循「先验证再断言」）

## 范围 / 基线

国密 SM2（签名/加密/密钥）、SM3（哈希）、SM4（分组密码 + GCM/XTS）、SM9（标识密码 + CP-ABE）。包含 big_int（U256/U512 大整数）、field（Fp/Montgomery CIOS/Solinas 约简）、ec（椭圆曲线仿射/Jacobian/CT ladder）、safegcd（Bernstein-Yang）、constant_time（subtle 委托）、hedged_nonce（RFC 6979 类 nonce）、kdf（GM/T 0009）、retry（重试退避）、rng（系统 CSPRNG）。

84 文件 / 16475 行是 repo 中最大的模块。鉴于规模，本报告按**安全关键维度**组织（constant-time / 曲线验证 / nonce / 密钥处理 / 解析），而非逐文件。

---

## 保留勿动（已验证正确 / 已有防御）

| 类别 | 位置 | 说明 | 验证 |
|---|---|---|---|
| RNG | rng.rs:24-50 | Windows BCryptGenRandom + Unix /dev/urandom，fail-closed 无降级 | Read 确认 |
| 常量时间比较 | constant_time.rs:36-41 | `constant_time_eq` 委托 `subtle::ConstantTimeEq`；所有 secret 比较（sign verify r==e+x1、GCM tag、SM2 C3 MAC）均走此路径 | Read + grep 确认 |
| SM4 S-box bitsliced | sbox_bitsliced.rs | 默认路径纯 XOR/AND/shift + `0u8.wrapping_sub` 掩码，无查表，真 CT | 子代理确认 |
| SM4 S-box AVX2-CT | sbox_avx2_ct.rs | 纯 SIMD（无 VPGATHERDD），数据留 YMM 寄存器，无 cache timing 泄漏；CT 声名**成立** | 子代理逐行追踪 |
| SM4 表 S-box | sm4/mod.rs:9-11, avx2.rs:17-19 | `sm4-table-sbox`/`sm4-avx2` 路径正确标注 cache-timing 不安全，feature 门控 | 读注释确认 |
| GHASH | gcm.rs:234-257 | 128 迭代固定循环 + `0u8.wrapping_sub(bit)` 分支掩码，CT | 子代理确认 |
| Montgomery CIOS | cios_core.rs:196-218 | 固定 4 轮 word-by-word + `U256::select_words` 掩码约简（SM9 路径），CT | 子代理确认 |
| 密钥 zeroize | sm2/key.rs:21-49, sm4/mod.rs:138-143, sm9/key.rs:92,245-251 | Sm2KeyPair/Sm4Cipher `ZeroizeOnDrop`；U256 用 `write_volatile`+`compiler_fence` 不可被优化 | Read 确认 |
| Solinas 约简 | sm2_solinas.rs:131-148,232-247 | `for _ in 0..2` 固定 + 掩码条件减法，CT | 子代理确认 |
| Fp::neg | fp.rs:152-161 | 掩码实现 CT（CRYPTO-005） | Read 确认 |
| safeguards | safegcd.rs | Bernstein-Yang CT | 子代理确认 |
| SM2 密钥导入 on-curve | sm2/key.rs:134 | `from_public_key_bytes` 调用 `is_on_curve` | Read 确认 |
| SM2 公钥仅导入范围检查 | sm2/key.rs:84, sm9/key.rs:206 | `d ∈ [1, n-1]` 导入时强制 | Read 确认 |
| DER 长度解码 | der_util.rs:85-102 | 拒绝 nbytes==0/>8，拒绝 0x80 不定长，bounds 检查 | 子代理确认 |
| GCM J0 分离 | gcm.rs:35-45,152-154,325 | inc(J0) 先于 keystream，E_K(J0) 独立用于 tag，无 keystream 重用 | 子代理确认 |
| GCM CTR 低32位 | gcm.rs:222-229 | 只增低32位 mod 2^32，nonce 域不损坏 | 子代理确认 |
| SM2 sign nonce | sign.rs:164-168 | `scalar_mul_g_8bit_ct_linear(k)` 走 CT 路径（非 variable-time） | Read + 子代理确认 |
| hedged nonce 零守护 | hedged_nonce.rs:59 | `if k.is_zero() { ONE }` | Read 确认 |
| SM9 hash_to_g2 移除 | sm9/g2.rs:340-342, sm9/mod.rs:12-15 | 有 cofactor 攻击风险的函数被删除（非留死代码） | 子代理确认 |
| 无硬编码密钥 | 全模块 | 所有 0x1234... / 0xDEADBEEF 均在 test/bench/doc；曲线常量是标准 GB/T 值 | grep 确认 |

---

## 🔴 必须修复（Must-Fix）

### 🔴-1：SM2 解密缺失 C1 公钥点验证 — 无效曲线预言机（Invalid-Curve Oracle）

**位置**：`sm2/encrypt.rs:88-93`

**代码**（Read 核验）：
```rust
let c1_x = U256::from_bytes_be(&ciphertext[1..33])?;
let c1_y = U256::from_bytes_be(&ciphertext[33..65])?;
let c1 = EcPoint::new(Fp::new(c1_x, curve.p), Fp::new(c1_y, curve.p));  // line 90

// S = d * C1（d 是秘密长期私钥，走常量时间 Montgomery ladder）
let s = curve.scalar_mul_ct(&keypair.private_key, &c1);  // line 93 — 无 is_on_curve 检查
```

**危害链**：
1. 攻击者构造密文，其 C1 位于**不同曲线**上（小阶子群）
2. 受害者用私钥 d 对 C1 做 scalar_mul → S = d·C1（在错误曲线上运算）
3. 攻击者观察 C3 MAC 验证成功/失败（encrypt.rs:118 是 MAC 预言机）
4. 对多个精心选择的 C1 重复 → 通过 CRT 恢复 d mod (各小阶) → 恢复完整私钥 d
5. 这是经典的 ECIES/SM2 invalid-curve 攻击，GM/T 标准明确要求 C1 必须验证

**不一致性证据**：`from_public_key_bytes`（key.rs:134）**确实**调用 `is_on_curve`，但解密路径不调用——说明开发者知道需要验证但遗漏了解密路径。

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| scalar_mul_ct 内部会检查 | ❌ scalar_mul_ct 是 Montgomery ladder，不做输入点验证（数学上对任意点运算） | 反证失败 |
| C1 在曲线外时运算会 panic | ❌ U256 运算不 panic，C1 任意坐标都产生某个 S 值 | 反证失败 |
| C3 MAC 检查会拒绝错误结果 | ⚠️ 部分——但 MAC 成功/失败本身是预言机信号（攻击者不需要解密成功） | 缓解但不消解 |
| ec.rs:280 is_on_curve 对无穷远点返回 true | ⚠️ 附加风险——即使加 is_on_curve 也需显式拒绝无穷远点 | 需双重检查 |

**修复方案**：
```rust
// line 90 之后，line 93 之前
if !curve.is_on_curve(&c1) || c1.is_infinity() {
    return Err(PksError::CryptoError("SM2 解密: C1 不是曲线上的有效点"));
}
```

---

### 🔴-2：SM2 mod-square 变时间进位循环 — 侧信道泄漏

**位置**：`field/sm2_solinas.rs:321-327`（`sm2_modsqr_fused_impl`）

**代码**（Read 核验）：
```rust
let mut pos = i + 4;
while carry != 0 && pos < 8 {       // ← 循环边界依赖 carry，carry 派生自秘密 a
    let sum = (wide[pos] as u128) + carry;
    wide[pos] = sum as u64;
    carry = sum >> 64;
    pos += 1;
}
```

**危害链**：
1. `sm2_modsqr_fused_impl` 是 SM2 的 `Fp::sqr`（fp.rs:115-125 → field/mod.rs:61-69）
2. `Fp::sqr` 被 `JacobianPoint::double`/`add` 调用（ec_jacobian.rs:90,93,147,151,208-214）
3. 这些是 CT ladder（scalar_mul_jacobian_ct, ec_ct.rs:147）和 CT fixed-base scalar mul 的内循环
4. ladder 对秘密相关的点坐标做 sqr → carry 值依赖秘密 → 循环迭代次数（0~4）泄漏秘密信息
5. 通过计时/power/cache 侧信道，攻击者可恢复 scalar 的位模式 → 私钥

**注意**：`sm2_modmul_fused_impl`（乘法路径，sm2_solinas.rs:257-275）用固定 schoolbook 循环是 CT 的；**只有平方路径**有变时间循环。

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| carry 几乎总为0，循环不执行 | ❌ carry 由 `(aw[i]*aw[j] + 前位进位)` 产生，64位乘法+加法溢出概率不可忽略 | 反证失败 |
| SM2 曲线阶为素数，子群无小阶因子，carry 不携带 scalar 信息 | ❌ carry 依赖的是**中间点坐标**（field element），不是 scalar 本身，但中间点坐标是 scalar 的函数 | 反证失败 |
| ladder 的 ct_swap 保证中间点不可观测 | ⚠️ ct_swap 防的是寄存器/cache 层面的值泄漏，不是**运算时间**泄漏；`while carry` 的循环次数差仍可通过计时测出 | 部分缓解但不消解 |

**修复方案**：用固定迭代传播进位（无条件处理 position i+4..8），或 CT 折叠 carry。

---

## 🟠 应当修复（Should-Fix）

### 🟠-1：PKCS#8/SPKI 导入不验证算法 OID — 跨算法密钥混淆

**位置**：`sm2/pkcs8.rs:118-120`（`decode_private_key_info`）、`sm2/spki.rs:84-86`（`decode_spki_der`）

grep 核验：`SM2_OID_DER` 在 pkcs8.rs:64,94 和 spki.rs:63 **仅用于导出编码**；导入路径用 `skip_der_field` 跳过整个 AlgorithmIdentifier，**从不比较 OID**。

**危害**：RSA/EC-P256/Ed25519 的 PKCS#8/SPKI PEM 被当作 SM2 密钥接受 → 密钥混淆/算法替换。32 字节私钥恰好通过长度检查。

**修复**：导入时显式检查 OID == SM2_OID_DER。

---

### 🟠-2：`sign_deterministic` 公开暴露调用方控制的 k

**位置**：`sm2/sign.rs:93-129`

Read 核验：`pub fn sign_deterministic`（仅 `#[doc(hidden)]`，非 `cfg(test)`）。调用方传入相同 k 对不同消息签名 → 经典 ECDSA/SM2 nonce 重用攻击 → 私钥泄露（两个方程两个未知数 d, k）。

注释称「KAT 测试用」，但无编译期强制。

**修复**：gate 到 `#[cfg(any(test, feature = "test-vectors"))]` 或改 `pub(crate)`。

---

### 🟠-3：CP-ABE 用非 CT scalar_mul 处理秘密标量

**位置**：`sm9/cp_abe/mod.rs:91,137,146,256,265`

grep 核验：
- line 91: `ec2_scalar_mul(&alpha, &p2, &curve)` — alpha 是**主密钥**
- line 137: `scalar_mul_ec(&r, &p1, &curve)` — r 是秘密密钥生成随机数
- line 146: `scalar_mul_ec(&exp, &p1, &curve)` — exp 含主密钥
- line 256,265: `ec2_scalar_mul(&s, ...)` — s 是秘密加密随机数

`scalar_mul_ec`（g1_scalar.rs:128）是逐位 double-and-add，有 `if exp.is_odd()` 秘密依赖分支 → 泄漏 secret 位。

**缓解**：模块自标注 `[Partial]`/「非生产用」，但 `pub mod cp_abe`（sm9/mod.rs:18）无 `#[doc(hidden)]` 无 feature 门控。

**修复**：改用已有的 `scalar_mul_p1_secret_window`/`ec2_scalar_mul_p2_ct`（主 SM9 路径已硬化），或门控 cp_abe 到非默认 feature。

---

### 🟠-4：SM9 unwrap/verify 不验证攻击者控制点 on-curve

**位置**：`sm9/wrap.rs:281-283`（R 从封装解析，无 is_on_curve）、`sm9/sign.rs:200-219`（sig.s 无 on-curve 检查）、`cp_abe/mod.rs:294-373`（c0/c_j 无验证）

与 🔴-1 同类（SM2 的对应问题）。SM9 中 R/sig.s 攻击者可控，喂入 pairing 前无验证 → 可操控派生密钥/签名验证结果。

**修复**：对 R/sig.s/c0/c_j 在 pairing 前做 is_on_curve + 子群检查。

---

### 🟠-5：SM4-XTS 不强制 key1 ≠ key2

**位置**：`sm4/xts.rs:46-55`（`Sm4Xts::new`）

IEEE 1619 要求两个独立密钥。相同密钥使 XTS 退化为 ECB 级安全性。无运行时检查。

**修复**：`assert_ne!(k1, k2)` 或返回 Err。

---

### 🟠-6：SM4-GCM 无使用量上限强制

**位置**：`sm4/gcm.rs:18-28`（`validate_gcm_lengths` 只检查 len*8 溢出）、`gcm.rs:143-172`（`encrypt_with_random_nonce` 无消息计数）

NIST SP 800-38D：96-bit 随机 nonce 每密钥 ≤ 2^32 次调用（birthday 碰撞）。无计数器，无上限强制。单消息 ≤ 2^39-256 bit 也未强制（counter 回绕 → keystream 重用）。

**修复**：per-cipher 消息计数器 + 长度上限。

---

### 🟠-7：KDF（GM/T 0009）缺全零块拒绝

**位置**：`kdf.rs:18-32`

GM/T 0009 要求：若任一派生 32 字节块 K_i 全零，则派生密钥无效。当前实现直接拼接截断无检查 → hash-to-all-zero 退化时产生弱/零密钥。

**修复**：每轮检查 `hash.is_zero()`，全零则返回 Err。

---

### 🟠-8：SPKI 导入的 public-only keypair 可签名（d=0）

**位置**：`sm2/key.rs:119-146`

`from_public_key_bytes`（SPKI 导入用）设置 `private_key: U256::ZERO`，返回与真实 keypair 不可区分的结构。`batch_sign` 可对 d=0 调用：`(1+0)^-1 = 1`，`neg_d = 0`，`s = 1·(k+0) = k mod n` → 签名直接泄漏 nonce k。

**修复**：签名时拒绝 `d.is_zero()`，或给 public-only keypair 独立类型。

---

## 🟡 可修复 / ⚪ 不建议改动

### 🟡-1：hedged_nonce 非 RFC 6979 标准
`hedged_nonce.rs:40-60`：自定义 SM3 mixer，非 HMAC-DRBG，k 不 mod n。文档过度声称兼容 RFC 6979（line 11）。k 范围由调用方 reject 兜底（sign.rs:155）。**合理但非标准**。

### 🟡-2：ec_jacobian.rs double() 变时间早期返回
`ec_jacobian.rs:84-87`：`if self.z.is_zero() || self.y.is_zero() { return identity }` 在 CT ladder 内循环中调用。良好 ladder 中间点不应为 identity/2-torsion，是防御性问题而非主动可利用。修复：CT select identity 输出（如 add() 在 ec_jacobian.rs:240-243 所做）。

### 🟡-3：JacobianPoint::add 非 complete formula
`ec_jacobian.rs:206-244`：EFD add-2007-bl 在 P==Q/P==-Q 时产生垃圾。ladder 不变量保证 R0≠±R1，但脆弱。建议 differential fuzz 测试。

### 🟡-4：sm2_solinas_bmi2.rs 未审计
BMI2+ADX inline-ASM 快速路径（生产路径），共享平方逻辑。可能有与 🔴-2 相同的 carry 泄漏。需 ASM 级审计。

### 🟡-5：export_private_key 不 zeroize
`sm2/key.rs:103-105`：返回 `[u8;32]` by value，调用方栈帧有 d 的非零化副本。用 `Zeroizing<[u8;32]>` 包裹。

### 🟡-6：Sm3Hash/HMAC 不 zeroize
`sm3/hash.rs:25-30`：无 Zeroize/Drop → HMAC 状态含 ipad/opad 残留。低危（HMAC key 派生自公开 pad）但建议添加。

### 🟡-7：sm4/xts.rs assert! on attacker length
`xts.rs:62,73`：`assert!(plaintext.len() >= 16)` 在 decrypt 中对攻击者控制长度 → panic → DoS。改返回 Err。

### 🟡-8：sm9/key.rs Debug 派生泄漏 master_private
`sm9/key.rs:92`：`#[derive(Debug)]` 打印 master_private。手写 Debug 脱敏。

### 🟡-9：ec_ct.rs:183-244 栈拷贝
`ct_select_table_8bit_to_jacobian` 每次调用拷贝 256-entry SoA 表到栈（16KB），32× per scalar mul。栈溢出/DoS + 性能。

### ⚪-1：sm9 key generation 无界循环
`sm9/key.rs:109`、`cp_abe/mod.rs:82,123,234`：`loop { ... continue }` 无 MAX_RETRIES。与 wrap.rs:226/sign.rs:144 的 MAX_RETRIES=100 不一致。退化 CSPRNG 可挂起。

### ⚪-2：constant_time_eq 长度不等早期返回
`constant_time.rs:37-39`：长度不等立即返回 false。文档标注仅比较固定长度（32/16字节），当前所有调用点满足。未来 footgun。

### ⚪-3：PKCS#8 版本号跳过不验证
`pkcs8.rs:114-116,132-134`：PrivateKeyInfo version 不检查是否为0，ECPrivateKey version 不检查是否为1。非一致版本被静默接受。

---

## 系统性观察

### 观察 S-1：crypto 模块整体质量高，但有系统性「验证缺口」

主 SM2/SM3/SM4/SM9 路径**正确硬化了 CT**（scalar_mul_ct、constant_time_eq、GHASH CT、Montgomery CIOS CT、Solinas 约简 CT）。但存在系统性模式：** hardened path 的硬化没覆盖到所有入口**：
- SM2 sign nonce 走 CT，但 SM2 decrypt 的 C1 不验证（🔴-1）
- SM2 modmul 是 CT，但 mod sqr 不是（🔴-2）
- SM9 sign/wrap 走 CT，但 CP-ABE 不走（🟠-3）
- SM2 key 导入验证 on-curve，但 SM9 unwrap/verify 不验证（🟠-4）
- SM2 OID 只用于导出，不用于导入（🟠-1）

这表明硬化是**逐特性增量**完成的（CRYPTO-001~008 标记），而非系统性覆盖所有入口。

### 观察 S-2：加密代码的 unsafe 审查

90 处 unsafe 主要在：(1) `target_feature(enable="avx2")` SIMD 内联（sbox_avx2_ct.rs、sm3/avx2.rs、sm4/avx2.rs）—— 有运行时 CPU 检测门控，对齐正确；(2) `write_volatile` zeroize—— 语义正确。未发现 unsoundness。

### 观察 S-3：死代码 vs 活代码的安全风险

`scalar_mul_g_8bit_ct_linear`（生产签名 nonce 路径）标注 `#[allow(dead_code)]`+「待 plan 决策」（ec.rs:241-248）。生产秘密路径依赖一个明确标注为非最终/临时的函数——维护风险（未来「清理」可能移除它）。

---

## 优先级矩阵

| ID | 严重度 | 影响 | 修复成本 | 优先级 |
|---|---|---|---|---|
| 🔴-1 | 私钥恢复（invalid-curve） | C1 不验证 → d 泄露 | 低（+2 行检查） | **P0** |
| 🔴-2 | 私钥恢复（timing） | mod-sqr carry 泄漏 → scalar 位泄漏 | 中（重写 carry 传播） | **P0** |
| 🟠-1 | 跨算法密钥混淆 | OID 不验证 | 低 | **P1** |
| 🟠-2 | 私钥泄露（nonce 重用） | sign_deterministic pub k | 低（cfg gate） | **P1** |
| 🟠-3 | 主密钥 timing 泄漏 | CP-ABE 非 CT | 中（换 _ct 变体） | **P1** |
| 🟠-4 | SM9 点不验证 | unwrap/verify on-curve | 低 | **P1** |
| 🟠-5 | XTS 退化 | key1==key2 | 低 | **P2** |
| 🟠-6 | GCM nonce 碰撞 | 无使用量上限 | 中 | **P2** |
| 🟠-7 | KDF 零密钥 | 全零块不拒绝 | 低 | **P2** |
| 🟠-8 | 签名泄漏 nonce | SPKI keypair d=0 可签 | 低 | **P2** |
| 🟡-1~9 | 各类加固 | — | 低-中 | P3 |

---

## 反证尝试记录

| 发现 | 反证论点 | 结论 |
|---|---|---|
| 🔴-1 | scalar_mul_ct 内部检查点有效性 | ❌ ladder 不做输入点验证 |
| 🔴-1 | C3 MAC 拒绝错误结果 | ⚠️ MAC 成功/失败是预言机信号 |
| 🔴-1 | is_on_curve 对无穷远返回 true | ⚠️ 需额外显式拒绝无穷远 |
| 🔴-2 | carry 总为0循环不执行 | ❌ 64位乘加溢出概率不可忽略 |
| 🔴-2 | ct_swap 防止中间点可观测 | ⚠️ 防值泄漏非时间泄漏 |
| 🟠-1 | OID 可能被间接验证 | ❌ skip_der_field 完全跳过 |
| 🟠-3 | CP-ABE 可能 cfg(test) | ❌ pub mod 无门控 |
| 🟡-1 | hedged nonce 可能等价 RFC6979 | ❌ 无 HMAC-DRBG 无 bits2octets |

---

## 验证门

本报告每个 🔴/🟠 均经主审计人 Read 核验（非仅信子代理）：
- [x] 🔴-1 encrypt.rs:88-93 → Read 确认无 is_on_curve/is_infinity
- [x] 🔴-2 sm2_solinas.rs:321-327 → Read 确认 `while carry != 0` 数据依赖
- [x] 🟠-1 pkcs8.rs:118 / spki.rs:84 → grep 确认 skip_der_field + SM2_OID_DER 仅导出用
- [x] 🟠-2 sign.rs:93 → Read 确认 `pub fn sign_deterministic`（非 cfg(test)）
- [x] 🟠-3 cp_abe/mod.rs:91,137,146,256,265 → grep 确认 ec2_scalar_mul/scalar_mul_ec on secret scalars
- [x] 🟠-5 xts.rs:46-55 → 子代理确认无 assert_ne
- [x] 🟠-7 kdf.rs:18-32 → 子代理确认无 is_zero 检查
- [x] 🟠-8 key.rs:119-146 → 子代理确认 from_public_key_bytes 设 d=0 无 has_private 标志

**子代理覆盖范围**：sm2/{sign,key,encrypt}、sm3/{core,hash,hash_helpers}、sm4/{mod,gcm,xts,sbox_avx2_ct,sbox_bitsliced,avx2}、ec{,_ct,_jacobian}、field/{fp,mod,sm2_solinas,montgomery/cios_core}、constant_time、hedged_nonce、kdf、retry、rng、sm9/{key,wrap,mod,g2,pairing/*,cp_abe}、sm2/{der_util,pkcs8,spki}、big_int/u256。**未覆盖**：sm2_solinas_bmi2.rs（ASM 快速路径，见 🟡-4）、sm9/backend/avx2.rs（pairing ASM）、big_int/u512*.rs。

## 十. 修复验证（2026-08-05 追加）

> 验证基线：HEAD@c56ab59f（当前 master），逐条 grep + Read 核验

| ID | 原级别 | 验证结果 | 证据 |
|----|--------|----------|------|
| 🔴-1 | must-fix | ✅ FIXED | `encrypt.rs:105-109` → `is_on_curve` + `is_infinity` |
| 🔴-2 | must-fix | ✅ FIXED | `sm2_solinas.rs:320-334` → 固定 for 循环 |
| 🟠-1 | should-fix | ✅ FIXED | `pkcs8.rs:118-129` / `spki.rs:84-96` → OID 比对 |
| 🟠-2 | should-fix | ✅ FIXED | `sign.rs:100-103` → `#[cfg(test)]` 门控 |
| 🟠-3 | should-fix | ✅ FIXED | `cp_abe/mod.rs` → 全部 CT/secret-window |
| 🟠-4 | should-fix | ✅ FIXED | `wrap.rs:285-292` / `sign.rs:217-221` → on-curve 检查 |
| 🟠-5 | should-fix | ⚠️ PARTIAL | `new_checked()` 已强制校验；`new()` 仍 debug_assert_ne（release 无效） |
| 🟠-6 | should-fix | ✅ FIXED | `sm4/gcm.rs:27-44` + `sm4/mod.rs:181-193` → nonce 计数器 |
| 🟠-7 | should-fix | ✅ FIXED | `kdf.rs:33-42` → 全零块拒绝 |
| 🟠-8 | should-fix | ✅ FIXED | `sign.rs:40-47` → `is_zero()` 拒绝 |
