# Plan 15：Tongsuo + openHiTLS 分层策略（插件化适配层）

> **状态**：⬜ 未启动
> **Tier**：Tier 1（信创合规 + 互操作性扩展）
> **优先级**：P1
> **依赖**：[Plan 0](plan0.md)（功能保全基线，已验收通过）、[Plan 18](plan18.md)（插件化架构，提供命名规范与三道门禁）、Plan 14（P0 安全红线，已 98%，待审核者验收）
> **前置阻断**：Plan 14 未关闭前，**禁止启动 S15.5 自研代码清理**（S15.0–S15.4 可先行，与 Plan 14 无文件冲突）
> **顶层依据**：[docs/crypto-strategy-2026.md](../docs/crypto-strategy-2026.md) §3「openHiTLS vs Tongsuo 选型决策」
> **预估任务数**：6 个 Section（S15.0 ~ S15.5）
> **预计周期**：8-12 个工作日

---

## 0. 前置说明

### 0.1 本 Plan 的定位转变（v0.1 → v1.0）

本 Plan v0.1 的方向是「扩展 gmcrypto-core feature」。经 [crypto-strategy-2026.md](../docs/crypto-strategy-2026.md) §2.3 论证，**RustCrypto/gmcrypto-core 作为底层依赖属于信创高风险**（受境外实体控制），故 v1.0 完全转向：

| 维度 | v0.1（废弃） | v1.0（本文件） |
|------|--------------|----------------|
| 底层实现来源 | gmcrypto-core（RustCrypto 生态） | **Tongsuo C 库（蚂蚁集团 + 开放原子）** |
| Rust 绑定 | 直接 `use gmcrypto_core::*` | **rust-tongsuo binding**（FFI） |
| 参考实现 | 无 | **openHiTLS KAT 黄金参考**（ISO 19790 Level 2） |
| 启用方式 | 扩展 Cargo feature | **独立插件 crate** `pks-plugin-sec-tongsuo` |
| 核心 SM2/SM3/SM4 | 计划被替代并删除 | **保留在主 crate**，Tongsuo 仅提供增强能力 |

### 0.2 名词约定

| 名词 | 含义 |
|------|------|
| **Tongsuo（铜锁）** | 蚂蚁集团主导、开放原子托管的密码学库，基于 OpenSSL/BabaSSL 分支，GM/T 一级（软件）认证，Apache 2.0 |
| **rust-tongsuo** | Tongsuo 的 Rust 绑定（FFI），由 Tongsuo Project 官方维护 |
| **RustyVault** | 基于 Tongsuo 的 Rust secrets management 项目（证明 rust-tongsuo 生产可用） |
| **openHiTLS** | 华为主导的开源密码学库，GM/T 一级 + **ISO 19790 Level 2** 认证，**支持 SM9**（v0.3.0+） |
| **主 crate** | `pks-db` 本体，包含 SM2/SM3/SM4/SM9 基础算法（所有用户必需） |
| **适配层插件** | `pks-plugin-sec-tongsuo`，通过 FFI 调用 Tongsuo C 库，提供增强能力 |
| **KAT 黄金参考** | 从 openHiTLS 提取的标准测试向量，用于交叉验证 Tongsuo 适配层和自研实现的正确性 |

### 0.3 与 [crypto-strategy-2026.md](../docs/crypto-strategy-2026.md) 的对齐

本 Plan 严格执行顶层战略 §3.2「Tongsuo 为主 + openHiTLS 为黄金参考」的选型结论，不偏离、不重新论证。任何对本 Plan 方向的质疑，应先质疑顶层战略文档。

### 0.4 铁律约束清单

| 铁律 | 在本 Plan 的具体要求 |
|------|---------------------|
| **铁律 1（二进制优先）** | 插件 ↔ 主 crate 之间不走 TOML/JSON，用 trait object + bincode |
| **铁律 11（审核者深度核对）** | 每个 Section 必须验证 FFI 调用真实存在、KAT 断言到字节、插件真实独立编译 |
| **铁律 14（智能适配器）** | 所有 Tongsuo 调用集中在适配层，主 crate 业务代码不直接 FFI |
| **铁律 17（测试规范）** | KAT 测试断言 `assert_eq!` 到字节，禁止 `assert!(result.is_ok())` |
| **铁律 19（Display/Debug 分离）** | FFI 错误必须包装为 `PksError::TongsuoFfiError { stage, source }` |
| **铁律 22（代码重复度）** | XTS/CCM/streaming 公共填充/计数器逻辑提取到 `modes/util.rs` |
| **铁律 23（功能保全）** | S15.5 删除自研代码必须执行四道防线 |
| **铁律 24（全量编译）** | 每个 Section 结束必须 `cargo test --all-targets` 通过 |

---

## 1. 背景与动机

> **信创答辩必读**：与 Tongsuo 的差异化定位 + 二进制大小澄清，详见 [crypto-strategy-2026.md](../docs/crypto-strategy-2026.md) §3.4（青出于蓝：底层相同，上层超越）+ §3.5（openHiTLS 不是运行时依赖，二进制不会两者相加）。

### 1.1 为什么放弃 gmcrypto-core 路径

原 v0.1 Plan 依赖的 gmcrypto-core 存在以下致命问题：

| 问题 | 影响 |
|------|------|
| **信创高风险** | RustCrypto 生态受境外实体控制，[crypto-strategy-2026.md](../docs/crypto-strategy-2026.md) §2.3 第 13 条明确「严禁直接复用受境外实体控制的开源库」 |
| **维护活跃度未知** | crates.io 下载量小众，长期维护承诺不明 |
| **认证缺失** | 无 GM/T 认证、无 ISO 19790 认证，信创评分扣分 |
| **审计责任主体在境外** | 出现安全漏洞时无法追责到国内主体 |

### 1.2 为什么选择 Tongsuo + openHiTLS 组合

**Tongsuo 作为主底座**的理由：

| 维度 | Tongsuo 的优势 |
|------|---------------|
| **Rust 生态成熟** | 有官方 rust-tongsuo binding + RustyVault 生产级项目背书 |
| **GM/T 一级认证** | 软件密码模块一级认证（满足信创基础门槛） |
| **国内主导** | 蚂蚁集团 + 开放原子开源基金会，审计责任主体在国内 |
| **许可证友好** | Apache 2.0，商业使用无障碍 |
| **OpenSSL 兼容** | 基于 OpenSSL fork，API 熟悉度高，PEM/X.509 互操作天然保证 |

**openHiTLS 作为黄金参考**的理由：

| 维度 | openHiTLS 的优势 |
|------|-----------------|
| **ISO 19790 Level 2** | 国内唯一拿到 ISO 19790 Level 2 认证的开源密码库，权威性最高 |
| **SM9 支持** | v0.3.0+ 支持 SM9，可为主 crate 自研 SM9 提供 KAT 对照 |
| **形式化验证强项** | 关键算法经过形式化验证，KAT 向量可信度最高 |
| **互补不冲突** | 华为生态与蚂蚁生态互补，两者交叉验证形成「双重保险」 |

### 1.3 Tongsuo 不替代什么（关键边界）

> **顶层战略原则**（[crypto-strategy-2026.md](../docs/crypto-strategy-2026.md) §3.3）：核心 SM2/SM3/SM4/SM9 基础算法**保留在主 crate，不外迁**。Tongsuo 只提供**增强能力**。

| 能力 | 位置 | 理由 |
|------|------|------|
| SM2 签名/加密核心运算 | 主 crate（保留） | 所有用户必需，外迁破坏「开机即用」 |
| SM3 哈希核心 | 主 crate（保留） | 同上，且已通过 KAT（Plan 2） |
| SM4 块加密核心 | 主 crate（保留） | 同上 |
| SM9 标识密码 | 主 crate（保留） | Tongsuo 不支持 SM9，是功能护城河 |
| **PEM/PKCS#8/SEC1/SPKI/X.509 序列化** | **Tongsuo 适配层**（新增） | 互操作需求，Tongsuo 原生支持 OpenSSL 格式 |
| **SM4-XTS/CCM/streaming** | **Tongsuo 适配层**（新增） | TLS/磁盘加密场景，Tongsuo 实现成熟 |
| **SM2 密钥交换（ECDH）** | **Tongsuo 适配层**（新增） | 未来 mTLS 场景 |

### 1.4 当前依赖矛盾（审计快照 2026-06-21）

| 位置 | 声明 | 实际 | 矛盾 |
|------|------|------|------|
| [`Cargo.toml:62`](../Cargo.toml#L62) | `gmcrypto-core = { version = "1.8", features = ["sm4-aead"] }` | RustCrypto 生态依赖 | 信创高风险，需替换 |
| [`src/crypto/mod.rs:1`](../src/crypto/mod.rs#L1) | "国密算法全自研实现 — 零外部依赖" | 项目已依赖 gmcrypto-core | 文档与依赖打架 |
| [`src/storage/secure_record/provider_utils.rs:6`](../src/storage/secure_record/provider_utils.rs#L6) | `use gmcrypto_core::sm4::mode_gcm;` | 实际调用 gmcrypto SM4-GCM | 需迁移到 Tongsuo 适配层 |

**结论**：本 Plan 要做两件事——① 用 Tongsuo 适配层**替代** gmcrypto-core 的所有调用；② 在适配层内提供原 v0.1 计划的 bitsliced/PEM/XTS/CCM/streaming 增强。

---

## 2. Tongsuo vs openHiTLS 选型

### 2.1 对比矩阵（来源：[crypto-strategy-2026.md](../docs/crypto-strategy-2026.md) §3.1）

| 维度 | openHiTLS | Tongsuo |
|------|-----------|---------|
| 发起方 | 华为 + 13 家产学研 | 蚂蚁集团 + 开放原子 |
| GM/T 认证 | **一级** + **ISO 19790 Level 2** | 一级（软件）+ 二级（混合硬件） |
| SM9 支持 | ✅ v0.3.0 新增 | ❌ **不支持** |
| Rust 生态 | ❌ 无 binding | ✅ rust-tongsuo + RustyVault |
| 形式化验证 | ✅ 强项 | 🟡 一般 |
| 许可证 | MulanPSL-2.0 | Apache 2.0 |
| 综合评分 | 8.4 | 8.3 |

### 2.2 选型结论（不重新论证，遵从顶层战略）

| 角色 | 选择 | 理由 |
|------|------|------|
| **主底座**（Rust binding） | **Tongsuo** | 有 rust-tongsuo + RustyVault，Rust 生态成熟 |
| **黄金参考**（KAT 对照） | **openHiTLS** | ISO 19790 Level 2 + 有 SM9，作为正确性交叉验证 |
| **自研保留** | PKS-DB SM9 | Tongsuo 无 SM9，SM9 是功能护城河 |
| **GPU 加速** | PKS-DB 自研 | Tongsuo/openHiTLS 均无 GPU 加速，这是差异化 |

### 2.3 不做什么（明确边界）

| 不做 | 原因 |
|------|------|
| ❌ 直接依赖 RustCrypto sm2/sm3/sm4 作为底层 | 信创高风险（[crypto-strategy-2026.md](../docs/crypto-strategy-2026.md) §1.3） |
| ❌ 把核心 SM2/SM3/SM4/SM9 外迁为可选插件 | 所有用户都需要基础国密能力，外迁破坏「开机即用」 |
| ❌ 保留 gmcrypto-core 作为底层依赖 | 信创高风险，S15.5 必须清除 |
| ❌ 从零自研 bitsliced/RCB/safegcod | 违反铁律 1，应通过 Tongsuo C 库获得 |

---

## 3. 分层架构设计

### 3.1 架构图

```
┌──────────────────────────────────────────────────────────┐
│  上层 API（PKS-DB 自研，保持不变）                          │
│  Sm2Signature / Sm4Cipher / Sm3Hash / Sm9MasterKey       │
├──────────────────────────────────────────────────────────┤
│  插件适配层（本 Plan 新增，独立 crate）                     │
│  pks-plugin-sec-tongsuo                                  │
│    ├── FFI 绑定（rust-tongsuo 或自建 sys crate）          │
│    ├── SM2 PEM/PKCS#8/SEC1/SPKI/X.509                    │
│    ├── SM4 XTS/CCM/streaming                             │
│    └── SM2 密钥交换                                       │
├──────────────────────────────────────────────────────────┤
│  底层（Tongsuo C 库，通过 FFI 调用）                        │
│  SM2/SM3/SM4 实现（GM/T 一级认证）                         │
├──────────────────────────────────────────────────────────┤
│  黄金参考（openHiTLS，KAT 对照，不直接依赖）                │
│  SM2/SM3/SM4/SM9 标准测试向量                             │
├──────────────────────────────────────────────────────────┤
│  核心算法（主 crate，所有用户必需，不变）                   │
│  PKS-DB 自研 SM2 / SM3 / SM4 / SM9 基础实现               │
└──────────────────────────────────────────────────────────┘
```

### 3.2 插件 crate 设计

**Crate 名**：`pks-plugin-sec-tongsuo`
**位置**：`crates/pks-plugin-sec-tongsuo/`（参照 Plan 18 目录规范）
**`name()`**：`"security:pks.tongsuo"`（参照 Plan 18 §18.1.1 三层命名）
**Cargo feature**：`sec-tongsuo = ["dep:pks-plugin-sec-tongsuo"]`
**默认启用**：✅ 在 `[features] default` 中（参照顶层战略 §4.2）

```toml
# 主 crate Cargo.toml（pks-db/Cargo.toml）
[dependencies]
pks-plugin-sec-tongsuo = { path = "../crates/pks-plugin-sec-tongsuo", optional = true }

[features]
default = [
    "sec-xinchuang",   # 信创合规增强（Plan 14，待创建）
    "sec-tongsuo",     # Tongsuo 适配（本 Plan）
]

# Tongsuo 适配层：PEM/PKCS#8/SEC1/SPKI/X.509/XTS/CCM/streaming
sec-tongsuo = ["dep:pks-plugin-sec-tongsuo"]
```

### 3.2.1 包大小控制策略（信创答辩核心）

> **典型质疑**："你们同时引入 Tongsuo 和 openHiTLS，二进制是不是两个库相加？"
>
> **回答**：不是。两个库的引入方式完全不同，且通过三重机制控制包大小。

#### 三重包大小控制机制

| 机制 | 作用 | 效果 |
|------|------|------|
| **① openHiTLS 零运行时** | openHiTLS **不进入 Cargo.toml**，只从其 GitHub 测试目录复制 KAT 向量（纯十六进制字符串）到 `tests/kat_vectors/` | openHiTLS 的 C 代码完全不进二进制，KAT 向量只在 `cargo test` 时编译 |
| **② Tongsuo 动态链接** | Tongsuo C 库通过 `.so/.dll/.dylib` **动态链接**，不静态编译进二进制 | 二进制本体不含 Tongsuo 的代码，运行时从系统路径加载 |
| **③ 条件编译互斥** | `#[cfg(feature)]` 保证 Tongsuo 后端和自研后端**永远不会同时编译** | 同一时刻二进制里只有一套 SM4 实现 |

#### 具体的 Cargo.toml 依赖声明

```toml
# ❌ openHiTLS 完全不出现在任何 Cargo.toml 中
# 它的测试向量作为纯数据文件手动复制到 tests/kat_vectors/

# pks-db/Cargo.toml（主 crate）
[dependencies]
# Tongsuo：optional = true，关闭 feature 时完全不编译
pks-plugin-sec-tongsuo = { path = "../crates/pks-plugin-sec-tongsuo", optional = true }
# PQC：optional = true，默认关闭
pks-plugin-sec-pqc = { path = "../crates/pks-plugin-sec-pqc", optional = true }

[features]
default = ["sec-tongsuo"]  # 国内用户默认启用
sec-tongsuo = ["dep:pks-plugin-sec-tongsuo"]
sec-pqc = ["dep:pks-plugin-sec-pqc"]
```

```toml
# crates/pks-plugin-sec-tongsuo/Cargo.toml（插件 crate）
[dependencies]
# Tongsuo C 库：动态链接（dlopen），不是静态编译
tongsuo-sys = { version = "0.1", features = ["dynamic-link"] }
# 或使用 rust-tongsuo（如果维护活跃）
# rust-tongsuo = { version = "0.x" }
```

#### 各安装场景的实际包大小

| 安装命令 | Tongsuo | openHiTLS | 自研 SM4 | 实际大小 |
|---------|---------|-----------|---------|---------|
| `cargo build`（默认）| ✅ 动态链接（系统 .so） | ❌ 不存在 | ❌ cfg 跳过 | PKS-DB 核心 + Tongsuo.so（系统库） |
| `cargo build --no-default-features` | ❌ 不编译 | ❌ 不存在 | ✅ 自研实现 | **最小**（纯 Rust，无 C 依赖） |
| `cargo build --features sec-pqc` | ✅ 动态链接 | ❌ | ❌ | 核心 + Tongsuo + PQC crate |

**核心结论**：
- **openHiTLS 永远不进 Cargo.toml** → 零运行时成本
- **Tongsuo 动态链接** → .so 是系统库，不算进二进制本体
- **条件编译互斥** → Tongsuo 后端和自研后端不会同时存在
- **关闭 feature 时 Cargo.lock 干净** → `cargo tree` 不显示 Tongsuo

### 3.3 插件 trait 接口（参照 Plan 18 §18.0 与顶层战略 §4.3）

```rust
//! pks-plugin-sec-tongsuo：Tongsuo 适配层插件
//!
//! 职责：通过 rust-tongsuo FFI 调用 Tongsuo C 库，提供增强密码学能力。
//! 核心 SM2/SM3/SM4/SM9 基础算法在主 crate，本插件只提供互操作/序列化增强。

use pks_db::plugin::SecurityPlugin;
use pks_db::error::PksResult;

/// Tongsuo 适配层插件
pub struct TongsuoPlugin {
    // Tongsuo 库上下文（FFI 初始化后填充）
    ctx: TongsuoContext,
}

impl SecurityPlugin for TongsuoPlugin {
    /// Plan 18 §18.1.1 命名规范
    fn name(&self) -> &str {
        "security:pks.tongsuo"
    }

    fn capabilities(&self) -> SecurityCapabilities {
        SecurityCapabilities {
            sm2_pem_pkcs8: true,           // PEM/PKCS#8 私钥
            sm2_sec1_spki: true,           // SEC1/SPKI 公钥
            x509_leaf_parse: true,         // X.509 leaf 证书解析
            sm4_xts: true,                 // SM4-XTS 磁盘加密
            sm4_ccm: true,                 // SM4-CCM TLS 套件
            sm4_streaming: true,           // 流式 CBC/CTR/GCM
            sm2_key_exchange: true,        // GM/T 0003.3 ECDH
            openssl_interop: true,         // OpenSSL 互操作
        }
    }

    fn initialize(&self, ctx: &SecurityContext) -> PksResult<()> {
        // FFI 初始化 Tongsuo 库
        self.ctx.init()
    }
}
```

### 3.4 主 crate 调用契约

主 crate 业务代码**禁止**直接调用 Tongsuo FFI，必须通过插件 trait：

```rust
// 允许（通过插件 trait）
let plugin = registry.get("security:pks.tongsuo")?;
plugin.sm2_export_pem_pkcs8(key, password)?;

// 禁止（违反铁律 14 智能适配器）
let result = unsafe { tongsuo_sys::SM2_PEM_write(...) };
```

Grep 验收：`use tongsuo_sys` 全项目应**仅出现在 `crates/pks-plugin-sec-tongsuo/` 下**。

---

## 4. Section 拆解

### S15.0 前置核对（阻断 S15.1-S15.5）

**目标**：实跑确认 Tongsuo / openHiTLS / rust-tongsuo 三者的版本与可用性，消除后续 Section 的假设。

**步骤**：

1. **Tongsuo 版本核对**：
   - 查阅 [Tongsuo GitHub Releases](https://github.com/Tongsuo-Project/Tongsuo/releases)，锁定最新稳定版（写本文件时为 8.4.0，S15.0 需实跑确认）
   - 确认该版本支持 SM2/SM3/SM4 全套 + XTS/CCM
   - 确认 GM/T 一级认证范围覆盖所需算法
2. **rust-tongsuo 可用性核对**：
   - `cargo search rust-tongsuo` 拉取最新版本号
   - `cargo metadata` 检查是否已有 crate（若无，则需自建 `tongsuo-sys` FFI 绑定）
   - 阅读 [rust-tongsuo 文档](https://github.com/Tongsuo-Project/rust-tongsuo)，确认 API 覆盖：SM2 PEM、SM4 XTS/CCM、密钥交换
3. **openHiTLS KAT 向量核对**：
   - 克隆 [openHiTLS repo](https://github.com/openHiTLS/openHiTLS)，提取 `test/` 目录下的 SM2/SM3/SM4/SM9 KAT 向量
   - 评估向量覆盖度：是否包含 GM/T 0003/0004/0009/0044 全部标准向量
   - 把向量清单写入 [docs/plan15-openhi-kat-inventory.md](../docs/plan15-openhi-kat-inventory.md)
4. **环境准备**：
   - 本地编译 Tongsuo C 库（Linux/macOS 用 `./config && make`，Windows 用 vcpkg 或 vcpkg-binary）
   - 确认 `PKG_CONFIG_PATH` 或 `OPENSSL_DIR` 环境变量能被 rust-tongsuo 找到

**验收**：

- [ ] Tongsuo 版本号已锁定并写入 [`Cargo.toml`](../Cargo.toml) 的 `pks-plugin-sec-tongsuo/Cargo.toml`
- [ ] rust-tongsuo（或自建 sys crate）的 API 覆盖清单已实跑确认
- [ ] openHiTLS KAT 向量清单已提取并写入 docs
- [ ] 至少 1 台 CI 机器（ubuntu-latest）能成功编译 Tongsuo C 库
- [ ] 铁律 13：若 rust-tongsuo 不可用需自建 FFI，必须在本 Section 显式声明降级方案

**风险**：若 rust-tongsuo 维护停滞或 API 覆盖不全，需在 S15.1 自建 `tongsuo-sys` crate（基于 `bindgen`）。预估自建工作量 +3 个工作日。

---

### S15.1 创建 pks-plugin-sec-tongsuo 插件 crate + 基础 FFI

**目标**：

- 新建 `crates/pks-plugin-sec-tongsuo/` 独立 crate
- 实现 `TongsuoPlugin` 骨架，注册到主 crate 的 plugin registry
- 建立最小 FFI 调用链路（如 SM3 哈希一次调用），证明 Tongsuo C 库被正确加载
- 通过 Plan 18 三道门禁

**改动文件**：

| 文件 | 改动 |
|------|------|
| `crates/pks-plugin-sec-tongsuo/Cargo.toml`（新建） | crate 元数据 + 依赖 `tongsuo-sys`（或 `rust-tongsuo`）+ `pks-db` plugin trait |
| `crates/pks-plugin-sec-tongsuo/src/lib.rs`（新建） | `TongsuoPlugin` 结构体 + `impl SecurityPlugin` |
| `crates/pks-plugin-sec-tongsuo/src/ffi.rs`（新建） | FFI 绑定薄包装（unsafe 集中此处，符合铁律 14） |
| `crates/pks-plugin-sec-tongsuo/src/error.rs`（新建） | `TongsuoError` 错误链（铁律 19） |
| `crates/pks-plugin-sec-tongsuo/tests/basic_ffi_tests.rs`（新建） | 最小 FFI 调用测试（SM3 "abc" → 标准向量） |
| [`Cargo.toml`](../Cargo.toml)（主 crate） | 新增 `pks-plugin-sec-tongsuo` 可选依赖 + `sec-tongsuo` feature |
| `src/plugin/registry.rs` | 注册 TongsuoPlugin（在 `sec-tongsuo` feature 下） |

**验收**：

- [ ] `cargo build -p pks-plugin-sec-tongsuo` 独立编译通过（exit 0）
- [ ] **门禁 B（双向编译）**：`cargo build --no-default-features` + `cargo build --all-features` 均通过
- [ ] **门禁 C（依赖隔离）**：`cargo tree --no-default-features | grep tongsuo` 无输出（关闭 feature 时依赖不出现）
- [ ] `cargo test -p pks-plugin-sec-tongsuo` 全部通过，最小 SM3 测试断言 `assert_eq!(hash, expected)`
- [ ] 主 crate 注册：`cargo test --features sec-tongsuo test_plugin_registry` 通过，断言 `"security:pks.tongsuo"` 在注册表中
- [ ] FFI 错误链（铁律 19）：`TongsuoError::FfiCallFailed { stage, raw_errno, source }`，Display 只暴露"FFI 调用失败：{stage}"，Debug 含 raw_errno + source
- [ ] `cargo clippy --all-targets -- -D warnings` exit 0（unsafe 块必须有 SAFETY 注释）

**铁律 23 防线 0**：

- 本 Section 不删除任何代码，无需防线 0-3
- 但需建立「插件未启用时」的基线：`cargo test --no-default-features` 的全量测试通过清单（用于 S15.5 对比）

---

### S15.2 SM2 PEM/PKCS#8/SEC1/SPKI/X.509（通过 rust-tongsuo）

**目标**：

- 在 `pks-plugin-sec-tongsuo` 内实现 SM2 密钥的标准格式序列化
- 主 crate 的 [`src/crypto/sm2/key.rs`](../src/crypto/sm2/key.rs) 新增**调用入口**（通过插件 trait），业务代码无感知
- 与 OpenSSL / gmssl 互操作验证

**改动文件**：

| 文件 | 改动 |
|------|------|
| `crates/pks-plugin-sec-tongsuo/src/sm2_serde.rs`（新建） | PEM/PKCS#8/SEC1/SPKI 实现（调用 Tongsuo FFI） |
| `crates/pks-plugin-sec-tongsuo/src/x509.rs`（新建） | X.509 leaf 证书解析 |
| `crates/pks-plugin-sec-tongsuo/src/lib.rs` | 暴露 `TongsuoPlugin::sm2_export_pem_pkcs8` 等方法 |
| `crates/pks-plugin-sec-tongsuo/tests/sm2_pem_tests.rs`（新建） | 互操作性测试 |
| [`src/crypto/sm2/key.rs`](../src/crypto/sm2/key.rs) | `export_private_key` / `export_public_key` 标注 `#[doc(hidden)]`（降级为内部辅助） |

**验收**：

- [ ] SM2 私钥可导出为 **未加密 PKCS#8 PEM**（`-----BEGIN PRIVATE KEY-----`）
- [ ] SM2 私钥可导出为 **加密 PKCS#8 PEM**（`-----BEGIN ENCRYPTED PRIVATE KEY-----`，passphrase 基于 SM3/KDF；若 Tongsuo 不支持 SM3 KDF 则降级 PBES2 + SHA-256，记录降级理由）
- [ ] SM2 公钥可导出为 **SEC1 PEM**（`-----BEGIN PUBLIC KEY-----`，含 SM2 OID `1.2.156.10197.1.301`）
- [ ] SM2 公钥可导出为 **SPKI PEM**（与 SEC1 格式相同，测试断言两者字节级一致）
- [ ] **与 OpenSSL 互操作**：`openssl pkey -in sm2_pkcs8.pem -text -noout` 可正确解析（测试用 `std::process::Command` 调用，CI 无 openssl 则 `#[ignore]` 并注明原因）
- [ ] **与 gmssl 互操作**：gmssl v3.1.1 `gmssl sm2 -in sm2_pkcs8.pem` 可解析（同上策略）
- [ ] **X.509 leaf 证书解析**：从 PEM 解析出证书的 SPKI，再用 SPKI 还原出 SM2 公钥（链式测试）
- [ ] KAT：至少 1 组国密 SM2 PKCS#8 测试向量（来源：GM/T 0015-2012 或 GmSSL 公开测试向量）
- [ ] **门禁 A（功能等价）**：插件启用前后，[`tests/sm2_kat_tests.rs`](../tests/sm2_kat_tests.rs) 的所有 KAT 全部通过，零失败
- [ ] 铁律 19：`PksError::KeySerializationError { stage, source }`，Display 用户友好（"密钥序列化失败：{stage}"），Debug 含完整链路
- [ ] 铁律 20：`PKS_CRYPTO_SM2_DEFAULT_KDF` 环境变量可覆盖默认 KDF（SM3 vs SHA-256）

---

### S15.3 SM4 模式补全（XTS / CCM / 流式 CBC/CTR/GCM）

**目标**：

- 在 `pks-plugin-sec-tongsuo` 内通过 Tongsuo C 库实现 SM4-XTS / SM4-CCM / 流式 CBC/CTR/GCM
- 主 crate 的 [`src/crypto/sm4/gcm.rs`](../src/crypto/sm4/gcm.rs) 改为**委托给适配层**（保留 API 签名不变，对齐铁律 14）
- 替换 [`src/storage/secure_record/provider_utils.rs`](../src/storage/secure_record/provider_utils.rs) 的 gmcrypto SM4-GCM 调用

**改动文件**：

| 文件 | 改动 |
|------|------|
| `crates/pks-plugin-sec-tongsuo/src/sm4_modes.rs`（新建） | XTS/CCM/流式封装（调用 Tongsuo FFI） |
| `crates/pks-plugin-sec-tongsuo/src/sm4_modes/util.rs`（新建） | PKCS7 填充、计数器递增等公共逻辑（铁律 22） |
| `crates/pks-plugin-sec-tongsuo/tests/sm4_xts_kat_tests.rs`（新建） | XTS KAT |
| `crates/pks-plugin-sec-tongsuo/tests/sm4_ccm_kat_tests.rs`（新建） | CCM KAT |
| `crates/pks-plugin-sec-tongsuo/tests/sm4_stream_tests.rs`（新建） | 流式 API 往返测试 |
| [`src/storage/secure_record/provider_utils.rs`](../src/storage/secure_record/provider_utils.rs) | `use gmcrypto_core::sm4::mode_gcm;` → 改用 Tongsuo 适配层 |
| [`src/crypto/sm4/gcm.rs`](../src/crypto/sm4/gcm.rs) | 内部委托给适配层（签名保持不变，铁律 14 智能适配器） |

**验收**：

- [ ] **SM4-XTS**：GB/T 17964-2021 至少 2 组测试向量（1 组标准 + 1 组边界：data_unit 长度 = 16 字节）全部通过，断言到字节
- [ ] **SM4-CCM**：RFC 3610 模式测试向量（或 GM/T 0028 SSL VPN 国密版）至少 2 组通过
- [ ] **流式 API**：
  - `Sm4CbcStream::new` → `encrypt_update` × N → `encrypt_finalize` 与一次性 `encrypt_cbc` 输出**字节级一致**
  - 流式解密同上
  - 断言输入分片边界（7B/16B/100B/1KB）正确性
- [ ] **GCM 委托验证**：[`tests/sm4_kat_tests.rs`](../tests/sm4_kat_tests.rs) 原有 9 个测试全部通过（切换前后字节级一致，铁律 23 防线 2）
- [ ] **门禁 A（功能等价）**：插件启用前后，所有 SM4 KAT 全部通过
- [ ] 铁律 22（代码重复度）：XTS/CCM/流式公共逻辑提取到 `util.rs`，`jscpd` 检测无新增违规
- [ ] **gmcrypto-core 调用清零**：Grep `use gmcrypto_core` 全项目应为 0（已迁移到 Tongsuo 适配层）

---

### S15.4 openHiTLS KAT 对照验证

**目标**：

- 从 openHiTLS 提取 SM2/SM3/SM4/SM9 全套标准测试向量
- 建立「三路对照」测试框架：主 crate 自研实现 ↔ Tongsuo 适配层 ↔ openHiTLS KAT 黄金参考
- 三者输出必须**字节级一致**

**架构**：

```
            ┌─────────────────────────────────────┐
            │  openHiTLS KAT 黄金参考（只读向量）   │
            │  tests/fixtures/openhi-kat/*.json    │
            └─────────────┬───────────────────────┘
                          │ 对照
              ┌───────────┴────────────┐
              ↓                        ↓
   ┌──────────────────┐    ┌──────────────────────┐
   │  主 crate 自研    │    │  Tongsuo 适配层      │
   │  SM2/SM3/SM4/SM9 │    │  pks-plugin-sec-     │
   │                  │    │  tongsuo             │
   └──────────────────┘    └──────────────────────┘
```

**改动文件**：

| 文件 | 改动 |
|------|------|
| `tests/fixtures/openhi-kat/sm2.json`（新建） | openHiTLS SM2 KAT 向量 |
| `tests/fixtures/openhi-kat/sm3.json`（新建） | openHiTLS SM3 KAT 向量 |
| `tests/fixtures/openhi-kat/sm4.json`（新建） | openHiTLS SM4 KAT 向量 |
| `tests/fixtures/openhi-kat/sm9.json`（新建） | openHiTLS SM9 KAT 向量 |
| `tests/openhi_sm2_kat_tests.rs`（新建） | 三路对照测试（主 crate ↔ Tongsuo ↔ openHiTLS） |
| `tests/openhi_sm3_kat_tests.rs`（新建） | 同上 |
| `tests/openhi_sm4_kat_tests.rs`（新建） | 同上 |
| `tests/openhi_sm9_kat_tests.rs`（新建） | SM9 双路对照（主 crate ↔ openHiTLS，Tongsuo 无 SM9） |
| `crates/pks-plugin-sec-tongsuo/src/kat_compare.rs`（新建） | KAT 对照工具函数 |

**验收**：

- [ ] openHiTLS KAT 向量清单覆盖：SM2 ≥ 5 组、SM3 ≥ 10 组、SM4 ≥ 10 组（含 ECB/CBC/XTS/CCM/GCM）、SM9 ≥ 3 组
- [ ] **三路对照通过**：同一输入，主 crate 自研、Tongsuo 适配层、openHiTLS KAT 三者输出字节级一致
- [ ] **SM9 双路对照**：主 crate 自研 SM9 输出与 openHiTLS KAT 字节级一致（Tongsuo 无 SM9，仅双路）
- [ ] KAT 向量来源标注：每组向量必须注明 GM/T 标准号 + openHiTLS 仓库路径
- [ ] 铁律 17：所有测试用 `assert_eq!(actual, expected)`，禁止 `assert!(!result.is_empty())`
- [ ] **覆盖率门禁**：`src/crypto/` 在 Tongsuo 适配层启用后覆盖率 ≥ 99%
- [ ] 若发现主 crate 自研实现与 openHiTLS KAT 不一致 → **立即停止本 Plan**，转 Plan 14 P0 修复（铁律 9 真正修复）

---

### S15.5 自研代码清理（与 Tongsuo 对齐后清理重复实现）

> **🚨 前置阻断**：本 Section 依赖 Plan 14（P0 安全红线）已验收通过。Plan 14 未关闭前，**禁止启动任何删除动作**（铁律 23 防线 0）。

**目标**：基于 S15.1-S15.4 的 KAT 对齐结果，安全删除已被 Tongsuo 适配层完全替代的自研代码，并彻底移除 gmcrypto-core 依赖。

**删除清单**（最终态）：

| 删除目标 | 替代证据（必须有 KAT 对齐） | 预估减少行数 |
|---------|----------------------------|-------------|
| [`src/crypto/sm4/gcm.rs`](../src/crypto/sm4/gcm.rs) | S15.3 GCM 委托验证 + S15.4 openHiTLS KAT 对照 | ~187 行 |
| [`src/storage/secure_record/provider_utils.rs`](../src/storage/secure_record/provider_utils.rs) 的 gmcrypto 调用 | S15.3 迁移完成 | ~30 行 |
| [`Cargo.toml:62`](../Cargo.toml#L62) `gmcrypto-core = ...` | S15.3 完成后无调用方 | 1 行 |

**保留清单**（即便被替代也不删，需逐项说明理由）：

| 保留目标 | 理由 |
|---------|------|
| [`src/crypto/sm4/mod.rs`](../src/crypto/sm4/mod.rs) `SBOX`/`Sm4Cipher` 等 | 核心 SM4 块加密保留在主 crate，Tongsuo 只提供模式扩展 |
| [`src/crypto/sm2/key.rs`](../src/crypto/sm2/key.rs) `export_private_key`/`export_public_key` | 作为 PEM 编码的构建块，且被 `compute_za` 内部使用 |
| [`src/crypto/sm2/encrypt.rs`](../src/crypto/sm2/encrypt.rs) / [`sign.rs`](../src/crypto/sm2/sign.rs) | 业务封装（C1\|C3\|C2 组包、重试退避），Tongsuo 不提供等价接口 |
| `src/crypto/sm3/**` | 核心保留，已通过 KAT（Plan 2 + S15.4 openHiTLS 对照） |
| `src/crypto/sm9/**` | Tongsuo 不支持 SM9，SM9 全部保留在主 crate |
| `src/crypto/ec.rs` / `big_int/` / `field/` | SM9 依赖，删除破坏编译 |

**执行步骤**（严格遵守铁律 23 四道防线）：

#### 防线 0：原始基线建立（前置阻断）

1. 从 git 历史找回本 Plan 启动前的 `src/crypto/sm4/`、`src/storage/secure_record/` 全部文件，存入 `baseline/original/plan15/`。
2. 基于**原始文件**盘点待删除模块的全部公开 API 和内部函数（清单写入 [docs/plan15-baseline.md](../docs/plan15-baseline.md)）。

#### 防线 1：行为基线（golden test）

3. 在 `tests/sm4_golden_tests.rs` 中固化当前自研 SM4-GCM 的输入→输出对：
   - 至少 5 组 GCM 测试向量（含 NIST GCM 测试集 + 边界：空 AAD、空明文、16 字节倍数、非对齐）
4. 这些 golden test 在**自研代码存在时**必须通过；在**切换到 Tongsuo 后**也必须通过（字节级一致）。

#### 防线 2：改后回归

5. 执行删除动作（每次一个文件，`git mv` 到 `baseline/plan15/deleted/` 而非直接 `rm`）。
6. 每删一个文件立即跑：
   - `cargo check --lib`（铁律 24 编译层）
   - `cargo test --test sm4_golden_tests`（防线 1 基线）
   - `cargo test --test sm4_kat_tests`（已有 KAT）
   - `cargo test --all-targets`（铁律 24 唯一合格标准）
7. 任一测试失败 → 立即 `git checkout` 该文件，根因分析后再试（禁止"降级断言通过"，违反铁律 9）。

#### 防线 3：删除审查

8. 删除完成后，`git diff baseline/original/plan15/ src/crypto/sm4/` 输出功能对比报告（写入 [docs/plan15-regression.md](../docs/plan15-regression.md)）。
9. 功能保留率 = 100%（按公开 API 计）。
10. **`.back` / `.bak` 备份清理**：本 Plan 产生的备份文件由审核者按 [session-context.md](../.trae/rules/session-context.md) §6 决策 8 统一处理，执行者只能列候选清单（禁止代删）。

**验收**：

- [ ] [`src/crypto/sm4/gcm.rs`](../src/crypto/sm4/gcm.rs) 已删除（Grep 无匹配）
- [ ] [`Cargo.toml`](../Cargo.toml) 中 `gmcrypto-core` 依赖已移除（Grep 无匹配）
- [ ] **`cargo test --all-targets` 全量通过**（铁律 24 唯一合格标准，不接受 `cargo check --lib`）
- [ ] **`git diff baseline/original/plan15/ src/crypto/sm4/` 功能对比无丢失**（铁律 23 防线 2）—— 每个 API 都有 Tongsuo 适配层等价替代证据
- [ ] **`jscpd` 代码重复度检查无新增违规**（铁律 22）
- [ ] **`cargo public-api` 检查**：公开 API 变化清单已记录在 [docs/plan15-api-diff.md](../docs/plan15-api-diff.md)，所有删除的 API 都有等价替代路径
- [ ] **覆盖率门禁**：`src/crypto/` 在删除后覆盖率 ≥ 99%
- [ ] **Clippy 零警告**（铁律 18）

---

## 5. 验收标准（总览表）

> 本表是 §4 各 Section 验收项的汇总。铁律 11 升级版：审核者必须实跑每条命令，不接受"代码已写"的静态声明。

| # | 验收项 | 实跑命令 | 通过标准 | 所属 Section | 铁律 |
|---|--------|---------|----------|-------------|------|
| V1 | Tongsuo/rust-tongsuo 版本核对 | `cargo metadata --format-version 1` | 版本号锁定 + API 覆盖清单 | S15.0 | 11/13 |
| V2 | openHiTLS KAT 向量清单提取 | `ls tests/fixtures/openhi-kat/` | SM2/SM3/SM4/SM9 四个 JSON 文件 | S15.0 | 11 |
| V3 | 插件 crate 独立编译 | `cargo build -p pks-plugin-sec-tongsuo` | exit 0 | S15.1 | 24 |
| V4 | **门禁 B 双向编译** | `cargo build --no-default-features && cargo build --all-features` | 均通过 | S15.1 | 18 |
| V5 | **门禁 C 依赖隔离** | `cargo tree --no-default-features \| grep tongsuo` | 无输出 | S15.1 | 18 |
| V6 | 最小 FFI 调用（SM3） | `cargo test -p pks-plugin-sec-tongsuo` | 断言 `assert_eq!(hash, expected)` | S15.1 | 17 |
| V7 | 插件注册验证 | `cargo test --features sec-tongsuo test_plugin_registry` | `"security:pks.tongsuo"` 在注册表 | S15.1 | 11 |
| V8 | SM2 PKCS#8 PEM 导出 | `cargo test -p pks-plugin-sec-tongsuo --test sm2_pem_tests` | 全 PASS，PEM 头精确匹配 | S15.2 | 17 |
| V9 | OpenSSL 互操作 | `openssl pkey -in ... -text -noout`（测试内调用） | 解析成功（CI 无则 `#[ignore]`） | S15.2 | — |
| V10 | X.509 leaf 证书解析 | 同上 | 解析出 SPKI 并还原 SM2 公钥 | S15.2 | — |
| V11 | **门禁 A 功能等价** | `cargo test --all-features`（对比 `--no-default-features`） | KAT 全 PASS 零失败 | S15.2/S15.3 | 23 防线 2 |
| V12 | SM4-XTS KAT | `cargo test -p pks-plugin-sec-tongsuo --test sm4_xts_kat_tests` | GB/T 17964-2021 ≥ 2 组通过 | S15.3 | 17 |
| V13 | SM4-CCM KAT | `cargo test -p pks-plugin-sec-tongsuo --test sm4_ccm_kat_tests` | RFC 3610 / GM/T 0028 ≥ 2 组通过 | S15.3 | 17 |
| V14 | 流式 CBC 字节级一致 | `cargo test -p pks-plugin-sec-tongsuo --test sm4_stream_tests` | 全 PASS | S15.3 | 17 |
| V15 | gmcrypto-core 调用清零 | Grep `use gmcrypto_core` 全项目 | 0 匹配 | S15.3 | 11 |
| V16 | openHiTLS 三路对照 | `cargo test --test openhi_sm2_kat_tests` 等 | 三路输出字节级一致 | S15.4 | 17 |
| V17 | S15.5 删除前 golden test 基线 | `cargo test --test sm4_golden_tests`（删除前） | 全 PASS，≥ 5 组向量 | S15.5 防线 1 | 23 |
| V18 | S15.5 删除后 golden test 回归 | 同上（删除后） | 全 PASS，字节级一致 | S15.5 防线 2 | 23/24 |
| V19 | **全量测试** | `cargo test --all-targets` | exit 0，0 failed | S15.5 | **24** |
| V20 | 功能对比无丢失 | `git diff baseline/original/plan15/ src/crypto/sm4/` | 每个 API 都有 Tongsuo 替代证据 | S15.5 防线 2 | 23 |
| V21 | 代码重复度无新增违规 | `npx jscpd src/ crates/ --threshold 5 --format rust --min-lines 5 --min-tokens 50` | exit 0 | S15.3/S15.5 | 22 |
| V22 | 公开 API 变化已记录 | `cargo public-api diff` | 输出写入 `docs/plan15-api-diff.md` | S15.5 | 21 |
| V23 | Clippy 零容忍 | `cargo clippy --all-targets -- -D warnings` | exit 0 | 全部 | 18 |
| V24 | 格式化检查 | `cargo fmt --check` | exit 0 | 全部 | 18 |
| V25 | 覆盖率门禁（src/crypto/ ≥ 99%） | `pwsh scripts/check-coverage-threshold.ps1` | src/crypto ≥ 99% | S15.4/S15.5 | 18 |

---

## 6. 风险与缓解

### 6.1 FFI 安全风险

**风险**：Tongsuo 是 C 库，通过 FFI 调用存在内存安全风险（悬垂指针、buffer overflow、double-free 等）。Rust 的内存安全保证不跨越 FFI 边界。

**缓解**：

1. **FFI 集中管理**：所有 `unsafe` 块集中在 `crates/pks-plugin-sec-tongsuo/src/ffi.rs`，业务代码禁止直接调用 FFI（铁律 14）。
2. **SAFETY 注释强制**：每个 `unsafe` 块必须有 `// SAFETY: ...` 注释，说明为什么调用是安全的（Clippy 自定义 lint 或 CI grep 检查）。
3. **RAII 包装**：Tongsuo 的 C 指针必须用 Rust 的 `Drop` trait 包装，确保资源释放。
4. **输入边界检查**：所有传入 FFI 的 buffer 在 Rust 侧预先校验长度、非空、对齐。
5. **Miri 测试**（可选）：若 CI 支持 Miri，对 FFI 包装层跑 Miri 检测 UB。
6. **对标 RustyVault**：参考 RustyVault 项目的 FFI 包装模式，复用其成熟的 unsafe 抽象。

### 6.2 Tongsuo 版本锁定风险

**风险**：Tongsuo 版本升级可能引入 breaking change（OpenSSL fork 历史上有先例）。

**缓解**：

1. **Cargo.toml 锁定**：`pks-plugin-sec-tongsuo/Cargo.toml` 锁定 Tongsuo C 库的 minor 版本（如 `=8.4`）。
2. **Cargo.lock 签入**：rust-tongsuo 或 tongsuo-sys 的版本锁入仓库 Cargo.lock。
3. **CI 矩阵测试**：至少在 ubuntu-latest + windows-latest 两个平台验证 Tongsuo C 库的可用性。
4. **vcpkg 集成**：Windows 平台通过 vcpkg 管理 Tongsuo C 库，CI 文档化安装步骤。

### 6.3 互操作性风险（OpenSSL/gmssl）

**风险**：SM2 PEM/PKCS#8 在不同实现间的 OID 编码可能不一致（SM2 曲线 OID 是 `1.2.156.10197.1.301`，但部分旧版 OpenSSL 用 secp256v1 OID + SM2 算法标识）。

**缓解**：

1. S15.2 必须用至少 2 个独立工具（OpenSSL ≥ 1.1.1 + gmssl ≥ 3.1.1）交叉验证。
2. KAT 向量来自 GM/T 0015-2012（国密标准）或 GmSSL 公开测试向量，禁止仅用自产自销的向量。
3. 若互操作失败，**降级方案**：保留自研 PEM 编码作为适配层（薄包装），Tongsuo 仅用于密码学核心运算。

### 6.4 openHiTLS KAT 对照失败风险

**风险**：S15.4 三路对照可能发现主 crate 自研实现与 openHiTLS KAT 不一致（说明自研实现有 bug）。

**缓解**：

1. **立即停止本 Plan**，转 Plan 14 P0 修复（铁律 9 真正修复）。
2. 修复后重新跑 S15.4 三路对照，全通过后才继续 S15.5。
3. 审核者必须追到最底层根因（决策 12）：是算法实现错误？是 KAT 向量解析错误？是字节序问题？

### 6.5 Plan 14 依赖风险

**风险**：Plan 14（P0 安全红线）尚未创建。如果 Plan 14 发现自研 SM4/SM2 存在 P0 级安全漏洞，S15.5 删除动作可能与 Plan 14 的修复冲突。

**缓解**：**硬性阻断** —— S15.5 的任何删除动作必须等待 Plan 14 验收通过后才能启动。S15.0-S15.4（插件创建 + KAT 对齐）可以并行进行，但不会删除任何自研代码。

### 6.6 自建 FFI 绑定的工期风险

**风险**：若 S15.0 发现 rust-tongsuo 维护停滞或 API 覆盖不全，需自建 `tongsuo-sys` crate（基于 `bindgen`），增加 3 个工作日。

**缓解**：

1. S15.0 优先评估 rust-tongsuo 可用性，若覆盖率 ≥ 80% 则直接用，补齐缺口。
2. 若覆盖率 < 80%，启动自建 `tongsuo-sys`，参照 `openssl-sys` crate 的成熟模式。
3. 工期风险写入 [docs/plan15-ffi-decision.md](../docs/plan15-ffi-decision.md)，由审核者决策。

---

## 7. CI 自动化（铁律 18）

### 7.1 新增 CI 步骤

在 [`.github/workflows/ci.yml`](../.github/workflows/ci.yml) 的 `check` job 中追加：

```yaml
jobs:
  check:
    strategy:
      matrix:
        os: [ubuntu-latest, windows-latest]
    runs-on: ${{ matrix.os }}
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
        with:
          components: rustfmt, clippy

      # Plan 18 三道门禁
      - name: Plan 15 - 门禁 B（双向编译）
        run: |
          cargo build --no-default-features
          cargo build --all-features

      - name: Plan 15 - 门禁 C（依赖隔离）
        run: |
          cargo tree --no-default-features | grep -q tongsuo && exit 1 || exit 0
          cargo tree --no-default-features | grep -q gmcrypto && exit 1 || exit 0

      - name: Plan 15 - 门禁 A（功能等价 KAT）
        run: |
          cargo test --no-default-features --test sm4_kat_tests
          cargo test --all-features --test sm4_kat_tests

      # Tongsuo C 库安装（Linux）
      - name: Install Tongsuo (Linux)
        if: matrix.os == 'ubuntu-latest'
        run: |
          git clone https://github.com/Tongsuo-Project/Tongsuo.git /tmp/tongsuo
          cd /tmp/tongsuo && ./config && make -j$(nproc) && make install
          ldconfig

      - name: Plan 15 - 插件 crate 独立测试
        run: cargo test -p pks-plugin-sec-tongsuo

      - name: Plan 15 - openHiTLS KAT 对照
        run: |
          cargo test --test openhi_sm2_kat_tests
          cargo test --test openhi_sm3_kat_tests
          cargo test --test openhi_sm4_kat_tests
          cargo test --test openhi_sm9_kat_tests

      - name: Plan 15 - gmcrypto-core 调用清零检查
        run: |
          # S15.3 完成后执行（S15.5 删除前应为 0）
          ! grep -r "use gmcrypto_core" src/ crates/

      - name: Plan 15 - jscpd 重复度检查
        run: npx jscpd src/ crates/ --threshold 5 --format rust --min-lines 5 --min-tokens 50

      - name: Plan 15 - 公开 API diff
        run: |
          cargo install cargo-public-api
          cargo public-api diff > docs/plan15-api-diff.md
```

### 7.2 新增脚本

| 脚本 | 功能 | 所属 Section |
|------|------|-------------|
| `scripts/install-tongsuo.sh` | Linux CI 编译安装 Tongsuo C 库 | S15.0 |
| `scripts/install-tongsuo.ps1` | Windows CI 通过 vcpkg 安装 Tongsuo | S15.0 |
| `scripts/check-plugin-three-gates.ps1` | 跑 Plan 18 三道门禁 A/B/C | S15.1 |
| `scripts/extract-openhi-kat.ps1` | 从 openHiTLS repo 提取 KAT 向量 | S15.4 |
| `scripts/check-plan15-baseline.ps1` | 对照 `baseline/original/plan15/` 与当前代码，输出功能保留率 | S15.5 防线 2 |

---

## 8. 审核者检查清单（铁律 11 升级版）

> 本节列出审核者在验收本 Plan 时**必须实跑验证**的关键点，不接受文档 ✅ 标记。审核者失职 3 次即撤换（[session-context.md](../.trae/rules/session-context.md) §6 决策 13）。

### 8.1 功能真实性验证

| 声明 | 验证方法 |
|------|----------|
| "插件 crate 真实独立" | `cargo build -p pks-plugin-sec-tongsuo` 独立编译通过，不依赖主 crate 的 src/ |
| "Tongsuo C 库真实加载" | Grep `unsafe` 在 `ffi.rs` 真实存在；测试断言 Tongsuo 输出的 SM3 向量 |
| "SM2 私钥可导出为 PKCS#8 PEM" | Grep `BEGIN PRIVATE KEY` 字符串在测试输出中真实出现 |
| "SM4-XTS 实现 GB/T 17964 测试向量通过" | Read 测试函数体，断言是 `assert_eq!` 而非 `assert!(result.is_ok())` |
| "openHiTLS 三路对照" | Read 测试函数体，确认三个 `assert_eq!` 对照（主 crate / Tongsuo / openHiTLS） |

### 8.2 测试断言内容验证

对以下测试必须 Read 源码确认断言精度（铁律 17）：

- `crates/pks-plugin-sec-tongsuo/tests/basic_ffi_tests.rs`：必须 `assert_eq!(hash, expected)` 到字节
- `crates/pks-plugin-sec-tongsuo/tests/sm2_pem_tests.rs`：PEM 头必须精确匹配 `-----BEGIN PRIVATE KEY-----`
- `crates/pks-plugin-sec-tongsuo/tests/sm4_xts_kat_tests.rs`：密文必须逐字节对照国标向量
- `tests/openhi_*_kat_tests.rs`：三路输出必须字节级一致（非"大致一致"）

### 8.3 集成深度验证

| 声明 | 验证方法 |
|------|----------|
| "Tongsuo 调用集中在适配层" | Grep `use tongsuo_sys`（或 `rust_tongsuo`）全项目，结果应**仅在 `crates/pks-plugin-sec-tongsuo/` 下** |
| "gmcrypto-core 调用清零" | Grep `use gmcrypto_core` 全项目应为 0（S15.3 完成后） |
| "插件真实注册" | Grep `"security:pks.tongsuo"` 在 `src/plugin/registry.rs` 真实存在 |
| "主 crate 业务代码无 FFI" | Grep `unsafe` 在 `src/` 下应无新增（仅 crates/ 下有） |

### 8.4 根因追踪（决策 12）

若任何测试失败，审核者必须：

1. Read 失败的测试函数体
2. 追 dispatch 路径（业务代码 → plugin trait → 适配层 → FFI → Tongsuo C 库）
3. 追到 Tongsuo C 库的 API 调用层（必要时读 Tongsuo 源码）
4. 找到最底层根因（是 FFI 签名错误？是 Tongsuo 版本不兼容？是 KAT 向量本身错误？是字节序问题？）
5. 禁止只看"测试失败"就要求返修，必须给出根因分析

### 8.5 审核者必做的 5 个验证动作（铁律 11 升级版）

1. **功能点真实性验证**：本 Plan 声明的每个功能点，必须 Grep 代码确认 `pub fn` / `impl` 真实存在
2. **测试函数真实性验证**：本 Plan 声明的每个测试函数，必须 Grep 确认函数真实存在
3. **断言内容验证**（最关键）：对 KAT/互操作测试，必须 Read 测试函数体，检查断言是否精确
4. **集成深度验证**：本 Plan 声明"插件已接入主 crate"，必须 Grep 确认 `use pks_plugin_sec_tongsuo` + 实际调用点
5. **覆盖率报告有效性验证**：覆盖率报告必须用脚本解析 `coverage` 字段非 null

---

## 9. 与其他 Plan 的关系

| Plan | 关系 | 交互点 |
|------|------|--------|
| [Plan 0](plan0.md) | **强依赖** | S15.5 删除前必须跑 Plan 0 的全量 golden test 基线 |
| Plan 14（P0 安全红线，未创建） | **前置阻断** | S15.5 禁止在 Plan 14 关闭前启动 |
| [Plan 2](plan2.md) | 已关闭 | S15.1/S15.4 KAT 对齐基于 Plan 2 已有的 9 个 SM4 KAT 测试 |
| [Plan 8](plan8.md) | 边界划分 | SM9 [Partial] 修复属 Plan 8，本 Plan **不动 SM9**（仅 openHiTLS KAT 对照） |
| [Plan 13](plan13.md) | 工具依赖 | V25 覆盖率门禁走 Plan 13 的 cargo-llvm-cov 工具链 |
| [Plan 18](plan18.md) | **架构参照** | 命名规范（§18.1.1）+ 三道门禁（§18.0.2）+ 功能保全基线（§18.0.3） |
| [crypto-strategy-2026.md](../docs/crypto-strategy-2026.md) | **顶层依据** | §3 选型结论、§4 插件化设计、§6.1 重写对照表 |
| [Plan 19](plan19.md)（未创建） | 下游 | 本 Plan 完成后，Plan 19 GM/T 0044.5-2025 升级可在 Tongsuo 适配层上构建 |

---

## 10. 交付物清单

### 10.1 代码文件

- 新建：`crates/pks-plugin-sec-tongsuo/`（整个 crate）
  - `Cargo.toml`
  - `src/lib.rs`（`TongsuoPlugin` + `impl SecurityPlugin`）
  - `src/ffi.rs`（FFI 绑定薄包装，unsafe 集中）
  - `src/error.rs`（`TongsuoError` 错误链）
  - `src/sm2_serde.rs`（S15.2）
  - `src/x509.rs`（S15.2）
  - `src/sm4_modes.rs` + `src/sm4_modes/util.rs`（S15.3）
  - `src/kat_compare.rs`（S15.4）
- 修改：[`Cargo.toml`](../Cargo.toml)（主 crate，新增 `sec-tongsuo` feature + 移除 gmcrypto-core）
- 修改：[`src/storage/secure_record/provider_utils.rs`](../src/storage/secure_record/provider_utils.rs)（gmcrypto → Tongsuo 适配层）
- 修改：[`src/crypto/sm4/gcm.rs`](../src/crypto/sm4/gcm.rs)（委托给适配层，或 S15.5 删除）
- 修改：[`src/crypto/sm2/key.rs`](../src/crypto/sm2/key.rs)（裸字节 API 降级为 `#[doc(hidden)]`）
- 修改：`src/plugin/registry.rs`（注册 TongsuoPlugin）

### 10.2 测试文件

- 新建：`crates/pks-plugin-sec-tongsuo/tests/basic_ffi_tests.rs`（S15.1）
- 新建：`crates/pks-plugin-sec-tongsuo/tests/sm2_pem_tests.rs`（S15.2）
- 新建：`crates/pks-plugin-sec-tongsuo/tests/sm4_xts_kat_tests.rs`（S15.3）
- 新建：`crates/pks-plugin-sec-tongsuo/tests/sm4_ccm_kat_tests.rs`（S15.3）
- 新建：`crates/pks-plugin-sec-tongsuo/tests/sm4_stream_tests.rs`（S15.3）
- 新建：`tests/openhi_sm2_kat_tests.rs`（S15.4）
- 新建：`tests/openhi_sm3_kat_tests.rs`（S15.4）
- 新建：`tests/openhi_sm4_kat_tests.rs`（S15.4）
- 新建：`tests/openhi_sm9_kat_tests.rs`（S15.4）
- 新建：`tests/sm4_golden_tests.rs`（S15.5 防线 1）

### 10.3 KAT 向量文件

- 新建：`tests/fixtures/openhi-kat/sm2.json`
- 新建：`tests/fixtures/openhi-kat/sm3.json`
- 新建：`tests/fixtures/openhi-kat/sm4.json`
- 新建：`tests/fixtures/openhi-kat/sm9.json`

### 10.4 文档文件

- 新建：`docs/plan15-openhi-kat-inventory.md`（S15.0）
- 新建：`docs/plan15-ffi-decision.md`（S15.0 FFI 选型决策）
- 新建：`docs/plan15-baseline.md`（S15.5 防线 0 功能盘点）
- 新建：`docs/plan15-regression.md`（S15.5 防线 2 回归报告）
- 新建：`docs/plan15-api-diff.md`（S15.5 公开 API 变化）

### 10.5 脚本文件

- 新建：`scripts/install-tongsuo.sh`
- 新建：`scripts/install-tongsuo.ps1`
- 新建：`scripts/check-plugin-three-gates.ps1`
- 新建：`scripts/extract-openhi-kat.ps1`
- 新建：`scripts/check-plan15-baseline.ps1`

### 10.6 CI 配置

- 修改：[`.github/workflows/ci.yml`](../.github/workflows/ci.yml)（追加 §7.1 步骤 + 多平台矩阵）

---

## 11. 更新日志

| 日期 | 版本 | 变更 |
|------|------|------|
| 2026-06-21 | v0.1 | 初稿：gmcrypto-core feature 扩展方向（已废弃） |
| 2026-06-21 | v1.0 | **重写**：转向 Tongsuo + openHiTLS 分层策略，插件化适配层。对齐 [crypto-strategy-2026.md](../docs/crypto-strategy-2026.md) §3 选型结论 |

---

> **审核者最终提示**（对齐 [session-context.md](../.trae/rules/session-context.md) §2「新审核者必读」）：
>
> 1. 本 Plan 从 v0.1 的「gmcrypto-core 扩展」**完全转向** v1.0 的「Tongsuo + openHiTLS 分层」。审核者必须先读 [crypto-strategy-2026.md](../docs/crypto-strategy-2026.md) §3 理解选型理由，不接受"为什么不继续用 gmcrypto"的质疑（已在顶层战略论证）。
> 2. **FFI 是本 Plan 最大风险**：所有 unsafe 必须集中在 `ffi.rs`，必须有 SAFETY 注释，必须有 RAII 包装。审核者对 FFI 安全的验证必须追到代码层（决策 12）。
> 3. **openHiTLS KAT 三路对照**是本 Plan 的正确性核心：主 crate 自研 ↔ Tongsuo 适配层 ↔ openHiTLS 黄金参考，三者必须字节级一致。任一不一致 → 立即停止，转 Plan 14 修复（铁律 9）。
> 4. **Plan 14（前置阻断）尚未创建**，S15.5 在 Plan 14 关闭前**禁止启动**。S15.0-S15.4 可并行进行。
> 5. **审核者必须追到最底层根因**（决策 12）：任何测试失败不是结论，是调查起点。禁止只做表面验证（grep/编译）就签通过（失职 3 次即撤换）。
> 6. 审核者必须基于行业经验补充测试场景：FFI double-free、buffer overflow、Tongsuo 版本升级兼容性、跨平台字节序、证书链验证、PEM 加密弱口令等。

---

## 12. 审核日志（按审核轮次追加，每次审核新增一条）

> **说明**：本章节用于记录每次回归验收的审核状态和验证理由。每次审核新增一条记录，不覆盖历史。

---

### 12.1 第 1 轮审核（2026-06-26，AI Agent，Tongsuo + openHiTLS 分层策略）

| 项 | 内容 |
|----|------|
| **审核轮次** | 第 1 轮 |
| **审核日期** | 2026-06-26 |
| **审核者** | AI Agent |
| **审核方法论** | 铁律 11（只信源码不信文档）+ 铁律 24（全量编译实跑） |
| **审核范围** | Tongsuo + openHiTLS 分层策略（插件化适配层） |

#### 逐项验证记录

| 验证项 | 状态 | 说明 |
|----|------|------|
| S15.0-S15.5 步骤 | ⬜ 未启动 | 全部步骤未启动 |
| S15.5 阻断状态 | 可解除 | Plan 14 现已验收通过，S15.5 阻断可解除 |
| rust-tongsuo 可用性 | 未核实 | 可能需自建 tongsuo-sys，FFI 安全风险需评估 |

#### 本轮审核结论

**状态**：⬜ 未启动。Plan 15 全部步骤未启动。Plan 14 现已验收通过，S15.5 阻断可解除。但 rust-tongsuo 可用性未核实（可能需自建 tongsuo-sys），FFI 安全风险需评估。

> **后续回归验收说明**：下次回归审核时，直接在本章节下方新增 `### 12.2 第 2 轮审核` 条目，不覆盖本次记录。

---
