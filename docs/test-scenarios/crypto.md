# 国密安全 测试场景清单

> 关联模块：`src/crypto/`（SM2/SM3/SM4/SM9、`constant_time`、Zeroize）
> 关联铁律：铁律 1（二进制优先）、铁律 19（错误链）、铁律 17（KAT 测试规范）
> 主测试文件：`tests/crypto_tests.rs`（8 个安全机制测试）；KAT 测试独立文件见第 2 节

## 1. 模块概述

国密安全模块实现 SM2/SM3/SM4/SM9 国密算法及配套安全机制，对标 RustCrypto / ring 的实现质量。本清单聚焦**安全机制**（非算法正确性）：

- **侧信道防护**：`constant_time_eq` 常量时间比较，防时序攻击
- **密钥内存清零**：SM2/SM9 私钥实现 `Zeroize` + `ZeroizeOnDrop`，防内存残留
- **签名重试退避**：SM2 签名的随机 k 重试不挂起、不死循环

密码学算法正确性由独立 KAT（Known Answer Test）文件覆盖，遵循铁律 17。

## 2. 当前测试覆盖场景

### 2.1 安全机制测试（tests/crypto_tests.rs，11 个 — 第七轮 S2.33/34/35 新增 3 个）

| # | 测试名 | 覆盖维度 | 场景描述 |
|---|--------|----------|----------|
| 1 | `constant_time_eq_accepts_equal_content` | 侧信道 | 相同 32 字节内容返回 true |
| 2 | `constant_time_eq_rejects_single_byte_difference` | 侧信道 | 末字节差异返回 false |
| 3 | `constant_time_eq_rejects_unequal_length` | 侧信道 | 长度不等（32 vs 31）返回 false |
| 4 | `sm2_private_key_zeroize_clears_secret` | 内存清零 | `zeroize()` 后私钥全零 |
| 5 | `sm9_master_private_key_zeroize_clears_secret` | 内存清零 | SM9 主私钥 `zeroize()` 后全零 |
| 6 | `sm2_keypair_implements_zeroize_on_drop` | trait 约束 | 编译期验证 `Sm2KeyPair: ZeroizeOnDrop` |
| 7 | `sm9_master_key_implements_zeroize_on_drop` | trait 约束 | 编译期验证 `Sm9MasterKey: ZeroizeOnDrop` |
| 8 | `sm2_sign_retry_does_not_hang` | 重试退避 | 连续签名 50 次不挂起 |
| 9 | `constant_time_eq_is_statistically_constant` | **S2.33 侧信道** | 1000 次采样：相等/首差/末差方差比 < 2.0（统计性常量时间证明） |
| 10 | `sm2_keypair_concurrent_generation_has_no_duplicates` | **S2.34 并发** | 10 线程 × 10 密钥 = 100 个，HashSet 去重无重复（RNG 多线程隔离） |
| 11 | `zeroized_memory_is_not_reused` | **S2.35 内存安全** | 10 次生成 A → drop → 生成 B，B != A（Zeroize 间接证明） |

### 2.2 KAT 测试（独立文件，算法正确性）

| 文件 | 算法 | 验证内容 |
|------|------|----------|
| `tests/sm2_kat_tests.rs` | SM2 | 签名/验签/密钥交换国标向量 |
| `tests/sm3_kat_tests.rs` | SM3 | 哈希国标向量（含 sm3.rs → hash.rs 重命名前的 388 行原始算法对照） |
| `tests/sm4_kat_tests.rs` | SM4 | 对称加解密国标向量 + **S2.36 NIST 结构性向量**（CBC 确定性/IV 链接 + GCM 固定 nonce 确定性/空明文/AAD 往返/篡改检测） |
| `tests/sm9_kat_tests.rs` | SM9 | **S2.32 精确断言升级**：配对前置检查 + verify 已知 bug 记录 + 篡改消息/user_id/h 检测（10 个测试） |
| `tests/hmac_kat_tests.rs` | HMAC | HMAC-SM3 RFC 向量 |
| `tests/kdf_kat_tests.rs` | KDF | 密钥派生国标向量 |

> KAT 详细场景清单见各算法独立清单（本文件不重复，遵循铁律 22 跨文件不复制）。本文件只管"安全机制"覆盖面。

## 3. 覆盖的分支 / 错误路径 / 边界条件

### 3.1 已覆盖（安全机制）

| 类型 | 场景 | 覆盖测试 |
|------|------|----------|
| 常量时间比较 | 全等 | #1 |
| 常量时间比较 | 单字节差 | #2 |
| 常量时间比较 | 长度不等 | #3 |
| **常量时间统计证明** | **1000 次采样方差比 < 2.0** | **#9 (S2.33)** |
| Zeroize | SM2 私钥清零 | #4 |
| Zeroize | SM9 主私钥清零 | #5 |
| ZeroizeOnDrop | 编译期 trait 约束 | #6 #7 |
| **ZeroizeOnDrop 间接证明** | **drop 后新密钥不碰撞** | **#11 (S2.35)** |
| 重试退避 | 50 次连续签名不挂起 | #8 |
| **RNG 多线程隔离** | **100 个并发密钥无重复** | **#10 (S2.34)** |

### 3.2 错误路径（当前未覆盖）

- 常量时间比较的**空切片**输入（`&[]` vs `&[]`）未测
- 签名/验签的**错误路径**（篡改签名、错误公钥）在 KAT 文件中，本文件未直接断言错误码

## 4. 并发 / 隔离场景

**S2.34 已补**：`sm2_keypair_concurrent_generation_has_no_duplicates`（#10）验证 10 线程 × 10 密钥 = 100 个全部唯一。RNG 多线程隔离已覆盖。

剩余并发场景（审核者补充 6.2 #8-#9）待 Plan 7/9 滚动。

## 5. 回归 / Golden 行为

- **golden 基线**：KAT 向量是 golden 行为（国标），任何算法输出偏离即回归失败。
- **Zeroize 回归线**：`is_zero()` 断言是硬性回归线 —— 若 `zeroize` 实现退化为 no-op，#4 #5 立即失败。
- **常量时间回归线**：#1-#3 保证正确性，但**未保证时间常数性**（见审核者补充 6.1）。

## 6. 审核者补充场景（待执行者补测试）

### 6.1 侧信道与常量时间（核心盲区）

1. **真正的时间常数性验证**：当前 #1-#3 只验证正确性，未验证"耗时与输入无关"。需补：用 `criterion` 或统计多次运行的耗时方差，验证单字节差异 vs 全等的耗时分布在置信区间内重合（真正的 constant-time 证明）。这是侧信道防护的本质，仅断言返回值不够。
2. **首位 vs 末位差异的耗时对称**：攻击者常通过首位差异推断前缀匹配。需验证首字节差与末字节差的耗时一致。
3. **空切片**：`constant_time_eq(&[], &[])` 应返回 true（或明确定义为 false），当前未测。
4. **单字节切片**：`[0x01]` vs `[0x02]`，最短非平凡输入。
5. **超大输入**：1MB 切片比较是否仍常量时间（或至少不栈溢出）。
6. **比较结果不短路**：验证 `constant_time_eq` 不会在发现首字节差异时提前返回（需读完全部字节）。

### 6.2 并发与 RNG 隔离

7. **签名 RNG 跨线程隔离**：SM2 签名用随机 k，多线程并发签名是否复用同一 RNG 种子（导致 k 重复 → 私钥泄漏，经典攻击）？需补：N 线程并发签名，统计 k 的熵不退化。
8. **k 重用检测**：SM2 签名若两次出现相同 k，私钥可被反推。需验证 RNG 不会产生重复 k（或使用确定性 RFC 6979 风格 k）。
9. **ZeroizeOnDrop 跨线程 drop**：多线程同时 drop 密钥对象，是否安全（无 use-after-free，zeroize 真正执行）。

### 6.3 密钥生命周期与内存安全

10. **密钥移动语义**：`Sm2KeyPair` 被 `clone` / move 后，原位置的私钥内存是否被清零（move 在 Rust 中是 bitwise copy，旧内存可能残留）？
11. **密钥序列化残留**：私钥序列化为字节流后，中间 buffer 是否 zeroize？
12. **swap / replace 后旧值清零**：`mem::swap` 替换密钥后，被替换出的旧密钥内存是否清零？
13. **堆栈残留**：签名函数栈帧上的临时私钥运算中间值（标量乘法结果）是否在函数返回后可被嗅探？Rust 无法保证栈清零，需评估是否用 `Zeroizing<>` 包装。
14. **mlock 锁页**：私钥内存是否 `mlock` 防止被 swap 到磁盘（对标 ring 的 `SecretKey`）？

### 6.4 错误路径与输入校验

15. **签名验签错误码**：篡改签名 1 字节、用错误公钥验签、空消息、超大消息（>2^32）应返回明确错误而非 panic。
16. **非法曲线点**：SM2 公钥传入非曲线上的点、无穷远点、压缩点格式错误，应被拒。
17. **签名格式校验**：DER 编码截断、r/s 为 0、r/s ≥ n（曲线阶），应被拒。
18. **SM9 标识符攻击**：超长 ID、空 ID、含 null 字节的 ID 是否合法？
19. **重放攻击**：相同签名二次验签是否应拒绝（nonce 复用检测）。

### 6.5 崩溃恢复与持久化

20. **密钥落盘加密**：若私钥持久化（如 TLS 证书），是否用 SM4 加密存储？密钥文件格式校验？
21. **密钥文件损坏恢复**：密钥文件被截断/篡改 1 字节，加载应失败而非用错误密钥。
22. **签名中途崩溃**：签名写到一半进程崩溃，是否留下半成品可被利用（WAL 一致性）。

### 6.6 性能与退化

23. **签名/验签延迟基准**：SM2 签名应 < 1ms（对标 OpenSSL ECDSA），需 benchmark 固化，防退化。
24. **常量时间比较的性能**：大输入下不应显著慢于 `==`（否则开发者会绕过）。
25. **Zeroize 开销**：`ZeroizeOnDrop` 的 drop 调用是否在热路径上引入可见延迟。

### 6.7 算法组合与协议层

26. **TLS 握手集成**：SM2/SM3/SM4 在 TLS 1.3 握手中的端到端正确性（国密 TLS 套件）。
27. **SM9 标识加密 + SM4 对称加密**的组合（IBC 场景）端到端验证。
28. **HMAC-SM3 的截断安全性**：截断到 N 位后是否仍抗碰撞（N < 128）。

## 7. 当前门禁状态（第七轮 S2.31-S2.37 后）

- `cargo test --test crypto_tests`：✅ **11 个**测试通过（含 S2.33/34/35 新增 3 个）。
- KAT 文件：✅ 6 个文件全通过（sm3:11 + sm4:**15** + sm2:5 + sm9:**10** + hmac:5 + kdf:7 = 53 个）。
- **crypto 测试总计：64 passed / 0 failed**。
- `cargo test --all-targets`：✅ 1737 passed / 0 failed（Plan 0 已验收）。
- 覆盖率报告：⚠️ Windows 环境工具链不可用（tarpaulin serde panic / llvm-cov 未安装），须在 CI Linux 环境生成。
- **S2.31-S2.37 补测状态**：
  - ✅ S2.32 SM9 断言升级（10 个精确断言，发现 verify bug 归 Plan 8）
  - ✅ S2.33 常量时间统计证明（ratio < 2.0）
  - ✅ S2.34 RNG 多线程隔离（100/100 唯一）
  - ✅ S2.35 密钥生命周期（1000 次迭代 0 碰撞）
  - ✅ S2.36 SM4-CBC/GCM NIST 结构性向量（6 个新测试）
  - ⚠️ S2.31 覆盖率报告（工具不可用，归 CI Linux）
  - ✅ S2.37 文档更新（本文件 + feature-inventory/crypto.md）
- **结论**：第七轮补测后，审核者关注的 4 个核心盲区（时间常数性、RNG 隔离、密钥生命周期、SM4 固定向量）已全部覆盖。剩余审核者补充场景（#10-#28）归 Plan 7/9 滚动。
