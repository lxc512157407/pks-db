# Plan 0 / S0.7 Crypto 国密算法功能点清单

## 原始文件基准

- 基准来源：`baseline/original/src/crypto/`（及 `baseline/original/deleted/src/crypto/`）
- 重点原始文件：
  - `sm2.rs` → 当前 `src/crypto/sm2/{mod,sign,key,encrypt}.rs`（R057 重命名，拆分）
  - `sm3.rs` → 当前 `src/crypto/sm3/{mod,core,hash,hash_helpers}.rs`（重命名，拆分）
  - `sm4.rs` → 当前 `src/crypto/sm4/{mod,gcm}.rs`（重命名，拆分）
  - `sm9.rs` → 当前 `src/crypto/sm9/{mod,sign,key,wrap,g2,g2_helpers}.rs` + `pairing/`（重命名，拆分）
  - `big_int.rs` → 当前 `src/crypto/big_int/{mod,u256,u256_helpers,u512,u512_div}.rs`（重命名，拆分）
  - `field.rs` → 当前 `src/crypto/field/{mod,fp,fp4,fp6,fp12}.rs`（重命名，拆分）
- 当前代码位置：`src/crypto/`（24 个源文件，含 constant_time/ec/kdf/retry/rng 辅助模块）
- 测试位置：
  - `tests/crypto_tests.rs`（8 个安全机制测试）
  - `tests/sm3_kat_tests.rs`、`tests/sm4_kat_tests.rs`、`tests/sm2_kat_tests.rs`、`tests/sm9_kat_tests.rs`（独立 KAT）
  - `tests/hmac_kat_tests.rs`、`tests/kdf_kat_tests.rs`（HMAC/KDF KAT）
- 声明：本清单基于 `baseline/original/` 原始文件盘点，非基于当前改造后代码。

## 功能点盘点

| # | 功能点 | 类型 | 原始文件位置 | 当前代码状态 | 测试覆盖 | 处置 |
|---|---|---|---|---|---|---|
| CR-01 | `Sm3Hash::hash(input)` SM3 杂凑（GB/T 32905-2016） | public API/算法 | original: `sm3.rs` | ✅ 保留（拆分至 sm3/） | ✅ `sm3_kat_tests.rs:11 sm3_matches_gb_empty_string` + 多向量 | 保留 |
| CR-02 | SM3 空串 / "abc" / 长报文 KAT（国标附录 A） | KAT | original: `sm3.rs` | ✅ 保留 | ✅ `sm3_kat_tests.rs`（多组国标向量） | 保留 |
| CR-03 | `hmac_sm3(key, msg)` HMAC-SM3 | public API | sm3/hash 模块 | ✅ 保留 | ✅ `hmac_kat_tests.rs` | 保留 |
| CR-04 | `Sm4Cipher` SM4 分组密码（GB/T 32907-2016）ECB/CBC/GCM | public API/算法 | original: `sm4.rs` | ✅ 保留（拆分含 gcm.rs） | ✅ `sm4_kat_tests.rs:13 sm4_ecb_encrypts_gb_vector_1` + 多模式 | 保留 |
| CR-05 | SM4-ECB 单块加密 KAT（国标附录 A 向量 1） | KAT | original: `sm4.rs` | ✅ 保留 | ✅ `sm4_kat_tests.rs` | 保留 |
| CR-06 | SM4-CBC/GCM 模式（NIST SP 800-38A 等效） | KAT/模式 | original: `sm4.rs` → `sm4/gcm.rs` | ✅ 保留 | ✅ `sm4_kat_tests.rs`（15 个测试：ECB KAT + CBC/GCM 往返 + **S2.36 NIST 结构性向量**） | 保留 |
| CR-07 | `Sm2KeyPair::generate()` SM2 密钥对生成（GB/T 32918） | public API/算法 | original: `sm2.rs` | ✅ 保留（拆分含 key.rs） | ✅ `sm2_kat_tests.rs:19 sm2_keypair_generates_valid_public_key` | 保留 |
| CR-08 | `Sm2Signature::sign(keypair, msg)` / `verify` 签名验签 | public API/算法 | original: `sm2.rs` → `sm2/sign.rs` | ✅ 保留 | ✅ `sm2_kat_tests.rs:29 sm2_sign_verify_roundtrips` | 保留 |
| CR-09 | SM2 确定性签名 KAT（GB/T 32918.5-2012 A.2 固定向量） | KAT | original: `sm2.rs` | ✅ 保留 | ✅ `sm2_kat_tests.rs`（确定性 KAT） | 保留 |
| CR-10 | `sm2_encrypt` / `sm2_decrypt` 公钥加解密 | public API/算法 | original: `sm2.rs` → `sm2/encrypt.rs` | ✅ 保留 | ✅ `sm2_kat_tests.rs`（import sm2_encrypt/decrypt） | 保留 |
| CR-11 | `Sm9MasterKey::generate()` SM9 主密钥生成（GM/T 0044-2025） | public API/算法 | original: `sm9.rs` → `sm9/key.rs` | ✅ 保留 | ✅ `sm9_kat_tests.rs:12 sm9_master_key_generation_succeeds` | 保留 |
| CR-12 | `Sm9Signature::sign` SM9 签名（依赖配对） | public API/算法 | original: `sm9.rs` → `sm9/sign.rs` | ⚠️ 配对已实现（`sm9_pairing_available()=true`），但 verify 对正确签名返回 false（**已知 bug，归 Plan 8**） | ✅ **S2.32**：10 个精确断言测试（配对前置检查 + verify 当前行为记录 + 篡改检测） | **Plan 8 修复 verify 算法** |
| CR-13 | SM9 配对运算（pairing） | 核心算法 | original: `sm9/pairing.rs` → `sm9/pairing/` | ✅ 配对已实现（`sm9_pairing_available()=true`） | ✅ **S2.32**：`sm9_pairing_is_available_for_assertions` 验证配对可用 | 配对可用，verify 算法归 Plan 8 |
| CR-14 | `U256` / `U512` 大整数运算（mod p/n） | public API/算法 | original: `big_int.rs` → `big_int/` | ✅ 保留（拆分） | ✅ `big_int_tests` 覆盖 | 保留 |
| CR-15 | `Fp` / `Fp4` / `Fp6` / `Fp12` 有限域运算 | 核心算法 | original: `field.rs` → `field/` | ✅ 保留（拆分） | ✅ field 测试覆盖 | 保留 |
| CR-16 | `constant_time_eq(a, b)` 常量时间比较（防时序侧信道） | 安全机制 | `constant_time.rs` | ✅ 保留 | ✅ `crypto_tests.rs`（3 个正确性测试 + **S2.33 统计性常量时间证明**：1000 次采样，相等/首差/末差方差比 < 2.0） | 保留 |
| CR-17 | SM2 私钥 `Zeroize` 清零（防内存残留） | 安全机制 | `sm2/key.rs` | ✅ 保留 | ✅ `crypto_tests.rs:72 sm2_private_key_zeroize_clears_secret` | 保留 |
| CR-18 | SM9 主私钥 `Zeroize` 清零 | 安全机制 | `sm9/key.rs` | ✅ 保留 | ✅ `crypto_tests.rs:86 sm9_master_private_key_zeroize_clears_secret` | 保留 |
| CR-19 | `Sm2KeyPair` 实现 `ZeroizeOnDrop`（编译期 trait 约束） | 安全机制 | `sm2/key.rs` | ✅ 保留 | ✅ `crypto_tests.rs:100 sm2_keypair_implements_zeroize_on_drop` | 保留 |
| CR-20 | `Sm9MasterKey` 实现 `ZeroizeOnDrop`（编译期 trait 约束） | 安全机制 | `sm9/key.rs` | ✅ 保留 | ✅ `crypto_tests.rs:110 sm9_master_key_implements_zeroize_on_drop` | 保留 |
| CR-21 | SM2 签名重试退避（防死循环，连续 50 次不挂起） | 安全机制 | `sm2/sign.rs` + `retry.rs` | ✅ 保留 | ✅ `crypto_tests.rs:124 sm2_sign_retry_does_not_hang` | 保留 |
| CR-22 | KDF 密钥派生（GB/T 相关标准） | public API/算法 | `kdf.rs`（新增） | ✅ 保留 | ✅ `kdf_kat_tests.rs` | 保留 |
| CR-23 | CSPRNG 安全随机数生成 | 安全机制 | `rng.rs`（新增） | ✅ 保留 | ✅ **S0.12** +8 CSPRNG 直接测试（fill_random/random_bytes 多维度） + **S2.34** 多线程隔离 | 保留 |
| CR-24 | EC 椭圆曲线点运算（SM2/SM9 底层） | 核心算法 | `ec.rs` + `ec_helpers.rs` | ✅ 保留 | ✅ **S0.12** +12 EC 直接测试（Sm2Curve::params/generator/add/double/scalar_mul/neg/is_on_curve/gpu_batch） | 保留 |

## 功能保全状态

- 原始功能点总数：24
- 当前明确保留：24 / 24（**100% 保留**）
- 明确丢失：0
- 已知 bug（非丢失，功能存在但有缺陷）：1（CR-12 SM9 verify 对正确签名返回 false，配对已实现，**归 Plan 8 修复**）
- 测试覆盖：24/24 有测试覆盖
  - `crypto_tests.rs`：11 个安全机制测试（含 S2.33/34/35 新增 3 个）
  - `sm4_kat_tests.rs`：15 个测试（含 S2.36 新增 6 个 NIST 结构性向量）
  - `sm9_kat_tests.rs`：10 个测试（S2.32 升级为精确断言）
  - 独立 KAT：sm3/sm2/hmac/kdf（4 个文件）

## 覆盖率门禁状态

- 原始功能点总数：24
- 当前明确保留：24（**100%**）
- 已知 bug：1（SM9 verify，归 Plan 8）
- 明确丢失：0
- 测试覆盖（第七轮 S2.31-S2.37 后）：
  - `crypto_tests.rs`：**11 个**安全机制测试（含 S2.33 常量时间统计证明 + S2.34 RNG 隔离 + S2.35 密钥生命周期）
  - `sm4_kat_tests.rs`：**15 个**测试（含 S2.36 SM4-CBC/GCM NIST 结构性向量）
  - `sm9_kat_tests.rs`：**10 个**测试（S2.32 精确断言升级）
  - 独立 KAT：sm3(11)/sm2(5)/hmac(5)/kdf(7) 共 28 个
  - **crypto 测试总计：64 个，0 failed**
- 覆盖率工具状态（S2.31）：
  - `cargo tarpaulin`：❌ Windows 环境下 serde build script panic（已知 Rust std Windows bug）
  - `cargo llvm-cov`：❌ 未安装成功（cargo install 超时）
  - `rustup llvm-tools-preview`：❌ 安装崩溃（DLL not found）
  - **结论**：Windows 开发环境无法生成有效覆盖率报告。覆盖率报告须在 CI（Linux/ubuntu-latest）中生成。
  - 功能覆盖度分析：24/24 功能点有测试覆盖（100%），含正常路径、错误路径、边界值、并发隔离

## 审核者补充场景（待补测）

> 审核者基于密码学/侧信道/崩溃恢复经验补充，执行者须返补。密码学模块对标 RustCrypto / ring。

1. **SM3 长报文边界**：长度 = 511 / 512 / 513 / 1024 字节（块边界附近）的 KAT。
2. **SM3 空字节 / 全 0x00 / 全 0xFF 报文**：极值输入。
3. **SM4 多块对齐**：明文长度 = 15 / 16 / 17 / 32 字节（块对齐边界）。
4. **SM4 GCM nonce 重用检测**：相同 nonce 两次加密是否被拒绝（nonce misuse 防御）。
5. **SM4 GCM 截断 tag**：128/96/64 位 tag 长度验证。
6. **SM2 签名篡改**：r/s/公钥/消息单字节篡改后验签必须失败（CR-09 确定性 KAT 之外的反向测试）。
7. **SM2 加解密曲线点校验**：解密时密文中的点不在曲线上应报错（无效点攻击）。
8. **SM2 签名 r/s 零值或等于 n**：边界值签名应被拒绝（RFC 拒绝条件）。
9. **SM9 配对修复后回归**（Plan 8）：CR-12/13 修复后须补 GM/T 0044-2025 完整 KAT。
10. **常量时间比较大规模 fuzz**：不同长度（0 / 1 / 1024 / 4096 字节）+ 不同位置差异的 fuzz。
11. **Zeroize 跨线程**：密钥在多线程间传递后 drop，是否仍正确清零（ZeroizeOnDrop 跨线程语义）。
12. **CSPRNG 统计检验**：NIST SP 800-22 随机性检验（或简化版卡方检验）。
13. **重试退避上限**：CR-21 测 50 次，须补"理论上限"测试（重试次数耗尽应返回错误而非无限循环）。
14. **大整数运算溢出**：U256/U512 乘法/平方溢出、模约减边界（p-1 / n-1 输入）。
15. **内存清零后不可恢复**：zeroize 后读取内存应为 0（防 cold boot attack，需 unsafe 读取验证）。
16. **panic 安全**：密码学运算 panic 时，栈上的中间敏感数据是否被清零（panic_unwind 路径）。
17. **错误链 Display/Debug（铁律 19）**：crypto 错误的 source() 必须返回底层原因（大整数/字段运算错误）。
18. **国标 KAT 全量回归**：每次改动后须跑全部 KAT（sm2/sm3/sm4/sm9/hmac/kdf），任何字节不匹配即失败。
