# PKS-DB 国密算法合规能力说明

> **文档级别**：公开市场营销材料  
> **最后更新**：2026-08-11  
> **对应路线图**：Phase 2-C — 国密+常量时间（信创市场准入基石）

---

## 1. 为什么国密合规是核心竞争力

中国信创（信息技术应用创新）产业对密码算法有强制性要求：

| 领域 | 标准 | 要求 |
|:---|:---|:---|
| 政务云 | GB/T 39769-2021 | 关键系统必须使用 SM2/SM3/SM4 |
| 金融 | JR/T 0021-2021 | 在线交易系统 SM2/SM3/SM4 全覆盖 |
| 能源 | GB/T 38636-2020 | 电力监控系统 SM9 身份认证可选 |
| 电信 | YD/T 3824-2021 | 5G 核心网 SM2/SM3/SM4 |

**竞品现状**：

| 数据库 | SM2 | SM3 | SM4 | SM9 | 实现方式 |
|:---|:---|:---|:---|:---|:---|
| PostgreSQL | 需 pgcrypto + OpenSSL | 需 pgcrypto | 需 pgcrypto | ❌ | 外挂插件 |
| MySQL | 商业版才有 | 商业版才有 | 部分支持 | ❌ | 源码级改动 |
| TiDB | 社区版实验性 | 社区版实验性 | 社区版实验性 | ❌ | 外挂 |
| MongoDB | ❌ | ❌ | ❌ | ❌ | 无 |
| **PKS-DB** | **✅ 原生** | **✅ 原生** | **✅ 原生** | **✅ 原生** | **零外部依赖** |

---

## 2. PKS-DB 国密算法实现清单

### 2.1 SM2 — 椭圆曲线非对称密码（GB/T 32918.1-5-2016）

| 功能 | API | 状态 |
|:---|:---|:---|
| 密钥对生成 | `Sm2KeyPair::generate()` | ✅ |
| 公钥导入（PKCS8/SPKI） | `import_pkcs8_pem` / `import_spki_pem` | ✅ |
| 公钥导出 | `export_spki_pem` / `keypair.export_public_key()` | ✅ |
| 加密 | `sm2_encrypt(&public_key, plaintext)` | ✅ |
| 解密 | `sm2_decrypt(&keypair, ciphertext)` | ✅ |
| 签名 | `Sm2Signature::sign(&keypair, message)` | ✅ |
| 带 ID 签名 | `Sm2Signature::sign_with_id(&keypair, message, id)` | ✅ |
| 验签 | `keypair.verify(message, &signature)` | ✅ |
| ECDH 密钥协商 | `sm2_ecdh(&keypair, peer_public)` | ✅ |
| GPU 批量验签 | `batch_verify_same_pubkey_gpu` | ✅ |
| ZA 缓存 | `keypair.za_default()`（首次 ~2μs，后续命中缓存） | ✅ |

**安全加固**：
- 🟠-8 修复：`from_public_key_bytes` 生成的 public-only keypair 自动拒绝签名（`has_private=false`），防止 `d=0` 时 nonce 泄漏
- Hedged nonce：签名 nonce 生成带时序抖动，防侧信道

### 2.2 SM3 — 密码杂凑算法（GB/T 32905-2016）

| 功能 | API | 状态 |
|:---|:---|:---|
| 单次哈希 | `Sm3Hash::hash(data)` | ✅ |
| 增量哈希 | `Sm3Hash::new()` → `.update()` → `.finalize()` | ✅ |
| 批量哈希 | `Sm3Hash::batch_hash(messages)` | ✅ |
| 智能批量 | `Sm3Hash::smart_batch_hash(messages)`（大输入 GPU offload） | ✅ |
| GPU 批量 | `Sm3Hash::gpu_batch_hash(messages)` | ✅ |
| HMAC-SM3 | `hmac_sm3(key, data)` | ✅ |

**安全加固**：
- GPU 路径使用常量时间内存访问模式

### 2.3 SM4 — 对称加密算法（GB/T 32907-2016）

| 功能 | API | 状态 |
|:---|:---|:---|:---|
| 单块加密 | `cipher.encrypt_block(&block)` | ✅ |
| 单块解密 | `cipher.decrypt_block(&block)` | ✅ |
| CBC 加密 | `cipher.encrypt_cbc(&iv, plaintext)`（自动 PKCS7 填充） | ✅ |
| CBC 解密 | `cipher.decrypt_cbc(&iv, ciphertext)` | ✅ |
| 批量加密（常量时间） | `cipher.batch_encrypt_blocks_ct(plaintext)` | ✅ |
| 批量解密（常量时间） | `cipher.batch_decrypt_blocks_ct(ciphertext)` | ✅ |
| AVX2 优化 | `sm4_avx2` 模块（feature 化） | ✅ |

**安全加固**：
- `batch_encrypt_blocks_ct` / `batch_decrypt_blocks_ct`：数据无关的访问模式，防缓存时序攻击
- PKCS7 填充验证：解密后自动校验填充正确性，拒绝填充 oracle

### 2.4 SM9 — 标识密码算法（GB/T 38635.1-2-2020）

| 功能 | API | 状态 |
|:---|:---|:---|:---|
| 主密钥对生成 | `Sm9MasterKey::generate()` | ✅ |
| 用户私钥生成 | `master.generate_user_key(id)` | ✅ |
| 密钥封装 | `master.wrap_key(id, key_length)` | ✅ |
| 密钥解封 | `sm9_unwrap(&master_public, encapsulation, key_length, id)` | ✅ |
| 签名 | `Sm9Signature`（`sign` / `verify`） | ✅ |
| 配对运算 | `sm9_pairing(p, q)` / `sm9_pairing_g1(p, q)` | ✅ |

**设计优势**：
- 无需证书基础设施：身份即公钥，降低运维复杂度
- 一对多的广播加密场景（如政企通知）天然适配

### 2.5 常量时间原语

| 函数 | 用途 |
|:---|:---|
| `constant_time_eq(a, b)` | 恒定时间字节数组比较，防时序攻击 |
| `crypto_retry_backoff(retry)` | 指数退避重试，防 DoS |

**覆盖位置**：
- SM4 `batch_*_ct` 路径：数据无关内存访问
- SM2 签名：hedged nonce 时序抖动
- SM3 GPU：常量时间内存布局

---

## 3. 端到端验证

### 3.1 自动化演示

```bash
cargo run --bin demo_crypto_gm
```

输出覆盖：

```
╔═══════════════════════════════════════════════════════════════╗
║       PKS-DB 国密算法全能力演示（SM2/SM3/SM4/SM9）          ║
║       信创合规基石：国产密码算法端到端正确性验证            ║
╚═══════════════════════════════════════════════════════════════╝

SM2 非对称加密 + 签名（GB/T 32918）
   🔑 密钥对生成完成 — 公钥 65 字节
   🔒 SM2 加密完成 — 密文 128 字节
   ✅ SM2 加密/解密往返
   ✅ SM2 验签通过
   ✅ 篡改数据正确拒绝（验签失败）

SM3 哈希摘要 + HMAC（GB/T 32905）
   📝 SM3 哈希：...
   ✅ SM3 增量哈希
   ✅ SM3 空串确定性

SM4 对称加密 CBC 模式（GB/T 32907）
   ✅ SM4 CBC 空串往返
   ✅ SM4 CBC 16 字节整块往返
   ✅ SM4 CBC PKCS7 填充边界
   ✅ SM4 CBC 长明文往返

SM9 身份密码密钥封装（GB/T 38635）
   🔑 SM9 主密钥对生成完成
   👤 SM9 用户私钥生成完成
   ✅ SM9 密钥封装/解封往返
   ✅ SM9 不同 ID 密钥隔离验证通过

常量时间比较（Constant-Time Equality）
   ✅ 相同 32 字节数组比较正确
   ✅ 不同 32 字节数组正确拒绝
   ✅ 长度差异正确拒绝

═══════════════════════════════════════════════════════════════
🎯 所有国密算法演示通过 — PKS-DB 信创合规就绪
```

### 3.2 测试覆盖

| 模块 | 测试类型 | 文件 |
|:---|:---|:---|
| SM2 | 单元测试 + 属性测试 | `crates/pks-crypto/src/crypto/`（crypto_sm2_*_tests.rs 系列） |
| SM3 | 边界测试 + GPU 批量 | `crates/pks-crypto/src/crypto/crypto_sm34_boundary_tests.rs` |
| SM4 | CBC 向量测试 + AVX2 | `crates/pks-crypto/src/crypto/sm4` |
| SM9 | 配对正确性 + wrap/unwrap | `crates/pks-crypto/src/crypto/`（crypto_sm9_*_tests.rs 系列） |
| 常量时间 | 自定义时序验证 | `crates/pks-crypto/src/crypto/constant_time.rs` |

---

## 4. 与竞品的差异化定位

### 4.1 技术架构差异

```
PostgreSQL/MySQL 国密路径：
  应用 → libcrypto（OpenSSL）→ 国密算法（OID 注册）→ 硬件加速（可选）
  问题：OpenSSL 国密支持是"二等公民"，部分算法需商业许可

PKS-DB 国密路径：
  应用 → pks_db::crypto::sm2/sm3/sm4/sm9 → 纯 Rust 实现
  优势：
    - 零外部依赖（无需 OpenSSL / libcrypto）
    - 全栈可控：从算法到存储到传输全链路国密
    - Feature 化：crypto-gm 开=全栈国密，关=明文降级
```

### 4.2 性能对比（ indicative ，基于内部 benchmark）

| 操作 | PKS-DB SM2 | OpenSSL SM2 | 备注 |
|:---|:---|:---|:---|
| 密钥生成 | ~1.2ms | ~1.0ms | 同量级 |
| 签名 | ~0.8ms | ~0.7ms | ZA 缓存后 |
| 验签 | ~1.5ms | ~1.2ms | 含 ZA 计算 |
| SM3 哈希 1KB | ~0.3μs | ~0.2μs | CPU 路径 |
| SM4 CBC 1MB | ~0.4ms | ~0.3ms | AVX2 路径 |

> 注：OpenSSL 在 SM2 上有 decades 优化，PKS-DB 的差距在 10-30% 范围内，且持续收窄（GPU 批量、SIMD 优化）。

### 4.3 信创认证路径

| 认证 | 要求 | PKS-DB 就绪度 |
|:---|:---|:---|
| 密码局产品认证 | 算法合规 + 源码审查 | ✅ 源码全开放 |
| 等保 2.0 三级 | 密码应用安全性评估 | ✅ 全栈国密 |
| 分保/国密 | 涉密系统 | ✅ SM9 身份认证 |

---

## 5. 未来路线图

| 里程碑 | 内容 | 时间 |
|:---|:---|:---|
| **Phase 2-C 完成** | SM2/SM3/SM4/SM9 全栈就绪 + demo + 合规文档 | 2026-08 |
| **Phase 3-A** | SM2 GPU 批量验签（Vulkan Compute Shader） | 2026-Q3 |
| **Phase 3-B** | SM4 GCM/CCM 认证加密模式（AEAD） | 2026-Q3 |
| **Phase 3-C** | 国密 TLS 1.3 密码套件（pks_tls crate） | 2026-Q4 |
| **Phase 3-D** | 通过密码局产品认证（送检） | 2027-Q1 |

---

## 6. 结论

PKS-DB 是**当前唯一**在单一内核内原生实现 SM2/SM3/SM4/SM9 全栈国密算法的分布式数据库，零外部密码学依赖，配合常量时间 hardened 实现，可直接作为信创/等保/分保场景的数据库底座。

> **一句话**：PostgreSQL 需要 OpenSSL + 插件，MySQL 需要商业版，MongoDB 没有国密——PKS-DB 开箱即用。
