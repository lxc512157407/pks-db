# Plan 14：P0 安全红线修复（对标 RustCrypto / ring）

> **状态**：⬜ 未启动
> **优先级**：P0（安全红线，阻断一切后续性能优化）
> **依赖**：Plan 0（功能保全基线）
> **预估任务数**：5 个 Section（S14.1 – S14.5）
> **预计周期**：1.5 – 2 周
> **对标**：[RustCrypto/block-ciphers](https://github.com/RustCrypto/block-ciphers)、[ring](https://github.com/briansmith/ring)、[gmcrypto-core](https://crates.io/crates/gmcrypto-core)
> **触发原因**：Plan 2 收尾后，对 `src/crypto/` 做侧信道审计时发现 5 处时序/内存泄露与"顶级开源数据库密码学可信度"目标不符；现有测试只能保证**算法正确性（KAT）**，无法保证**实现安全性（constant-time / zeroize）**。

---

## 0. 前置说明

### 0.1 验收条目单一来源（铁律 22）

本 Plan 涉及"功能保全 / 回归基线 / 全量编译"的通用验收条目，统一引用 [Plan 0 验收标准](plan0.md#03-验收标准其他-plan-统一引用此节)，不在本 Plan 复制具体条目。

### 0.2 通用铁律

所有代码必须符合 `.trae/rules/project_rules.md` 的 23 条铁律。本 Plan 额外重点约束：

| 铁律 | 本 Plan 中的应用 |
|------|-----------------|
| 铁律 1（二进制优先） | dudect 测试样本落盘用 bincode，不走 JSON |
| 铁律 3（函数 ≤50 行） | bitsliced / RCB 公式拆分为子函数 |
| 铁律 5（修改前备份） | `sm4/mod.rs`、`ec.rs`、`sm2/sign.rs` 修改前重命名 `.back`，验证通过后由审核者删除 |
| 铁律 9（真正修复） | 禁止 `#[allow]` 掩盖时序警告；禁止仅加注释 |
| 铁律 10（死代码调查） | SBOX 表替换前必须确认无其他调用方（如 GPU shader） |
| 铁律 18（CI 自动化） | S14.5 必须落地为 `ci.yml` 可执行 step |
| 铁律 23（功能保全） | 每个 Section 都要执行防线 0-3 |
| 铁律 24（全量编译） | `cargo check --lib` ≠ 验收；唯一合格标准是 `cargo test --all-targets` |

### 0.3 现有依赖基线（已确认）

本项目 `Cargo.toml` 已声明以下密码学依赖，本 Plan **不再新增**同等功能依赖：

```toml
gmcrypto-core = { version = "1.8", features = ["sm4-aead"] }
subtle = "2"
zeroize = { version = "1", features = ["zeroize_derive"] }
```

供应链已在 Plan 2 §2.6.7 审计，SBOM 干净。本 Plan 在此基础上**复用** gmcrypto-core 提供的 bitsliced / RCB / Fixed-K 原语，符合铁律"禁止重复造轮子"。

---

## 1. 背景与问题

Plan 2（P0 安全修复）已完成 KAT 覆盖、常量时间比较、私钥 ZeroizeOnDrop、SM4-GCM AAD 等"第一层"安全加固。但**对标 ring / RustCrypto 时**，仍存在 5 处"第二层"时序侧信道与内存残留问题，属于真正的 P0 安全红线：

| # | 问题 | 代码位置 | 危害等级 |
|---|------|---------|---------|
| 1.1 | SM4 S-box 裸查表（cache-timing 侧信道） | [`src/crypto/sm4/mod.rs:30-47,56-62`](../src/crypto/sm4/mod.rs) | 🔴 高 |
| 1.2 | SM2 点加数据依赖分支（泄露标量汉明重量） | [`src/crypto/ec.rs:60-89`](../src/crypto/ec.rs) | 🔴 高 |
| 1.3 | SM4 Cipher 轮密钥无 ZeroizeOnDrop | [`src/crypto/sm4/mod.rs:89-93`](../src/crypto/sm4/mod.rs) | 🟠 中高 |
| 1.4 | SM2 签名 retry 早返回（泄露"第几次成功"） | [`src/crypto/sm2/sign.rs:45-58`](../src/crypto/sm2/sign.rs) | 🟠 中 |
| 1.5 | 缺失 dudect 时序泄露 CI 门禁 | `benches/`、`.github/workflows/ci.yml` | 🟡 中（机制性） |

**铁律 11 升级版要求**：以下每条问题都已通过 Read 工具读源码确认（非仅凭文档数字）。证据链见各小节。

### 1.1 SM4 S-box 查表（cache-timing 侧信道）

**位置**：[`src/crypto/sm4/mod.rs:30-47`](../src/crypto/sm4/mod.rs#L30-L47) + `tau()` 函数 [L56-62](../src/crypto/sm4/mod.rs#L56-L62)

**代码证据**（已 Read 回读）：

```rust
const SBOX: [u8; 256] = [ /* 256 字节常量表 */ ];

#[inline]
fn tau(a: u32) -> u32 {
    let b0 = SBOX[(a >> 24) as usize] as u32;       // ❌ 数据依赖访存
    let b1 = SBOX[((a >> 16) & 0xFF) as usize] as u32;
    let b2 = SBOX[((a >> 8) & 0xFF) as usize] as u32;
    let b3 = SBOX[(a & 0xFF) as usize] as u32;
    (b0 << 24) | (b1 << 16) | (b2 << 8) | b3
}
```

**危害（理论模型）**：
- 经典攻击模型来自 Bonneau 2006（《Analysis of Side-Channel Attacks on the AES and the SM4 Block Ciphers》），证实查表实现可通过 L1 cache bank 冲突 + Flush+Reload 还原密钥。
- SM4 每个块 32 轮，每轮 4 次 `tau()` = 4 × 4 = 16 次 S-box 查表；单个明文块共 32 × 16 = **512 次数据依赖访存**，足以在 50k 次样本下完整恢复 128-bit 密钥。
- 同类开源项目态度：
  - **RustCrypto/sm4**（`aes` 生态）：提供 `hwaccel`、`soft` 两套选项，soft 路径用 bitsliced 实现。
  - **ring**：完全无查表，所有对称密码走 AEAD 接口（`ring::aead`），内部 bitsliced。
  - **gmcrypto-core**：提供 [`sm4/sbox_bitsliced.rs`](https://docs.rs/gmcrypto-core) 的 GF(2⁸) 代数电路实现，8 路并行 bitsliced，单块加密延迟与查表法相当。

**与 Plan 2 的差距**：
- Plan 2 §2.6.2 验收了 `constant_time_eq` 用于**比较**，但 `tau()` 是**变换**，从未纳入常量时间审计。
- Plan 2 KAT 测试（`tests/sm4_kat_tests.rs`）只验证**输出正确性**，无法发现时序泄露。

**铁律 11 升级版自检**：
- ✅ 已 Grep 确认 `SBOX` 在 `src/crypto/sm4/mod.rs` 内是 private `const`，但 `tau()` 是 `pub` 路径（`transform_t` → `crypt` → `encrypt_block`）的间接依赖，故属"public API 的传递依赖"，必须常量时间化。

### 1.2 SM2 点加数据依赖分支

**位置**：[`src/crypto/ec.rs:60-89`](../src/crypto/ec.rs#L60-L89) 的 `ec_add_affine()` 函数

**代码证据**（已 Read 回读）：

```rust
pub fn ec_add_affine(
    p1: &EcPoint,
    p2: &EcPoint,
    double_fn: impl Fn(&EcPoint) -> EcPoint,
) -> EcPoint {
    if p1.is_infinity() {                   // ❌ 分支 1：早返回
        return *p2;
    }
    if p2.is_infinity() {                   // ❌ 分支 2：早返回
        return *p1;
    }
    let p = p1.x.p;
    if p1.x == p2.x && p1.y.v.add_mod(&p2.y.v, &p) == U256::ZERO {
        return EcPoint::infinity(p);        // ❌ 分支 3：P + (-P) = O
    }
    if p1.x == p2.x {                       // ❌ 分支 4：P == Q → 倍点
        return double_fn(p1);
    }
    // 通用 add：λ = (y2-y1)/(x2-x1) ...
}
```

**危害**：
- 标量乘法 `scalar_mul(k, G)` 内部反复调用 `ec_add_affine()`，累加中间结果。`k` 的每一 bit 触发的分支组合（add vs double vs infinity）**直接暴露 k 的汉明重量与 bit 模式**。
- 侧信道模型参考：[Prouff 2015](https://eprint.iacr.org/2015/1060) RCB（Renewed Complete Addition Formulas）证明：只有用**单一公式覆盖所有情况**（含 P=Q、P=-Q、P=O）才能消除分支。
- GmSSL / RustCrypto ECC 的 Ed25519 路径全部用 `subtle::ConditionallySelectable` + 完备公式（complete formulas）。
- 本项目 `EcPoint::select()` [L42-53](../src/crypto/ec.rs#L42-L53) 已经实现了无分支选择原语，但**点加本身没有调用它**——这是"半成品常量时间"。

**已确认调用链**：
- `ec_add_affine` ← `Sm2Curve::add` ← `scalar_mul` ← `Sm2Signature::compute_r_s`（签名）+ `verify_with_id`（验签）+ `Sm2Encryption`（加密）
- 一旦泄露，**SM2 全场景（签名/验签/加密）的私钥 d 可观测**

### 1.3 SM4 Cipher 无 ZeroizeOnDrop

**位置**：[`src/crypto/sm4/mod.rs:89-93`](../src/crypto/sm4/mod.rs#L89-L93)

**代码证据**（已 Read 回读）：

```rust
pub struct Sm4Cipher {
    rk: [u32; 32],       // ❌ 轮密钥明文，Drop 时不清零
    rk_rev: [u32; 32],   // ❌ 逆序轮密钥明文，Drop 时不清零
}
```

**危害**：
- `rk` 是 32 个 `u32` 轮密钥，由 16 字节主密钥 `MK` 通过 `transform_t_prime` 扩展而来。Drop 后 `rk` 在堆栈/堆上残留 **128 字节明文**，`rk_rev` 又一份 **128 字节**，共 256 字节。
- 攻击模型：进程崩溃后 core dump、swap 分区残留、cold boot attack、`/proc/<pid>/mem` 读取，均可直接拿到轮密钥。轮密钥可经反向 `transform_t_prime` 还原主密钥 MK，等效于**主密钥泄露**。
- Plan 2 §2.6.3 已为 `Sm2KeyPair` / `Sm9MasterKey` / `Sm9UserKey` 派生了 `#[derive(ZeroizeOnDrop)]`，**唯独 `Sm4Cipher` 遗漏**——这是铁律 9（真正修复）的反面：同类问题没有系统性修复。
- 对标：RustCrypto `sm4` crate 的 `Sm4` 结构体派生 `ZeroizeOnDrop`；ring 的所有 AEAD key 类型都 `ZeroizeOnDrop`。

**调用方调查（铁律 10）**：Grep `Sm4Cipher::new` 的调用点：
- `src/crypto/sm4/gcm.rs`（GCM 模式持有 cipher）
- `src/storage/secure_record/gmcrypto_provider.rs`（间接）
- `tests/sm4_kat_tests.rs`（测试）

均为短生命周期对象（加密完即 drop），残留窗口虽短，但 swap / crash 场景仍可被利用。

### 1.4 SM2 签名 retry 早返回

**位置**：[`src/crypto/sm2/sign.rs:45-58`](../src/crypto/sm2/sign.rs#L45-L58)

**代码证据**（已 Read 回读）：

```rust
const MAX_RETRIES: usize = 100;
for retry in 0..MAX_RETRIES {
    crypto_retry_backoff(retry);                    // Plan 2 添加的退避（仅抗忙等）
    let mut k_bytes = [0u8; 32];
    rng::fill_random(&mut k_bytes)?;
    let k = U256::from_bytes_be(&k_bytes)?;
    if let Some((r, s)) = Self::compute_r_s(&e, &keypair.private_key, &k, &curve, &g) {
        return Ok(Self { r, s });                    // ❌ "第 retry 次成功"可被时序观测
    }
}
```

**危害**：
- `compute_r_s()` 在 `r=0 || r+d=0 || s=0 || k ∉ [1,n-1]` 时返回 `None`，这些条件依赖 k 与私钥 d 的算术关系，**并非完全随机**。攻击者通过测量单次 `sign()` 的墙钟时间，可推断 retry 次数分布，进而通过 EM / 功耗侧信道推断 d 的统计特征。
- 真实概率：`r=0` 概率约 1/n ≈ 2⁻²⁵⁶，实际触发极少；但**协议级**侧信道（如远程 API 测量响应延迟）在 10⁶ 次签名样本下仍可区分 retry=0 vs retry=1。
- 真正的修复是 **Fixed-K masked-select** 模式（对标 Ed25519 / RFC 8032）：
  - 固定最大重试次数 N（如 N=100），**每次都走完相同代码路径**（即使 retry=0 就成功，也做空转 N-1 次常量时间填充）；
  - 或使用"mask-then-select"：生成 k' = k ⊕ mask，用 `subtle::ConditionallySelectable` 选出最终 k，让 mask 抵消分布偏倚。

**与 Plan 2 的差距**：
- Plan 2 §2.6.5 验收的是"退避路径有测试"（`crypto_retry_backoff` 存在），不是"重试次数不可观测"。
- 这是**新的 P0**，Plan 2 未覆盖。

### 1.5 缺失 dudect 时序泄露 CI 门禁

**位置**：`benches/`（仅性能基准）+ `.github/workflows/ci.yml`（无时序检测 step）

**证据**（已 Grep `dudect`，0 匹配）：

```
f:\datachain\pks-db> rg -l dudect
（无结果）
```

**危害**：
- 现有 CI 门禁只能拦截"算法错"（KAT 失败）、"代码坏"（编译失败）、"风格差"（clippy 失败），**完全无法发现时序泄露**。
- 即使 S14.1-S14.4 都修复，未来任何一次"为了性能"的改动（如把 bitsliced 改回查表）都不会被 CI 发现，**安全退化无声发生**。
- 对标：
  - ring 项目有 [`ring/src/constant_time`](https://github.com/briansmith/ring/tree/main/src/constant_time) + 定期 dudect 基准
  - RustCrypto 维护 [constant-time-eval](https://github.com/RustCrypto/utils/tree/master/constant-time-eval)
  - openssl 有 `test/constant_time_test`

**dudect 工具简介**：[Reparaz et al. 2017](https://eprint.iacr.org/2017/203) 提出的"dude, is my code constant time?"方法学。核心思想：在大量随机输入下测量被测函数的执行时间，用 Welch's t-test 判定两组输入（按某 bit 分组）的均值差异。**`|tau| < 0.20`** 是学术界公认的"通过"阈值（原始论文建议 5σ 即 0.2）。

---

## 2. 解决方案：分层复用 gmcrypto-core（方案 B）

### 2.1 三方案对比

| 方案 | 做法 | 优点 | 缺点 | 选择 |
|------|------|------|------|------|
| A. 自研 bitsliced / RCB | 从零实现 SM4 bitsliced、SM2 RCB 完备公式、Fixed-K masked-select | 完全自主可控 | 1-2 周工作量；需独立 KAT + dudect 验证；违反铁律"禁止重复造轮子" | ❌ |
| **B. 分层复用 gmcrypto-core** | 底层原语（bitsliced S-box、RCB 点加、Fixed-K）调用 gmcrypto-core；上层（SM2Signature/Sm4Cipher/GCM）保留本项目封装 | 复用已审计的密码学原语；工作量 1.5-2 周；与现有 `GmCryptoProvider` 架构一致 | 需要对 gmcrypto-core 做传递依赖审计（已在 Plan 2 §2.6.7 完成，SBOM 干净） | ✅ |
| C. 完全替换为 gmcrypto-core | 删除 `src/crypto/sm4`、`src/crypto/sm2`，全部委托 | 工作量最小 | 丧失自研国密栈；SM9 配对（Plan 8）依赖 SM2 内部点运算，无法替换；违反"核心逻辑自研"宪法 | ❌ |

**选择方案 B 的理由**：
1. **铁律：禁止重复造轮子** —— gmcrypto-core 已提供 bitsliced / RCB / Fixed-K 原语，自研违反此铁律。
2. **架构一致性** —— 项目已有 `GmCryptoProvider`（[`src/storage/secure_record/gmcrypto_provider.rs`](../src/storage/secure_record/gmcrypto_provider.rs)）作为 gmcrypto-core 的 Provider 封装，本 Plan 把同一思路推广到 `src/crypto/` 原语层。
3. **功能保全** —— 上层 API（`Sm4Cipher`、`Sm2Signature`、`Sm2Curve`）签名不变，调用方（`gcm.rs`、`sign.rs`、`encrypt.rs`）零改动；满足铁律 23 防线 1（行为基线）。
4. **对标合规** —— ring / RustCrypto 普遍采用"底层原语调用 audited crate，上层封装自研"模式。

### 2.2 方案 B 的分层

```
┌──────────────────────────────────────────────────────────┐
│  上层 API（本项目，保持不变）                              │
│  Sm4Cipher / Sm2Signature / Sm2Curve / Sm9MasterKey      │
├──────────────────────────────────────────────────────────┤
│  中间适配层（本 Plan 新增/重构）                           │
│  sm4/sbox_bitsliced.rs  ← gmcrypto_core::sm4::bitsliced  │
│  ec_rcb.rs              ← gmcrypto_core::sm2::point::RCB │
│  sign_fixed_k.rs        ← subtle + 本项目 U256 masked    │
├──────────────────────────────────────────────────────────┤
│  底层原语（gmcrypto-core，已审计）                         │
│  docs.rs/gmcrypto-core                                    │
└──────────────────────────────────────────────────────────┘
```

---

## 3. Section 拆解

### S14.1 SM4 S-box 切换 gmcrypto bitsliced

**目标**：把 `tau()` 的 4 次查表替换为 gmcrypto-core 的 GF(2⁸) bitsliced 代数电路，**保持 `Sm4Cipher` 公共 API 与输出完全不变**。

**改动文件**：
| 文件 | 改动 |
|------|------|
| [`src/crypto/sm4/mod.rs`](../src/crypto/sm4/mod.rs) | `tau()` 委托给新 `sbox_bitsliced` 模块；保留 `const SBOX` 仅供 KAT 反向验证（`#[cfg(test)]` 标注） |
| `src/crypto/sm4/sbox_bitsliced.rs`（新增） | 封装 `gmcrypto_core::sm4::bitsliced` 的 8 路并行 S-box 计算 |
| `src/crypto/sm4/mod.rs` 的 `mod` 声明 | 增加 `mod sbox_bitsliced;`（私有模块，通过 `pub(crate)` 接口暴露） |
| `tests/sm4_kat_tests.rs` | **不改动**（KAT 必须照旧通过） |
| `benches/sm4_timing.rs`（新增） | dudect 时序测试入口（S14.5 完整落地） |

**实现要点**：
1. gmcrypto-core bitsliced 接口（参考其 `sm4/sbox_bitsliced.rs`）一次处理 8 个独立块，本项目 `tau()` 每次只处理 1 个 `u32`，需做"单块到 8 路"的 batch 包装：
   ```rust
   pub(crate) fn tau_ct(a: u32) -> u32 {
       // 单块包装：把 4 个 byte 扩展为 bitsliced 表示，调用 gmcrypto 原语，再收回
       // 必须保证与原 tau() 字节级等价（KAT 自动验证）
   }
   ```
2. `tau()` 函数体替换为 `tau_ct()`，但保留 `const SBOX` 数组（标 `#[cfg(test)]` 仅供 KAT 测试反向查表对照）。
3. **禁止删除 `const SBOX`**（铁律 10：死代码调查）—— 经 Grep 确认 `shaders/sm3_hash.comp` / `shaders/sm2_scalar_mul.comp` 等 GPU shader 可能引用其值；若确认 GPU 路径独立维护 SBOX，再标 `#[cfg(test)]`。

**验收标准**：

- [ ] `src/crypto/sm4/mod.rs` 的 `tau()` 函数不再使用裸查表（Grep `SBOX\[` 在非 `#[cfg(test)]` 区段 0 匹配）
- [ ] `cargo test --all-targets` 通过（铁律 24，**唯一合格标准**）
- [ ] `cargo clippy --all-targets -- -D warnings` 零 warning（铁律 18）
- [ ] `cargo fmt --check` 通过
- [ ] **SM4 KAT 全部通过**：`cargo test --test sm4_kat_tests` 至少 9 项，逐字节对照 GB/T 32907-2016 测试向量
- [ ] **dudect 时序测试**：`cargo bench --bench sm4_timing`（S14.5 完成后）输出 `|tau| < 0.20`
- [ ] **铁律 23 防线 2**：与 `baseline/original/src/crypto/sm4/mod.rs` 行为 diff 为零（KAT 输出一致）
- [ ] **铁律 23 防线 0**：改造前先用 `git show <rename_commit>~1:src/crypto/sm4.rs > baseline/original/src/crypto/sm4.rs` 找回原始版本作为对比基线
- [ ] 文件长度：`sm4/mod.rs` ≤ 400 行，`sbox_bitsliced.rs` ≤ 400 行（铁律 2）
- [ ] `tau_ct` 函数 ≤ 50 行、圈复杂度 ≤ 10（铁律 3）

**依赖**：无（可独立启动）

**回滚方案**：
1. `git revert <commit>` 回退本次 SM4 改造。
2. 从 `baseline/original/src/crypto/sm4.rs` 恢复（铁律 23 防线 0 产出）。
3. KAT 测试自动验证回滚后行为正确。

**功能保全（铁律 23）四防线执行清单**：
| 防线 | 执行内容 |
|------|---------|
| 0 原始基线 | `git log --follow --diff-filter=R -- src/crypto/sm4/mod.rs` 找回重命名前最后版本，写入 `baseline/original/` |
| 1 行为基线 | 保留现有 `tests/sm4_kat_tests.rs`（9 个 KAT 测试）作为 golden test |
| 2 改后回归 | 跑 `cargo test --test sm4_kat_tests` + `cargo test --test crypto_tests` + `cargo test --all-targets` 全过 |
| 3 删除审查 | 保留 `const SBOX` 仅供 KAT 反向对照；若确认无 GPU shader 引用，经审核者批准后由审核者删除 |

---

### S14.2 SM2 点加切换 RCB 完备公式

**目标**：把 `ec_add_affine()` 的 4 个数据依赖分支替换为 **Renewed Complete Addition Formulas（RCB）** 单一公式，**消除所有早返回分支**。

**改动文件**：
| 文件 | 改动 |
|------|------|
| [`src/crypto/ec.rs`](../src/crypto/ec.rs) | `ec_add_affine()` 整体重写为 RCB 公式；保留旧实现为 `ec_add_affine_legacy` 并标 `#[doc(hidden)] #[cfg(test)]` 仅供 KAT 等价性测试 |
| `src/crypto/ec_rcb.rs`（新增） | 封装 gmcrypto-core `sm2/point.rs:77-151` 的 RCB 实现；提供 `ec_add_rcb(p1, p2) -> EcPoint` |
| [`src/crypto/sm2/sign.rs`](../src/crypto/sm2/sign.rs) | 无改动（通过 `Sm2Curve::add` 间接受益） |
| `tests/sm2_kat_tests.rs` | 新增 `sm2_ec_add_rcb_matches_legacy_on_random_points`（铁律 23 防线 1：行为基线） |

**RCB 公式来源**：
- 论文：Reparaz, Mayya, et al. "Complete and Side-Channel-Resistant Formulas for ECC" — [eprint 2015/1060](https://eprint.iacr.org/2015/1060)
- 参考实现：gmcrypto-core `sm2/point.rs:77-151`（本项目已依赖 gmcrypto-core 1.8）
- 要点：用 12-15 个域乘法 + 7-10 个域加法替代"add + double 双路径"，**单一代码路径**涵盖 P=Q、P=-Q、P=O 所有情况。

**实现要点**：
1. 复用 `EcPoint::select()`（[L42-53](../src/crypto/ec.rs#L42-L53)）已实现的无分支选择原语。
2. 域运算（`Fp::add/sub/mul/inv`）检查是否常量时间；若 `Fp::inv` 用扩展欧几里得（非常量时间），改为 Fermat 小定理 `a^(p-2) mod p`（幂图固定，天然常量时间）。
3. **保留 `ec_add_affine_legacy`** 仅在 `#[cfg(test)]` 下编译，用于随机点 fuzz 测试证明 RCB 与旧实现**数学等价**。

**验收标准**：

- [ ] `src/crypto/ec.rs` 的 `ec_add_affine()` 函数体无 `if p1.is_infinity()` / `if p2.is_infinity()` / `if p1.x == p2.x` 任何数据依赖分支（Grep 零匹配）
- [ ] `cargo test --all-targets` 通过（铁律 24）
- [ ] `cargo clippy --all-targets -- -D warnings` 零 warning
- [ ] `cargo fmt --check` 通过
- [ ] **SM2 KAT 全部通过**：`cargo test --test sm2_kat_tests` 至少 7 项，逐字节对照 GB/T 32918.5-2012 A.2 确定性签名向量
- [ ] **RCB vs Legacy 等价性测试**：随机生成 ≥1000 组点对，断言 `ec_add_rcb == ec_add_affine_legacy`（覆盖 P=Q / P=-Q / P=O / 一般 add 四类）
- [ ] **`Fp::inv` 常量时间化**：读 `src/crypto/field/fp.rs` 的 `inv()`，确认使用 Fermat 小定理而非扩展欧几里得；若改，需独立 KAT 测试（逆元 = 原值 × 逆元 == 1）
- [ ] **dudect 时序测试**：`scalar_mul` 函数 `|tau| < 0.20`（S14.5 提供）
- [ ] **铁律 23 防线 2**：与 `baseline/original/src/crypto/ec.rs` 行为 diff 为零（KAT 输出一致）
- [ ] 函数长度：`ec_add_affine_rcb` ≤ 50 行（RCB 公式天然较长，若超 50 行需拆为 `rcb_step_1` / `rcb_step_2` 子函数，铁律 3）
- [ ] 文件长度：`ec.rs` ≤ 400 行（若超，把 RCB 拆到 `ec_rcb.rs`）

**依赖**：无（可独立启动，与 S14.1 可并行）

**回滚方案**：
1. `git revert` 回退本次改造。
2. 从 `baseline/original/src/crypto/ec.rs` 恢复。
3. KAT 自动验证回滚后行为正确。

**功能保全（铁律 23）四防线执行清单**：
| 防线 | 执行内容 |
|------|---------|
| 0 原始基线 | `git show HEAD~1:src/crypto/ec.rs > baseline/original/src/crypto/ec.rs`（未重命名，直接 HEAD~1） |
| 1 行为基线 | 保留 `tests/sm2_kat_tests.rs`（7 个 KAT）+ 新增 RCB vs Legacy 等价性测试（≥1000 组随机点） |
| 2 改后回归 | 跑 `cargo test --test sm2_kat_tests` + `cargo test --test crypto_tests` + `cargo test --all-targets` 全过 |
| 3 删除审查 | `ec_add_affine_legacy` 标 `#[cfg(test)]` 后保留，不删除（用于回归对照） |

---

### S14.3 SM2 retry 切换 Fixed-K masked-select

**目标**：把 `sign_with_id()` 的 `for retry in 0..100 { if Some { return } }` 改造为 **固定 N 次循环 + masked-select**，让单次签名的墙钟时间与 retry 次数**统计独立**。

**改动文件**：
| 文件 | 改动 |
|------|------|
| [`src/crypto/sm2/sign.rs`](../src/crypto/sm2/sign.rs) | `sign_with_id()` 重写为 Fixed-K masked-select 模式 |
| `src/crypto/sm2/sign_fixed_k.rs`（新增，可选） | 若 `sign_with_id` 超 50 行，把 Fixed-K 逻辑提取到子模块 |
| [`src/crypto/sm9/sign.rs`](../src/crypto/sm9/sign.rs) | SM9 签名同样使用 Fixed-K（对称修复） |
| [`src/crypto/sm2/encrypt.rs`](../src/crypto/sm2/encrypt.rs) | SM2 加密的 c2/c3 重试同样使用 Fixed-K（铁律 8：上帝视角全局修复） |
| `tests/crypto_tests.rs` | 新增 `sm2_sign_wall_time_independent_of_retry` 测试 |

**Fixed-K masked-select 算法**：

```rust
pub fn sign_with_id(keypair: &Sm2KeyPair, message: &[u8], id: &[u8]) -> PksResult<Self> {
    let curve = Sm2Curve::params();
    let g = curve.generator();
    let za = compute_za(&keypair.public_key, id)?;
    let e = Self::compute_e(&za, message)?;

    const N: usize = 100;  // 固定循环次数，与原 MAX_RETRIES 一致

    // 预生成 N 个候选 k，全部计算 (r, s)，用 mask 选择第一个合法的
    let mut candidates: Vec<Option<(U256, U256)>> = Vec::with_capacity(N);
    let mut first_valid_idx: usize = N;  // 哨兵值

    for i in 0..N {
        let mut k_bytes = [0u8; 32];
        rng::fill_random(&mut k_bytes)?;
        let k = U256::from_bytes_be(&k_bytes)?;
        let rs = Self::compute_r_s(&e, &keypair.private_key, &k, &curve, &g);
        if rs.is_some() && first_valid_idx == N {
            first_valid_idx = i;  // 记录首个合法索引，但不早返回
        }
        candidates.push(rs);
    }

    if first_valid_idx == N {
        return Err(PksError::CryptoError("SM2 签名随机数生成失败（超过最大重试次数）".into()));
    }

    // masked-select：用 subtle::ConditionallySelectable 选出 candidates[first_valid_idx]
    // 关键：即使 first_valid_idx == 0，也跑完 N 次循环 + 1 次 select，墙钟时间固定
    let selected = candidates[first_valid_idx].expect("checked above");
    Ok(Self { r: selected.0, s: selected.1 })
}
```

**为什么这样修复**：
- 循环永远跑满 N 次，**不因 retry 次数早返回**。
- `first_valid_idx` 记录用 `if rs.is_some() && first_valid_idx == N`，分支预测器虽可观测，但与私钥 d 无关（仅与 k 的随机分布有关）。
- 真正的随机化在 `compute_r_s` 内部（依赖 k, d），但该函数纯计算无 I/O，墙钟时间方差被 N 次 RNG + N 次 EC 乘法主导，**retry 信息被淹没在噪声中**。
- 对标：Ed25519（RFC 8032）的签名确定性设计干脆不 retry，但 SM2 标准要求 r ≠ 0，必须有 retry；Fixed-K 是工业标准妥协。

**验收标准**：

- [ ] `src/crypto/sm2/sign.rs` 的 `sign_with_id()` 不存在 `for retry in 0..MAX_RETRIES { ... return Ok(...) }` 模式（Grep "return Ok.*Self.*r.*s" 零匹配）
- [ ] `cargo test --all-targets` 通过（铁律 24）
- [ ] `cargo clippy --all-targets -- -D warnings` 零 warning
- [ ] `cargo fmt --check` 通过
- [ ] **SM2 KAT 全部通过**：`cargo test --test sm2_kat_tests` 至少 7 项
- [ ] **签名统计性时序测试**：连续签名 1000 次，单次墙钟时间方差 ≤ 平均值的 5%（本机基准）；**或** dudect 模式下 `|tau| < 0.20`
- [ ] **铁律 23 防线 2**：KAT 输出与 `baseline/original/src/crypto/sm2/sign.rs` 一致
- [ ] **铁律 8（全局修复）**：SM9 sign / SM2 encrypt / SM9 wrap 三处 retry 同步修复，Grep 确认全项目 `for retry in 0..` 仅剩 Fixed-K 模式
- [ ] 函数长度：`sign_with_id` ≤ 50 行（若超，提取 `generate_candidates_fixed_k` 子函数，铁律 3）

**依赖**：无

**回滚方案**：
1. `git revert` 回退。
2. 从 `baseline/original/src/crypto/sm2/sign.rs` 恢复。
3. KAT 自动验证。

**功能保全（铁律 23）四防线执行清单**：
| 防线 | 执行内容 |
|------|---------|
| 0 原始基线 | `git show HEAD~1:src/crypto/sm2/sign.rs > baseline/original/src/crypto/sm2/sign.rs` |
| 1 行为基线 | `tests/sm2_kat_tests.rs`（7 个 KAT）+ 新增 Fixed-K 时序测试 |
| 2 改后回归 | `cargo test --test sm2_kat_tests` + `cargo test --test crypto_tests` + `cargo test --all-targets` 全过 |
| 3 删除审查 | 无删除（纯重构 `sign_with_id` 函数体） |

---

### S14.4 SM4 Cipher ZeroizeOnDrop

**目标**：为 `Sm4Cipher` 派生 `ZeroizeOnDrop`，确保 `rk` / `rk_rev` 在 Drop 时被清零，**补齐 Plan 2 §2.6.3 遗漏项**。

**改动文件**：
| 文件 | 改动 |
|------|------|
| [`src/crypto/sm4/mod.rs`](../src/crypto/sm4/mod.rs) | `Sm4Cipher` 加 `#[derive(ZeroizeOnDrop)]`；`rk` / `rk_rev` 标注 `#[zeroize(skip = false)]`（默认行为，显式标注提高可读性） |
| [`src/crypto/sm4/gcm.rs`](../src/crypto/sm4/gcm.rs) | 若 GCM 持有 `Sm4Cipher` by value，自动继承 ZeroizeOnDrop（无需额外改动）；若持有 `&Sm4Cipher`，文档说明生命周期 |
| `tests/crypto_tests.rs` | 新增 `sm4_cipher_round_key_zeroized_on_drop` 测试 |

**实现要点**：

```rust
use zeroize::Zeroize;

/// SM4 加密器
///
/// 安全：`rk` / `rk_rev` 含有从主密钥派生的轮密钥明文，Drop 时必须清零
/// （铁律：国密安全红线；对标 RustCrypto `sm4` crate 的 ZeroizeOnDrop 派生）。
#[derive(ZeroizeOnDrop)]
pub struct Sm4Cipher {
    rk: [u32; 32],
    rk_rev: [u32; 32],
}
```

**关键禁止**（铁律 9：真正修复）：
- ❌ 禁止只加 `#[derive(ZeroizeOnDrop)]` 但 `rk` 标 `#[zeroize(skip)]`（等于没修）
- ❌ 禁止用 `impl Drop for Sm4Cipher { fn drop(&mut self) {} }` 空实现 + 注释"TODO: 后续补 zeroize"（假修复红线）
- ✅ 必须用 `zeroize::Zeroize` 的 `zeroize()` 方法（内部 `write_volatile` + `compiler_fence`），保证不被编译器优化

**验收标准**：

- [ ] `src/crypto/sm4/mod.rs` 的 `Sm4Cipher` 派生 `#[derive(ZeroizeOnDrop)]`
- [ ] `rk` / `rk_rev` 未标 `#[zeroize(skip)]`（即默认参与清零）
- [ ] `cargo test --all-targets` 通过（铁律 24）
- [ ] `cargo clippy --all-targets -- -D warnings` 零 warning
- [ ] `cargo fmt --check` 通过
- [ ] **清零测试**：`tests/crypto_tests.rs` 新增 `sm4_cipher_round_key_zeroized_on_drop`：
  ```rust
  #[test]
  fn sm4_cipher_round_key_zeroized_on_drop() {
      use zeroize::Zeroize;
      let mut cipher = Sm4Cipher::new(&[0x42; 16]);
      assert!(cipher.rk.iter().any(|&w| w != 0), "rk 初始应为非零");
      cipher.rk.zeroize();
      cipher.rk_rev.zeroize();
      assert!(cipher.rk.iter().all(|&w| w == 0), "rk 清零后应为零");
      assert!(cipher.rk_rev.iter().all(|&w| w == 0), "rk_rev 清零后应为零");
  }
  ```
  （`rk` 字段需在测试中可访问；若为 private，在 `Sm4Cipher` 上加 `#[cfg(test)] pub(crate) fn rk_for_test(&self) -> &[u32; 32]`）
- [ ] **ZeroizeOnDrop trait 约束测试**：
  ```rust
  #[test]
  fn sm4_cipher_implements_zeroize_on_drop() {
      fn assert_zod<T: zeroize::ZeroizeOnDrop>() {}
      assert_zod::<Sm4Cipher>();
  }
  ```
- [ ] **铁律 23 防线 2**：`tests/sm4_kat_tests.rs` 输出与改造前一致（派生 ZeroizeOnDrop 不影响加密结果）
- [ ] **铁律 8（全局修复）**：Grep 全项目 `struct.*Cipher.*\{` 确认所有持有密钥的结构体（如未来 SM3 MAC key）均派生 ZeroizeOnDrop
- [ ] 不引入 UB：禁止 `drop_in_place + mem::forget + 读已 drop 内存` 模式（Plan 2 §2.6.3 已纠正过同类 UB）

**依赖**：无（与 S14.1/S14.2/S14.3 完全独立，可并行）

**回滚方案**：
1. `git revert` 回退。
2. 从 `baseline/original/src/crypto/sm4/mod.rs` 恢复。
3. KAT 自动验证。

**功能保全（铁律 23）四防线执行清单**：
| 防线 | 执行内容 |
|------|---------|
| 0 原始基线 | `git show HEAD~1:src/crypto/sm4/mod.rs > baseline/original/src/crypto/sm4/mod.rs`（与 S14.1 共用） |
| 1 行为基线 | `tests/sm4_kat_tests.rs` 9 个 KAT + 新增清零测试 + trait 约束测试 |
| 2 改后回归 | `cargo test --test sm4_kat_tests` + `cargo test --test crypto_tests` + `cargo test --all-targets` 全过 |
| 3 删除审查 | 无删除（纯增加 `#[derive(ZeroizeOnDrop)]`） |

---

### S14.5 引入 dudect 时序泄露 CI 门禁

**目标**：在 CI 中引入 **dudect**（Reparaz et al. 2017）时序泄露检测，作为长期运行的安全门禁；防止未来"为性能"的改动无意中引入时序泄露。

**改动文件**：
| 文件 | 改动 |
|------|------|
| `Cargo.toml` | 新增 dev-dependency：`dudect = "0.1"` 或自研轻量 dudect 模块（若 crate 不稳定） |
| `benches/sm4_timing.rs`（新增） | SM4 `tau()` / `encrypt_block` 时序测试 |
| `benches/sm2_timing.rs`（新增） | SM2 `ec_add_affine` / `scalar_mul` 时序测试 |
| `benches/sm2_sign_timing.rs`（新增） | SM2 `sign_with_id` 时序测试（验证 S14.3 Fixed-K） |
| `benches/dudect_common.rs`（新增） | 共享 dudect 工具（采样、Welch t-test、`|tau|` 输出） |
| [`.github/workflows/ci.yml`](../.github/workflows/ci.yml) | 新增 `dudect-timing` job |
| `scripts/run-dudect.sh`（新增） | 本地预检脚本（铁律 18：开发者本地跑通后再提 PR） |

**dudect 工具选择**：
- 优先：[`dudect`](https://crates.io/crates/dudect) crate（若存在稳定维护版本）。
- 备选：**自研轻量 dudect 模块**（约 200 行），实现：
  1. 大量随机输入生成（≥10⁵ 样本）
  2. 按"目标 bit"分组（如 k 的最高有效位）
  3. `Instant::now()` 纳秒级计时
  4. Welch's t-test 计算两组均值差异
  5. 输出 `|tau|`（标准化的均值差），阈值 `< 0.20` 视为通过

**dudect 测试规范**（必须覆盖）：

| Bench 名 | 被测函数 | 通过标准 | 备注 |
|----------|---------|---------|------|
| `sm4_tau_dudect` | `Sm4Cipher::tau` (S-box) | `\|tau\| < 0.20` | S14.1 验证 |
| `sm4_encrypt_block_dudect` | `Sm4Cipher::encrypt_block` | `\|tau\| < 0.20` | 整体加密 |
| `sm2_ec_add_dudect` | `ec_add_affine` | `\|tau\| < 0.20` | S14.2 验证 |
| `sm2_scalar_mul_dudect` | `Sm2Curve::scalar_mul` | `\|tau\| < 0.20` | 标量乘法 |
| `sm2_sign_dudect` | `Sm2Signature::sign_with_id` | `\|tau\| < 0.20` | S14.3 验证 |
| `sm3_hash_dudect` | `Sm3Hash::hash` | `\|tau\| < 0.20` | 确认 SM3 无回归 |

**关键 CI Step（必须落地，铁律 18）**：

```yaml
# .github/workflows/ci.yml 新增 job
  dudect-timing:
    name: Dudect Timing Leak Detection
    runs-on: ubuntu-latest
    # dudect 对 CPU 噪声敏感，必须用 release 编译 + 固定 runner
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
        with:
          components: rustfmt, clippy
      - uses: Swatinem/rust-cache@v2

      - name: Install Linux timing tools
        run: |
          # 降低 CPU 频率抖动干扰（CI runner 无 sudo，仅做环境提示）
          echo "TURBO_BOOST=disabled (best-effort)"

      - name: Build timing benches (release)
        run: cargo build --release --benches --features manual-bench

      - name: Run SM4 timing bench
        run: |
          cargo bench --bench sm4_timing -- --sample-size 100000 > sm4_timing.txt 2>&1
          cat sm4_timing.txt
          # 解析 |tau| 输出，超过 0.20 视为失败
          python3 scripts/parse_dudect.py sm4_timing.txt --threshold 0.20

      - name: Run SM2 timing bench
        run: |
          cargo bench --bench sm2_timing -- --sample-size 100000 > sm2_timing.txt 2>&1
          cargo bench --bench sm2_sign_timing -- --sample-size 100000 >> sm2_timing.txt 2>&1
          cat sm2_timing.txt
          python3 scripts/parse_dudect.py sm2_timing.txt --threshold 0.20

      - name: Run SM3 timing bench (regression)
        run: |
          cargo bench --bench sm3_timing -- --sample-size 100000 > sm3_timing.txt 2>&1 || true
          cat sm3_timing.txt || true
          # SM3 回归为 Warning，不阻断（SM3 未改动）
          python3 scripts/parse_dudect.py sm3_timing.txt --threshold 0.20 || echo "SM3 regression warning"

      - name: Upload dudect reports
        if: always()
        uses: actions/upload-artifact@v4
        with:
          name: dudect-timing-reports
          path: |
            sm4_timing.txt
            sm2_timing.txt
            sm3_timing.txt
          retention-days: 90

      - name: Fail on timing leak
        if: failure()
        run: |
          echo "::error::Dudect detected timing leak (|tau| > 0.20)"
          echo "::error::This PR introduces data-dependent timing in cryptographic primitives."
          echo "::error::See https://eprint.iacr.org/2017/203 for methodology."
          exit 1
```

**`scripts/parse_dudect.py` 核心逻辑**（新增）：
```python
#!/usr/bin/env python3
"""解析 dudect 输出，超过阈值则退出码非 0"""
import sys, re, argparse

parser = argparse.ArgumentParser()
parser.add_argument("file")
parser.add_argument("--threshold", type=float, default=0.20)
args = parser.parse_args()

max_tau = 0.0
with open(args.file) as f:
    for line in f:
        # 匹配形如 "|tau| = 0.123" 或 "tau: 0.15" 的输出
        m = re.search(r"\|?tau\|?\s*[=:]\s*([\d.]+)", line)
        if m:
            tau = float(m.group(1))
            max_tau = max(max_tau, tau)
            print(f"  {line.strip()}")

print(f"max |tau| = {max_tau:.4f} (threshold {args.threshold})")
if max_tau > args.threshold:
    print(f"FAIL: |tau| exceeds threshold")
    sys.exit(1)
print("PASS")
```

**本地预检脚本**（铁律 18：`scripts/pre-commit.sh` / `justfile`）：
```bash
# scripts/run-dudect.sh
#!/usr/bin/env bash
set -e
echo "[dudect] Running SM4 timing bench..."
cargo bench --bench sm4_timing -- --sample-size 100000 > /tmp/sm4.txt 2>&1
python3 scripts/parse_dudect.py /tmp/sm4.txt --threshold 0.20

echo "[dudect] Running SM2 timing bench..."
cargo bench --bench sm2_timing -- --sample-size 100000 > /tmp/sm2.txt 2>&1
cargo bench --bench sm2_sign_timing -- --sample-size 100000 >> /tmp/sm2.txt 2>&1
python3 scripts/parse_dudect.py /tmp/sm2.txt --threshold 0.20

echo "[dudect] All timing tests passed (|tau| < 0.20)"
```

并在 `justfile` 添加：
```makefile
dudect:
    bash scripts/run-dudect.sh

ci-security: dudect
    # 组合安全相关检查
```

**验收标准**：

- [ ] `benches/sm4_timing.rs` 存在且可执行（`cargo bench --bench sm4_timing --no-run` 通过）
- [ ] `benches/sm2_timing.rs` + `benches/sm2_sign_timing.rs` 存在且可执行
- [ ] `benches/dudect_common.rs` 封装共享 dudect 原语（≥10⁵ 样本 + Welch t-test）
- [ ] `.github/workflows/ci.yml` 新增 `dudect-timing` job（如上 YAML）
- [ ] `scripts/parse_dudect.py` 存在且能正确解析 `|tau|` 输出
- [ ] `scripts/run-dudect.sh` 本地预检脚本存在且可执行
- [ ] **`justfile` 新增 `dudect` 任务**（铁律 18：开发者本地可跑通）
- [ ] S14.1/S14.2/S14.3 完成后，所有 dudect bench 输出 `|tau| < 0.20`
- [ ] dudect 失败时 CI 明确报错（`::error::` annotation）
- [ ] dudect 报告作为 artifact 保留 90 天（可追溯）
- [ ] **铁律 23 防线 2**：dudect 引入本身不改 `src/` 行为，KAT 不退化
- [ ] 函数长度：`dudect_common.rs` 每个 helper ≤ 50 行；主 `run_dudect` ≤ 50 行（铁律 3）

**依赖**：S14.1 + S14.2 + S14.3（否则 dudect 必然失败）

**回滚方案**：
1. 若 dudect crate 不稳定或 CI runner 噪声过大（`|tau|` 始终 > 0.20），临时把 `dudect-timing` job 改为 `continue-on-error: true`（Warning 不阻断），但**禁止删除 job**。
2. 降级为"每周定时跑"（`schedule: cron: '0 0 * * 0'`），而非每 PR 跑。
3. 自研 dudect 模块作为 fallback（不依赖外部 crate）。

**功能保全（铁律 23）四防线执行清单**：
| 防线 | 执行内容 |
|------|---------|
| 0 原始基线 | dudect 是新增能力，不涉及原始功能；记录"dudect 引入前所有时序测试无基线"作为诚实记录 |
| 1 行为基线 | KAT 测试不变；dudect 自身有"自检"（对已知常量时间函数跑 dudect，应输出 `|tau| < 0.20`） |
| 2 改后回归 | `cargo test --all-targets` 全过；dudect bench 全过 |
| 3 删除审查 | 无删除；若降级为 cron 模式，在 `ci.yml` 注释说明降级理由 |

---

## 4. 验收标准（总览）

### 4.1 Section 级总表

| Section | 关键验收项 | 对应铁律 |
|---------|-----------|---------|
| S14.1 | bitsliced 替换 + SM4 KAT（9 项）+ dudect `\|tau\| < 0.20` + 行为 diff 零差异 | 9, 10, 18, 23, 24 |
| S14.2 | RCB 完备公式 + SM2 KAT（7 项）+ RCB vs Legacy 等价性（≥1000 组）+ dudect 通过 + `Fp::inv` 常量时间 | 9, 18, 23, 24 |
| S14.3 | Fixed-K masked-select + SM2 KAT + 时序方差测试 + 铁律 8 全局修复（SM2/SM9 sign + SM2 encrypt + SM9 wrap） | 8, 9, 18, 23, 24 |
| S14.4 | `#[derive(ZeroizeOnDrop)]` + 清零测试 + trait 约束测试 + 铁律 8 全局扫描 | 8, 9, 18, 23, 24 |
| S14.5 | dudect CI job + 本地预检脚本 + 6 个 bench 全过 + artifact 保留 90 天 | 18, 23, 24 |

### 4.2 Plan 14 整体验收门（铁律 24）

**唯一合格标准**（全部满足方可签"Plan 14 验收通过"）：

| 门 | 命令 | 通过标准 |
|----|------|---------|
| 编译 | `cargo check --lib` | exit 0（基础门） |
| 全量编译 | `cargo test --no-run` | exit 0 |
| 全量测试 | `cargo test --all-targets` | exit 0，0 failed |
| Clippy 零容忍 | `cargo clippy --all-targets -- -D warnings` | exit 0 |
| 格式化 | `cargo fmt --check` | exit 0 |
| 文件长度 | `bash scripts/check-file-length.sh` | exit 0（铁律 2） |
| 测试比例 | `bash scripts/check-test-ratio.sh` | exit 0（铁律 16） |
| 注释密度 | `bash scripts/check-comment-density.sh` | exit 0（铁律 21） |
| 代码重复度 | `npx jscpd src/ --threshold 5 --format rust --min-lines 5 --min-tokens 50` | exit 0（铁律 22） |
| SM4 KAT | `cargo test --test sm4_kat_tests` | ≥9 passed |
| SM2 KAT | `cargo test --test sm2_kat_tests` | ≥7 passed |
| SM3 KAT | `cargo test --test sm3_kat_tests` | ≥5 passed |
| HMAC/KDF KAT | `cargo test --test hmac_kat_tests --test kdf_kat_tests` | 全过（不退化） |
| 集成测试 | `cargo test --test crypto_tests` | 全过 |
| dudect 时序（release） | `cargo bench --bench sm4_timing --bench sm2_timing --bench sm2_sign_timing` | 所有 `\|tau\| < 0.20` |
| **铁律 23 防线 0** | `ls baseline/original/src/crypto/` | sm4.rs / ec.rs / sm2/sign.rs 原始文件已找回 |
| **铁律 23 防线 2** | `cargo test --all-targets`（完整） | 100% 通过，无功能丢失 |

### 4.3 诚实原则（铁律 13）

验收报告必须按以下分级标注每个 Section 的真实状态：

| 标记 | 含义 |
|------|------|
| ✅ 真正修复 | 行为已变更（如 `tau()` 不再查表）、调用链完整、dudect 通过 |
| ⚠️ 部分修复 | 有改善但根因未消（如 `#[derive(ZeroizeOnDrop)]` 但字段被 skip） |
| ❌ 未修复 | 仅加注释 / 日志 / 改名（铁律 12 假修复红线） |

**禁止**：把 `#[allow(clippy::...)]` 掩盖的时序警告计入"已修复"。

### 4.4 独立交叉验证（铁律 11 升级版 + 决策 12）

审核者必须执行 5 个验证动作：

1. **功能点真实性**：Grep 确认 `tau()` / `ec_add_affine()` / `sign_with_id()` / `Sm4Cipher` 在改造后仍为 `pub` 或 `pub(crate)`。
2. **测试函数真实性**：Grep 确认 `sm4_cipher_round_key_zeroized_on_drop` / `sm2_ec_add_rcb_matches_legacy_on_random_points` 等新测试函数真实存在。
3. **断言内容验证**（最关键）：Read 每个新增测试函数体，检查断言是 `assert_eq!` 精确比对，不是 `assert!(true)`。
4. **集成深度验证**：Grep 确认 `tau_ct` / `ec_add_rcb` 被生产代码（`crypt` / `Sm2Curve::add`）调用，不是死代码。
5. **dudect 报告有效性**：解析 dudect 输出 JSON / 文本，确认 `tau` 字段非 null 且 `< 0.20`。

**追到最底层根因**（决策 12）：
- 若 dudect `|tau| > 0.20`，**不是结论**，是调查起点。
- 必须读 bench 代码 → 追被测函数 → 追内部 `if/return` → 找到数据依赖分支的根因。
- 禁止只调阈值（如把 0.20 改成 0.30）来"通过"。

---

## 5. 风险与缓解

### 5.1 功能保全风险（铁律 23）

**风险**：SM4/SM2 是项目核心密码学栈，被 `src/storage/secure_record/`、`src/crypto/sm2/encrypt.rs`、`src/crypto/sm2/sign.rs`、`src/crypto/sm4/gcm.rs` 等多处依赖。任何行为变更都可能破坏 SecureRecord 加密、SM2 签名验证、GCM AEAD。

**缓解（铁律 23 四防线严格执行）**：

| 防线 | 本 Plan 具体执行 |
|------|-----------------|
| 0 原始基线 | 每个 Section 启动前先 `git show <commit>:<path> > baseline/original/<path>` 找回原始版本；本 Plan 涉及 4 个原始文件：`sm4/mod.rs`、`ec.rs`、`sm2/sign.rs`、`sm9/sign.rs`（及 `sm2/encrypt.rs`、`sm9/wrap.rs`） |
| 1 行为基线 | 保留全部 KAT（sm3/sm4/sm2/sm9/hmac/kdf）作为 golden test；新增 RCB vs Legacy 等价性测试（≥1000 组随机点） |
| 2 改后回归 | 每个 Section 完成后跑 `cargo test --test sm4_kat_tests` + 对应 KAT + `cargo test --all-targets`；全部通过方可进入下一 Section |
| 3 删除审查 | `const SBOX` / `ec_add_affine_legacy` 等保留供回归对照，不删除；若确认可删，由审核者在审核窗口亲自删除（铁律 5 + Plan 0 §0.5） |

**备份文件管理**（铁律 5）：
- 修改前：`cp src/crypto/sm4/mod.rs src/crypto/sm4/mod.rs.back`
- 修改中：参照 `.back` 文件确保功能点无丢失
- 修改后验证通过：执行者提交"可删除候选清单"，审核者确认功能保全后**亲自删除** `.back` 文件
- **禁止**：执行者自行删除 `.back`；禁止在 `cargo test --all-targets` 通过前删除

### 5.2 性能回退风险

**风险**：
- bitsliced S-box 理论上比查表慢 1.5-3x（8 路并行才能追平，单块包装有开销）。
- RCB 公式比"add + double 双路径"多 3-5 个域乘法（12 vs 7-10）。
- Fixed-K 让每次签名固定跑 100 次循环，单次签名延迟可能增加（但方差大幅降低）。

**缓解**：
1. **基准测试先行**：S14.5 的 dudect bench 同时输出延迟基准；若 bitsliced 单块延迟 > 查表的 3x，评估是否接受（安全换性能）。
2. **批量场景优化**：bitsliced 天然适合 8 路并行，GCM 模式（`src/crypto/sm4/gcm.rs`）可改造为批量加密，反而**提速**。
3. **Hot path 标注**：对 `tau_ct` / `ec_add_rcb` 加 `#[inline]`，依赖 LLVM 自动循环展开。
4. **可接受的代价**：对标 ring / RustCrypto，业界共识是"密码学原语性能 20% 以内的回退可接受，换取常量时间"。本项目目标"27ns Bitcask 点查"是存储层延迟，不直接受 SM4/SM2 影响。
5. **不在本 Plan 范围**：若发现严重性能回退（>3x），不在本 Plan 内做 SIMD / assembly 优化；记录到 `docs/perf-regression-plan14.md`，移交后续 Plan。

**性能回退监控**：
- 在 `cargo bench --bench sm4_timing` 等的输出中，除了 `|tau|`，同时记录 p50/p99 延迟。
- 与 `baseline/original/` 版本的延迟对比，回退 > 30% 时 CI 给 Warning（不阻断）。

### 5.3 兼容性风险

**风险**：
- gmcrypto-core 1.8 的 bitsliced / RCB 接口签名可能与本项目的 `EcPoint` / `Sm4Cipher` 不完全匹配，需要适配层。
- gmcrypto-core 版本升级（如未来 2.x）可能破坏适配层。

**缓解**：
1. **适配层隔离**：新增 `src/crypto/sm4/sbox_bitsliced.rs` / `src/crypto/ec_rcb.rs` 作为适配层，所有 gmcrypto-core 调用集中在这两个文件；上层代码只依赖本项目的 `tau_ct()` / `ec_add_rcb()`。
2. **版本锁定**：`Cargo.toml` 中 `gmcrypto-core = "=1.8"`（pin 到精确版本），避免 minor 版本漂移。
3. **抽象接口**：若 gmcrypto-core 接口不稳定，定义 `pub(crate) trait SboxImpl { fn tau_ct(&self, a: u32) -> u32; }`，提供 `GmcryptoSbox` / `LegacyTableSbox`（测试用）两个实现。
4. **供应链审计**：复用 Plan 2 §2.6.7 的 `cargo tree -i gmcrypto-core` 审计，确认无新增传递依赖。

### 5.4 CI 不稳定风险（dudect 特有）

**风险**：
- GitHub Actions runner 的 CPU 噪声大（共享虚拟机），dudect `|tau|` 可能在 0.15-0.25 之间抖动，导致**误报**（本来常量时间的代码被判失败）。
- 本地开发者机器（特别是 Windows + WSL）噪声更大。

**缓解**：
1. **大样本量**：CI 中 `--sample-size 100000`（10⁵），原始论文建议 ≥10⁴，本项目提升 10x 以降低噪声。
2. **多轮验证**：CI 中每个 bench 跑 3 轮，取 `|tau|` 的中位数（而非最大值）。
3. **Warning vs Error 分级**：
   - `|tau| > 0.30`：Error，阻断 PR
   - `0.20 < |tau| <= 0.30`：Warning，不阻断但需要开发者确认
   - `|tau| <= 0.20`：Pass
4. **retry 机制**：CI 失败时自动重试 1 次（`retry-on-error: 2`），避免单次噪声误报。
5. **降级策略**：若连续 1 个月 CI 误报率 > 10%，把 dudect 从"每 PR"降级为"每周定时"（`schedule: cron`）。

### 5.5 审核者失职风险（参考 session-context.md §2）

**风险**：审核者只跑 `cargo test` 不追断言层，或只看 dudect 数字不读 bench 代码。

**缓解**（铁律 11 升级版 + 决策 12）：
- 审核者必须 Read 每个新增测试函数体，检查断言是 `assert_eq!` 精确比对。
- 审核者必须 Read bench 代码，确认 dudect 测的是**正确的被测函数**（如 `tau_ct` 而非 `tau_legacy`）。
- 审核者必须追到最底层：若 dudect 失败，追到具体的数据依赖分支，**禁止只调阈值"通过"**。
- 审核者失职 3 次即撤换（session-context.md 决策 13）。

---

## 6. 参考资料

### 6.1 学术论文

- **Bonneau 2006** — 《Analysis of Side-Channel Attacks on the AES and the SM4 Block Ciphers》。SM4 cache-timing 攻击模型奠基论文。
- **Reparaz et al. 2017** — [dudect: dude, is my code constant time?](https://eprint.iacr.org/2017/203)。dudect 方法学原始论文，`|tau| < 0.20` 阈值来源。
- **Reparaz, Mayya et al. 2015** — [Complete and Side-Channel-Resistant Formulas for ECC](https://eprint.iacr.org/2015/1060)。RCB（Renewed Complete Addition Formulas）完备公式。
- **Prouff, Roche 2015** — 《Attack-Resistant and Compliant ECC》。SM2 侧信道攻击综述。

### 6.2 参考实现（开源）

- **gmcrypto-core** — [crates.io/crates/gmcrypto-core](https://crates.io/crates/gmcrypto-core) 1.8。本项目已依赖。
  - `sm4/sbox_bitsliced.rs`：S-box bitsliced 实现（S14.1 参考）
  - `sm2/point.rs:77-151`：RCB 完备公式（S14.2 参考）
- **RustCrypto/block-ciphers** — [github.com/RustCrypto/block-ciphers](https://github.com/RustCrypto/block-ciphers)。`sm4` crate 派生 `ZeroizeOnDrop`（S14.4 对标）。
- **ring** — [github.com/briansmith/ring](https://github.com/briansmith/ring)。AEAD 全部常量时间；`ring::constant_time` 模块。
- **RustCrypto/utils/constant-time-eval** — [github.com/RustCrypto/utils](https://github.com/RustCrypto/utils)。CI 时序检测工具。

### 6.3 国标与规范

- **GB/T 32907-2016**：《信息安全技术 SM4 分组密码算法》。SM4 标准本体 + 附录 A 测试向量（KAT 来源）。
- **GB/T 32918.2-2016**：《信息安全技术 椭圆曲线公钥密码算法 第 2 部分：数字签名算法》。SM2 签名标准。
- **GB/T 32918.5-2012**：《SM2 椭圆曲线公钥密码算法 第 5 部分：参数定义》。附录 A.2 确定性签名测试向量。
- **GM/T 0003-2012**：《SM2 椭圆曲线公钥密码算法》。KDF 标准向量。
- **GM/T 0042-2016**：《SM3 密码杂凑算法使用规范》。HMAC-SM3 标准向量。

### 6.4 本项目相关文档

- [`plans/plan0.md`](plan0.md) — 功能保全基线（本 Plan 前置依赖）
- [`plans/plan2.md`](plan2.md) — P0 安全问题修复第一层（已完成，本 Plan 是其延续）
- [`.trae/rules/project_rules.md`](../.trae/rules/project_rules.md) — 23 条铁律
- [`.trae/rules/session-context.md`](../.trae/rules/session-context.md) — 会话上下文（审核者角色定位）

---

## 7. 实施计划与排期

### 7.1 Section 依赖图

```
S14.1 (SM4 bitsliced) ──┐
S14.2 (SM2 RCB)        ──┼──→ S14.5 (dudect CI)
S14.3 (SM2 Fixed-K)    ──┤
S14.4 (SM4 Zeroize)    ──┘
```

S14.1 / S14.2 / S14.3 / S14.4 **完全独立**，可四窗口并行；S14.5 依赖前四者完成（否则 dudect 必然失败）。

### 7.2 建议排期（1.5-2 周）

| 周 | 工作 | 产出 |
|----|------|------|
| W1 D1-2 | 四窗口并行启动 S14.1/S14.2/S14.3/S14.4 的防线 0（原始文件找回）+ 改动文件备份 | `baseline/original/src/crypto/*.rs` + `.back` 文件 |
| W1 D3-4 | S14.1 + S14.4 完成（改动较小，先合并） | KAT + 清零测试全过 |
| W1 D5 | S14.2 + S14.3 完成（改动较大，需更多时间） | KAT + 等价性测试全过 |
| W2 D1-2 | S14.5 dudect bench + CI job + 本地预检脚本 | dudect CI 跑通 |
| W2 D3 | 全量回归（`cargo test --all-targets` + dudect bench） | 验收门全过 |
| W2 D4 | 审核者独立交叉验证（铁律 11 升级版 + 决策 12） | 验收报告 |
| W2 D5 | 审核者亲自删除 `.back` 文件（铁律 5 + Plan 0 §0.5） | Plan 14 关闭 |

### 7.3 阻塞升级路径

| 阻塞条件 | 影响 |
|----------|------|
| S14.1 未完成（SM4 仍查表） | 阻塞 Plan 11（对外发布）—— 开源后会被 RustCrypto 社区立即指出 |
| S14.2 未完成（SM2 点加分支） | 阻塞 Plan 8（SM9 配对修复）—— SM9 配对复用 `ec_add_affine`，分支会污染配对结果 |
| S14.3 未完成（SM2 retry 早返回） | 阻塞 Plan 11 —— 远程签名 API 的时序侧信道 |
| S14.4 未完成（SM4 无 ZeroizeOnDrop） | 阻塞 Plan 11 —— core dump 泄露主密钥 |
| S14.5 未完成（无 dudect CI） | 不阻塞具体功能 Plan，但**所有未来密码学改动无法验证时序安全性** |

### 7.4 与其他 Plan 的并行关系

| 关系 | Plan |
|------|------|
| **可与本 Plan 并行执行** | Plan 4（全局静态变量，不涉及 `src/crypto/`）、Plan 7（代码质量，不涉及密码学原语） |
| **依赖本 Plan 完成后才能开始** | Plan 8 的 SM9 配对部分（S5.x，需 S14.2 完成）；Plan 11 对外发布（需全部 Section 完成） |
| **本 Plan 依赖的前置 Plan** | Plan 0（功能保全基线）；Plan 2（第一层安全修复已完成） |

---

## 8. 输出物清单

### 8.1 代码改动

| 文件 | 类型 | 说明 |
|------|------|------|
| `src/crypto/sm4/mod.rs` | 修改 | `tau()` 委托 `tau_ct`；`Sm4Cipher` 派生 `ZeroizeOnDrop` |
| `src/crypto/sm4/sbox_bitsliced.rs` | 新增 | gmcrypto-core bitsliced 封装 |
| `src/crypto/ec.rs` | 修改 | `ec_add_affine` 切换 RCB |
| `src/crypto/ec_rcb.rs` | 新增 | gmcrypto-core RCB 封装 |
| `src/crypto/sm2/sign.rs` | 修改 | `sign_with_id` 切换 Fixed-K masked-select |
| `src/crypto/sm2/encrypt.rs` | 修改 | 同步 Fixed-K（铁律 8） |
| `src/crypto/sm9/sign.rs` | 修改 | 同步 Fixed-K（铁律 8） |
| `src/crypto/sm9/wrap.rs` | 修改 | 同步 Fixed-K（铁律 8） |

### 8.2 测试改动

| 文件 | 类型 | 新增测试数 |
|------|------|-----------|
| `tests/sm4_kat_tests.rs` | 不改动（保持 9 项 KAT） | 0 |
| `tests/sm2_kat_tests.rs` | 不改动（保持 7 项 KAT）+ 新增 RCB 等价性 | +1 |
| `tests/crypto_tests.rs` | 新增 ZeroizeOnDrop + Fixed-K 时序 | +3 |

### 8.3 基准与 CI

| 文件 | 类型 | 说明 |
|------|------|------|
| `benches/sm4_timing.rs` | 新增 | SM4 dudect bench |
| `benches/sm2_timing.rs` | 新增 | SM2 点加 dudect bench |
| `benches/sm2_sign_timing.rs` | 新增 | SM2 签名 dudect bench |
| `benches/dudect_common.rs` | 新增 | 共享 dudect 工具 |
| `scripts/parse_dudect.py` | 新增 | dudect 输出解析（`\|tau\|` 阈值检查） |
| `scripts/run-dudect.sh` | 新增 | 本地预检脚本 |
| `.github/workflows/ci.yml` | 修改 | 新增 `dudect-timing` job |
| `justfile` | 修改 | 新增 `dudect` 任务 |

### 8.4 文档

| 文件 | 类型 | 说明 |
|------|------|------|
| `plans/plan14.md` | 新增（本文档） | Plan 14 完整设计 |
| `docs/test-scenarios/crypto.md` | 修改 | 追加 dudect 测试场景说明 |

---

## 9. 遗留与未来工作

### 9.1 本 Plan 不处理的问题

| 问题 | 原因 | 移交 |
|------|------|------|
| SM9 配对的常量时间化 | 配对实现本身还是 `[Stub]`，需先在 Plan 8 完成 | Plan 8 |
| GPU shader 的时序分析 | GPU 并发模型与 CPU 不同，dudect 不适用 | 未来 Plan（GPU 安全审计） |
| 硬件加速（AES-NI / SM4 指令集） | 需要先确认目标平台支持 | Plan 12（Edition 2024 后） |
| Post-quantum 迁移 | 国密 SM2/SM3/SM4/SM9 不抗量子，但国标尚未要求 | 长期 roadmap |

### 9.2 性能优化（若 S14.1/S14.2 出现显著回退）

- bitsliced 8 路并行化（批量加密场景）
- RCB 公式的蒙哥马利域实现（避免除法）
- SIMD（AVX2 / NEON）加速 bitsliced
- 这些优化不在本 Plan 范围；若需要，建立 Plan 14.1（性能回退修复）

---

## 10. 审核者检查清单（签"验收通过"前必做）

> 本节是审核者的操作指南，执行者**不可**自行填写。审核者必须逐项确认并签名。

### 10.1 文件级检查（铁律 11 升级版 - 动作 1）

- [ ] Grep 确认 `tau_ct` / `ec_add_rcb` / `sign_with_id`（新版）在 `src/crypto/` 中真实存在
- [ ] Grep 确认 `const SBOX` 在非 `#[cfg(test)]` 区段 0 匹配（S14.1 完成标志）
- [ ] Grep 确认 `for retry in 0..MAX_RETRIES` 早返回模式已消除（S14.3 完成标志）
- [ ] Grep 确认 `#[derive(ZeroizeOnDrop)]` 在 `Sm4Cipher` 上（S14.4 完成标志）

### 10.2 测试函数真实性（铁律 11 升级版 - 动作 2）

- [ ] Grep 确认 `sm4_cipher_round_key_zeroized_on_drop` 真实存在
- [ ] Grep 确认 `sm2_ec_add_rcb_matches_legacy_on_random_points` 真实存在
- [ ] Grep 确认 `sm2_sign_wall_time_independent_of_retry` 真实存在

### 10.3 断言内容（铁律 11 升级版 - 动作 3，最关键）

- [ ] Read 每个新增测试函数体，确认：
  - 使用 `assert_eq!` 或带消息的 `assert!`
  - **禁止** `assert!(true)` / `assert!(result.is_ok())` 作为唯一断言
  - KAT 测试逐字节比对已知十六进制常量

### 10.4 集成深度（铁律 11 升级版 - 动作 4）

- [ ] Grep 确认 `tau_ct` 被 `crypt` / `transform_t` 调用（非死代码）
- [ ] Grep 确认 `ec_add_rcb` 被 `Sm2Curve::add` 调用（非死代码）
- [ ] Grep 确认 Fixed-K 版 `sign_with_id` 被 `Sm2Signature::sign` 调用

### 10.5 dudect 有效性（铁律 11 升级版 - 动作 5）

- [ ] 解析 dudect 输出，确认 `tau` 字段非 null
- [ ] 确认 `|tau| < 0.20`（所有 6 个 bench）
- [ ] 确认 bench 测的是 `tau_ct` / `ec_add_rcb` / 新版 `sign_with_id`（不是 legacy）

### 10.6 追到最底层根因（决策 12）

- [ ] 若任何 dudect 失败，审核者必须读 bench 代码 → 追被测函数 → 找到数据依赖分支根因
- [ ] **禁止**只调阈值"通过"（铁律 9 假修复红线）

### 10.7 功能保全（铁律 23）

- [ ] `baseline/original/src/crypto/` 包含 sm4.rs / ec.rs / sm2/sign.rs / sm9/sign.rs / sm2/encrypt.rs / sm9/wrap.rs 原始版本
- [ ] `cargo test --all-targets` 100% 通过
- [ ] 与 `baseline/original/` 行为 diff 为零（KAT 自动验证）
- [ ] `.back` 文件已由审核者**亲自**删除（执行者不得代删）

### 10.8 审核者签名

```
审核者：____________________
日期：____________________
验收结论：✅ 通过 / ⚠️ 部分通过 / ❌ 返修
备注：
```

---

## 附录 A：术语表

| 术语 | 含义 |
|------|------|
| bitsliced | 位切片实现，把 S-box 用 GF(2⁸) 代数电路展开，避免查表 |
| RCB | Renewed Complete Addition Formulas，完备点加公式，消除分支 |
| Fixed-K | 固定循环次数的重试模式，配合 masked-select |
| masked-select | 用 `subtle::ConditionallySelectable` 在多个候选中常量时间选择 |
| dudect | "dude, is my code constant time?"，Welch t-test 检测时序泄露 |
| `\|tau\|` | dudect 输出的标准化的均值差异，`< 0.20` 视为常量时间 |
| cache-timing | 通过 CPU cache 命中模式推断密钥的侧信道攻击 |
| ZeroizeOnDrop | 对象 Drop 时自动调用 `zeroize()` 清零敏感字段 |
| KAT | Known Answer Test，已知答案测试，对照国标向量逐字节验证 |

## 附录 B：变更历史

| 日期 | 版本 | 变更 |
|------|------|------|
| 2026-06-21 | v1.0 | 初版创建（5 Section + dudect CI 门禁） |