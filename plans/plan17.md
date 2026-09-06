# Plan 17：PQC 转型主线（后量子密码学插件化预研）

> **状态**：🟢 **M1"跟踪就绪"达成（2026-09-06 执行落账）**——S17.1 跟踪文档（`docs/pqc-tracking/` 4 份，RFC 9954/IANA curveSM2MLKEM768 两处实测核验）+ S17.2 插件 crate 骨架（`plugins/sec-pqc`，build + smoke 2/2 + lib 5/5 + 门禁 B/C 过）+ S17.6 学术评估报告（论文原文实测）+ S17.7 v1.0 归档（`docs/archive/plan17-v1-original.md`）全部完成；**S17.3/S17.4/S17.5 按时间线排队**（2026-Q4 / 2027-Q1 / 2027-Q2，启动前须重评标准稳定性与 pqcrypto audit）。逐项验收记录见 §9.2。
> **优先级**：P3（长期预研，不阻断主线 Plan 14/15/16/18/19）
> **依赖**：Plan 18（插件化架构命名规范 + 三道门禁）、Plan 14（安全红线与信创合规）
> **预估任务数**：7 个 Section（S17.1-S17.7）
> **性质声明**：本文档是 **PQC 转型路线图**，2026 年以"标准跟踪 + 独立 crate PoC"为主，**不改动主 crate 任何 src/ 代码**（铁律 11 升级版）。
> **顶层依据**：`docs/crypto-strategy-2026.md` §5 PQC 路线图（该文档已随工程演进移除，plan17 §0.2/§2.3 为其存档摘要）

---

## 0. 摘要

### 0.1 为什么重写

原 Plan 17 v1.0 方向是"颠覆性机会预研"（fiat-crypto / GLV / 并行 SM3 / SM9-ZK），属性能与学术前沿探索。2026 年密码学格局发生重大变化：

1. **NIST 已于 2024-08-13 正式发布 PQC 标准**：FIPS 203（ML-KEM）/ FIPS 204（ML-DSA）/ FIPS 205（SLH-DSA）
2. **IANA 已于 2025-11-14 分配 SM2MLKEM768 codepoint 4590**——国密 + 后量子混合密钥交换的事实标准接口
3. **NIST 明确 ECC 淘汰时间表**：2030 弃用 / 2035 禁用
4. **NGCC 2025 征集**：国密 PQC 国标预计 2027-2028 发布
5. **ID-ML-KEM [arXiv:2602.04238] 提出**：SM9 的 PQC 接班人（基于格的 IBE）

这些变化把 PQC 从"遥远的学术话题"变成"必须现在开始跟踪的工程问题"。

### 0.2 核心论点

**PQC 转型是 PKS-DB 的长期生存问题，不是性能优化问题。** 当前 SM2/SM3/SM4/SM9 是合规底线，但 4-9 年后 ECC 类算法（SM2/SM9）面临淘汰风险。Plan 17 的任务是**前瞻布局**：

| 阶段 | 时间 | 动作 | 产出 |
|------|------|------|------|
| 跟踪 | 2026 | 监控 NIST/IETF/NGCC，建插件骨架 | `pks-plugin-sec-pqc` 空 crate |
| 预研 | 2026-2027 | ML-KEM / ML-DSA PoC（feature gate，默认关闭） | KAT 通过，benchmark 报告 |
| 混合 | 2027-2028 | SM2MLKEM768 混合密钥交换 | 信创 + 后量子双合规 PoC |
| 迁移 | 2028-2030 | ID-ML-KEM 跟踪 | 学术论文评估报告 |

### 0.3 战略纪律

- **不影响主线**：Plan 4/6/8 未关闭前，PQC 只做**独立 crate + 独立分支**，不合入 main
- **默认关闭**：`sec-pqc` feature **不进入** `default`，普通用户零编译成本
- **跟踪优先**：2026 年以"读论文 + 跟标准 + 建 crate 骨架"为主，不写生产代码
- **最实际落地**：SM2MLKEM768 是唯一已有 IANA codepoint 的国密 + 后量子混合方案
- **远期愿景**：ID-ML-KEM 是 SM9 的 PQC 接班人，2028 年前只做学术跟踪

---

## 1. PQC 格局与战略定位

### 1.1 NIST 标准化进展（2024-2026）

NIST PQC 项目于 2024-08-13 正式发布 3 项 FIPS 标准：

| 标准 | 算法 | 用途 | 替代对象 | 公钥/签名尺寸 |
|------|------|------|----------|--------------|
| **FIPS 203** | ML-KEM（原 Kyber） | 密钥封装（KEM） | ECDH / SM2 密钥交换 | 公钥 1184 B（ML-KEM-768） |
| **FIPS 204** | ML-DSA（原 Dilithium） | 数字签名 | ECDSA / SM2 / RSA | 签名 3309 B（ML-DSA-65） |
| **FIPS 205** | SLH-DSA（原 SPHINCS+） | 哈希基签名（保守） | ECDSA / RSA | 签名 7856 B |

**第四轮**：FN-DSA（原 Falcon，FIPS 206 草案）待定，签名尺寸小（~666 B）但实现复杂。

### 1.2 NIST ECC 淘汰时间表

```
2024-08  FIPS 203/204/205 发布
2025-30  推荐新系统采用"混合模式"（经典 + PQC）
2030     弃用 ECC（不推荐新部署）
2035     禁用 ECC（强制迁移完成）
```

**对国密影响**：SM2（基于 ECDLP）与 SM9（基于配对）都属 ECC 家族，面临同等淘汰风险。但国密有自己的节奏（见 §1.4）。

### 1.3 IETF 与行业动向

- **TLS 后量子混合密钥交换**：IETF [draft-ietf-tls-hybrid-design](https://datatracker.ietf.org/doc/draft-ietf-tls-hybrid-design/) 定义"经典 + PQC"双 KeyShare
- **IANA SM2MLKEM768 codepoint 4590**（2025-11-14）：SM2 + ML-KEM-768 混合套件，**信创 + 后量子的关键组合**
- **Ethereum leanXMSS**：规划用基于哈希的后量子签名替代 BLS 保护 validator
- **Cloudflare / Google / AWS**：2024 年起部署 ML-KEM 混合 TLS（CECPQ2 / X25519+ML-KEM-768）

### 1.4 国密 PQC 进展（NGCC 2025）

- **NGCC（全国密码算法设计竞赛）2025 征集**：明确征集后量子方案，国密 PQC 国标预计 **2027-2028** 发布
- **GM/T 0044.5-2025**（2026-07-01 实施）：SM9 升级版，**仍是经典配对**，为后续 PQC-IBE 预留接口
- **国内 PQC 热点**：格基 / 编码基 / 哈希基 / 多变量；国密 PQC 候选很可能与国际标准"和而不同"

### 1.5 PKS-DB 战略定位

| 维度 | 选择 | 理由 |
|------|------|------|
| 算法基础 | 跟随 NIST FIPS 203/204 | 国际标准，库生态最成熟 |
| 混合方案 | 重点实现 SM2MLKEM768 | 已有 IANA codepoint，双合规 |
| 国标对接 | 跟踪 NGCC 2025，**不抢跑** | 国标未出前自研"国密 PQC"违规 |
| 替代路线 | ID-ML-KEM 学术跟踪 | SM9 的 PQC 接班，2028 年前不实施 |
| 部署策略 | 全部 feature gate，默认关闭 | 前瞻性工作不影响普通用户 |

---

## 2. 插件化设计（参照 Plan 18）

### 2.1 插件 crate 概览

参照 Plan 18 §18.1.1 三层命名规范：

| 维度 | 值 |
|------|-----|
| **Crate 名** | `pks-plugin-sec-pqc` |
| **`name()`** | `"security:pks.pqc"` |
| **Cargo feature** | `sec-pqc = ["dep:pks-plugin-sec-pqc"]` |
| **默认状态** | ❌ **关闭**（前瞻性） |
| **对应 Plan** | Plan 17 |
| **Tier** | Tier 2（架构演进） |

### 2.2 Cargo.toml 集成

```toml
[features]
default = ["sec-xinchuang", "sec-tongsuo"]
# 注意：sec-pqc 不进 default，普通用户零编译成本
sec-pqc = ["dep:pks-plugin-sec-pqc"]

[dependencies]
pks-plugin-sec-pqc = { path = "../pks-plugin-sec-pqc", version = "0.1", optional = true }
```

### 2.3 插件 trait 接口（对齐 crypto-strategy-2026.md §4.3）

```rust
/// PQC 安全插件（参照 Plan 18 SecurityPlugin trait）
pub struct PqcPlugin;

impl SecurityPlugin for PqcPlugin {
    fn name(&self) -> &str { "security:pks.pqc" }
    fn capabilities(&self) -> SecurityCapabilities {
        SecurityCapabilities {
            ml_kem: true,          // FIPS 203 密钥封装
            ml_dsa: true,          // FIPS 204 数字签名
            sm2mlkem768: true,     // IANA codepoint 4590 混合
            id_ml_kem: false,      // 仅学术跟踪，未实现
        }
    }
    fn initialize(&self, _ctx: &SecurityContext) -> PksResult<()> { Ok(()) }
}
```

### 2.4 crate 目录骨架

```
pks-plugin-sec-pqc/
├── Cargo.toml
├── src/
│   ├── lib.rs              # 公共 API 导出
│   ├── plugin.rs           # PqcPlugin impl SecurityPlugin
│   ├── ml_kem.rs           # ML-KEM 封装（S17.3）
│   ├── ml_dsa.rs           # ML-DSA 封装（S17.4）
│   ├── sm2mlkem768.rs      # SM2 + ML-KEM-768 混合（S17.5）
│   └── id_ml_kem.rs        # ID-ML-KEM 占位（S17.6，不实现）
├── tests/                  # KAT + 互通测试（铁律 16）
└── benches/pqc_bench.rs    # Criterion benchmark
```

---

## 3. Section 拆解

### 3.1 S17.1 PQC 格局与时间线（跟踪，2026）

**目标**：建立 PQC 标准跟踪机制，**不动代码**，在 `docs/pqc-tracking/` 维护动态情报文档。

**内容**：
- `standards.md`：NIST FIPS 203/204/205/206 进展、IANA codepoint 变更、IETF draft 更新
- `ngcc.md`：NGCC 2025 征集方案、国密 PQC 国标进展
- `industry.md`：Tongsuo / openHiTLS / BoringSSL / rustls 的 PQC 落地情况
- 每季度复审一次

**验收**：
- [ ] 跟踪文档存在且包含 2024-2026 关键节点
- [ ] 每条信息有可信来源 URL（铁律 11：URL 实测可访问）
- [ ] 覆盖 NIST / IETF / NGCC / Cloudflare / Tongsuo 五维度

---

### 3.2 S17.2 创建 pks-plugin-sec-pqc 插件 crate（骨架，2026）

**目标**：建立独立 crate 骨架，**只搭空壳**，为后续 S17.3-S17.5 预留接入点。

**落地路径**：
1. 在 workspace 根目录创建 `pks-plugin-sec-pqc/` 子目录
2. `Cargo.toml` 声明 crate 元数据 + 可选依赖 `pqcrypto` / `pqc-kyber`
3. `src/lib.rs` 定义 `PqcPlugin` + `impl SecurityPlugin`（空实现）
4. 主 crate 加 `sec-pqc` feature（**不入 default**）
5. 添加 `tests/smoke_tests.rs`：验证 crate 编译、Plugin 能实例化

**依赖候选评估**：

| 候选 crate | 优点 | 风险 |
|-----------|------|------|
| [`pqcrypto`](https://crates.io/crates/pqcrypto) | 覆盖全（ML-KEM/ML-DSA/SLH-DSA/Falcon） | C 绑定，跨平台编译复杂 |
| [`pqc-kyber`](https://crates.io/crates/pqc-kyber) | 纯 Rust，ML-KEM 专精 | 只覆盖 Kyber，无 Dilithium |
| 自研封装 | 完全自主可控 | 违反"禁止重复造轮子" |

**推荐**：2026 年 PoC 用 `pqcrypto` 快速验证，2027 年评估纯 Rust 替代或 Tongsuo binding。

**验收**：
- [ ] `cargo build -p pks-plugin-sec-pqc` 通过
- [ ] 主 crate `cargo build --features sec-pqc` 通过
- [ ] 主 crate `cargo build --no-default-features` 通过（门禁 B）
- [ ] `--no-default-features` 下 `Cargo.lock` **不含** pqcrypto 依赖（门禁 C）
- [ ] CI 矩阵新增 `--features sec-pqc` 构建（铁律 18）

---

### 3.3 S17.3 ML-KEM（Kyber）集成（预研，2026-2027）

**目标**：封装 NIST FIPS 203 ML-KEM-768 为 Rust API，提供 KEM，用于替代 ECDH/SM2 密钥交换。

**背景**：
- FIPS 203（2024-08-13）：ML-KEM 标准化，原 CRYSTALS-Kyber
- 安全等级：ML-KEM-768 = NIST Level 3（192-bit 经典 / 128-bit 量子）
- 尺寸：公钥 1184 B，密文 1088 B，共享密钥 32 B
- 性能：x86_64 上 keygen / encap / decap 各约 50-100 µs

**API 设计（PoC 级）**：

```rust
pub struct MlKem768KeyPair { /* ... */ }
pub struct MlKem768PublicKey { /* ... */ }
pub struct MlKem768PrivateKey { /* ... */ }

impl MlKem768KeyPair {
    pub fn generate() -> PksResult<Self>;
    pub fn from_seed(seed: &[u8; 32]) -> PksResult<Self>;
}
impl MlKem768PublicKey {
    pub fn encapsulate(&self) -> PksResult<([u8; 1088], [u8; 32])>;
}
impl MlKem768PrivateKey {
    pub fn decapsulate(&self, ciphertext: &[u8; 1088]) -> PksResult<[u8; 32]>;
}
```

**验收**：
- [ ] FIPS 203 KAT 测试全过（[NIST CAVP PQC](https://csrc.nist.gov/projects/cryptographic-algorithm-validation-program/cavp-testing-pqc-algorithms)）
- [ ] keygen / encapsulate / decapsulate 三路径各 ≥ 3 个单元测试
- [ ] 共享密钥确定性：相同 (sk, ct) 必须输出相同 ss
- [ ] 无效密文解封装：失败不 panic，返回 `PksError`
- [ ] Criterion benchmark：三路径延迟报告
- [ ] **常量时间属性**：decapsulate 路径需 dudect 抽查（对齐 Plan 14）

**风险**：
- pqcrypto C 绑定跨平台问题，需 CI 矩阵覆盖 x86_64 + aarch64 + Windows（铁律 18 决策 10）
- 私钥 2400 B 需安全擦除（`Zeroize`，对齐 Plan 2 S2.15）

---

### 3.4 S17.4 ML-DSA（Dilithium）集成（预研，2026-2027）

**目标**：封装 NIST FIPS 204 ML-DSA-65 为 Rust API，提供后量子数字签名。

**背景**：
- FIPS 204（2024-08-13）：ML-DSA 标准化，原 CRYSTALS-Dilithium
- 安全等级：ML-DSA-65 = NIST Level 3
- 尺寸：公钥 1952 B，签名 3309 B，私钥 4032 B（比 SM2 签名 64 B 大 ~50×）
- 特点：hedged 签名（FIPS 204 默认）抗故障注入

**API 设计（PoC 级）**：

```rust
pub struct MlDsa65KeyPair { /* ... */ }

impl MlDsa65KeyPair {
    pub fn generate() -> PksResult<Self>;
    /// Hedged 签名（FIPS 204 默认模式，抗故障注入）
    pub fn sign(&self, message: &[u8]) -> PksResult<Vec<u8>>;
    /// 确定性签名（仅测试用，生产禁用）
    pub fn sign_deterministic(&self, message: &[u8]) -> PksResult<Vec<u8>>;
}

pub struct MlDsa65PublicKey { /* ... */ }
impl MlDsa65PublicKey {
    pub fn verify(&self, message: &[u8], signature: &[u8]) -> PksResult<()>;
}
```

**与 SM2 的对比**：

| 维度 | SM2 签名 | ML-DSA-65 |
|------|---------|-----------|
| 公钥尺寸 | 64 B | 1952 B（30×） |
| 签名尺寸 | 64 B | 3309 B（52×） |
| Sign 延迟 | ~50 µs | ~200 µs（4×） |
| 抗量子 | ❌ | ✅ |
| 国密合规 | ✅ | ❌（国标未出） |

**结论**：ML-DSA 不能替代 SM2 作为国密合规签名，但可作为**高安全场景的可选签名**（长期归档签名、root CA 自签名）。

**验收**：
- [ ] FIPS 204 KAT 测试全过
- [ ] hedged vs deterministic 签名互通：hedged 签名能被 deterministic 公钥验证
- [ ] 签名篡改测试：改 1 bit 签名必须 `verify` 失败
- [ ] 签名尺寸 ≤ 3309 B（ML-DSA-65 标准）
- [ ] **禁止生产用确定性签名**：API 文档明确 `sign_deterministic` 仅供测试

---

### 3.5 S17.5 SM2MLKEM768 混合密钥交换（近期最实际落地，2027-2028）

**目标**：实现 IANA codepoint 4590 的 SM2MLKEM768 混合密钥交换，用于 TLS 1.3 后量子混合套件，满足**信创 + 后量子双合规**。

**背景**：
- **IANA codepoint 4590**（2025-11-14）：`SM2MLKEM768` = SM2P256KE1 + ML-KEM-768
- **混合语义**（IETF [draft-ietf-tls-hybrid-design](https://datatracker.ietf.org/doc/draft-ietf-tls-hybrid-design/)）：
  - 客户端发送两个 KeyShare：SM2 + ML-KEM-768
  - 最终共享密钥 = `KDF(SM2_shared || ML-KEM_shared)`
  - **AND 语义**：只要任一算法未被攻破，握手即安全

**API 设计**：

```rust
pub struct Sm2MlKem768KeyPair {
    sm2: Sm2KeyPair,
    ml_kem: MlKem768KeyPair,
}

impl Sm2MlKem768KeyPair {
    pub fn generate() -> PksResult<Self>;
    /// 客户端混合封装
    pub fn encapsulate_hybrid(
        &self,
        peer_sm2_pk: &Sm2PublicKey,
        peer_ml_kem_pk: &MlKem768PublicKey,
    ) -> PksResult<(Vec<u8>, [u8; 32])>;
    /// 服务端混合解封装
    pub fn decapsulate_hybrid(
        &self,
        client_sm2_share: &[u8],
        client_ml_kem_ct: &[u8; 1088],
    ) -> PksResult<[u8; 32]>;
}
```

**价值**：这是 Plan 17 **唯一具备"事实标准"地位**的落地——IANA codepoint 已分配，TLS 实现可直接对接；信创评审可同时展示"国密 SM2 + 后量子 ML-KEM"双能力；Cloudflare/Google 已部署 X25519MLKEM768，SM2MLKEM768 是国内对应版本。

**验收**：
- [ ] 混合 KeyShare 格式符合 IETF draft（SM2 || ML-KEM-768 顺序）
- [ ] KDF 选择符合 draft §2（HKDF-SHA256）
- [ ] 与 OpenSSL 3.x / BoringSSL / Tongsuo 的 SM2MLKEM768 实现互通（interop test）
- [ ] 安全语义测试：破坏 ML-KEM 部分，共享密钥必须变化；破坏 SM2 部分同理
- [ ] Criterion benchmark：单 SM2 vs 单 ML-KEM vs 混合三路径对比

**风险**：若 NGCC 最终选定的不是 ML-KEM-768，SM2MLKEM768 可能被新组合取代。**缓解**：插件化设计，替换算法只改 `pks-plugin-sec-pqc` 内部，不动公共 API。TLS 完整集成（rustls / rust-tongsuo）**不在 Plan 17 范围**。

---

### 3.6 S17.6 ID-ML-KEM 跟踪（远期愿景，2026-2028）

**目标**：跟踪 [arXiv:2602.04238](https://arxiv.org/html/2602.04238v1) 提出的 ID-ML-KEM（基于格的身份基 KEM），为"国密 SM9 的 PQC 接班"做学术储备。**暂不实现任何代码**。

**背景**：
- SM9 本质是配对 IBE（主密钥 + 身份派生公钥），依赖 BN256 配对
- 配对运算的 PQC 替代品目前无成熟方案
- ID-ML-KEM（2026 论文）理论上能提供"身份基 + 抗量子"双重能力

**跟踪产出**：
- `docs/pqc-tracking/id-ml-kem.md`：论文阅读笔记、与 SM9 语义对比、落地可行性评估
- 每半年复审论文进展
- **不写 src/ 代码**，只在 `id_ml_kem.rs` 留 `todo!()` 占位

**验收**：
- [ ] 评估报告含：论文核心贡献（≤ 500 字）、与 SM9 IBE 对比表、可行性评估、≥ 3 篇引用
- [ ] `id_ml_kem.rs` 仅含 `todo!("ID-ML-KEM tracking, see Plan 17 S17.6")`

**纪律**：**禁止在国标发布前实现生产代码**，避免"自研密码学"合规风险。

---

### 3.7 S17.7 原颠覆性机会的处理（重新分配）

原 Plan 17 v1.0 的 4 个机会按 [crypto-strategy-2026.md §6.1](../docs/crypto-strategy-2026.md) 重写对照表处理：

| 原 Section | 原方向 | 新归属 | 理由 |
|-----------|--------|--------|------|
| S17.1 fiat-crypto | 形式化验证 SM2 Fp | → **Plan 14 扩展**（`sec-formal` feature） | 属信创合规增强（形式化验证是加分项），不是 PQC |
| S17.2 GLV 自同态 | SM9 标量乘 ~2× | → **取消** | 配对密码 2030 淘汰，GLV 只对 BN 曲线有效，ROI 极低 |
| S17.3 并行 SM3 | 批量哈希 4-8× | → **GPU 加速主线** | HI-SM3 [JCST 2025] GPU 实现已覆盖，归 Plan 18 Phase 2 |
| S17.4 SM9-ZK | ZK 友好接口预研 | → **取消** | 合规边界敏感（BN254 ~100-bit），暂不触碰 |

**处理动作**：
1. fiat-crypto 迁入 Plan 14 `sec-formal` feature，具体设计在 Plan 14 重写时细化
2. GLV / SM9-ZK 归档到 `docs/archive/plan17-v1-original.md`，保留学术参考
3. 并行 SM3 归 Plan 18 Phase 2 GPU 外迁统一规划
4. 本 Section 不产生代码，仅记录映射避免遗忘

**验收**：
- [ ] `docs/archive/plan17-v1-original.md` 存在，保留原 v1.0 内容
- [ ] Plan 14 / Plan 18 重写时引用本 Section 的归属映射

---

## 4. 时间线与里程碑

### 4.1 总体时间线

```
2024-08  NIST 发布 FIPS 203/204/205（已完成）
2025-11  IANA 分配 SM2MLKEM768 codepoint 4590（已完成）
2025-12  NGCC 2025 征集国密 PQC 方案（已完成）
───────────── 以上已发生 ─────────────
2026-Q3  S17.1 跟踪文档 + S17.2 crate 骨架
2026-Q4  S17.3 ML-KEM PoC（feature gate，默认关闭）
2027-Q1  S17.4 ML-DSA PoC
2027-Q2  S17.5 SM2MLKEM768 混合 PoC（首版，无 TLS 集成）
2027-Q4  NGCC 国密 PQC 候选方案发布（外部依赖）
2028-Q1  S17.5 与 rust-tongsuo 互通测试
2028-Q3  S17.6 ID-ML-KEM 学术评估报告
2028-Q4  国密 PQC 国标预计发布（外部依赖）
2030     NIST 弃用 ECC（启动迁移评估）
2035     NIST 禁用 ECC（迁移完成 deadline）
```

### 4.2 PKS-DB 内部里程碑

| 里程碑 | 内容 | 预计完成 | 依赖 |
|--------|------|----------|------|
| **M1：跟踪就绪** | S17.1 文档 + S17.2 crate 骨架 | 2026-Q3 → **✅ 2026-09-06 达成**（见 §9.2） | Plan 18 §18.1 命名规范 |
| **M2：ML-KEM 可用** | S17.3 KAT 全过 + benchmark | 2027-Q1 | M1 |
| **M3：ML-DSA 可用** | S17.4 KAT 全过 + benchmark | 2027-Q2 | M1 |
| **M4：混合可用** | S17.5 SM2MLKEM768 PoC | 2027-Q3 | M2 |
| **M5：互通验证** | S17.5 与 OpenSSL/Tongsuo 互通 | 2028-Q1 | M4 + Tongsuo 支持 |
| **M6：学术储备** | S17.6 ID-ML-KEM 评估报告 | 2028-Q3 → **✅ 2026-09-06 首轮评估提前完成**（论文原文实测，`docs/pqc-tracking/id-ml-kem.md`；国标窗口重评） | 论文进展（外部） |

### 4.3 关键决策点

每个里程碑结束必须重新评估：标准稳定性 / 算法安全性 / 生态成熟度 / 国标方向 / 资源投入。任何里程碑如发现标准/算法/生态发生重大变化，必须**暂停并更新本 Plan**（铁律 13 诚实原则）。

---

## 5. 验收标准

### 5.1 插件三道门禁（对齐 Plan 18 §18.0.2 + crypto-strategy-2026.md §4.4）

| 门禁 | 具体要求 |
|------|---------|
| **A 功能等价** | 插件启用前后，主 crate SM2/SM3/SM4/SM9 的 KAT 测试**全部通过，零失败** |
| **B 双向编译** | `--no-default-features` + `--all-features` + `--features sec-pqc` 三路径均通过 |
| **C 依赖隔离** | 关闭 `sec-pqc` 时，`pqcrypto` / `pqc-kyber` 等 PQC 依赖**不出现在 Cargo.lock** |

### 5.2 各 Section 验收要点

| Section | 核心验收项 |
|---------|-----------|
| S17.1 | 跟踪文档存在、URL 实测可访问、覆盖五维度 |
| S17.2 | crate 编译通过、门禁 B/C 通过、CI 矩阵新增 `--features sec-pqc` |
| S17.3 | FIPS 203 KAT 全过、常量时间抽查、benchmark 报告 |
| S17.4 | FIPS 204 KAT 全过、hedged/deterministic 互通、签名篡改测试 |
| S17.5 | IETF draft 合规、OpenSSL/Tongsuo 互通、AND 安全语义测试 |
| S17.6 | 学术评估报告、≥ 3 篇引用、不写生产代码 |
| S17.7 | 原文档归档、归属映射记录在 Plan 14 / Plan 18 |

### 5.3 铁律遵循（不可妥协）

| 铁律 | 在本 Plan 的具体要求 |
|------|---------------------|
| **铁律 1** | 插件内部状态序列化用 bincode，禁止 TOML/JSON |
| **铁律 11** | 每个里程碑验收必须打开代码验证 KAT 断言，禁止只看"N 测试通过" |
| **铁律 13** | 标准未稳定前不宣称"已支持 PQC"，benchmark 数据诚实记录 |
| **铁律 14** | 算法切换（pqcrypto → 自研 / 国密 PQC）只改插件内部，不动公共 API |
| **铁律 16** | KAT 测试放 `tests/` 目录，私有单元测试可留 `src/` 但 ≤ 30% |
| **铁律 17** | 测试命名 `<被测对象>_<预期行为>`，AAA 三段式，禁止 `test_xxx` 前缀 |
| **铁律 18** | `cargo test --all-targets` + `--features sec-pqc` + `--no-default-features` 三路径 CI |
| **铁律 19** | PQC 错误（如无效密文）必须走 `PksError`，Display 用户友好不含内部路径 |
| **铁律 22** | 公共逻辑（KDF、KeyShare 序列化）提取到 `pks-plugin-core`，禁止插件间复制 |
| **铁律 23** | 启用 / 禁用 `sec-pqc` 不能影响主 crate 任何现有功能 |
| **铁律 24** | 所有 Section 验收以 `cargo test --all-targets` 为唯一合格标准 |

---

## 6. 风险与缓解

### 6.1 标准与国标风险

| 风险 | 影响 | 缓解 |
|------|------|------|
| NIST FIPS 修订版（ML-KEM 参数变化） | KAT 失效 | 插件化，参数变化只改 crate 内部 |
| IETF TLS hybrid draft 未成 RFC | SM2MLKEM768 实现需调整 | 跟踪 draft 版本，PoC 不锁死字段顺序 |
| NGCC 国标与国际标准不同 | 国密 PQC 部分需重写 | S17.5 混合方案依赖 SM2+ML-KEM，与国标方向相对独立 |
| 自研"国密 PQC"违规 | 合规风险 | **禁止**自研，只跟随 NIST + NGCC 国标 |

### 6.2 性能与实现风险

| 风险 | 影响 | 缓解 |
|------|------|------|
| ML-DSA 签名 3309 B，存储显著膨胀 | 索引膨胀 | 仅用于高安全场景（root CA、归档），不替代 SM2 主签名 |
| PQC 算法 CPU 开销 4-10× | 吞吐下降 | feature gate 默认关闭，普通用户不受影响 |
| pqcrypto C 绑定跨平台问题 | Windows / ARM 编译失败 | CI 矩阵覆盖 x86_64 + aarch64 + Windows（铁律 18 决策 10） |
| PQC 库未 audit | 安全漏洞 | PoC 用 NIST 官方 KAT 验证；生产部署前要求 audit 报告 |
| 常量时间属性不明 | 侧信道泄露 | decapsulate / sign 路径用 dudect 抽查（对齐 Plan 14） |

### 6.3 战略风险

| 风险 | 影响 | 缓解 |
|------|------|------|
| 主线 Plan 4/6/8 长期不关闭 | PQC 无法合入 main | 独立 crate + 独立分支，主线稳定后随时合并 |
| 用户对 PQC 无需求 | 投入浪费 | feature gate 默认关闭，零成本持有 |
| PKS-DB 2030 前停止维护 | 本 Plan 全部作废 | 免责声明（§8.4） |

---

## 7. 参考资料

### 7.1 NIST 标准

- [NIST FIPS 203](https://nvlpubs.nist.gov/nistpubs/FIPS/NIST.FIPS.203.pdf) — ML-KEM（2024-08-13）
- [NIST FIPS 204](https://nvlpubs.nist.gov/nistpubs/FIPS/NIST.FIPS.204.pdf) — ML-DSA（2024-08-13）
- [NIST FIPS 205](https://nvlpubs.nist.gov/nistpubs/FIPS/NIST.FIPS.205.pdf) — SLH-DSA（2024-08-13）
- [NIST PQC Migration](https://csrc.nist.gov/projects/post-quantum-cryptography/migration) — 2030/2035 时间表
- [NIST CAVP PQC Testing](https://csrc.nist.gov/projects/cryptographic-algorithm-validation-program/cavp-testing-pqc-algorithms) — KAT 向量

### 7.2 IETF / IANA

- [IANA TLS AKM Registry](https://www.iana.org/assignments/tls-parameters/) — SM2MLKEM768 codepoint 4590
- [IETF draft-ietf-tls-hybrid-design](https://datatracker.ietf.org/doc/draft-ietf-tls-hybrid-design/) — TLS 混合密钥交换

### 7.3 学术论文

- [ID-ML-KEM, arXiv:2602.04238, 2026](https://arxiv.org/html/2602.04238v1) — SM9 的 PQC 接班人
- [Bos, Ducas, Kiltz et al., CRYPTO 2018] CRYSTALS — Kyber: CCA-secure module-lattice-based KEM
- [Ducas, Lyubashevsky, Prest 2014] Efficient Identity-Based Encryption over NTRU Lattices

### 7.4 开源项目与行业动向

- [PQClean](https://github.com/PQClean/PQClean) — NIST PQC 参考实现便携化
- [pqcrypto Rust crate](https://crates.io/crates/pqcrypto) / [pqc-kyber](https://crates.io/crates/pqc-kyber)
- [OpenSSL OQS](https://github.com/open-quantum-safe/openssl) — 互通测试对照
- [Tongsuo](https://github.com/Tongsuo-Project/Tongsuo) — 已支持 SM2 + Kyber 混合
- [openHiTLS](https://github.com/openHiTLS/openHiTLS) — PQC 路线图规划中
- [Cloudflare PQC Blog](https://blog.cloudflare.com/pq-2024/) / [Google Chrome PQC](https://blog.chromium.org/2023/08/protecting-chrome-traffic-with-hybrid.html)
- [Ethereum leanXMSS Roadmap](https://github.com/ethereum/annotated-spec/blob/master/post-merge/forkchoice.md)

### 7.5 项目内文档

- [crypto-strategy-2026.md](../docs/crypto-strategy-2026.md) — 顶层战略决策（本 Plan 依据）
- [Plan 0](plan0.md) — 功能保全基线 / [Plan 14](plan14.md) — 安全红线 / [Plan 15](plan15.md) — Tongsuo 分层
- [Plan 16](plan16.md) — SM9 合规 / [Plan 18](plan18.md) — 插件化架构 / [Plan 19](plan19.md) — GM/T 0044.5-2025
- [project_rules.md](../.trae/rules/project_rules.md) — 23 条铁律
- [session-context.md](../.trae/rules/session-context.md) — 决策 10/12

---

## 8. 通用铁律与免责声明

### 8.1 与 Plan 18 / Plan 14-16 的协调

| 协调对象 | 本 Plan 如何遵守 |
|---------|----------------|
| Plan 18 §18.1.1 命名 | `pks-plugin-sec-pqc` + `name() = "security:pks.pqc"` |
| Plan 18 §18.0.2 三道门禁 | §5.1 已对齐 |
| Plan 18 §18.0.3 功能保全 | 启用/禁用不影响主 crate，门禁 A 强制 |
| Plan 14（安全红线） | fiat-crypto 原内容迁入 Plan 14 `sec-formal` feature |
| Plan 15（Tongsuo） | SM2MLKEM768 的 TLS 集成需 Tongsuo binding，本 Plan 只提供原语 |
| Plan 16（SM9） | ID-ML-KEM 是 SM9 远期接班，2028 年前不实施 |

### 8.2 免责声明

> **本 Plan 是 PQC 转型的前瞻性路线图，不是实施承诺。**
>
> 7 个 Section 中任何一个是否真正启动，取决于：
> 1. 主线 Plan 4/6/8 返修关闭（S17.2-S17.5 的硬前置）
> 2. Plan 18 插件化命名规范确定（S17.2 的硬前置）
> 3. PQC 标准稳定性（NIST FIPS 修订 / NGCC 国标发布）
> 4. pqcrypto / 等价 Rust 库的生产级 audit
> 5. 资源允许（不与主线抢窗口）
>
> 任何 Section 在 PoC 阶段如发现"标准已变 / 算法被攻破 / 库不可用"，**必须立即停止并在本文档记录失败原因**（铁律 13）。前瞻允许失败，但不允许伪造成功。
>
> **禁止宣称"PKS-DB 已支持后量子密码学"**，除非 S17.3 + S17.4 + S17.5 全部通过生产级验收 + 独立 audit。feature gate 默认关闭的插件不算"已支持"。

---

## 变更日志

| 日期 | 版本 | 变更 |
|------|------|------|
| 2026-06-21 | v1.0 | 初版：颠覆性机会预研（fiat-crypto / GLV / 并行 SM3 / SM9-ZK） |
| 2026-06-21 | v2.0 | **完全重写**：转向 PQC 转型主线（ML-KEM / ML-DSA / SM2MLKEM768 / ID-ML-KEM），原方向按 §3.7 重新归属 |

---

**文档版本**：v2.0（2026-06-21）
**作者**：密码学工程审核者
**下次复审**：Plan 4 关闭时 或 2026-Q4 或 NGCC 国标发布时（取早者）

---

## 9. 审核日志（按审核轮次追加，每次审核新增一条）

> **说明**：本章节用于记录每次回归验收的审核状态和验证理由。每次审核新增一条记录，不覆盖历史。

---

### 9.1 第 1 轮审核（2026-06-26，AI Agent，PQC 转型主线）

| 项 | 内容 |
|----|------|
| **审核轮次** | 第 1 轮 |
| **审核日期** | 2026-06-26 |
| **审核者** | AI Agent |
| **审核方法论** | 铁律 11（只信源码不信文档）+ 铁律 24（全量编译实跑） |
| **审核范围** | PQC 转型主线（后量子密码学插件化预研） |

#### 逐项验证记录

| 验证项 | 状态 | 说明 |
|----|------|------|
| S17.1-S17.7 | 规划/跟踪 | 全部为路线图性质，无代码实施 |
| 主 crate src/ | 不动 | 2026 年不做主 crate 修改 |
| 国密 PQC 国标 | 未发布 | 预计 2027-2028，ID-ML-KEM 2028 年前不实施 |

#### 本轮审核结论

**状态**：⬜ 未启动（Tier 3 路线图跟踪）。Tier 3 前瞻路线图，2026 年不做主 crate 修改。主线 Plan 4/6/8 现已全部关闭，PQC 可开始独立 crate 预研。国密 PQC 国标未出（预计 2027-2028），ID-ML-KEM 2028 年前不实施。

> **后续回归验收说明**：下次回归审核时，直接在本章节下方新增 `### 9.2 第 2 轮审核` 条目，不覆盖本次记录。

---

### 9.2 第 2 轮审核（2026-09-06，AI Agent，M1 执行落账）

| 项 | 内容 |
|----|------|
| **审核轮次** | 第 2 轮（M1 里程碑执行验收） |
| **审核日期** | 2026-09-06 |
| **审核者** | AI Agent |
| **审核方法论** | 铁律 11（源码/URL 实测）+ 铁律 24（编译实跑）+ 铁律 13（不宣称已支持 PQC） |

#### 逐 Section 验收记录

| Section | 动作 | 验收证据 |
|----|------|------|
| **S17.1** ✅ | 建 `docs/pqc-tracking/` 4 份（standards/ngcc/industry/id-ml-kem） | 覆盖 NIST/IETF/NGCC/Cloudflare/Tongsuo 五维度；**2 处 URL 本会话实测**（datatracker→发现 hybrid-design 已成 **RFC 9954**（2026-07，Informational）；IANA→注册名实为 **curveSM2MLKEM768**（Recommended=N，承载 draft-yang-tls-hybrid-sm2-mlkem-03）——两处与本文 §1.3/§3.5 立项口径有偏差，已入跟踪文档复审记录，正文 draft 引用留待下次 Plan 修订更新）；其余 URL 诚实标 [待验]（FIPS PDF 非自动抓取格式） |
| **S17.2** ✅ | 建 `plugins/sec-pqc/`（包名 pks-plugin-sec-pqc，对齐 sec-xinchuang 先例：workspace 成员 + 独立构建 + 主 crate 空 feature 规避循环依赖——**实现形态与 §2.2 草案"optional 依赖"不同**，plan34 后循环依赖约束所致） | `cargo build --manifest-path plugins/sec-pqc/Cargo.toml` Finished（5m48s，含主 crate 全量重编）；smoke_tests **2/2 绿**（实例化/命名契约/Send+Sync）；lib 单测 **5/5 绿**；门禁 B：`--no-default-features`（9.79s）与 `--features sec-pqc`（6.86s）双路径 Finished；**门禁 C 实测通过**（grep Cargo.lock 零 PQC 算法 crate）；CI 新增 `pqc-plugin-build` job（ci.yml，build+smoke+门禁C 步骤，**YAML safe_load 解析验证 13 jobs 通过**）。CI 形态与原文差异说明：§3.2 验收原文要求"主 crate `--features sec-pqc` 构建"——现实架构下 sec-pqc 是空标记 feature（循环依赖约束，同 sec-xinchuang 先例），主 crate 构建该 feature 无增量意义，故 CI 验证对象改为**插件 crate 自身 build+smoke**（语义等价：PQC 代码始终编译在插件 crate 内） |
| S17.3 | 未启动（时间线 2026-Q4） | 依赖候选（pqcrypto/pqc-kyber）未引入——骨架零 PQC 依赖即门禁 C 基线 |
| S17.4 | 未启动（时间线 2027-Q1） | 同上 |
| S17.5 | 未启动（时间线 2027-Q2） | 模块 doc 已按 **RFC 9954** 预记语义契约修正点（拼接法/KEM 复用抗性/定长秘密） |
| **S17.6** ✅（评估报告先行，代码禁令维持） | 建 `docs/pqc-tracking/id-ml-kem.md` 首轮学术评估 | 论文原文**实测抓取**（arXiv:2602.04238 实为《Post-Quantum Identity-Based TLS for 5G SBA》——比立项摘要信息量更大：GPV 格 trapdoor + Module-NTRU + IBE-TLS 协议）；验收四项全满足（核心贡献 ≤500 字/SM9 对比表/可行性评估/引用 5 篇）；`id_ml_kem.rs` 仅含 todo!() 占位 + deprecated（**生产代码禁令未破**）；重要发现：论文安全级仅 **IND-sID-CPA**（弱于 SM9 的 IND-ID-CCA）——2028 国标窗口重评的关键输入 |
| **S17.7** ✅ | v1.0 原文归档 | `docs/archive/plan17-v1-original.md`（397 行，git 8cbcd5a4 版本=fiat-crypto/GLV/并行 SM3/SM9-ZK 四机会原文）；归属映射维持 §3.7 记录 |

#### 本轮审核结论

**状态**：🟢 **M1 达成 + M6 首轮评估提前完成**；S17.3/S17.4/S17.5 按时间线排队（外部依赖：pqcrypto audit、标准稳定性、国标窗口）。主 crate src/ 零改动（铁律 11 升级版遵守——仅 Cargo.toml feature 标记位与 workspace members 接线）。sec-pqc feature 不进 default（普通用户零编译成本，§0.3 战略纪律遵守）。**禁止宣称"已支持 PQC"**（§8.2）——本 crate 是接入点，无任何 PQC 算法实现。

> **后续回归验收说明**：下次回归审核新增 `### 9.3 第 3 轮审核` 条目；触发条件 = S17.3 启动（2026-Q4）或 NGCC 国标进展或季度复审到期（2026-12）。

---
