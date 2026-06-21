# Plan 15：铁律 1 合规（gmcrypto-core feature 扩展）

> **状态**：⬜ 未启动
> **Tier**：Tier 1（合规扩展 + 自研代码清理）
> **优先级**：P1
> **依赖**：Plan 14（P0 安全红线，尚未创建）、[Plan 0](plan0.md)（功能保全基线，已验收通过）
> **前置阻断**：Plan 14 未完成前，**禁止启动 S15.4 自研代码删除**
> **预估任务数**：4 个 Section（S15.1 ~ S15.4）
> **预计周期**：5-7 个工作日

---

## 0. 前置说明

### 0.1 名词约定

- **铁律 1**：指 [`.trae/skills/pks-db-rules/SKILL.md`](../.trae/skills/pks-db-rules/SKILL.md) "核心原则 1：禁止重复造轮子" —— 与 `project_rules.md` 中"铁律一：二进制优先"是**不同的概念**。本 Plan 标题中的"铁律 1 合规"特指前者。
- **gmcrypto-core**：纯 Rust 国密算法库（crates.io），当前锁定 v1.8.0（见 [`Cargo.lock:601-604`](../Cargo.lock#L601)）。
- **自研代码**：指 [`src/crypto/`](../src/crypto/) 下的 SM2/SM3/SM4/SM9 实现（mod.rs 顶部白纸黑字写"零外部依赖"，但项目已引入 gmcrypto-core，**这是铁律 1 违规的直接证据**）。

### 0.2 当前依赖矛盾（审计快照 2026-06-21）

| 位置 | 声明 | 实际 | 矛盾 |
|------|------|------|------|
| [`Cargo.toml:62`](../Cargo.toml#L62) | `gmcrypto-core = { version = "1.8", features = ["sm4-aead"] }` | 仅启用 1 个 feature | gmcrypto-core 提供的其余能力全部闲置 |
| [`src/crypto/mod.rs:1`](../src/crypto/mod.rs#L1) | "国密算法全自研实现 — 零外部依赖" | 项目已依赖 gmcrypto-core | 文档与依赖直接打架 |
| [`src/storage/secure_record/provider_utils.rs:6`](../src/storage/secure_record/provider_utils.rs#L6) | `use gmcrypto_core::sm4::mode_gcm;` | 实际调用 gmcrypto SM4-GCM | 与 [`src/crypto/sm4/gcm.rs`](../src/crypto/sm4/gcm.rs) 自研 SM4-GCM **并存**，双实现 |

**结论**：项目已做出"引入 gmcrypto-core 作为国密后端"的架构决策，但只走了一半。本 Plan 的目标是把这个决策走完。

---

## 1. 背景与动机

### 1.1 铁律 1 违规现状

当前 [`src/crypto/`](../src/crypto/) 自研了完整的 SM2/SM3/SM4/SM9 栈，同时又在 [`Cargo.toml:62`](../Cargo.toml#L62) 引入了 gmcrypto-core 作为"纯 Rust 国密 Provider"。结果是：

1. **双实现并存**：[`src/crypto/sm4/gcm.rs`](../src/crypto/sm4/gcm.rs)（自研 GCM/GHASH）与 `gmcrypto_core::sm4::mode_gcm`（第三方 GCM）同时存在于代码库，调用方各走各的。
2. **feature 严重闲置**：gmcrypto-core v1.8.0 提供了 10+ 个 feature，当前仅启用 `sm4-aead`，其余能力（bitsliced S-box、SIMD、ASN.1/PEM/PKCS#8、SM4-XTS/CCM、流式 AEAD、SM2 密钥交换）**全部未启用**。
3. **自研代码维护负担**：自研 SM4 SBOX/轮函数/GHASH、自研 SM2 点运算，均需自行维护 KAT、时序安全、侧信道防护 —— 这些在 gmcrypto-core 中已由社区 review 并通过 KAT 验证。
4. **互操作性缺口**：当前 [`src/crypto/sm2/key.rs`](../src/crypto/sm2/key.rs) 只支持裸字节导出（`export_private_key` / `export_public_key`），无法输出 OpenSSL/gmssl 可读的 PEM/PKCS#8/SEC1 格式，阻碍信创合规对接。

**为什么仅启用 `sm4-aead` 不够**：

| 场景 | 仅 `sm4-aead` 的问题 | 启用对应 feature 后 |
|------|---------------------|---------------------|
| 高吞吐 SM4 ECB/CBC 扫描 | 查表 S-box，无 SIMD | bitsliced-simd 提升 2-4× |
| 国密 TLS / mTLS | 无 X.509/PEM 解析 | 启用 asn.1/pkcs8/spki/x509 栈 |
| SM2 密钥持久化到 PKCS#8 | 只能存裸 32 字节 | 启用 pkcs8/sec1 feature |
| 全盘加密 / 块设备 | 无 XTS 模式 | 启用 sm4-xts |
| TLS_SM4_CCM_SM3 密码套件 | 无 CCM | 启用 sm4-ccm |

### 1.2 gmcrypto-core v1.8.0 可用 feature 清单

> **数据来源**：gmcrypto-core v1.8.0 公开文档 + `cargo tree` 依赖树。下表的"启用价值"是**基于项目当前代码与 roadmap 的工程判断**，不是猜测。

| feature 名 | 功能 | PKS-DB 是否已用 | 启用价值 | 对应 Section |
|-----------|------|-----------------|----------|-------------|
| `sm4-aead` | SM4-GCM（含 AAD） | ✅ 已用（[provider_utils.rs:39](../src/storage/secure_record/provider_utils.rs#L39)） | — | — |
| `sm4-bitsliced` | 位切片 S-box（抗 cache 时序侧信道） | ❌ 未启用 | 🔴 **高**（时序安全，对齐 RustCrypto 模式） | S15.1 |
| `sm4-bitsliced-simd` | SIMD 加速位切片（x86_64 AVX2 / ARM NEON） | ❌ 未启用 | 🟡 中（性能，嵌入式 ARM 场景见 `neon` feature） | S15.1 |
| `sm2-key-exchange` | GM/T 0003.3 密钥交换 | ❌ 未启用 | 🟡 中（未来 mTLS / 安全通道） | S15.2 备选 |
| `sm2-asn1` / `sm2-pem` | SM2 密钥的 ASN.1 / PEM 编解码 | ❌ 未启用 | 🔴 **高**（OpenSSL/gmssl 互操作） | S15.2 |
| `pkcs8` | PKCS#8 私钥封装（含加密套件） | ❌ 未启用 | 🔴 **高**（密钥存储标准） | S15.2 |
| `sec1` | SEC1 椭圆曲线点编码（公钥） | ❌ 未启用 | 🔴 **高** | S15.2 |
| `spki` | SubjectPublicKeyInfo（X.509 公钥载体） | ❌ 未启用 | 🟡 中 | S15.2 |
| `x509` | X.509 证书解析（leaf） | ❌ 未启用 | 🟡 中（未来 mTLS 验证） | S15.2 |
| `sm4-xts` | SM4-XTS（磁盘加密） | ❌ 未启用 | 🟢 低（短期无场景，保留 feature 位） | S15.3 |
| `sm4-ccm` | SM4-CCM（TLS 1.3 国密套件） | ❌ 未启用 | 🟡 中（信创 TLS） | S15.3 |
| `sm4-stream` | 流式 CBC/CTR/GCM（update API） | ❌ 未启用 | 🟡 中（大文件流式加密） | S15.3 |
| `sm9` | SM9 标识密码（若提供） | ❌ 未启用 | ⚠️ 待核实（v1.8.0 是否含 SM9 需查文档） | 暂不纳入 |

> **铁律 13 诚实声明**：上表中"v1.8.0 是否提供某 feature"需在 S15.0（前置核对）阶段用 `cargo metadata` 或查阅 crates.io 页面实跑确认。本表基于任务描述提供的信息，**可能存在偏差**。S15.0 未通过前，S15.1-S15.4 禁止启动。

### 1.3 自研代码清理候选清单（S15.4 目标）

> **前置条件**：Plan 14（P0 安全红线）必须先完成。Plan 14 未关闭前，下表任何一行都**禁止删除**。

| 自研代码位置 | 功能 | 替代方案（gmcrypto feature） | 删除前提 |
|-------------|------|----------------------------|----------|
| [`src/crypto/sm4/mod.rs:30-47`](../src/crypto/sm4/mod.rs#L30) | `SBOX[256]` 查表数组 | `sm4-bitsliced` 位切片实现 | S15.1 通过 + KAT 对齐 |
| [`src/crypto/sm4/mod.rs:49-86`](../src/crypto/sm4/mod.rs#L49) | `rotl32`/`tau`/`linear_l`/`transform_t` | 同上（bitsliced 内部封装） | S15.1 通过 |
| [`src/crypto/sm4/mod.rs:88-218`](../src/crypto/sm4/mod.rs#L88) | `Sm4Cipher` 结构体 + `new`/`encrypt_block`/`decrypt_block`/`encrypt_cbc`/`decrypt_cbc` | gmcrypto `sm4` 模块对应 API | S15.3 通过（CBC 在 S15.3） |
| [`src/crypto/sm4/gcm.rs`](../src/crypto/sm4/gcm.rs) | 自研 GCM/GHASH（187 行） | `sm4-aead`（已用） | **与 provider_utils.rs 统一后**才能删 |
| [`src/crypto/sm2/key.rs:64-76`](../src/crypto/sm2/key.rs#L64) | `export_private_key`/`export_public_key` 裸字节导出 | `sec1`/`pkcs8` PEM 导出（保留裸字节为内部 API） | S15.2 通过后**降级为内部辅助**，不直接删 |
| [`src/crypto/sm2/encrypt.rs:18`](../src/crypto/sm2/encrypt.rs#L18) `sm2_ecdh` | 简化版 ECDH | `sm2-key-exchange`（若纳入 S15.2） | 仅在启用 sm2-key-exchange 时考虑 |
| `src/crypto/ec.rs` 部分点运算 | EC 点加法/标量乘 | gmcrypto SM2 后端的内部实现（**不直接暴露**） | ⛔ **不删**：SM9 仍依赖 ec.rs，见 §1.4 |

### 1.4 不删除清单（明确边界）

以下代码**不在本 Plan 删除范围**，需在 S15.4 审查时明确标注"保留原因"：

| 代码 | 保留原因 |
|------|----------|
| `src/crypto/sm9/**` | gmcrypto-core v1.8.0 是否提供 SM9 未核实；即便提供，SM9 [Partial] 状态的 G2 配对 bug 修复属于 Plan 8 范围，不在本 Plan |
| `src/crypto/ec.rs` / `big_int/` / `field/` | SM9 依赖这些底层运算，删除会破坏 SM9 编译 |
| `src/crypto/sm3/**` | gmcrypto-core SM3 是否符合 GM/T 0042 HMAC 场景需验证；当前自研 SM3 已通过 KAT（见 [plan2.md S2.17](plan2.md)） |
| `src/crypto/sm2/sign.rs` / `encrypt.rs` | SM2 签名/加密的业务封装（C1\|C3\|C2 组包、重试退避）不在 gmcrypto feature 范围 |
| `src/crypto/kdf.rs` / `retry.rs` / `rng.rs` / `constant_time.rs` | 项目级通用工具，与 gmcrypto feature 无关 |

---

## 2. Section 拆解

### S15.0 前置核对（阻断 S15.1-S15.4）

**目标**：实跑确认 gmcrypto-core v1.8.0 真实提供的 feature 清单，消除 §1.2 表格的不确定性。

**步骤**：

1. `cargo metadata --format-version 1` 拉取 gmcrypto-core 的 Cargo.toml，解析 `[features]` 表。
2. 对照 §1.2 表格，逐 feature 标注 ✅（存在）/ ❌（不存在）/ ⚠️（名称不同）。
3. 把核实结果写入本文件的 §1.2 备注，并更新 [docs/CODE_REVIEW_FINDINGS.md](../docs/CODE_REVIEW_FINDINGS.md)。

**验收**：

- [ ] `cargo metadata` 命令实跑输出已记录（铁律 11：只信代码）
- [ ] §1.2 表格每个 feature 的"是否存在"已用实跑证据标注
- [ ] 不存在的 feature 从后续 Section 中剔除或标注降级方案

**铁律 18 自动化**：编写 `scripts/check-gmcrypto-features.ps1`，解析 `cargo metadata` 输出与 §1.2 表格对照，任一不一致则 exit 1。

---

### S15.1 启用 SM4 bitsliced + SIMD feature

**目标**：

- [`Cargo.toml:62`](../Cargo.toml#L62) 从 `features = ["sm4-aead"]` 扩展为 `features = ["sm4-aead", "sm4-bitsliced", "sm4-bitsliced-simd"]`。
- 在 [`src/storage/secure_record/provider_utils.rs`](../src/storage/secure_record/provider_utils.rs) 和（若保留的）自研 SM4 路径中，优先路由到 bitsliced 后端。
- 证明 bitsliced 实现与原查表实现**功能等价**（KAT 逐字节一致）。

**改动文件**：

| 文件 | 改动 |
|------|------|
| [`Cargo.toml:62`](../Cargo.toml#L62) | 追加 `sm4-bitsliced`、`sm4-bitsliced-simd` |
| `src/storage/secure_record/provider_utils.rs` | 新增 `sm4_ecb_encrypt_bench_helper`（仅 `#[cfg(test)]`），用于 KAT 对齐验证 |
| `tests/sm4_bitsliced_kat_tests.rs`（新建） | bitsliced vs 查表对照 KAT |
| `benches/sm4_ecb_bench.rs`（新建） | ECB before/after 性能对比 |

**验收**：

- [ ] `cargo build --features sm4-bitsliced-simd` 编译成功（exit 0）
- [ ] `cargo test --test sm4_bitsliced_kat_tests` 全部通过，**断言精确到字节**（禁止仅 `assert!(result.is_ok())`，违反铁律 17）
- [ ] `cargo bench --bench sm4_ecb_bench` 产出 before/after 数据，写入 [`docs/perf-baseline-sm4.md`](../docs/perf-baseline-sm4.md)（新建）
- [ ] **dudect 时序测试**：若 bitsliced 后端被声明为常量时间，需补 dudect 测试（或对照 gmcrypto-core 文档的常量时间声明）—— 对齐 RustCrypto `cipher` crate 的做法
- [ ] [`tests/sm4_kat_tests.rs`](../tests/sm4_kat_tests.rs) 原有 9 个 KAT 测试全部通过（回归）
- [ ] `cargo clippy --all-targets -- -D warnings` exit 0（铁律 18）

**自研代码清理**（S15.1 子任务）：

- ⚠️ **暂不删除** `src/crypto/sm4/mod.rs` 的 SBOX 数组（删除动作统一在 S15.4 执行，本 Section 只做"双实现并存 + KAT 对齐"验证）。
- 本 Section 结束时，代码库应同时存在"自研 SBOX"和"gmcrypto bitsliced"两条路径，**且 KAT 一致**。

**风险**：

| 风险 | 缓解 |
|------|------|
| SIMD 在 ARM 嵌入式场景可能未启用 | 与 `neon` feature 联动；CI 矩阵加 `target: aarch64-unknown-linux-gnu` |
| bitsliced 性能在小数据（<256B）可能不如查表 | benchmark 必须覆盖 16B/256B/4KB/64KB 四档，诚实记录 |

---

### S15.2 启用 ASN.1 / PEM / PKCS#8 / SEC1 / SPKI / X.509 序列化栈

**目标**：

- [`Cargo.toml:62`](../Cargo.toml#L62) 追加 `sm2-asn1`、`sm2-pem`、`pkcs8`、`sec1`、`spki`、`x509`（以 S15.0 实跑结果为准）。
- [`src/crypto/sm2/key.rs`](../src/crypto/sm2/key.rs) 新增：
  - `to_pem_pkcs8(&self, password: Option<&str>) -> PksResult<String>`
  - `from_pem_pkcs8(pem: &str, password: Option<&str>) -> PksResult<Self>`
  - `to_pem_sec1(&self) -> PksResult<String>`（公钥 SEC1）
  - `to_pem_spki(&self) -> PksResult<String>`（公钥 SPKI）
- 新建 `src/crypto/sm2/serde.rs` 承载上述方法（遵守铁律 2：key.rs 当前 109 行，新增预计 +80 行将达 189 行，仍在 400 行限内，但为后续扩展预留空间）。

**改动文件**：

| 文件 | 改动 |
|------|------|
| [`Cargo.toml:62`](../Cargo.toml#L62) | 追加序列化栈 feature |
| `src/crypto/sm2/mod.rs` | 新增 `mod serde;` 及 `pub use` |
| `src/crypto/sm2/serde.rs`（新建） | PEM/PKCS#8/SEC1/SPKI 实现 |
| `src/crypto/sm2/key.rs` | `export_private_key`/`export_public_key` 标注 `#[doc(hidden)]`（保留为内部辅助，不删） |
| `tests/sm2_pem_tests.rs`（新建） | 互操作性测试 |

**验收**：

- [ ] SM2 私钥可导出为 **未加密 PKCS#8 PEM**（`-----BEGIN PRIVATE KEY-----`）
- [ ] SM2 私钥可导出为 **加密 PKCS#8 PEM**（`-----BEGIN ENCRYPTED PRIVATE KEY-----`， passphrase 基于 SM3/KDF，若 gmcrypto 不支持则降级到 PBES2 + SHA-256，记录降级理由）
- [ ] SM2 公钥可导出为 **SEC1 PEM**（`-----BEGIN PUBLIC KEY-----`，含 SM2 OID）
- [ ] SM2 公钥可导出为 **SPKI PEM**（与 SEC1 格式相同，测试断言两者字节级一致）
- [ ] **与 OpenSSL 互操作**：`openssl pkey -in sm2_pkcs8.pem -text -noout` 可正确解析（测试用 `std::process::Command` 调用，若 CI 无 openssl 则 `#[ignore]` 并注明原因）
- [ ] **与 gmssl 互操作**：gmssl v3.1.1 `gmssl sm2 -in sm2_pkcs8.pem` 可解析（同上，`#[ignore]` + 注明）
- [ ] **X.509 leaf 证书解析**：从 PEM 解析出证书的 SPKI，再用 SPKI 还原出 SM2 公钥（链式测试）
- [ ] KAT：至少 1 组国密 SM2 PKCS#8 测试向量（来源：GM/T 0015-2012 或 GmSSL 公开测试向量）
- [ ] 铁律 19：新增错误类型 `PksError::KeySerializationError { stage, source }`，Display 只暴露"密钥序列化失败：{stage}"，Debug 含完整链路 + `source()`
- [ ] 铁律 20：`PKS_CRYPTO_SM2_DEFAULT_KDF` 环境变量可覆盖默认 KDF（SM3 vs SHA-256）

**自研代码清理**（S15.2 子任务）：

- `export_private_key` / `export_public_key` **降级**为 `pub(crate)`（或 `#[doc(hidden)] pub`），作为 PEM 编码的内部构建块。
- **不删除**：这两个方法被 [`compute_za`](../src/crypto/sm2/key.rs#L84) 等内部路径使用，且单测覆盖它们。
- 在 key.rs 顶部加注释："这些裸字节 API 仅供内部使用，外部调用方应优先使用 `serde.rs` 的 PEM 方法"。

---

### S15.3 SM4 模式补全（XTS / CCM / 流式 CBC/CTR/GCM）

**目标**：

- 启用 `sm4-xts`、`sm4-ccm`、`sm4-stream`（以 S15.0 实跑结果为准）。
- 新建 `src/crypto/sm4/modes.rs`，封装 XTS/CCM/流式 API 到 PKS-DB 的 `PksResult<T>` 返回类型。
- **保留**自研 SM4-GCM（[`src/crypto/sm4/gcm.rs`](../src/crypto/sm4/gcm.rs)）的 API 签名不变，内部改为委托给 gmcrypto（适配器模式，对齐铁律 14 智能适配器）。

**改动文件**：

| 文件 | 改动 |
|------|------|
| [`Cargo.toml:62`](../Cargo.toml#L62) | 追加 `sm4-xts`、`sm4-ccm`、`sm4-stream` |
| `src/crypto/sm4/mod.rs` | 新增 `mod modes; pub use modes::{Sm4Xts, Sm4Ccm, Sm4CbcStream, ...};` |
| `src/crypto/sm4/modes.rs`（新建） | XTS/CCM/流式封装 |
| `src/crypto/sm4/gcm.rs` | 内部委托给 gmcrypto（签名保持不变） |
| `tests/sm4_xts_kat_tests.rs`（新建） | XTS KAT |
| `tests/sm4_ccm_kat_tests.rs`（新建） | CCM KAT |
| `tests/sm4_stream_tests.rs`（新建） | 流式 API 往返测试 |

**验收**：

- [ ] **SM4-XTS**：GB/T 17964-2021 至少 2 组测试向量（1 组标准 + 1 组边界：data_unit 长度 = 16 字节）全部通过
- [ ] **SM4-CCM**：RFC 3610 模式测试向量（或 GM/T 0028 SSL VPN 国密版）至少 2 组通过
- [ ] **流式 API**：
  - `Sm4CbcStream::new` → `encrypt_update` × N → `encrypt_finalize` 与一次性 `encrypt_cbc` 输出**字节级一致**
  - 流式解密同上
  - 断言输入分片边界（7B/16B/100B/1KB）正确性
- [ ] **GCM 委托验证**：[`src/storage/secure_record/provider_utils.rs`](../src/storage/secure_record/provider_utils.rs) 的 `sm4_gcm_encrypt`/`decrypt` 在适配器切换后，[`tests/sm4_kat_tests.rs`](../tests/sm4_kat_tests.rs) 全部 9 个测试通过
- [ ] 铁律 19：XTS/CCM 错误路径有独立错误变体（`Sm4XtsError`/`Sm4CcmError`）
- [ ] 铁律 22（代码重复度）：XTS/CCM/流式三个模式的 PKCS7 填充、计数器递增等公共逻辑提取到 `modes/util.rs`，`jscpd` 检测无新增违规

**自研代码清理**（S15.3 子任务）：

- [`src/crypto/sm4/gcm.rs`](../src/crypto/sm4/gcm.rs) 的 `ghash_mul` / `ghash` / `ghash_absorb` / `incr_counter` 改为 `#[doc(hidden)]` 或 `pub(crate)`，仅供测试对照。
- **不立即删除**：保留作为 KAT 对照基线（S15.4 统一删除）。

---

### S15.4 自研代码清理（删除已被 gmcrypto 替代的实现）

> **🚨 前置阻断**：本 Section 依赖 Plan 14（P0 安全红线）已验收通过。Plan 14 未关闭前，**禁止启动任何删除动作**（铁律 23 防线 0）。

**目标**：基于 S15.1-S15.3 的 KAT 对齐结果，安全删除已被 gmcrypto-core 完全替代的自研代码，消除铁律 1 双实现违规。

**删除清单**（最终态）：

| 删除目标 | 替代证据（必须有 KAT 对齐） | 预估减少行数 |
|---------|----------------------------|-------------|
| [`src/crypto/sm4/mod.rs`](../src/crypto/sm4/mod.rs) 的 `SBOX`/`FK`/`CK`/`rotl32`/`tau`/`linear_l`/`linear_l_prime`/`transform_t`/`transform_t_prime` | S15.1 bitsliced KAT | ~80 行 |
| [`src/crypto/sm4/mod.rs`](../src/crypto/sm4/mod.rs) 的 `Sm4Cipher::new`/`encrypt_block`/`decrypt_block`/`crypt` | S15.1 KAT + S15.3 GCM 委托 | ~70 行 |
| [`src/crypto/sm4/mod.rs`](../src/crypto/sm4/mod.rs) 的 `encrypt_cbc`/`decrypt_cbc`/`pkcs7_pad`/`pkcs7_unpad` | S15.3 流式 CBC KAT | ~60 行 |
| [`src/crypto/sm4/gcm.rs`](../src/crypto/sm4/gcm.rs) 全部 187 行 | S15.3 GCM 委托验证 | ~187 行 |
| `src/crypto/sm4/gpu_batch_encrypt`/`gpu_batch_decrypt`（stub） | gmcrypto 后端统一提供批量接口（或保留为 `#[cfg(feature="gpu")]` 包装层） | ~12 行 |

**保留清单**（即便被替代也不删，需逐项说明理由）：

| 保留目标 | 理由 |
|---------|------|
| [`src/crypto/sm2/key.rs`](../src/crypto/sm2/key.rs) `export_private_key`/`export_public_key` | 作为 PEM 编码的构建块，且被 `compute_za` 内部使用 |
| [`src/crypto/sm2/encrypt.rs`](../src/crypto/sm2/encrypt.rs) `sm2_encrypt`/`sm2_decrypt` | 业务封装（C1\|C3\|C2 组包、重试退避），gmcrypto 不提供等价接口 |
| [`src/crypto/sm2/sign.rs`](../src/crypto/sm2/sign.rs) | 同上，签名组包逻辑业务相关 |
| `src/crypto/sm3/**` | SM3 自研已通过 KAT，Plan 14 完成后另行评估 |
| `src/crypto/sm9/**` | gmcrypto-core 是否提供 SM9 需 S15.0 核实；即便提供，SM9 [Partial] 修复属 Plan 8 范围 |
| `src/crypto/ec.rs` / `big_int/` / `field/` | SM9 依赖，删除会破坏编译 |

**执行步骤**（严格遵守铁律 23 四道防线）：

#### 防线 0：原始基线建立（前置阻断）

1. 从 git 历史找回本 Plan 启动前的 `src/crypto/sm4/` 全部文件，存入 `baseline/original/plan15/`。
2. 基于**原始文件**盘点 SM4 模块的全部公开 API 和内部函数（清单写入 [docs/plan15-baseline.md](../docs/plan15-baseline.md)）。

#### 防线 1：行为基线（golden test）

3. 在 `tests/sm4_golden_tests.rs` 中固化当前自研 SM4 的输入→输出对：
   - 至少 10 组 ECB 测试向量（含 GB/T 32907-2016 全部 6 组标准向量）
   - 至少 5 组 CBC 测试向量（含 PKCS7 边界：空明文、16 字节倍数、非对齐）
   - 至少 5 组 GCM 测试向量（含 NIST GCM 测试集）
4. 这些 golden test 在**自研代码存在时**必须通过；在**删除后**（切换到 gmcrypto 后）也必须通过（字节级一致）。

#### 防线 2：改后回归

5. 执行删除动作（每次一个文件，`git mv` 到 `baseline/plan15/deleted/` 而非直接 `rm`，保留 Git 历史）。
6. 每删一个文件立即跑：
   - `cargo check --lib`（铁律 24 编译层）
   - `cargo test --test sm4_golden_tests`（防线 1 基线）
   - `cargo test --test sm4_kat_tests`（已有 KAT）
   - `cargo test --all-targets`（铁律 24 唯一合格标准）
7. 任一测试失败 → 立即 `git checkout` 该文件，根因分析后再试（禁止"降级断言通过"，违反铁律 9）。

#### 防线 3：删除审查

8. 删除完成后，`git diff baseline/original/plan15/ src/crypto/sm4/` 输出功能对比报告（写入 [docs/plan15-regression.md](../docs/plan15-regression.md)）。
9. 功能保留率 = 100%（按公开 API 计）。

**验收**：

- [ ] `src/crypto/sm4/mod.rs` 中 `SBOX` 及相关查表代码已删除（Grep `const SBOX` 无匹配）
- [ ] `src/crypto/sm4/gcm.rs` 已删除或降级为 ≤50 行的薄包装层
- [ ] **`cargo test --all-targets` 全量通过**（铁律 24 唯一合格标准，不接受 `cargo check --lib`）
- [ ] **`git diff baseline/original/plan15/ src/crypto/sm4/` 功能对比无丢失**（铁律 23 防线 2）—— 每个 API 都有 gmcrypto 等价替代证据
- [ ] **`jscpd` 代码重复度检查无新增违规**（铁律 22）
- [ ] **`cargo public-api` 检查**：公开 API 变化清单已记录在 [docs/plan15-api-diff.md](../docs/plan15-api-diff.md)，所有删除的 API 都有等价替代路径
- [ ] **覆盖率门禁**：`src/crypto/` 在删除后覆盖率 ≥ 99%（依赖 [Plan 13](plan13.md) 工具链），核心模块覆盖率不下降
- [ ] **Clippy 零警告**（铁律 18）
- [ ] **`.back` / `.bak` 备份清理**：本 Plan 产生的备份文件由审核者按 session-context 决策 8 统一处理，执行者只能列候选清单（禁止代删）

---

## 3. 验收标准（总览表）

> 本表是 **§2 各 Section 验收项的汇总**，便于审核者按图索骥。铁律 11 升级版：审核者必须实跑每条命令，不接受"代码已写"的静态声明。

| # | 验收项 | 实跑命令 | 通过标准 | 所属 Section | 铁律 |
|---|--------|---------|----------|-------------|------|
| V1 | gmcrypto-core feature 清单已实跑核对 | `cargo metadata --format-version 1` | §1.2 表格每个 feature 标注实跑结论 | S15.0 | 11/13 |
| V2 | bitsliced 编译通过 | `cargo build --features sm4-bitsliced-simd` | exit 0 | S15.1 | 24 |
| V3 | bitsliced KAT 精确断言 | `cargo test --test sm4_bitsliced_kat_tests -- --nocapture` | 全 PASS，断言到字节 | S15.1 | 17 |
| V4 | SM4 ECB before/after 性能数据 | `cargo bench --bench sm4_ecb_bench` | 产出报告，含 16B/256B/4KB/64KB 四档 | S15.1 | — |
| V5 | dudect 时序测试（若适用） | `cargo test --test sm4_dudect_tests -- --ignored` | 常量时间声明通过 | S15.1 | 11 |
| V6 | SM2 PKCS#8 PEM 导出 | `cargo test --test sm2_pem_tests` | 全 PASS | S15.2 | 17 |
| V7 | OpenSSL 互操作 | `openssl pkey -in ... -text -noout`（测试内调用） | 解析成功（无 openssl 的 CI 用 `#[ignore]`） | S15.2 | — |
| V8 | X.509 leaf 证书解析 | 同上 | 解析出 SPKI 并还原 SM2 公钥 | S15.2 | — |
| V9 | SM4-XTS KAT | `cargo test --test sm4_xts_kat_tests` | GB/T 17964-2021 ≥ 2 组通过 | S15.3 | 17 |
| V10 | SM4-CCM KAT | `cargo test --test sm4_ccm_kat_tests` | RFC 3610 / GM/T 0028 ≥ 2 组通过 | S15.3 | 17 |
| V11 | 流式 CBC 与一次性 CBC 字节级一致 | `cargo test --test sm4_stream_tests` | 全 PASS | S15.3 | 17 |
| V12 | GCM 委托切换回归 | `cargo test --test sm4_kat_tests` | 9 个原有测试全 PASS | S15.3 | 23 防线 2 |
| V13 | S15.4 删除前 golden test 基线 | `cargo test --test sm4_golden_tests`（删除前） | 全 PASS，≥ 20 组向量 | S15.4 防线 1 | 23 |
| V14 | S15.4 删除后 golden test 回归 | 同上（删除后） | 全 PASS，字节级一致 | S15.4 防线 2 | 23/24 |
| V15 | **全量测试** | `cargo test --all-targets` | exit 0，0 failed | S15.4 | **24** |
| V16 | 功能对比无丢失 | `git diff baseline/original/plan15/ src/crypto/sm4/` | 每个 API 都有 gmcrypto 替代证据 | S15.4 防线 2 | 23 |
| V17 | 代码重复度无新增违规 | `npx jscpd src/ --threshold 5 --format rust --min-lines 5 --min-tokens 50` | exit 0 | S15.4 | 22 |
| V18 | 公开 API 变化已记录 | `cargo public-api diff` | 输出写入 `docs/plan15-api-diff.md` | S15.4 | 21 |
| V19 | Clippy 零容忍 | `cargo clippy --all-targets -- -D warnings` | exit 0 | 全部 | 18 |
| V20 | 格式化检查 | `cargo fmt --check` | exit 0 | 全部 | 18 |
| V21 | 覆盖率门禁（src/crypto/ ≥ 99%） | `pwsh scripts/check-coverage-threshold.ps1`（Linux CI 全量数据） | src/crypto ≥ 99% | S15.4 | 18 |

---

## 4. 风险与缓解

### 4.1 gmcrypto-core 版本锁定风险

**风险**：gmcrypto-core v1.8.0 是一个相对小众的 crate（crates.io 下载量需核实），未来可能停止维护或发生 breaking change。

**缓解**：

1. **Cargo.toml 锁定 minor 版本**：`version = "1.8"`（当前已是），禁止用 `"*"` 或 `"^1"`。
2. **Cargo.lock 签入仓库**：确保 CI 和开发环境使用完全相同的版本（已签入，见 [Cargo.lock:601-604](../Cargo.lock#L601)）。
3. **供应链审计**：S15.0 阶段跑 `cargo audit` + `cargo deny check advisories`，确认无已知 CVE。
4. **依赖可替换性**：所有 gmcrypto 调用集中在 `src/storage/secure_record/provider_utils.rs` 和（S15.3 后）`src/crypto/sm4/modes.rs` 两个适配器文件中，**禁止**在业务代码中直接 `use gmcrypto_core::...`（对齐铁律 14 智能适配器）。未来替换 gmcrypto 只需改这两个文件。
5. **对标 RustCrypto**：如果 gmcrypto-core 维护停滞，长期可切换到 RustCrypto 生态的 `sm4` crate（https://crates.io/crates/sm4）+ `aes-gcm` 模式的国密分支。本 Plan 的 API 设计保持对 RustCrypto 友好。

### 4.2 自研代码删除导致功能丢失风险（铁律 23）

**风险**：S15.4 删除自研 SM4 代码可能丢失某些被业务依赖的 API 行为（如 [`Sm4Cipher::gpu_batch_encrypt`](../src/crypto/sm4/mod.rs#L208) 的 stub 行为）。

**缓解**：严格按 §2.S15.4 的四道防线执行，**防线 0 未完成禁止开始**、**防线 1 基线未固化禁止改代码**、**防线 2 任一测试失败禁止继续删除**。功能保留率 < 100% 时立即回滚。

### 4.3 互操作性风险（与 OpenSSL / gmssl）

**风险**：SM2 PEM/PKCS#8 在不同实现间的 OID 编码可能不一致（SM2 曲线 OID 是 `1.2.156.10197.1.301`，但部分旧版 OpenSSL 用 secp256v1 OID + SM2 算法标识）。

**缓解**：

1. S15.2 必须用至少 2 个独立工具（OpenSSL ≥ 1.1.1 + gmssl ≥ 3.1.1）交叉验证。
2. KAT 向量来自 GM/T 0015-2012（国密标准）或 GmSSL 公开测试向量，禁止仅用自产自销的向量。
3. 若互操作失败，**降级方案**：保留自研 PEM 编码作为适配层（薄包装），gmcrypto 仅用于密码学核心运算。

### 4.4 SIMD 平台兼容性风险

**风险**：`sm4-bitsliced-simd` 依赖特定 CPU 指令集（AVX2 / NEON），在不支持的平台会编译失败或运行时 panic。

**缓解**：

1. CI 矩阵必须包含：`x86_64-unknown-linux-gnu`、`x86_64-pc-windows-msvc`、`aarch64-unknown-linux-gnu`。
2. gmcrypto-core 应在内部做 CPU 特性检测（运行时或编译时 `#[cfg(target_feature)]`），本 Plan 需在 S15.1 验证此行为。
3. 与 PKS-DB 已有 `neon` feature 联动：`sm4-bitsliced-simd` 在 ARM 平台应自动使用 NEON，不与项目 `neon` feature 冲突。

### 4.5 Plan 14 依赖风险

**风险**：Plan 14（P0 安全红线）尚未创建（见 [plans/](.) 目录），如果 Plan 14 发现自研 SM4/SM2 存在 P0 级安全漏洞，S15.4 删除动作可能与 Plan 14 的修复冲突。

**缓解**：**硬性阻断** —— S15.4 的任何删除动作必须等待 Plan 14 验收通过后才能启动。S15.1-S15.3（启用 feature + KAT 对齐）可以并行进行，但不会删除任何自研代码。

---

## 5. 参考资料

### 5.1 标准文档

| 标准 | 用途 | Section |
|------|------|---------|
| **GM/T 0003.3-2012** SM2 密钥交换 | sm2-key-exchange feature 参考 | S15.2 备选 |
| **GM/T 0015-2012** 基于 SM2 密码算法的数字证书格式 | SM2 PKCS#8/X.509 互操作 KAT | S15.2 |
| **GB/T 17964-2021** 信息安全技术 分组密码算法工作模式 | SM4-XTS KAT | S15.3 |
| **RFC 3610** Counter with CBC-MAC (CCM) | SM4-CCM AES-CCM 模式参考 | S15.3 |
| **RFC 5990** / **RFC 8998** TLS 1.3 国密套件 | TLS_SM4_CCM_SM3 / TLS_SM4_GCM_SM3 需求来源 | S15.3 |
| **GB/T 32907-2016** SM4 分组密码 | ECB KAT 基础 | S15.1 |
| **GB/T 32918.1~5-2016/2017** SM2 椭圆曲线公钥密码 | SM2 序列化 OID 来源 | S15.2 |
| **NIST SP 800-38D** GCM 模式标准 | SM4-GHM 参照 | S15.3 |

### 5.2 工具文档

- gmcrypto-core v1.8.0 文档：https://docs.rs/gmcrypto-core/1.8.0（S15.0 核对来源）
- RustCrypto `cipher` crate：https://docs.rs/cipher（对标对象）
- RustCrypto `pkcs8` crate：https://docs.rs/pkcs8（PKCS#8 API 设计参考）
- OpenSSL SM2 文档：https://www.openssl.org/docs/manmaster/man7/SM2.html
- GmSSL：https://www.gmssl.org/

### 5.3 项目内交叉引用

| 文档 | 引用内容 |
|------|----------|
| [Plan 0](plan0.md) §0.3 | 功能保全基线（防线 0-3）的原始定义 |
| [Plan 2](plan2.md) S2.17-S2.27 | SM4/SM3 KAT 基础（S15.1 KAT 对齐的基础） |
| [Plan 8](plan8.md) P5.x | SM9 配对修复（解释为什么本 Plan 不动 SM9） |
| [Plan 13](plan13.md) | 覆盖率工具链（V21 依赖） |
| [project_rules.md](../.trae/rules/project_rules.md) | 23 条铁律全文 |
| [session-context.md](../.trae/rules/session-context.md) §6 决策 8 | `.back` / `.bak` 删除权归属 |

---

## 6. CI 自动化（铁律 18）

### 6.1 新增 CI 步骤

在 [`.github/workflows/ci.yml`](../.github/workflows/ci.yml) 的 `check` job 中追加：

```yaml
- name: Plan 15 - gmcrypto feature 核对
  run: pwsh ./scripts/check-gmcrypto-features.ps1

- name: Plan 15 - SM4 bitsliced 编译
  run: cargo build --features sm4-bitsliced-simd

- name: Plan 15 - jscpd 重复度检查
  run: npx jscpd src/ --threshold 5 --format rust --min-lines 5 --min-tokens 50

- name: Plan 15 - 公开 API diff
  run: |
    cargo install cargo-public-api
    cargo public-api diff > docs/plan15-api-diff.md
```

### 6.2 新增脚本

| 脚本 | 功能 | 所属 Section |
|------|------|-------------|
| `scripts/check-gmcrypto-features.ps1` | 解析 `cargo metadata`，核对 §1.2 表格 | S15.0 |
| `scripts/run-sm4-bench.ps1` | 跑 SM4 ECB benchmark，生成 before/after 报告 | S15.1 |
| `scripts/check-plan15-baseline.ps1` | 对照 `baseline/original/plan15/` 与当前代码，输出功能保留率 | S15.4 防线 2 |

---

## 7. 审核者关注点（铁律 11 升级版）

> 本节列出审核者在验收本 Plan 时**必须实跑验证**的关键点，不接受文档 ✅ 标记。

### 7.1 功能真实性验证

| 声明 | 验证方法 |
|------|----------|
| "SM2 私钥可导出为 PKCS#8 PEM" | Grep `BEGIN PRIVATE KEY` 字符串在测试输出中真实出现 |
| "SM4-XTS 实现 GB/T 17964 测试向量通过" | Read 测试函数体，断言是 `assert_eq!` 而非 `assert!(result.is_ok())` |
| "删除自研 SM4 后 cargo test --all-targets 通过" | 实跑命令，查看 exit code 和 failed 数 |

### 7.2 测试断言内容验证

对以下测试必须 Read 源码确认断言精度（铁律 17）：

- `tests/sm4_bitsliced_kat_tests.rs`：必须 `assert_eq!(actual, expected)`，禁止 `assert!(!actual.is_empty())`
- `tests/sm2_pem_tests.rs`：PEM 头必须精确匹配 `-----BEGIN PRIVATE KEY-----`（或 ENCRYPTED 变体）
- `tests/sm4_xts_kat_tests.rs`：密文必须逐字节对照国标向量

### 7.3 集成深度验证

| 声明 | 验证方法 |
|------|----------|
| "gmcrypto 调用集中在适配器层" | Grep `use gmcrypto_core` 全项目，结果应 ≤ 2 个文件（provider_utils.rs + modes.rs） |
| "删除 Sm4Cipher 后无残留引用" | Grep `Sm4Cipher` 全项目，结果应为 0（或仅在 baseline/ 下） |

### 7.4 根因追踪（决策 12）

若任何测试失败，审核者必须：

1. Read 失败的测试函数体
2. 追 dispatch 路径（provider → provider_utils → gmcrypto）
3. 追到 gmcrypto-core 的 API 调用层
4. 找到最底层根因（是 feature 未启用？是 API 签名变化？是 KAT 向量本身错误？）
5. 禁止只看"测试失败"就要求返修，必须给出根因分析

---

## 8. 交付物清单

### 8.1 代码文件

- 修改：[`Cargo.toml`](../Cargo.toml)（追加 features）
- 修改：[`src/storage/secure_record/provider_utils.rs`](../storage/secure_record/provider_utils.rs)（bitsliced 路由）
- 新建：`src/crypto/sm2/serde.rs`（PEM/PKCS#8/SEC1/SPKI）
- 新建：`src/crypto/sm4/modes.rs`（XTS/CCM/流式）
- 删除（S15.4）：`src/crypto/sm4/gcm.rs` 或降级为薄包装

### 8.2 测试文件

- 新建：`tests/sm4_bitsliced_kat_tests.rs`
- 新建：`tests/sm2_pem_tests.rs`
- 新建：`tests/sm4_xts_kat_tests.rs`
- 新建：`tests/sm4_ccm_kat_tests.rs`
- 新建：`tests/sm4_stream_tests.rs`
- 新建：`tests/sm4_golden_tests.rs`（S15.4 防线 1）

### 8.3 Benchmark 文件

- 新建：`benches/sm4_ecb_bench.rs`

### 8.4 文档文件

- 新建：`docs/perf-baseline-sm4.md`（S15.1 性能数据）
- 新建：`docs/plan15-baseline.md`（S15.4 防线 0 功能盘点）
- 新建：`docs/plan15-regression.md`（S15.4 防线 2 回归报告）
- 新建：`docs/plan15-api-diff.md`（S15.4 公开 API 变化）

### 8.5 脚本文件

- 新建：`scripts/check-gmcrypto-features.ps1`
- 新建：`scripts/run-sm4-bench.ps1`
- 新建：`scripts/check-plan15-baseline.ps1`

### 8.6 CI 配置

- 修改：[`.github/workflows/ci.yml`](../.github/workflows/ci.yml)（追加 §6.1 步骤）

---

## 9. 与其他 Plan 的关系

| Plan | 关系 | 交互点 |
|------|------|--------|
| [Plan 0](plan0.md) | **强依赖** | S15.4 删除前必须跑 Plan 0 的全量 golden test 基线 |
| Plan 14（P0 安全红线，未创建） | **前置阻断** | S15.4 禁止在 Plan 14 关闭前启动 |
| [Plan 1](plan1.md) | 弱依赖 | S15.2 的 `PKS_CRYPTO_SM2_DEFAULT_KDF` 环境变量走 Plan 1 的配置 override 机制（铁律 20） |
| [Plan 2](plan2.md) | 已关闭 | S15.1 KAT 对齐基于 Plan 2 已有的 9 个 SM4 KAT 测试 |
| [Plan 7](plan7.md) | 弱依赖 | jscpd 代码重复度检查脚本（铁律 22）由 Plan 7 CI 集成 |
| [Plan 8](plan8.md) | 边界划分 | SM9 [Partial] 修复属 Plan 8，本 Plan **不动 SM9** |
| [Plan 13](plan13.md) | 工具依赖 | V21 覆盖率门禁走 Plan 13 的 cargo-llvm-cov 工具链 |

---

## 10. 更新日志

| 日期 | 版本 | 变更 |
|------|------|------|
| 2026-06-21 | v0.1 | 初稿（由密码学工程审核者创建） |

---

> **审核者最终提示**（对齐 session-context §2 "新审核者必读"）：
>
> 1. 本 Plan 涉及**大量代码删除**（S15.4），属于铁律 23 最高风险类别。防线 0-3 四道门禁**缺一不可**。
> 2. gmcrypto-core 的 feature 清单（§1.2）是**基于任务描述的假设**，S15.0 必须实跑核对后才能启动后续 Section。
> 3. Plan 14（前置阻断）尚未创建，本 Plan 的 S15.4 在 Plan 14 关闭前**禁止启动**。S15.1-S15.3 可并行进行。
> 4. 审核者必须追到最底层根因（决策 12）：任何测试失败不是结论，是调查起点。
