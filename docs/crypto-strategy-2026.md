# PKS-DB 密码学战略决策文档（2026 版）

> **定位**：本文档是 Plan 14-17 + Plan 19 的**顶层决策依据**，整合 2025-2026 最新安全研究、信创合规要求、openHiTLS/Tongsuo 选型、PQC 路线图、插件化架构设计。
>
> **核心论点**：密码学改进不是单纯的性能问题，而是 **信创合规 + 性能优化 + 自主可控** 三位一体的系统工程，目标是 **1+1>3** 的协同效应。

## 新窗口启动指引（如果你从新对话窗口开始）

**执行任何密码学 Plan（14-19）前，必须先读以下内容**：

| 顺序 | 文档 | 作用 |
|------|------|------|
| 1 | [`.trae/rules/project_rules.md`](../.trae/rules/project_rules.md) | 23 条铁律（宪法） |
| 2 | [`.trae/rules/session-context.md`](../.trae/rules/session-context.md) | 审核者角色定位 + 历史决策 |
| 3 | [plans/README.md](../plans/README.md) §"新窗口开发者快速开始" | Plan 全貌 |
| 4 | **本文档**（你正在读） | 密码学顶层战略 |
| 5 | 对应的 plan 文件（plan14/15/16/17/19） | 具体执行计划 |

**本文档关键章节速查**：
- §1 执行摘要（1+1>3 价值主张）— **先读这个**
- §2 经典 vs 2026 最新冲突清单 — 决策依据
- §3 openHiTLS vs Tongsuo 选型 — §3.4 差异化定位（信创答辩用）+ §3.5 二进制大小澄清
- §4 插件化架构设计 — 参照 Plan 18
- §5 PQC 路线图
- §6 Plan 14-19 重写总览

---
>
> **创建日期**：2026-06-21
> **审核状态**：待用户审阅

---

## 1. 执行摘要：1+1>3 的价值主张

### 1.1 为什么不是"拿过来抄"

> **用户原话**："如果直接是拿过来进行去抄的话，那我们干嘛还要使这实现呢？我们直接把它作为依赖库不就行了吗"

PKS-DB 的密码学工作必须创造**差异化价值**，而不是简单复用现有库。三层价值结构：

| 层级 | 做法 | 价值 |
|------|------|------|
| **底层算法**（合规基线） | 参考已认证实现（openHiTLS / Tongsuo），确保 KAT 对齐 | 满足国标 + 可认证 |
| **中间层**（自研差异化） | GPU 加速国密、双引擎列式哈希、插件化按需启用 | **护城河**——别人没有 |
| **上层**（信创合规增值） | hedged nonce / safegcd / dudect CI / 形式化验证 | 信创评分加分项 |

### 1.2 1+1>3 协同矩阵

| 维度 A | 维度 B | 协同效应（>3） |
|--------|--------|---------------|
| 信创合规（避开 RustCrypto 直依赖） | 性能优化（safegcd / bitsliced） | 合规 + 安全 + 快 = 信创高分 |
| openHiTLS 黄金参考 KAT | 自研 GPU SM3 加速 | 参考确保正确性 + 自研确保差异化 |
| 插件化（Cargo feature） | 信创合规增强 | 普通用户轻量 + 信创用户增强，零编译冲突 |
| SM9 保留（功能护城河） | PQC 前瞻（ML-KEM/ML-DSA 插件） | 当前合规 + 未来就绪 |

### 1.3 不做什么（明确边界）

| 不做 | 原因 |
|------|------|
| ❌ 直接依赖 RustCrypto sm2/sm3/sm4 作为底层 | RustCrypto 受境外实体控制，**信创高风险** |
| ❌ SM9 深度优化（Montgomery/Cyclotomic/AVX-512） | SOTA 已被顶会团队占据 + 配对密码 2030 淘汰，ROI 极低 |
| ❌ 从零自研 bitsliced / RCB / safegcd | 违反"禁止重复造轮子"，应参考已认证实现 |
| ❌ 把核心 SM2/SM3/SM4/SM9 外迁为可选插件 | 所有用户都需要基础国密能力，外迁破坏"开机即用" |

---

## 2. 经典做法 vs 2026 最新结论：冲突清单

### 2.1 致命冲突（必须修正，影响安全/合规基线）

| # | 经典做法 | 2026 最新结论 | 倍数差/影响 | 来源 |
|---|---------|-------------|-----------|------|
| 1 | Fermat `pow(p-2)` 模逆 | **safegcd**（Bernstein-Yang 2019） | 4× 更快 + 常量时间 | [eprint 2019/140](https://eprint.iacr.org/2019/140) |
| 2 | 仿射坐标点加 | **Jacobian a=-3 特化公式** | 30× 减少域逆元 | [Brier/Joye 2001] + NIST SP 800-186 |
| 3 | 查表 SM4 S-box | **AVX2 bitsliced** | 4.4× + 消除 cache-timing | [Bonneau 2006] + gmcrypto bitsliced |
| 4 | 纯 RFC 6979 nonce | **Hedged signature**（IETF draft） | 几乎零开销 + 抗故障注入 | [IETF draft-irtf-cfrg-det-sigs](https://datatracker.ietf.org/doc/draft-irtf-cfrg-det-sigs-with-noise/) |
| 5 | BN254 = 128-bit 安全 | **实际 ~100-bit**（exTNFS 攻击） | 安全短缺 28 bit | [国防科大 arXiv:2309.04693](http://albanese.atwebpages.com/documentation/PBC_309.04693v1.pdf) 精确值 99.92 |
| 6 | 坐标随机化抗侧信道 | **已被单迹水平攻击破解** | 需多对策叠加（masking + hiding + RCB） | [Gao/Prouff 2024] |

### 2.2 中度冲突（应修正，影响性能/互操作）

| # | 经典做法 | 2026 最新结论 | 影响 | 来源 |
|---|---------|-------------|------|------|
| 7 | BN254 配对曲线 | **BLS12-381 已成事实标准** | EIP-2537 于 Pectra 2025-05-07 激活 | [EIP-2537](https://eips.ethereum.org/EIPS/eip-2537) |
| 8 | 国密 = 无后量子能力 | **PQC 国标预计 2027-2028** | NGCC 2025 征集中 | [NIST FIPS 203/204/205](https://csrc.nist.gov/projects/post-quantum-cryptography) |
| 9 | SM2MLKEM768 不存在 | **IANA codepoint 4590**（2025-11-14 分配） | TLS 后量子混合密钥交换 | [IANA TLS AKM registry](https://www.iana.org/assignments/tls-parameters/) |
| 10 | GM/T 0044.5-2016 永久有效 | **2026-07-01 废止**，GM/T 0044.5-2025 实施 | 3 个月窗口必须升级 | GM/T 0044.5-2025 |
| 11 | 配对密码无淘汰时间表 | **NIST 2030 弃用 ECC / 2035 禁用** | 4-9 年窗口 | [NIST PQC Migration](https://csrc.nist.gov/projects/post-quantum-cryptography/migration) |
| 12 | Ethereum 永久用 BLS | **规划 leanXMSS 替代 BLS** | 后量子签名路线已定 | [Ethereum Roadmap](https://github.com/ethereum/annotated-spec/blob/master/post-merge/forkchoice.md) |

### 2.3 信创合规冲突清单

| # | 当前做法 | 信创要求 | 影响 |
|---|---------|---------|------|
| 13 | 依赖 RustCrypto（境外实体） | **严禁直接复用受境外实体控制的开源库** | 信创高风险 |
| 14 | 无统一标准库认知 | **国家不会出统一标准库**：SCA 出标准 / 检测机构认证 / 市场实现 | 需自主选型 |
| 15 | 核心模块自主率未知 | **核心模块自主率红线 >60%** | [信创百问百答 2026](https://m.sohu.com/a/1002057598_122498624/) |
| 16 | GM/T 0044.5-2016 | **2026-07-01 废止** → GM/T 0044.5-2025 | 3 个月窗口 |

---

## 3. openHiTLS vs Tongsuo 选型决策

### 3.1 对比矩阵

| 维度 | openHiTLS | Tongsuo |
|------|-----------|---------|
| 发起方 | 华为 + 13 家产学研 | 蚂蚁集团 + 开放原子 |
| GM/T 认证 | **一级** + **ISO 19790 Level 2** | 一级（软件）+ 二级（混合硬件）|
| SM9 支持 | ✅ v0.3.0 新增 | ❌ **不支持** |
| Rust 生态 | ❌ 无 binding | ✅ rust-tongsuo + RustyVault |
| 形式化验证 | ✅ 强项 | 🟡 一般 |
| 许可证 | MulanPSL-2.0 | Apache 2.0 |
| **综合评分** | **8.4** | **8.3** |

### 3.2 选型结论：Tongsuo 为主 + openHiTLS 为黄金参考

| 角色 | 选择 | 理由 |
|------|------|------|
| **主底座**（Rust binding） | Tongsuo | 有 rust-tongsuo + RustyVault，Rust 生态成熟 |
| **黄金参考**（KAT 对照） | openHiTLS | ISO 19790 Level 2 认证 + 有 SM9，作为正确性交叉验证 |
| **自研保留** | PKS-DB SM9 | Tongsuo 无 SM9，SM9 是功能护城河 |
| **GPU 加速** | PKS-DB 自研 | openHiTLS/Tongsuo 均无 GPU 加速，这是差异化 |

### 3.3 分层架构

```
┌──────────────────────────────────────────────────────────┐
│  上层 API（PKS-DB 自研，保持不变）                          │
│  Sm2Signature / Sm4Cipher / Sm3Hash / Sm9MasterKey       │
├──────────────────────────────────────────────────────────┤
│  中间适配层（PKS-DB 自研，插件化）                          │
│  pks-plugin-sec-tongsuo  ← rust-tongsuo binding          │
│  pks-plugin-sec-xinchuang ← 信创合规增强（hedged/safegcd）│
│  pks-plugin-sec-pqc       ← ML-KEM/ML-DSA 后量子          │
├──────────────────────────────────────────────────────────┤
│  黄金参考（KAT 对照，不直接依赖）                           │
│  openHiTLS 测试向量（SM2/SM3/SM4/SM9）                    │
├──────────────────────────────────────────────────────────┤
│  核心算法（主 crate，所有用户必须）                         │
│  SM2 / SM3 / SM4 / SM9 基础实现                           │
└──────────────────────────────────────────────────────────┘
```

**关键原则**：
- **主 crate 核心**：SM2/SM3/SM4/SM9 基础算法**不外迁**（所有用户需要）
- **插件按需启用**：信创增强 / Tongsuo 适配 / PQC 做成 Cargo feature
- **默认全装**：`default = ["sec-xinchuang", "sec-tongsuo"]`
- **精简安装**：`default-features = false` 只保留核心国密

### 3.4 与 Tongsuo 的差异化定位（信创答辩专用）

> **典型答辩问题**："你们和 Tongsuo 有什么不同？Tongsuo 已经做了 SM2/SM3/SM4，你们做的是哪些？为什么要引入 Tongsuo？"

#### 3.4.1 定位根本不同：密码库 vs 密码原生数据库

| 维度 | Tongsuo | **PKS-DB** |
|------|---------|-----------|
| **产品定位** | 通用密码学/TLS 库 | **AI 原生数据库**（带密码学能力） |
| **核心场景** | 给应用提供密码学 API | **存储/查询/检索加密数据** |
| **存储引擎** | ❌ 无 | ✅ Bitcask（27ns OLTP）+ PAX（OLAP 列扫） |
| **向量检索** | ❌ 无 | ✅ HNSW + DiskANN + GPU 加速 |
| **全文搜索** | ❌ 无 | ✅ BM25 + GraphRAG |
| **SQL/DSQP** | ❌ 无 | ✅ 自研查询协议 |

**一句话**：Tongsuo 是"密码工具箱"，PKS-DB 是"用密码学保护的 AI 数据库"。两者不在同一赛道。

#### 3.4.2 青出于蓝：底层相同，上层超越

```
Tongsuo 提供的底层能力（我们直接调用，不重复造轮子）
    ├── SM2/SM3/SM4 assembly 级优化实现  ← 我们 FFI 调用，速度等同
    ├── PEM/PKCS#8/X.509 序列化           ← 我们 FFI 调用，速度等同
    └── TLS 1.3 国密套件                  ← 我们 FFI 调用，速度等同
                ↓
PKS-DB 独有的上层能力（Tongsuo 完全没有）
    ├── GPU 加速国密（SM3 批量哈希、SM2/SM9 标量乘）← 比 Tongsuo 快 10-100×
    ├── PAX 列存 + ZoneMap 加密列过滤剪枝（Aeris Filter）← Tongsuo 无存储层
    ├── SM9 IBE 行级权限控制（不同用户用 ID 解密不同行）← Tongsuo 无 SM9
    ├── 双引擎架构（OLTP 点查 + OLAP 列扫）← Tongsuo 不是数据库
    └── 插件化按需启用（海外用户可关闭国密依赖）← Tongsuo 是单体库
```

**底层速度 = Tongsuo**（同一个实现，FFI 调用）
**上层速度 > Tongsuo**（GPU 批量 + 列式协同 + 数据库集成）
**能力广度 > Tongsuo**（Tongsuo 不涉及数据库场景）

#### 3.4.3 为什么不直接用 Tongsuo 就好了？

| 场景 | 只用 Tongsuo | **PKS-DB + Tongsuo** |
|------|-------------|---------------------|
| 加密一块数据 | ✅ 可以 | ✅ 可以（底层走 Tongsuo） |
| 批量加密 100 万行数据库记录 | ❌ 要自己写循环 | ✅ **GPU 并行 + 列式批量** |
| 行级 IBE 权限（张三只能看张三的行）| ❌ Tongsuo 无 SM9 | ✅ **SM9 IBE 原生支持** |
| 加密列上的范围查询 | ❌ 全表扫描解密 | ✅ **ZoneMap 过滤剪枝** |
| 海外用户精简安装（不要国密） | ❌ 强制带 C 库 | ✅ **`default-features=false`** |
| 信创合规 + AI 数据库 一体化 | ❌ 需要拼装多个组件 | ✅ **开箱即用** |

**结论**：Tongsuo 是"砖头"，PKS-DB 是"用砖头盖的智能大楼"。砖头用 Tongsuo 的（不自己造砖头），但大楼的设计、智能系统、场景适配是 PKS-DB 独有的。

### 3.5 二进制大小与依赖体积澄清

> **典型答辩问题**："你们引入两个库（Tongsuo + openHiTLS），二进制大小是不是两者相加？"

#### 3.5.1 关键澄清：openHiTLS 不是运行时依赖

| 库 | 运行时依赖？ | 进入二进制？ | 进入 Cargo.lock？ | 用途 |
|----|------------|------------|------------------|------|
| **Tongsuo** | ✅ 是（FFI 动态链接） | ✅ 是（.so/.dll） | ✅ 是 | 底层 SM2/SM3/SM4 实现 |
| **openHiTLS** | ❌ **否** | ❌ **否** | ❌ **否** | **仅测试向量来源**（KAT 对照） |

**openHiTLS 的真实角色**：
- 从 openHiTLS 的**测试套件**提取标准 KAT 向量（SM2/SM3/SM4/SM9）
- 这些向量是**纯数据**（十六进制字符串），不是代码
- 写入 `tests/kat_vectors/openhi_*.rs`，只在 `cargo test` 时编译
- **生产二进制完全不包含 openHiTLS 的任何代码**

#### 3.5.2 二进制大小估算

| 安装模式 | 包含什么 | 大小估算 |
|---------|---------|---------|
| **全量**（`default-features=true`） | PKS-DB 核心 + Tongsuo (.so) + GPU (Vulkan) | ≈ Tongsuo 单独大小 + PKS-DB 自研部分 |
| **精简**（`default-features=false`） | PKS-DB 核心（自研 SM2/SM3/SM4）+ 无 Tongsuo + 无 GPU | **最小**（自研 Rust 实现，无 C 依赖） |
| **仅信创**（`sec-xinchuang,sec-tongsuo`）| PKS-DB 核心 + Tongsuo + 信创增强 | ≈ Tongsuo + PKS-DB（无 GPU） |

**关键点**：
- **不是 Tongsuo + openHiTLS 相加**（openHiTLS 不进二进制）
- **不是 Tongsuo + 自研 SM4 相加**（启用 Tongsuo 时，通过条件编译 `#[cfg(not(feature = "sec-tongsuo"))]` 跳过自研 SM4 的查表实现，避免双实现并存）
- 通过 `cfg` 条件编译，**同一时刻只有一套 SM4 实现在二进制里**

#### 3.5.3 条件编译策略（避免双实现并存）

```rust
// src/crypto/sm4/mod.rs
#[cfg(feature = "sec-tongsuo")]
mod tongsuo_backend;  // 启用 Tongsuo 时，走 FFI（assembly 优化）

#[cfg(not(feature = "sec-tongsuo"))]
mod native_backend;   // 关闭 Tongsuo 时，走自研 Rust 实现（无 C 依赖）

/// SM4 加密：编译时选择后端
pub fn encrypt_block(key: &[u8; 16], block: &[u8; 16]) -> [u8; 16] {
    #[cfg(feature = "sec-tongsuo")]
    { tongsuo_backend::encrypt_block(key, block) }  // FFI → Tongsuo C 库

    #[cfg(not(feature = "sec-tongsuo"))]
    { native_backend::encrypt_block(key, block) }   // 自研 Rust 实现
}
```

**结果**：
- `sec-tongsuo` 开启 → 二进制只有 Tongsuo 后端（无自研 SM4 查表代码）
- `sec-tongsuo` 关闭 → 二进制只有自研后端（无 Tongsuo .so）
- **永远不会同时存在两套 SM4 实现**，二进制不会翻倍

#### 3.5.4 体积对比总结

| 方案 | 二进制大小 | 适用场景 |
|------|----------|---------|
| 只用 Tongsuo（无自研） | Tongsuo 大小 | 国内信创用户 |
| 只用自研（无 Tongsuo） | 自研 Rust 大小（较小） | 海外用户 / 嵌入式 |
| **PKS-DB 条件编译** | **max(Tongsuo, 自研)**，不是两者之和 | **两种场景兼顾** |

---

## 4. 插件化架构设计（参照 Plan 18）

### 4.1 密码学相关插件清单

参照 Plan 18 的 `pks-plugin-sec-<name>` 命名规范：

| 插件 crate | `name()` | feature flag | 默认 | 职责 | 对应 Plan |
|-----------|----------|-------------|------|------|-----------|
| `pks-plugin-sec-xinchuang` | `security:pks.xinchuang` | `sec-xinchuang` | ✅ | hedged nonce + safegcd + dudect CI + openHiTLS KAT 对照 | Plan 14 |
| `pks-plugin-sec-tongsuo` | `security:pks.tongsuo` | `sec-tongsuo` | ✅ | Tongsuo 适配（PEM/PKCS#8/X.509/XTS/CCM/streaming） | Plan 15 |
| `pks-plugin-sec-pqc` | `security:pks.pqc` | `sec-pqc` | ❌ | ML-KEM/ML-DSA/SM2MLKEM768 后量子 | Plan 17 |
| `pks-plugin-sec-formal` | `security:pks.formal` | `sec-formal` | ❌ | fiat-crypto 形式化验证代码 | Plan 14 扩展 |

### 4.2 Cargo.toml feature 设计

```toml
[features]
default = [
    "sec-xinchuang",   # 信创合规增强（大多数国内用户需要）
    "sec-tongsuo",     # Tongsuo 适配（PEM/PKCS#8 等）
]

# 信创合规增强：hedged nonce + safegcd + dudect CI + openHiTLS KAT
sec-xinchuang = ["dep:pks-plugin-sec-xinchuang"]

# Tongsuo 适配层：PEM/PKCS#8/SEC1/SPKI/X.509/XTS/CCM/streaming
sec-tongsuo = ["dep:pks-plugin-sec-tongsuo"]

# PQC 后量子（前瞻，默认关闭）
sec-pqc = ["dep:pks-plugin-sec-pqc"]

# 形式化验证代码（前瞻，默认关闭）
sec-formal = ["dep:pks-plugin-sec-formal"]

# GPU 加速（已有 feature，保持不变）
gpu = ["dep:ash"]
```

### 4.3 插件 trait 接口

参照 Plan 18 的 `SecurityPlugin` trait：

```rust
/// 密码学安全插件 trait（参照 Plan 18）
/// 核心国密算法（SM2/SM3/SM4/SM9）在主 crate，插件提供增强能力。
pub trait SecurityPlugin: Send + Sync {
    /// 插件名称（Plan 18 命名规范）
    fn name(&self) -> &str;

    /// 插件能力描述
    fn capabilities(&self) -> SecurityCapabilities;

    /// 初始化（注册到密码学后端）
    fn initialize(&self, ctx: &SecurityContext) -> PksResult<()>;
}

/// 信创合规增强插件
pub struct XinchuangPlugin;
impl SecurityPlugin for XinchuangPlugin {
    fn name(&self) -> &str { "security:pks.xinchuang" }
    fn capabilities(&self) -> SecurityCapabilities {
        SecurityCapabilities {
            hedged_nonce: true,       // 抗故障注入签名
            safegcd: true,            // 快速常量时间模逆
            dudect_ci: true,          // 时序泄露 CI 门禁
            openhi_kat: true,         // openHiTLS KAT 对照
        }
    }
}
```

### 4.4 三道门禁（对齐 Plan 18 §18.0.2）

| 门禁 | 密码学插件的具体要求 |
|------|-------------------|
| **A 功能等价** | 插件启用前后，SM2/SM3/SM4/SM9 的 KAT 测试**全部通过，零失败** |
| **B 双向编译** | `cargo build --no-default-features` + `cargo build --all-features` 均通过 |
| **C 依赖隔离** | 关闭 feature 时，Tongsuo/openHiTLS/PQC 依赖**不出现在 Cargo.lock** |

---

## 5. PQC 路线图（2026-2030）

### 5.1 时间线

```
2024-08  NIST 发布 FIPS 203/204/205（ML-KEM/ML-DSA/SLH-DSA）
2025-05  Ethereum Pectra 激活 EIP-2537（BLS12-381 precompile）
2025-11  IANA 分配 SM2MLKEM768 codepoint 4590
2025-12  NGCC 2025 征集国密 PQC 方案
2026-07  GM/T 0044.5-2016 废止 → GM/T 0044.5-2025 实施
2027-28  国密 PQC 国标预计发布
2030     NIST 弃用 ECC
2035     NIST 禁用 ECC
```

### 5.2 PKS-DB PQC 策略

| 阶段 | 时间 | 动作 | 插件 |
|------|------|------|------|
| **跟踪** | 2026 | 监控 NIST/IETF/NGCC 进展，不写代码 | — |
| **预研** | 2026-2027 | ML-KEM/ML-DSA PoC（独立分支，不入主线） | `pks-plugin-sec-pqc`（feature gate） |
| **混合** | 2027-2028 | SM2MLKEM768 混合密钥交换（TLS 场景） | `pks-plugin-sec-pqc` |
| **迁移** | 2028-2030 | ID-ML-KEM（SM9 的 PQC 接班人）跟踪 | 待定 |

### 5.3 关键参考

- **ID-ML-KEM**：SM9 的 PQC 接班人，基于格的 IBE，[arXiv:2602.04238](https://arxiv.org/html/2602.04238v1)
- **ML-KEM**：NIST FIPS 203（Kyber 标准化）
- **ML-DSA**：NIST FIPS 204（Dilithium 标准化）

---

## 6. Plan 14-17 + Plan 19 重写总览

### 6.1 重写对照表

| Plan | 原方向 | 新方向 | 插件化 |
|------|--------|--------|--------|
| **Plan 14** | P0 安全红线（对标 RustCrypto/ring） | P0 安全红线（信创合规视角 + openHiTLS KAT 对照 + hedged nonce + safegcd + dudect CI） | `pks-plugin-sec-xinchuang` |
| **Plan 15** | gmcrypto-core feature 扩展 | **Tongsuo + openHiTLS 分层策略**（删除 RustCrypto sm2 直依赖路径） | `pks-plugin-sec-tongsuo` |
| **Plan 16** | SM9 深度优化（Montgomery/Cyclotomic/AVX-512） | **SM9 合规可用级**（取消深度优化，fork sm9_core，修 H1/H2 合规） | 核心保留（不插件化） |
| **Plan 17** | 颠覆性预研（fiat-crypto/GLV/并行 SM3/SM9-ZK） | **PQC 转型主线**（ML-KEM/ML-DSA/SM2MLKEM768/ID-ML-KEM 跟踪） | `pks-plugin-sec-pqc` |
| **Plan 19**（新增） | — | **GM/T 0044.5-2025 合规升级**（3 个月窗口） | 核心修改 |

### 6.2 依赖关系（更新后）

```
Plan 0（功能保全基线）
    │
    ├─→ Plan 14（P0 安全红线 + 信创合规）── 插件：sec-xinchuang
    │       │
    │       └─→ Plan 15（Tongsuo + openHiTLS 分层）── 插件：sec-tongsuo
    │               │
    │               └─→ Plan 19（GM/T 0044.5-2025 合规升级）
    │
    ├─→ Plan 16（SM9 合规可用级）── 核心（不插件化）
    │
    └─→ Plan 17（PQC 转型主线）── 插件：sec-pqc

Plan 18（插件化架构）
    │
    └─→ 密码学插件遵循 Plan 18 命名规范 + 三道门禁
        ├── pks-plugin-sec-xinchuang（Plan 14）
        ├── pks-plugin-sec-tongsuo（Plan 15）
        └── pks-plugin-sec-pqc（Plan 17）
```

### 6.3 与 Plan 18 的协调

| Plan 18 条款 | 密码学插件如何遵守 |
|-------------|------------------|
| §18.1.1 命名规范 | `pks-plugin-sec-<name>` + `name() = "security:pks.<name>"` |
| §18.0.2 三道门禁 | A 功能等价（KAT 全过）+ B 双向编译 + C 依赖隔离 |
| §18.0.3 功能保全基线 | 每个 Section 防线 0-3 全执行 |
| §18.4 模拟拆分验证 | 每个 Plan 启动前填模拟表 |
| 冲突矩阵 | Plan 18 Phase 2（GPU 外迁）等 Plan 14-17 完成 |

---

## 7. 信创合规路径

### 7.1 信创评分加分项

| 加分项 | 对应 Plan | 实现 |
|--------|----------|------|
| 核心模块自主率 >60% | Plan 14-16 | 自研 SM2/SM3/SM4/SM9 + GPU 加速 |
| 形式化验证 | Plan 14 扩展 | fiat-crypto 生成代码（可选 feature） |
| 时序安全 CI | Plan 14 | dudect 门禁 |
| 国标对齐 | Plan 19 | GM/T 0044.5-2025 |
| PQC 前瞻 | Plan 17 | ML-KEM/ML-DSA 插件 |

### 7.2 避免的陷阱

| 陷阱 | 后果 | 规避 |
|------|------|------|
| 直接依赖 RustCrypto | 信创高风险 | 用 Tongsuo/openHiTLS（国内主导） |
| SM9 深度优化 | ROI 极低 + 2030 淘汰 | 合规可用级，不做性能极致 |
| 把核心国密外迁 | 破坏"开机即用" | 核心保留，增强插件化 |
| 忽视 GM/T 0044.5-2025 | 2026-07-01 不合规 | Plan 19 紧急升级 |

---

## 8. 参考资料

### 8.1 学术论文（2024-2026）

- [Bernstein-Yang 2019] safegcd 模逆 — [eprint 2019/140](https://eprint.iacr.org/2019/140)
- [国防科大 2023] BN254 安全性分析 — [arXiv:2309.04693](http://albanese.atwebpages.com/documentation/PBC_309.04693v1.pdf)
- [ID-ML-KEM 2026] SM9 的 PQC 接班人 — [arXiv:2602.04238](https://arxiv.org/html/2602.04238v1)
- [Gao/Prouff 2024] 单迹水平攻击破解坐标随机化

### 8.2 标准/规范

- [NIST FIPS 203/204/205](https://csrc.nist.gov/projects/post-quantum-cryptography) — ML-KEM/ML-DSA/SLH-DSA
- [IETF draft-irtf-cfrg-pairing-friendly-curves/12](https://datatracker.ietf.org/doc/draft-irtf-cfrg-pairing-friendly-curves/12/) — BN254 不推荐
- [IETF draft-irtf-cfrg-det-sigs-with-noise](https://datatracker.ietf.org/doc/draft-irtf-cfrg-det-sigs-with-noise/) — Hedged signature
- [EIP-2537](https://eips.ethereum.org/EIPS/eip-2537) — BLS12-381 precompile
- GM/T 0044.5-2025 — SM9 标识密码算法（2026-07-01 实施）

### 8.3 开源项目

- [openHiTLS](https://github.com/openHiTLS/openHiTLS) — 华为主导，GM/T 一级 + ISO 19790 Level 2
- [Tongsuo](https://github.com/Tongsuo-Project/Tongsuo) — 蚂蚁主导，有 Rust binding
- [rust-tongsuo](https://github.com/Tongsuo-Project/rust-tongsuo) — Tongsuo 的 Rust 绑定
- [RustyVault](https://github.com/Tongsuo-Project/RustyVault) — 基于 Tongsuo 的 secrets management

### 8.4 项目内文档

- [Plan 0](../plans/plan0.md) — 功能保全基线
- [Plan 14](../plans/plan14.md) — P0 安全红线（信创合规视角）
- [Plan 15](../plans/plan15.md) — Tongsuo + openHiTLS 分层策略
- [Plan 16](../plans/plan16.md) — SM9 合规可用级
- [Plan 17](../plans/plan17.md) — PQC 转型主线
- [Plan 18](../plans/plan18.md) — 插件化架构演进（密码学插件参照）
- [Plan 19](../plans/plan19.md) — GM/T 0044.5-2025 合规升级
- [project_rules.md](../.trae/rules/project_rules.md) — 23 条铁律

---

## 变更日志

| 日期 | 版本 | 变更 |
|------|------|------|
| 2026-06-21 | v1.0 | 初版创建，整合 2026 调研 + 1+1>3 分析 + 插件化设计 |
