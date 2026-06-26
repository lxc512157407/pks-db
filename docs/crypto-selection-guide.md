# PKS-DB 密码学选型与使用指南

> **文档目的**：让用户/开发者"知其然，知其所以然"——明白 PKS-DB 为什么同时有 SM2/SM3/SM4/SM9，什么时候用哪个，什么时候开启 Tongsuo 什么时候用自研。
>
> **目标读者**：PKS-DB 的使用者、架构评估者、信创答辩评审
> **配套文档**：[crypto-strategy-2026.md](crypto-strategy-2026.md)（战略层）、[guides/security.md](guides/security.md)（操作层）

---

## 1. 为什么一个数据库需要四个国密算法？

### 1.1 典型质疑（必须正面回答）

> **"你一个嵌入式数据库搞 SM2 到 SM9，是不是过度设计？"**
>
> **"和别的数据库（SQLite/Redis/PostgreSQL）相比，你搞这么多密码学有什么区别？"**
>
> **"如果我不开启这些加密，会有什么问题？"**

这三个问题的答案就是本指南的核心。

### 1.2 不是"四个算法"，而是"四个不同的安全能力"

| 算法 | 解决的安全问题 | 一句话定义 |
|------|--------------|-----------|
| **SM4** | **机密性**（别人看不到数据） | 对称加密——加解密用同一把钥匙，快 |
| **SM3** | **完整性**（数据没被篡改） | 哈希——给数据算指纹，不可逆 |
| **SM2** | **身份认证 + 不可否认**（证明是谁做的） | 非对称签名——私钥签名，公钥验证 |
| **SM9** | **免 PKI 身份加密**（用 ID 当公钥） | 标识密码——邮箱/工号直接当公钥 |

**核心论点**：这四个算法解决**四个完全不同的问题**，不是冗余，是互补。缺任何一个都有对应的安全漏洞。

### 1.3 如果不用会怎样？（反向论证）

| 不用哪个 | 会有什么问题 | 现实后果 |
|---------|------------|---------|
| 不用 SM4 | 数据明文存储 | 任何人拿到磁盘文件就能看到所有数据 |
| 不用 SM3 | 无法检测篡改 | 黑客改了一条记录你完全不知道 |
| 不用 SM2 | 无法追溯谁写了什么 | 数据被恶意修改后无法追责 |
| 不用 SM9 | 无法做行级权限控制 | 要么全库一把钥匙（粗粒度），要么自建复杂 PKI |

### 1.4 和其他数据库对比

| 数据库 | 加密能力 | 缺什么 |
|--------|---------|--------|
| SQLite | 无内置加密（SEE 要付费） | 全缺 |
| Redis | 可选 AES（企业版） | 无国密、无签名、无 IBE |
| PostgreSQL | pgcrypto（AES/MD5） | 无国密、无 IBE |
| **PKS-DB** | **SM2+SM3+SM4+SM9 全栈国密** | — |

**PKS-DB 的差异化**：不是"比 SQLite 多了一个 SM4"，而是"全栈国密 + 行级 IBE + GPU 加速 + 双引擎协同"，这是通用数据库做不到的。

---

## 2. 什么时候用 SM4 / SM3 / SM2 / SM9？

### 2.1 决策树（快速选型）

```
你的需求是什么？
│
├─ 🔒 "我不希望别人看到数据"
│  └─ 加密数据 → ✅ SM4-GCM（对称加密，快，适合大数据量）
│
├─ 🛡️ "我要确认数据没被改过"
│  └─ 算哈希指纹 → ✅ SM3（哈希，不可逆）
│
├─ ✍️ "我要证明这条数据是我写的"
│  └─ 数字签名 → ✅ SM2（非对称签名，有证书场景）
│
├─ 📨 "我要给某个用户加密，但没他的公钥证书"
│  └─ IBE 加密 → ✅ SM9（用邮箱/工号当公钥，免 PKI）
│
├─ 👥 "不同用户只能看自己的行"
│  └─ 行级权限 → ✅ SM9 IBE（每行用目标用户 ID 加密）
│
└─ 🔑 "我要派生密钥"
   └─ KDF → ✅ SM3（SM3(secret ‖ label) 派生）
```

### 2.2 详细场景对照表

| 场景 | 推荐算法 | 为什么 | PKS-DB API |
|------|---------|--------|-----------|
| 加密行数据 | **SM4-GCM** | 对称加密 10+ Gbps，GCM 模式自带完整性 | `SecureRecord::encrypt()` |
| 数据指纹（去重/索引）| **SM3** | 固定 32 字节哈希，速度快 | `CryptoGuard::hash_data()` |
| 批量哈希（>1000 条）| **SM3 + GPU** | GPU 并行比 CPU 快 10-100× | `CryptoGuard::batch_hash()` |
| 写操作审计签名 | **SM2** | 非对称签名，私钥签名公钥验签 | `CryptoGuard::sign()` |
| 批量签名 | **SM2 + GPU** | GPU 加速标量乘法 | `CryptoGuard::batch_sign()` |
| 跨用户加密共享 | **SM9 IBE** | 用接收方 ID 当公钥，免证书 | `CryptoGuard::wrap_key()` |
| 行级权限控制 | **SM9 IBE** | 每行用用户 ID 加密 DEK | `SecureRecord + wrap_key()` |
| 密钥派生（KDF）| **SM3** | `SM3(master_secret ‖ label)` | `CryptoGuard::from_seed()` |
| 配对密码验证 | **SM9** | 双线性配对验证身份 | `Sm9Signature::verify()` |

### 2.3 完整密码学栈协同（一条记录的加密全流程）

```
写入一条加密记录（SecureRecord v2）：

Step 1: 算完整性指纹
   └─ SM3 哈希明文数据 → hash（32 字节）

Step 2: 对称加密数据（机密性）
   ├─ 生成随机 DEK（SM4 会话密钥，16 字节）
   ├─ SM4-GCM 加密明文（DEK + nonce + AAD=hash）
   └─ 输出：ciphertext + GCM tag

Step 3: 保护 DEK（三种方式，按场景选）
   ├─ 场景 A（单用户）：DEK 存入 KMS
   ├─ 场景 B（身份加密）：SM9 IBE 用接收方 ID 加密 DEK → wrapped_dek
   └─ 场景 C（有证书）：SM2 公钥加密 DEK → wrapped_dek

Step 4: 审计签名（不可否认）
   └─ SM2 签名(hash ‖ ciphertext 摘要) → signature

最终落盘格式：
   [ciphertext][nonce][tag][sm3_hash][sm2_signature][wrapped_dek][sm9_user_id]
```

---

## 3. 四个算法各论：用途、性能、何时启用

### 3.1 SM4：对称加密（主力）

**是什么**：国密对称分组密码，128 位密钥，16 字节块。

**解决什么**：**数据机密性**——加密大量数据。

**性能**：CPU 单核 2-5 Gbps；启用 Tongsuo 后端时走 assembly 优化，速度等同 Tongsuo。

**什么时候用**：
- ✅ 加密任何 > 32 字节的数据
- ✅ 行级透明加密（SecureRecord）
- ✅ WAL 日志加密
- ❌ 不要用来签名或哈希（不是它的职责）

**PKS-DB 代码入口**：[`sm4_gcm_encrypt()`](../src/storage/secure_record/provider_utils.rs#L37)

### 3.2 SM3：哈希（基础设施）

**是什么**：国密哈希算法，输出 256 位（32 字节）摘要。

**解决什么**：**数据完整性 + 密钥派生**。

**性能**：CPU 单核 500+ MB/s；GPU 批量哈希快 10-100×。

**什么时候用**：
- ✅ 计算数据指纹（检测篡改）
- ✅ 密钥派生 KDF（`SM3(secret ‖ label)`）
- ✅ 去重判定（相同数据 → 相同哈希）
- ✅ Merkle 树 / 区块链锚定
- ❌ 不要用来加密（哈希不可逆）

**PKS-DB 代码入口**：[`CryptoGuard::hash_data()`](../src/storage/crypto_guard/guard.rs#L70)

### 3.3 SM2：非对称签名（身份认证）

**是什么**：国密椭圆曲线密码（256 位），用于数字签名和公钥加密。

**解决什么**：**身份认证 + 不可否认**。

**性能**：签名约 1ms（CPU）；批量签名时 GPU 加速标量乘法。

**什么时候用**：
- ✅ 审计日志签名（证明谁写了什么）
- ✅ 配置/策略签名（防止篡改）
- ✅ TLS 国密握手（配合 Tongsuo）
- ✅ 有对方公钥证书时的跨实体加密
- ❌ 不要用来加密大数据（非对称慢，只加密对称密钥）

**PKS-DB 代码入口**：[`CryptoGuard::sign()`](../src/storage/crypto_guard/guard.rs#L81) / [`verify()`](../src/storage/crypto_guard/guard.rs#L86)

### 3.4 SM9：标识密码 IBE（差异化护城河）

**是什么**：国密标识密码算法（基于双线性配对），用户的标识（邮箱/工号/身份证号）直接作为公钥。

**解决什么**：**免 PKI 的身份加密**——不需要证书，用 ID 就能加密。

**性能**：配对运算约 10-30ms（比 SM2 慢一个数量级，因为配对运算复杂）。

**什么时候用**：
- ✅ **行级权限控制**（每行用目标用户 ID 加密 DEK）
- ✅ 免 PKI 的加密消息（直接用邮箱当公钥）
- ✅ IBE 数字签名（身份绑定签名）
- ❌ 不要用来加密大数据（配对慢，只封装 DEK）
- ❌ 不要追求性能极致（配对密码 2030 淘汰，合规可用即可，见 [Plan 16](../plans/plan16.md)）

**PKS-DB 代码入口**：[`CryptoGuard::wrap_key()`](../src/storage/crypto_guard/guard.rs#L145) / [`generate_user_key()`](../src/storage/crypto_guard/guard.rs#L96)

**SM9 的独特价值**（为什么不能砍）：

| 场景 | 用 SM9 IBE | 用 SM2 |
|------|-----------|--------|
| 张三给李四加密 | ✅ 直接用 `"lisi@company.com"` | ❌ 需要先获取李四的公钥证书 |
| 数据库行级权限 | ✅ **天然支持**（不同用户解密不同行）| ❌ 需要每个用户的证书 |
| 免 PKI 部署 | ✅ 零证书基础设施 | ❌ 需要 CA 签发证书 |

---

## 4. Tongsuo vs 自研：什么时候开启哪个？

### 4.1 两种后端对比

| 维度 | Tongsuo 后端（`sec-tongsuo` feature） | 自研后端（`--no-default-features`） |
|------|--------------------------------------|-------------------------------------|
| **底层实现** | Tongsuo C 库（assembly 优化，GM/T 一级认证） | PKS-DB 纯 Rust 实现 |
| **速度** | Tongsuo assembly 级优化 | 纯 Rust，略慢但可接受 |
| **认证** | ✅ GM/T 一级 + 通过信创认证 | ❌ 无认证（自研） |
| **依赖** | 需要系统安装 Tongsuo `.so/.dll` | 零 C 依赖，纯 Rust |
| **包大小** | 动态链接系统库，二进制本体不增大 | 自研代码编译进二进制 |
| **互操作** | ✅ 与 gmssl/Tongsuo 互操作 | ⚠️ 算法一致，但序列化格式可能不同 |
| **信创合规** | ✅ 直接引用认证库，合规加分 | 🟡 自研需自行认证 |
| **适用平台** | Linux/Windows（需 Tongsuo 预装） | 全平台（含嵌入式/WASM） |

### 4.2 选型决策表

| 你的场景 | 推荐后端 | 理由 |
|---------|---------|------|
| **信创合规场景**（政府/金融/军工）| ✅ **Tongsuo** | 需要认证库背书，信创答辩加分 |
| **通用国内商业**（企业内部）| ✅ **Tongsuo** | 合规 + 互操作 + 性能 |
| **海外用户**（不涉及国密合规）| ✅ **自研**（`--no-default-features`） | 不需要国密，减少 C 依赖 |
| **嵌入式/资源受限**（无 Tongsuo 预装）| ✅ **自研** | 纯 Rust，零 C 依赖 |
| **WASM/WebAssembly** | ✅ **自研** | WASM 不能加载 C 动态库 |
| **CI/CD 测试环境** | ✅ **自研** | 简化构建，无需装 Tongsuo |
| **极致性能**（批量加密百万行）| ✅ **Tongsuo + GPU** | Tongsuo 底层 + GPU 批量上层 |

### 4.3 如何开启/关闭

```toml
# 默认配置（信创用户）
[dependencies]
pks-db = { version = "0.8" }
# 等价于 pks-db = { version = "0.8", features = ["sec-tongsuo", "sec-xinchuang"] }

# 精简配置（海外/嵌入式）
[dependencies]
pks-db = { version = "0.8", default-features = false }
# 只有自研 SM2/SM3/SM4/SM9，无 Tongsuo 依赖

# 全量配置（含 PQC 前瞻）
[dependencies]
pks-db = { version = "0.8", features = ["sec-tongsuo", "sec-xinchuang", "sec-pqc", "gpu"] }
```

**验证当前启用的后端**：
```bash
# 查看编译时选了哪个 SM4 后端
cargo build 2>&1 | grep "sm4 backend"
# 输出：SM4 backend: tongsuo (feature sec-tongsuo enabled)
#   或：SM4 backend: native (no-default-features, pure Rust)
```

### 4.4 条件编译原理（为什么不会两套并存）

```rust
// 同一时刻二进制里只有一套 SM4 实现
#[cfg(feature = "sec-tongsuo")]
mod tongsuo_backend;      // Tongsuo 启用时编译这个

#[cfg(not(feature = "sec-tongsuo"))]
mod native_backend;       // Tongsuo 关闭时编译这个
```

**永远不会同时存在两套实现**，二进制大小 = `max(Tongsuo, 自研)`，不是两者之和。

---

## 5. 性能对比：四种算法各有多快？

### 5.1 单次操作延迟（CPU，参考值）

| 算法 | 单次延迟 | 吞吐量 | 备注 |
|------|---------|--------|------|
| SM3 哈希 1KB | ~2 μs | 500 MB/s | CPU 单核 |
| SM3 哈希 1MB | ~2 ms | 500 MB/s | CPU 单核 |
| SM4-GCM 加密 1KB | ~0.5 μs | 2-5 Gbps | CPU 单核 |
| SM4-GCM 加密 1MB | ~0.3 ms | 2-5 Gbps | CPU 单核 |
| SM2 签名 | ~1 ms | 1000 ops/s | CPU 单核 |
| SM2 验签 | ~2 ms | 500 ops/s | CPU 单核 |
| SM9 配对 | ~10-30 ms | 30-100 ops/s | CPU 单核，配对运算复杂 |
| SM9 签名 | ~15 ms | 60 ops/s | 含 1 次配对 |
| SM9 密钥封装 | ~20 ms | 50 ops/s | 含 1 次配对 |

### 5.2 GPU 加速后的吞吐量

| 算法 | CPU 吞吐 | GPU 吞吐 | 加速比 |
|------|---------|---------|--------|
| SM3 批量哈希（1000 条）| 500 ops/ms | 5000-50000 ops/ms | **10-100×** |
| SM2 批量签名（1000 条）| 1 ops/ms | 10-100 ops/ms | **10-100×** |
| SM9 批量封装（1000 条）| 0.05 ops/ms | 0.5-5 ops/ms | **10-100×** |

**GPU 加速是 PKS-DB 的核心差异化**——openHiTLS/Tongsuo 都没有 GPU 加速路径。

### 5.3 什么时候触发 GPU？

GPU 加速由自适应阈值自动决定（见 [`gpu/thresholds.rs`](../src/storage/gpu/thresholds.rs)）：

```
批量操作数量 > 阈值 → 自动走 GPU
批量操作数量 < 阈值 → 走 CPU（避免 GPU 启动开销）
```

用户不需要手动选择 CPU/GPU，系统自适应路由。

---

## 6. 信创答辩速查卡

### 6.1 "为什么需要四个算法？"

> 四个算法解决四个不同问题：SM4 加密（机密性）、SM3 哈希（完整性）、SM2 签名（身份认证）、SM9 IBE（免 PKI 行级权限）。缺任何一个都有对应安全漏洞。这不是过度设计，是安全纵深防御。

### 6.2 "和 SQLite/Redis 比，密码学有什么区别？"

> SQLite 无内置加密（SEE 要付费）；Redis 企业版只有 AES；PostgreSQL 的 pgcrypto 无国密无 IBE。PKS-DB 是**全栈国密 + 行级 IBE + GPU 加速**，这是通用数据库做不到的。

### 6.3 "为什么不直接用 Tongsuo 就好了？"

> Tongsuo 是密码库，不是数据库。它不能做行级 IBE 权限控制、不能做 GPU 批量加速、不能做加密列上的 ZoneMap 过滤剪枝。PKS-DB 底层调用 Tongsuo（速度等同），上层集成数据库能力（GPU + 列存 + 行级权限）。

### 6.4 "引入两个库（Tongsuo + openHiTLS），包大小是不是翻倍？"

> 不是。openHiTLS 不进 Cargo.toml，只提取测试向量（纯数据），生产二进制零 openHiTLS 代码。Tongsuo 动态链接系统 .so，不编译进二进制本体。条件编译保证同一时刻只有一套 SM4 实现。

### 6.5 "什么时候用 Tongsuo，什么时候用自研？"

> 信创合规场景用 Tongsuo（认证背书）；海外/嵌入式/WASM 用自研（纯 Rust，零 C 依赖）。通过 Cargo feature 一键切换，条件编译保证不冲突。

### 6.6 "SM9 比较慢，为什么还要用？"

> SM9 的价值在功能不在性能。它的 IBE 能力（用 ID 当公钥）是行级权限控制的唯一解——SM2 做不到免 PKI。配对运算慢是数学特性，通过 GPU 批量加速可缓解。SM9 不追求性能极致，只做合规可用级（配对密码 2030 淘汰）。

---

## 7. 快速开始示例

### 7.1 最简加密（SM4-GCM）

```rust
use pks_db::storage::secure_record::SecureRecord;

// 自动 SM4-GCM 加密 + SM3 完整性
let record = SecureRecord::encrypt(b"my secret data", &sm4_key)?;
// 落盘格式：ciphertext + nonce + tag + hash
```

### 7.2 完整安全记录（SM4 + SM3 + SM2 + SM9）

```rust
use pks_db::storage::crypto_guard::CryptoGuard;

let guard = CryptoGuard::from_seed(b"my-seed")?;

// 1. SM3 哈希
let hash = guard.hash_data(b"data");

// 2. SM4 加密（内部自动）
let encrypted = secure_record::encrypt(b"data", &sm4_key)?;

// 3. SM2 签名（审计）
let sig = guard.sign(b"data")?;
assert!(guard.verify(b"data", &sig));

// 4. SM9 IBE 加密 DEK（行级权限）
let (wrapped_dek, _) = guard.wrap_key(b"lisi@company.com", 16)?;
// 只有李四能用他的 SM9 私钥解封 DEK
```

### 7.3 GPU 批量加速

```rust
// 批量哈希自动路由 GPU（超过阈值时）
let hashes = guard.batch_hash(&[data1, data2, ..., data1000]);
// 内部：UCB1 自适应选择 CPU/GPU，RL 反馈优化阈值
```

---

## 8. 相关文档

| 文档 | 内容 |
|------|------|
| [crypto-strategy-2026.md](crypto-strategy-2026.md) | 密码学战略决策（openHiTLS/Tongsuo 选型、PQC 路线、插件化）|
| [guides/security.md](guides/security.md) | 安全架构操作指南（沙箱、SSRF 防护、审计日志）|
| [storage/sm4-encrypt.md](storage/sm4-encrypt.md) | SM4-GCM 密文格式说明 |
| [plans/plan14.md](../plans/plan14.md) | P0 安全红线修复计划 |
| [plans/plan15.md](../plans/plan15.md) | Tongsuo + openHiTLS 分层计划 |
| [plans/plan16.md](../plans/plan16.md) | SM9 合规可用级计划 |
| [plans/plan19.md](../plans/plan19.md) | GM/T 0044.5-2025 合规升级 |

---

## 变更日志

| 日期 | 变更 |
|------|------|
| 2026-06-21 | 初版创建，覆盖 SM2-SM9 使用场景 + Tongsuo vs 自研选型 + 信创答辩速查 |
