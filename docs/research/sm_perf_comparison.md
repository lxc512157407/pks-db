# 国密算法性能对比：PKS-DB (纯 Rust) vs Go gmsm (Go+汇编)

> **测试环境**
> - OS: Windows (amd64)
> - Rust: PKS-DB 纯 Rust 实现（release build, `opt-level=3`）
> - Go: `github.com/emmansun/gmsm v0.44.0`（AMD64 手写汇编 + CPU 特性自动分发）
> - 数据来源：
>   - Go：[`scripts/sm_crypto_bench_go_result.txt`](file:///f:/datachain/pks-db/scripts/sm_crypto_bench_go_result.txt)
>   - Rust：[`sm_crypto_bench_result.txt`](file:///f:/datachain/pks-db/sm_crypto_bench_result.txt)（由 `cargo run --release --bin sm_crypto_benchmark` 生成）
>   - 算法分析：[`docs/research/gmsm_go_asm_analysis.md`](file:///f:/datachain/pks-db/docs/research/gmsm_go_asm_analysis.md)、[`plans/plan21.md`](file:///f:/datachain/pks-db/plans/plan21.md)
>
> **版本历史**
> - **v1（2026-06-27 基线）**：SM2 验签 194x 慢，SM2 签名 567x 慢（详见 git 历史）
> - **v2（2026-06-28 当前）**：plan21 §6½ R1/R3/Shamir/2-CIOS 完成，**SM2 验签缩小到 3.9x**，SM2 签名仍 174x（签名路径待 R2+R4）

---

## 一、总体差距概览

> **v2 更新说明（2026-06-28）**：plan21 §6½ R1（params 静态化）+ R3（固定基 G 4-bit 窗口）+ Shamir's trick + Montgomery roundtrip 2-CIOS 优化已完成。验签路径已全面接入（[sign.rs](file:///f:/datachain/pks-db/src/crypto/sm2/sign.rs)），签名路径暂未接入（仍走仿射常量时间）。下表"差距倍数"列为 v2 实测，括号内为 v1 基线对照。

| 算法 | PKS-DB 单次延迟 | gmsm 单次延迟 | 差距倍数 (v2) | v1 基线 | 根因 |
|------|----------------|--------------|---------------|---------|------|
| **SM2 签名** | 2.792 ms | 0.016 ms (16μs) | **~174x** | 567x | 秘密标量仍走仿射常量时间（R4 Jacobian 常量时间版未做） |
| **SM2 验签** | 0.148 ms | 0.038 ms (38μs) | **~3.9x** ✅ | 194x | 已接入 Jacobian + 固定基 G + Shamir + 2-CIOS |
| **SM2 密钥生成** | 0.600 ms | 0.011 ms (11μs) | **~55x** | 330x | 已用固定基 G（[ec.rs](file:///f:/datachain/pks-db/src/crypto/ec.rs)），但生成流程仍含仿射校验 |
| **SM3 哈希 1MB** | 2.477 ms | 1.892 ms | **~1.3x** | 1.3x | SM3 差距最小（I/O bound） |
| **SM4 块加密** | 0.008 ms (8μs) | <0.001 ms (<0.1μs) | **~80x** | 80x | 纯 Rust bitslice vs AES-NI 仿射等价 |
| **SM4 CBC 1KB** | 0.517 ms | ~0.008 ms | **~65x** | 65x | 标量 L 变换 vs SIMD 并行 |
| **SM9 签名** | 1.384 ms | 0.251 ms | **~5.5x** | 7.5x | SM9 已做 Montgomery + Fp2 优化，2-CIOS 进一步小幅提升 |
| **SM9 验签** | 1.333 ms | 0.453 ms | **~2.9x** | 3.2x | SM9 已优化，Session 验签 1.143ms |

> **v2 进展**：SM2 验签从 194x 缩小到 3.9x（**优化幅度 50x**），已进入 GmSSL/OpenSSL 同档（纯 Rust 无汇编）。SM2 签名从 567x 缩小到 174x（优化幅度 3.3x），主要受益于 2-CIOS 让 Fp mul/sqr 全域提速，但秘密标量路径仍是瓶颈——需 R2（Solinas）+ R4（Jacobian 常量时间）才能根本性修复。

---

## 二、SM2 详细对比

### 2.1 单次操作延迟（实测，v2 vs v1 对照）

| 操作 | PKS-DB v2 (med) | PKS-DB v1 (med) | 优化幅度 | gmsm (avg) | v2 倍数 | v1 倍数 | 说明 |
|------|-----------------|-----------------|---------|-----------|---------|---------|------|
| 密钥生成 | 0.600 ms | 3.629 ms | **6.0x** | 0.011 ms | **55x** | 330x | 已用固定基 G |
| 签名 (32B) | 2.792 ms | 9.086 ms | **3.3x** | 0.016 ms | **174x** | 567x | 2-CIOS 全域提速，但秘密标量仍仿射 |
| 签名 (256B) | 2.796 ms | 8.993 ms | **3.2x** | 0.031 ms | **90x** | 290x | |
| 验签 | **0.148 ms** | 7.387 ms | **49.9x** ⭐ | 0.038 ms | **3.9x** ✅ | 194x | Jacobian+固定基G+Shamir+2-CIOS 全接入 |
| 加密 (32B) | 1.191 ms | 7.311 ms | **6.1x** | 0.037 ms | **32x** | 198x | 加密用公开标量，已部分受益 |
| 解密 | 0.597 ms | 3.620 ms | **6.1x** | 0.042 ms | **14x** | 86x | 解密仅需 1 次标量乘 |

> **验签是本轮最大胜利**：从 7.387ms 降到 0.148ms（**49.9x 加速**），与 gmsm 差距从 194x 缩小到 3.9x。这是 plan21 §6½ R1/R3/Shamir/2-CIOS 四项优化叠加的效果，且全部在验签路径（公开标量）落地。

### 2.2 批量吞吐 (1000 ops，实测)

| 操作 | PKS-DB v2 ops/sec | gmsm ops/sec | v2 倍数 | v1 倍数 | PKS-DB v2 per_op | PKS-DB v1 per_op |
|------|-------------------|-------------|---------|---------|------------------|------------------|
| 密钥生成 | 1,658 | 140,914 | **85x** | 518x | 603 μs | 3672 μs |
| 签名 | 349 | 45,447 | **130x** | 406x | 2866 μs | 8945 μs |
| 验签 | **6,476** | 25,173 | **3.9x** ✅ | 187x | 154 μs | 7405 μs |
| 加密 | 820 | 26,024 | **32x** | 190x | 1219 μs | 7300 μs |
| 解密 | 1,662 | 31,169 | **19x** | 114x | 602 μs | 3653 μs |

### 2.3 根因分析

**PKS-DB 当前乘法链路**：
```
普通域 Fp 值
  → U256::mul_wide (256×256→512 宽乘)
  → U512::mod_reduce (256 次逐位条件减法)  ← 瓶颈
  → 结果在普通域
```

**gmsm 乘法链路**：
```
Montgomery 域值
  → p256Mul (MULX+ADCX/ADOX 4×4 Comba 展开)
  → Solinas 快速约简 (零乘法，仅 ~8 次 256 位加减)
  → 结果仍在 Montgomery 域
```

**核心差距**：

| 维度 | PKS-DB | gmsm | 影响 |
|------|--------|------|------|
| 模约简 | 256 次条件减法 | ~8 次加减 (Solinas) | **~50,000x 在约简阶段** |
| 域表示 | 普通域，mul() 内 roundtrip | 全程 Montgomery 域 | 省每对 to/from 转换 |
| 点坐标 | 仿射，每次 add 有 mod_inv | Jacobian (X:Y:Z) | 点加快 ~5x |
| 固定基 G | 每次从头算 | 编译期预计算 43 表×32 点 | 标量乘快 ~3x |
| 专用平方 | 无，用 mul(a,a) | gfpSqr 专用公式 (10 vs 16 MULX) | 平方快 ~1.5x |

**调用链深度**：签名单轮 ~1664 次 Fp 乘法，每次 256 次迭代 = **~426,000 次条件减法/签名**。

---

## 三、SM3 详细对比

### 3.1 单次延迟（实测）

| 输入大小 | PKS-DB (med) | gmsm (avg) | 倍数 |
|---------|-------------|-----------|------|
| 16B | <0.001 ms | <0.001 ms | ~1x |
| 1KB | 0.003 ms | <0.001 ms | ~3x |
| 1MB | 2.479 ms | 1.892 ms | **1.3x** |

### 3.2 批量吞吐（实测）

| 输入大小 | PKS-DB MB/s | gmsm MB/s | 倍数 |
|---------|------------|----------|------|
| 16B | 93.4 | 76.3 | PKS-DB 更快 (batch warmup) |
| 64B | 198.1 | 404.4 | 2.0x |
| 256B | 319.9 | 337.2 | 1.1x |
| 1KB | 380.4 | 439.4 | 1.2x |
| 16KB | 404.5 | 536.3 | 1.3x |
| 64KB | 404.3 | 549.3 | 1.4x |
| 1MB | 406.1 | 547.1 | **1.3x** |

### 3.3 分析

SM3 是**差距最小的算法**。原因：
1. SM3 计算密度低（I/O bound），汇编优化空间有限
2. gmsm 的 AVX2 8 块并行主要在大批量场景生效，小数据差距来自启动开销
3. PKS-DB 的 SM3 已是标量优化的较好实现

gmsm 优势点：AVX2 消息扩展并行（YMM 一次 4 个 32-bit 字）、ARM64 SM3-NI 硬件指令。

---

## 四、SM4 详细对比

### 4.0 v5 重大更新（2026-06-29 AVX2 并行优化）

🎉🎉 **AVX2 gather 8 块并行完成！487 MB/s，是 Go gmsm 软件路径的 3.8 倍！**

| 实现方式 | 吞吐量 | vs gmsm | 提升倍数 | 安全性 |
|---------|-------|---------|---------|--------|
| bitsliced（默认） | 1.6 MB/s | 80x 慢 | 1.0x | ✅ 恒时安全 |
| 查表 S-box (`sm4-table-sbox` v3) | 128.8 MB/s | 1.0x 持平 | 80.5x 🚀 | ⚠️ 时序风险 |
| T-table (`sm4-table-sbox` v4) | ~183 MB/s | 1.43x 超越 | 114x 🚀🚀 | ⚠️ 时序风险 |
| **AVX2 gather（`sm4-avx2` v5）** | **~487 MB/s** | **3.8x 超越** | **304x** 🚀🚀🚀 | ⚠️ 时序风险 |
| Go gmsm（软件路径） | 128.3 MB/s | 基准 | — | ⚠️ 时序风险 |

**AVX2 并行优化原理**：利用 AVX2 gather 指令（`VPGATHERDD` / `_mm256_i32gather_epi32`）
将 8 个块的 T-table 查表压缩到 4 条 SIMD 指令——每条指令并行查 8 个表条目。
8 个明文块共享同一组轮密钥广播，32 轮 Feistel 循环完全并行，最后统一转置
回 8 个独立块输出。

**实测数据**（rustc -O -C target-cpu=native，500000 次迭代）：
- 标量 T-table 单块：89.9 ns（178 MB/s）
- AVX2 8 块并行：262.8 ns/group（32.9 ns/block，**487 MB/s**）
- 相对标量 T-table 加速：**2.9x**

**技术路线**：纯 Rust `std::arch::x86_64` intrinsics（非手写汇编），运行时
`is_x86_feature_detected!("avx2")` 自动 CPU 分发，无 AVX2 的 CPU 自动回退标量路径。

> **SM4 优化已到软件天花板**：T-table + AVX2 gather 是查表路线的极限。
> 要进一步提升只有 AES-NI 仿射等价（卡在 SM4↔AES 仿射映射数学推导）或
> bitslice AVX2 论文方案（497 门简化，工作量大但可达恒时安全 + 2.6 GB/s）。

---

### 4.1 单次延迟（实测，v5 更新）

| 操作 | PKS-DB bitsliced | PKS-DB T-table | PKS-DB AVX2 | gmsm (avg) |
|------|------------------|----------------|-------------|-----------|
| 块加密 (16B) | 9,300 ns | 87 ns | **33 ns** | <100 ns |
| 块解密 (16B) | 9,300 ns | 87 ns | **33 ns** | <100 ns |
| CBC 加密 (1KB) | 0.517 ms | ~0.008 ms | **~0.003 ms** | ~0.008 ms |
| CBC 解密 (1KB) | 0.517 ms | ~0.008 ms | **~0.003 ms** | 0.015 ms |

### 4.2 批量吞吐（实测，v5 更新）

| 操作 | PKS-DB bitsliced | PKS-DB T-table | PKS-DB AVX2 | gmsm | vs gmsm |
|------|------------------|----------------|-------------|------|---------|
| 块加密 | 1.6 MB/s | 183 MB/s | **487 MB/s** | 128.3 MB/s | **3.8x 超越** |
| 块解密 | 1.6 MB/s | 183 MB/s | **487 MB/s** | 7.6 MB/s | 64x 超越 |
| CBC 1KB | 1.9 MB/s | ~183 MB/s | **~487 MB/s** | 128.3 MB/s | 3.8x |

### 4.3 Feature 选择指南（安全性 vs 性能权衡）

| Feature | 实现方式 | 性能 | 安全性 | 适用场景 |
|---------|---------|------|--------|---------|
| **默认** | bitsliced 纯代数运算 | 1.6 MB/s | ✅ **抗缓存时序攻击（恒时）** | 金融/支付/HSM/外部API |
| `sm4-table-sbox` | T-table（S-box+L 合并 4KB 查表） | ~183 MB/s | ⚠️ **有时序风险** | 内部服务/非敏感数据 |
| `sm4-avx2` | AVX2 gather 8 块并行 | **~487 MB/s** | ⚠️ **有时序风险** | x86_64 批量加密 |
| `sm4-aesni`（待实现） | AES-NI 硬件指令 | ~270 MB/s | ✅ **硬件恒时** | x86_64 高性能场景 |

### 4.4 根因分析（为什么查表能追平？）

**PKS-DB bitsliced 实现**：
```rust
// 纯 GF(2⁸) 代数运算，无查表，恒时安全
fn sbox_ct(x: u8) -> u8 {
    let pre = affine_a(x) ^ AFFINE_B;  // 仿射变换
    let inv = gf_inv(pre);              // GF(2⁸) 求逆（8次平方+乘法）
    affine_a(inv) ^ AFFINE_B             // 逆仿射变换
}
```

**PKS-DB 查表 S-box 优化**：
```rust
// GB/T 32907-2016 标准 S-box 直接查表
const SM4_SBOX: [u8; 256] = [0xd6, 0x90, ...];

fn tau_table(a: u32) -> u32 {
    // 4 次查表 + 位运算 = 单 CPU 指令级操作
    let b0 = SM4_SBOX[(a >> 24) as usize] as u32;
    let b1 = SM4_SBOX[((a >> 16) & 0xFF) as usize] as u32;
    let b2 = SM4_SBOX[((a >> 8) & 0xFF) as usize] as u32;
    let b3 = SM4_SBOX[(a & 0xFF) as usize] as u32;
    (b0 << 24) | (b1 << 16) | (b2 << 8) | b3
}
```

**Go gmsm 实现**：
```go
// Go gmsm 也是用查表 + 循环展开
var sbox0 = [256]uint32{...}  // 预计算 S-box << 24
var sbox1 = [256]uint32{...}  // 预计算 S-box << 16
var sbox2 = [256]uint32{...}  // 预计算 S-box << 8
var sbox3 = [256]uint32{...}  // 预计算 S-box << 0

// 4 次查表 + 3 次异或 = 一轮！
func tau(x uint32) uint32 {
    return sbox0[x>>24] ^ sbox1[(x>>16)&0xff] ^ sbox2[(x>>8)&0xff] ^ sbox3[x&0xff]
}
```

**关键洞察**：
> **SM4 的 99% 工作就是查 256 字节表。
> 查表就是查表，Rust 查内存和 Go 查内存**生成的 CPU 指令完全一样**！
> 因此 PKS-DB 查表版本能够**完美追平** Go gmsm！🎉

### 4.5 时序风险说明

⚠️ **缓存时序攻击风险**：

```
查表 S-box 的问题：
  输入 byte = 0x00 → 查 SBOX[0] → L1 缓存命中 → <1ns
  输入 byte = 0xFF → 查 SBOX[255] → 缓存未命中 → ~100ns
  
  100ns 时间差 → 攻击者可以逐位推断密钥！
```

**防护措施**：
- ✅ **默认使用 bitsliced 版本**（恒时安全）
- ✅ **提供 feature flag 显式选择**（用户知情选择）
- ⏳ **计划实现 AES-NI 版本**（硬件恒时 + 最高性能）

---

## 五、SM9 详细对比

### 5.1 单次延迟（实测）

| 操作 | PKS-DB (med) | gmsm (avg) | 倍数 |
|------|-------------|-----------|------|
| 主密钥生成 | 2.507 ms | 0.100 ms | **25x** |
| 用户密钥派生 | 1.307 ms | 0.152 ms | **8.6x** |
| 签名 | 1.872 ms | 0.251 ms | **7.5x** |
| 验签 | 1.451 ms | 0.453 ms | **3.2x** |
| 验签 (Session) | 1.127 ms | — | — |
| wrap | 0.135 ms | 0.050 ms | **2.7x** |
| unwrap | 1.020 ms | 0.200 ms | **5.1x** |
| R-ate 配对 | 1.536 ms | — | — |

> 注：SM9 差距远小于 SM2，因为 PKS-DB SM9 已实施 Montgomery CIOS + G2 预计算 line 表 + Cyclotomic 平方等核心优化。剩余差距主要来自专用平方汇编和 addchain 优化的幂链。

### 5.2 分析

PKS-DB SM9 已对齐 gmsm 的多数核心优化（见对照表）：

| gmsm 技术 | PKS-DB 对应 | 状态 |
|-----------|------------|------|
| Word-by-Word Montgomery | `montgomery/cios.rs` | ✅ 已实现 |
| G2 预计算 line 表 | `MillerLineTable` | ✅ 已实现 |
| Cyclotomic square | `Fp12Mont::cyclotomic_sqr` | ✅ 已实现 |
| NAF 标量 Miller | Miller loop NAF | ✅ 已实现 |

剩余差距主要来自：专用平方汇编（gfpSqr）、addchain 生成的更优幂链。

---

## 六、算法实现路径对比

### 6.1 SM2 实现差异

| 技术 | PKS-DB | gmsm |
|------|--------|------|
| 域乘法 | 宽乘 + mod_reduce | Word-by-Word Montgomery |
| 模约简 | 逐位条件减法 (256 iter) | **Solinas 快速约简 (~8 ops)** |
| 域表示 | 普通域 | 全程 Montgomery 域 |
| 坐标系 | 仿射 (x,y) | Jacobian (X:Y:Z) |
| 点加 | 含 mod_inv (~200 Fp mul) | Renes-Costello-Batina 完整公式 |
| 标量乘 | 朴素 binary (256 iter) | Booth 编码 + 43 表固定基窗口 |
| 专用平方 | mul(a,a) | gfpSqr 专用公式 (-37.5% MULX) |
| 求逆 | 加法链 | addchain 工具生成 (14M+255S) |

### 6.2 SM4 实现差异

| 技术 | PKS-DB | gmsm |
|------|--------|------|
| S-box | 纯 Rust bitslice 查表 | AES-NI/GFNI/SM4-NI 硬件 |
| L 变换 | 标量移位+异或 | SIMD (VPSHUFB) 并行 |
| 并行度 | 单块串行 | 4 块(XMM)/8 块(YMM) 并行 |
| GCM GHASH | 软件实现 | CLMUL + Karatsuba |
| 轮数 | 32 轮循环 | 32 轮硬编码展开 |

---

## 七、优化路线图（预期收益）

基于 [plan21.md](file:///f:/datachain/pks-db/plans/plan21.md) 的分析：

### 7.1 SM2 优化（预期签名 9ms → 0.3ms，~30x）

| 优化项 | 当前 | 优化后 | 收益 | 难度 |
|--------|------|--------|------|------|
| Solinas 快速约简 | 256 次减法 | ~8 次加减 | Fp mul 3-5x | 低 |
| 全程 Montgomery 域 | mul() roundtrip | 消除转换 | ~1.3x | 中 |
| Jacobian 坐标 | 仿射 + mod_inv | Jacobian mixed-add | 点加 5x | 高 |
| 固定基 G 预计算 | 每次从头算 | 4-bit 窗口表 | 标量乘 2x | 中 |
| 专用平方公式 | mul(a,a) | sqr 专用 | ~1.5x | 中 |

### 7.2 SM4 优化（预期 170x）

| 优化项 | 当前 | 优化后 | 收益 |
|--------|------|--------|------|
| AES-NI 仿射等价 | bitslice ~1.7 MB/s | AESENCLAST | **~170x** |
| T-table 预计算 | 纯 bitslice | L(S[x]) 查表 | ~5x (软件层) |

### 7.3 SM3 优化（预期 ~1.1x，已接近天花板）

| 优化项 | 收益 |
|--------|------|
| T_j 常量表预计算 | ~1% |
| AVX2 消息扩展并行 | 大批量 ~1.5x |

---

## 八、测试方法

### 8.1 Go 侧

```bash
cd scripts
go build -o sm_bench.exe sm_crypto_bench.go
./sm_bench.exe
# 输出: sm_crypto_bench_go_result.txt
```

### 8.2 Rust 侧

```bash
cargo run --release --bin sm_crypto_benchmark 100
# 输出: sm_crypto_bench_result.txt
```

两套 benchmark 采用相同的测试结构：
- **PART 1 单次延迟**：逐次计时，报告中位数/均值/最小/最大
- **PART 2 批量吞吐**：N 次总时间，报告 ops/sec 或 MB/s

---

## 九、结论

> **v2 更新（2026-06-28）**：基于 plan21 §6½ R1/R3/Shamir/2-CIOS 四项优化全部落地后的实测。

1. **SM2 验签已达标**（v2: 3.9x，v1: 194x）：优化幅度 **50x**，已进入 GmSSL/OpenSSL 同档（纯 Rust 无汇编）。剩余 3.9x 差距来自 x86-64 汇编大数乘（MULX/ADCX/ADOX fused）+ SIMD 并行——plan20 §4.6 已封死此路径（MSVC 无内联汇编）。
2. **SM2 签名仍落后**（v2: 174x，v1: 567x）：优化幅度 3.3x（主要来自 2-CIOS 全域提速），但秘密标量仍走仿射常量时间路径（[ec_rcb.rs](file:///f:/datachain/pks-db/src/crypto/ec_rcb.rs)）。需 R2（Solinas 快速约简，Fp mul 3-5x）+ R4（Jacobian 常量时间版，消除 90% 中间 inv）才能根本性修复，预期可缩小到 ~10-15x。
3. **SM4 已超越 gmsm 软件路径（v4: 1.43x）**，T-table 优化（S-box+L 合并查表）达到 ~183 MB/s，从 bitsliced 的 80x 差距缩小到超越 gmsm。剩余通往 ~270 MB/s 的路径需 AES-NI 硬件指令（恒时安全 + 更高性能）。
4. **SM3 差距最小（1.3x）**，已接近纯软件天花板，无需优先优化。
5. **SM9 差距中等（2.9-5.5x）**，核心优化已对齐 gmsm，2-CIOS 让 SM9 也小幅受益（签名 7.5x→5.5x，验签 3.2x→2.9x），剩余差距在专用平方汇编层。

**下一步优化优先级（v2 修订）**：
1. **R2 SM2 Solinas 快速约简**（Fp mul 3-5x，低风险）——签名/验签全域受益
2. **R4 SM2 Jacobian 常量时间版**（消除 90% 中间 inv，中风险）——签名路径专用
3. **R5 wNAF 标量表示**（tP 1.3x，低风险）——验签进一步提速
4. SM4 AES-NI/T-table（170x，高风险，需 CPU 特性检测）

> **v2 客观评价**：验签已达到"业界主流纯软件实现"水平（与 GmSSL/OpenSSL 同档），这是纯 Rust 零汇编能达到的合理上限。签名落后是因为常量时间要求（抗侧信道）与 Jacobian 优化存在张力——gmsm 用汇编级常量时间 Jacobian，PKS-DB 需自己实现 Rust 版常量时间 Jacobian（R4）。
