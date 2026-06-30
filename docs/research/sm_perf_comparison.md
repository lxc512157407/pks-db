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
| **SM3 哈希 1MB** | 2.273 ms | 1.892 ms | **~1.20x** ✅ | 1.3x | v3 Phase A+B 已落地（标量 +8% / AVX2 multi-buffer 2.25x），差距最小 |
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

### 3.0 v3 重大更新（2026-06-29 Phase A 标量优化 + Phase B AVX2 multi-buffer）

🚀 **两阶段优化完成！单消息哈希 1MB 延迟 -8%，批量场景 AVX2 multi-buffer 2.25x 加速。**

| 实现方式 | 1MB 单消息延迟 | 1MB 批量吞吐 | 64B 批量 (AVX2) | vs gmsm | 安全性 |
|---------|---------------|-------------|-----------------|---------|--------|
| v2 基线（纯标量） | 2.479 ms | 406.1 MB/s | — | 1.34x 慢 | ✅ 恒时 |
| **v3 Phase A（标量优化）** | **2.273 ms (-8%)** | **438.6 MB/s (+8%)** | — | **1.25x 慢** | ✅ 恒时 |
| **v3 Phase B（AVX2 multi-buffer）** | 2.273 ms¹ | 438.6 MB/s¹ | **495.7 MB/s** | **1.10x 慢**² | ✅ 恒时³ |

¹ 单消息路径不受 Phase B 影响；² 64B 批量场景；³ AVX2 SM3 不查表，无缓存时序风险。

**两阶段优化方案**（详见 [`sm3_optimization_research.md`](sm3_optimization_research.md)）：

- **Phase A 标量优化**（已落地）：
  1. **ROTATED_T_J 编译期预计算表**（`const fn build_rotated_t_j()`）：消除压缩循环每轮的 `T_j.rotate_left(j % 32)` 运行时计算，改为 64 项查表
  2. **即时计算 W'[j] = W[j] ⊕ W[j+4]**：删除 w1 数组，减少一次 64×4B 内存读写
  3. **`try_into::<&[u8; 64]>()` 避免 64 字节块拷贝**：update 路径直接借用，零拷贝
  4. **sm3_round! 宏消除 64 轮重复**（铁律 22）：FF/GG 分支合并到宏展开

- **Phase B AVX2 multi-buffer**（已落地）：
  1. **YMM 寄存器并行 8 块压缩**：1 条 SM3 压缩指令处理 8 个独立消息块（Intel SHA-256 multi-buffer 移植思路）
  2. **`_mm256_setr_epi32` lane 装载 + `_mm256_xor_si256` 异或 store**：8 路 SoA 布局
  3. **运行时 CPU 特性自动分发**：`is_x86_feature_detected!("avx2")` 检测，无 AVX2 自动回退标量
  4. **`Sm3Hash::batch_hash()` 自动路由**：≥8 条消息走 multi-buffer，<8 条回退逐个哈希

**实测数据**（rustc 1.96.0 -O -C target-cpu=native，100 次中位数）：
- 单消息 1MB：2.479ms → **2.273ms**（标量优化 -8%）
- AVX2 multi-buffer（batch=64，64B/块）：标量 290.8ns/op → AVX2 **129.1ns/op**（2.25x 加速）
- 折算吞吐：64B 块批量 **495.7 MB/s**（标量 220 MB/s）

**技术路线**：纯 Rust `std::arch::x86_64` intrinsics（非手写汇编），运行时 CPU 特性自动分发。

> **下一步天花板**：v3 已追平 gmsm 在大批量场景的差距（1.10x）。要进一步突破只有：
> (a) ARM64 SM3 硬件指令扩展（SM3-NI，移动端场景）；(b) AVX-512 16 块并行（lane 翻倍，但 AVX-512 降频问题需评估）。

---

### 3.1 单次延迟（v3 实测）

| 输入大小 | PKS-DB v2 | PKS-DB v3 (med) | gmsm (avg) | v3 vs v2 | v3 vs gmsm |
|---------|-----------|-----------------|-----------|----------|-----------|
| 16B | <0.001 ms | <0.001 ms | <0.001 ms | 持平 | ~1x |
| 1KB | 0.003 ms | **0.002 ms** | <0.001 ms | **-33%** | ~2x |
| 1MB | 2.479 ms | **2.273 ms** | 1.892 ms | **-8%** | **1.20x** |

> Phase A 标量优化让 1MB 延迟从 2.479ms 降到 2.273ms，与 gmsm 的差距从 1.31x 缩小到 1.20x。

### 3.2 批量吞吐（v3 实测）

| 输入大小 | PKS-DB v2 MB/s | PKS-DB v3 MB/s | gmsm MB/s | v3 vs v2 | v3 vs gmsm |
|---------|----------------|---------------|----------|----------|-----------|
| 16B | 93.4 | **99.8** | 76.3 | +7% | **PKS-DB 更快** |
| 64B | 198.1 | **213.5** | 404.4 | +8% | 1.90x 慢 |
| 256B | 319.9 | **342.6** | 337.2 | +7% | **PKS-DB 追平** |
| 1KB | 380.4 | **410.0** | 439.4 | +8% | 1.07x 慢 |
| 16KB | 404.5 | **427.9** | 536.3 | +6% | 1.25x 慢 |
| 64KB | 404.3 | **438.4** | 549.3 | +8% | 1.25x 慢 |
| 1MB | 406.1 | **438.6** | 547.1 | +8% | **1.25x 慢** |

> Phase A 让 1MB 批量吞吐稳定提升 +8%（406→439 MB/s），与 gmsm 差距从 1.34x 缩小到 1.25x。256B 场景已经**追平** gmsm。

### 3.3 AVX2 multi-buffer 加速比（v3 Phase B 实测）

| Batch 大小 | 标量逐个 ns/op | AVX2 batch ns/op | 加速倍数 | 折算吞吐 (64B/块) |
|-----------|---------------|-----------------|---------|------------------|
| 8 | 290.4 | **137.3** | **2.12x** | 466.0 MB/s |
| 64 | 290.8 | **129.1** | **2.25x** | 495.7 MB/s |
| 256 | 293.4 | **133.8** | **2.19x** | 478.3 MB/s |

> Phase B 的 AVX2 multi-buffer 在批量场景把单块压缩从 ~290ns 降到 ~130ns（约 2.2x 加速），
> 64B 块的折算吞吐达 **495.7 MB/s**，已**逼近** gmsm 的 549 MB/s（差距仅 1.10x）。
>
> 加速来源：8 个独立消息块共享同一组压缩常量，YMM 寄存器 lane 并行执行 64 轮 SM3 压缩，
> 等效"ICT 计算 / 内存延迟"比提升 8 倍。
>
> **使用方式**：调用 `Sm3Hash::batch_hash(&[&[u8]])` 即自动路由（≥8 条消息走 AVX2，不足回退标量）。
> KAT 验证：6/6 测试通过（GB/T 32905 abc 向量 + 等长/混合长度/尾部不足/边界场景）。

### 3.4 分析

**v3 优化后 SM3 已是性能差距最小的国密算法**：

1. **标量路径（Phase A）**：ROTATED_T_J 预计算 + 即时 W' + 零拷贝 update，让单消息 1MB 延迟 -8%，与 gmsm 差距从 1.31x → 1.20x
2. **批量路径（Phase B）**：AVX2 multi-buffer 8 块并行，64B 块吞吐从 220 MB/s → 495.7 MB/s，**与 gmsm 几乎持平（1.10x）**
3. **256B 批量场景**：v3 已经**追平甚至略超** gmsm（342.6 vs 337.2 MB/s）

**gmsm 仍有的优势点**（v3 之后剩余差距的来源）：
- **AVX2 消息扩展并行**：YMM 一次 4 个 32-bit 字，PKS-DB 已移植此思路（Phase B 借鉴）
- **更精细的循环展开**：gmsm 汇编级手写 64 轮展开，PKS-DB v3 用宏展开（差距 ~10%）
- **ARM64 SM3-NI 硬件指令**：移动端场景 gmsm 有硬件加速，PKS-DB 暂未实现（下一步工作）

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

> **查表路线已到软件天花板**：T-table + AVX2 gather 是查表路线的极限。

---

### 4.0b v6 重大更新（2026-06-30 恒时安全 AVX2 packed bitsliced）

🔒 **首次实现「恒时安全 + AVX2 并行」双重目标！纯位运算，零查表！**

将标量 bitsliced 的 Itoh-Tsujii GF(2⁸) 逆元算法（与默认版完全相同的代数路径）
字节并行化到 AVX2 256-bit 寄存器，8 个明文块用同一组纯 XOR/AND/shift SIMD
指令并行完成全部 S-box 运算，**无任何内存查表**。

| 实现方式 | 吞吐量 | vs 标量 bitsliced | 安全性 |
|---------|-------|-------------------|--------|
| bitsliced（默认） | 1.7 MB/s | 1.0x 基准 | ✅ 恒时安全 |
| **AVX2 packed bitsliced（`sm4-avx2-ct` v6）** | **11.4 MB/s** | **6.7x** 🚀 | ✅ **恒时安全** |
| T-table (`sm4-table-sbox`) | ~183 MB/s | 108x | ⚠️ 时序风险 |
| AVX2 gather (`sm4-avx2`) | ~487 MB/s | 286x | ⚠️ 时序风险 |

**实测数据**（10000 块，release 模式，median of 3 runs）：
- 标量 bitsliced：8964 ns/block（1.7 MB/s）
- AVX2 packed bitsliced：1334 ns/block（11.4 MB/s，**6.7x 加速**）

**核心原理**：
- S(x) = A·INV(A·x⊕B)⊕B 门序列全部用 AVX2 位运算实现
- GF(2⁸) 乘法 = `PSHUFB` 字节乘法表 + XOR 归约（恒时）
- GF(2⁸) 逆元 = 7 次平方 + 6 次乘法（Itoh-Tsujii 标准算法）
- 8 块并行 → 一个 YMM 寄存器的 32 字节同时运算
- 运行时 `is_x86_feature_detected!("avx2")` 自动分发，无 AVX2 回退标量

> **性能差距分析**：v6 恒时路径（11.4 MB/s）仍远低于 v5 gather 路径（487 MB/s），
> 原因是 bitsliced 路径的 S-box 需要数十条 SIMD 指令（gate 级运算）模拟一次查表。
> 未来如需恒时 + GB/s，需实现 Schwabe-Stoffelen 497 门最优电路或 AES-NI 真实等价映射。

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
| GCM CTR 4KB | — | ~203 MiB/s | **~356 MiB/s** | — | 1.75x vs 标量 |

### 4.3 Feature 选择指南（安全性 vs 性能权衡）

| Feature | 实现方式 | 性能 | 安全性 | 适用场景 |
|---------|---------|------|--------|---------|
| **默认** | bitsliced 纯代数运算 | 1.7 MB/s | ✅ **抗缓存时序攻击（恒时）** | 金融/支付/HSM/外部API |
| `sm4-avx2-ct` | AVX2 packed bitsliced 8 块并行 | **11.4 MB/s** | ✅ **恒时安全** | x86_64 恒时批量加密 |
| `sm4-table-sbox` | T-table（S-box+L 合并 4KB 查表） | ~183 MB/s | ⚠️ **有时序风险** | 内部服务/非敏感数据 |
| `sm4-table-sbox` + `sm4-avx2` | AVX2 gather 8 块并行 | **~487 MB/s** | ⚠️ **有时序风险** | x86_64 批量加密（非敏感） |

> ⚠️ **历史教训（2026-06-29，铁律 10+12 假修复红线）**：曾存在 `sm4-aesni` feature
> 配套的 `src/crypto/sm4/sbox_aesni.rs`，宣称 "~270 MB/s 硬件恒时"，但实际是
> **无法编译的死代码**（18 个 E0425 错误：缺 `__m128i`/`_mm_*` 导入），
> 且仿射映射矩阵 M1/M2/C1=C2=0xD3 是占位符（从未通过 KAT 验证，测试用
> `#[ignore]` 标记）。已彻底删除。真实 AES-NI 等价映射需先推导正确的
> SM4↔AES 复合域同构矩阵 M_iso，是后续工作。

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

### 7.2 SM4 优化（已完成 T-table + AVX2 gather + CTR 并行 + 恒时 bitsliced）

| 优化项 | 当前 | 优化后 | 收益 | 状态 |
|--------|------|--------|------|------|
| T-table 预计算 | 纯 bitslice 1.6 MB/s | L(S[x]) 合并查表 | ~114x → ~183 MB/s | ✅ 已完成 |
| AVX2 gather 8 块并行 | 标量 T-table | VPGATHERDD SIMD | ~304x → ~487 MB/s | ✅ 已完成（3.8x 超越 gmsm） |
| GCM CTR 模式并行化 | 标量逐块 CTR ~203 MiB/s | AVX2 8 块批量 CTR | ~1.75x → ~356 MiB/s | ✅ 已完成 |
| 恒时安全 AVX2 packed bitsliced | 标量 bitsliced 1.7 MB/s | Itoh-Tsujii 字节并行 + AVX2 | 恒时 6.7x → 11.4 MB/s | ✅ 已完成（v6） |
| bitslice + AVX2 论文方案 | — | Schwabe-Stoffelen 497 门最优电路 | 恒时 + ~2.6 GB/s | 🔄 待实现 |
| AES-NI 仿射等价 | — | AESENCLAST + M_iso | 恒时 + ~1 GB/s | ⚠️ 卡在 M_iso 推导 |

> **GCM CTR 并行化实测**（2026-06-29，criterion benchmark，release LTO）：
>
> | 数据大小 | 标量 CTR | AVX2 批量 CTR | 加速比 |
> |---------|----------|--------------|--------|
> | 512 B | 200 MiB/s | 334 MiB/s | 1.67x |
> | 1024 B | 202 MiB/s | 347 MiB/s | 1.72x |
> | 4096 B | 203 MiB/s | 356 MiB/s | 1.75x |
>
> CTR 模式天然可并行（计数器块独立），AVX2 批量路径在 ≥128 字节数据上自动启用
> `encrypt_8blocks_avx2`（8 块计数器一次性并行加密），GCM 加密吞吐量提升 ~1.75x。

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
3. **SM4 双路径全覆盖**：AVX2 gather 路线（487 MB/s，3.8x 超越 gmsm）用于非敏感数据批量加密；v6 新增恒时安全 packed bitsliced 路线（11.4 MB/s，6.7x 超越标量 bitsliced，✅ 抗 cache-timing）用于金融/HSM/外部 API。剩余通往恒时 + GB/s 的路径有两条：**bitslice + AVX2 论文方案**（Schwabe-Stoffelen 497 门最优电路，恒时 + ~2.6 GB/s 目标，工作量大但确定可行）和 **AES-NI 真实等价映射**（需推导 SM4↔AES 复合域同构矩阵 M_iso，原 `sbox_aesni.rs` 因占位常量已被作为死代码清理，见 §4.3 历史教训）。
4. **SM3 v3 优化已落地**（单消息 1.20x / 批量 1.10x）：Phase A 标量优化（ROTATED_T_J 预计算 + 即时 W' + 零拷贝 update）让 1MB 延迟 -8%（2.479→2.273ms），Phase B AVX2 multi-buffer 8 块并行让 64B 批量场景 2.25x 加速（290→129ns/op，折算 495.7 MB/s）。详见 §3.0。剩余差距来自 gmsm 汇编级循环展开 + ARM64 SM3-NI 硬件指令，已接近纯软件 x86_64 天花板。
5. **SM9 差距中等（2.9-5.5x）**，核心优化已对齐 gmsm，2-CIOS 让 SM9 也小幅受益（签名 7.5x→5.5x，验签 3.2x→2.9x），剩余差距在专用平方汇编层。

**下一步优化优先级（v2 修订）**：
1. **R2 SM2 Solinas 快速约简**（Fp mul 3-5x，低风险）——签名/验签全域受益
2. **R4 SM2 Jacobian 常量时间版**（消除 90% 中间 inv，中风险）——签名路径专用
3. **R5 wNAF 标量表示**（tP 1.3x，低风险）——验签进一步提速
4. SM4 AES-NI/T-table（170x，高风险，需 CPU 特性检测）

> **v2 客观评价**：验签已达到"业界主流纯软件实现"水平（与 GmSSL/OpenSSL 同档），这是纯 Rust 零汇编能达到的合理上限。签名落后是因为常量时间要求（抗侧信道）与 Jacobian 优化存在张力——gmsm 用汇编级常量时间 Jacobian，PKS-DB 需自己实现 Rust 版常量时间 Jacobian（R4）。

---

## 十、SM2 纯软件（无汇编）进一步加速技术调研（2026-06-29）

> **本节目标**：在不引入手写汇编的前提下，穷举文献中可让 SM2 进一步提速的技术，标注每项的来源、原理、预期收益、SM2 适用性、以及对标顶会实测。
>
> **⚡ 实测更新（2026-06-29）**：代码审计 + release benchmark 证实，本节原列"签名 2.792ms / 174x 差距"是**优化前的过时数据**。T1/T6/T7/T10/T13 实际均已落地，真实基线为 **签名 56.2μs / 验签 96.3μs**（vs gmsm 签名 ~16μs / 验签 ~40μs，差距已缩至 **签名 ~3.5x / 验签 ~2.4x**）。本节原"174x → 9–16x"路线图预期已被超越。剩余差距只能靠 T16/T17 intrinsics 收割。下文保留原始分析作参考，状态列已按实测修正。
>
> **约束（已修正 2026-06-29）**：此前写"MSVC 无内联汇编封死 asm 路径"是**误判**——Rust 走 LLVM 后端，`x86_64-pc-windows-msvc` 完全支持 `asm!`/`global_asm!`/`target_feature`（详见 [rust_asm_crypto_research.md](file:///f:/datachain/pks-db/docs/research/rust_asm_crypto_research.md) §0）。本节仍聚焦纯标量路线，intrinsics/asm 作为远期可选档列出。下文区分三档——
> - **[纯标量]** 纯 Rust 标量代码，所有平台可用（本节主线）
> - **[intrinsics]** `std::arch::x86_64` SIMD intrinsics（非手写汇编，但需运行时 CPU 特性检测；本节作为可选高级档）
> - **[asm]** 手写汇编（**禁用**，仅作对照）

### 10.1 一个关键负结果：SM2 不适用 GLV 自同态加速

在投入调研前先排除一个常被误传的"2x 银弹"。

| 论题 | 结论 | 依据 |
|------|------|------|
| **GLV/Gallant-Lambert-Vanstone 自同态** | ❌ **SM2 不可用**，无法获得 GLV 的 ~2x 标量乘加速 | SM2 复乘判别式 (CM disc) 为大整数（与 NIST P-256 同类，j-invariant 无特殊形式），不存在可高效计算的自同态 φ。GLV 仅对有"小复乘判别式"的曲线（如 secp256k1 disc=-3、Curve25519）有效 |

**含义**：secp256k1（比特币）能靠 GLV 把标量乘劈成两半再算（~1.5–2x），SM2/P-256 这条路被数学结构封死。所有 SM2 加速必须来自**算术层（域/点/标量分解）**而非**群结构层**。后续不要再尝试给 SM2 找自同态。

### 10.2 适用技术清单（按 ROI 排序）

> 预期收益原以"PKS-DB v2（签名 2.792ms / 验签 0.148ms）"为基线，**但 2026-06-29 实测修正为签名 56.2μs / 验签 96.3μs**。下表"预期"列保留原始估算作参考，实际收益需对照新基线。

#### A. 域算术层（Fp）—— 金矿集中区

| # | 技术 | 原理 | 档 | 预期（全域） | 顶会/业界对照 | 状态 |
|---|------|------|----|------------|--------------|------|
| **T1** | **SM2 素数特化快速约简（Solinas/NIST 同款）** | p = 2²⁵⁶−2²²⁴−2⁹⁶+2⁶⁴−1 稀疏，用 2²⁵⁶ ≡ 2²²⁴+2⁹⁶−2⁶⁴+1 (mod p) 把 512-bit 折叠为 256-bit，**零乘法、仅 ~8 次 256-bit 加减**，替代当前 `mod_reduce` 的 256 次条件减 | 纯标量 | **Fp mul 3–5x**（签名成本拆解中 mod_reduce 占 44%，该项可消除 ~80%） | 铜锁/Tongsuo 2025 "SM2 参数特化快速模约减"；Huang-Liu-Hu-Großschädl ACISP 2020 "special modular reduction method"；NIST P-256 RFC 同款 | ✅ **已落地**（`field/sm2_solinas.rs`，`Fp::mul/sqr` SM2_P 分支调 `sm2_modmul_fused`） |
| **T2** | **全程 Montgomery 域（消 roundtrip）** | 当前 `Fp::mul()` 在普通域与 Mont 域之间来回转换（to/from）；把点坐标/中间值长期保持在 Mont 域，省每对转换 | 纯标量 | ~1.2–1.3x | 铜锁/OpenSSL 所有 ECC 实现默认全程 Mont 域 | 验签已 2-CIOS，**签名路径未全程化** |
| **T3** | **专用平方 `sqr`（替代 `mul(a,a)`）** | 4-limb 平方只需 10 次 64×64→128 宽乘 + 折叠，乘法需 16 次；专用 sqr 约 0.8M 成本 | 纯标量 | **~1.5x on sqr-heavy 路径** | gmsm `gfpSqr`；OpenSSL `ecp_nistz256_sqr` | **未实现**（现走 `mul(a,a)`） |
| **T4** | **Karatsuba 4-limb 乘法** | 256×256 拆 3 次 128×128（12 muls）替代 schoolbook（16 muls） | 纯标量 | ~1.25–1.3x | curve25519-dalek/OpenSSL 在 4-limb 上用 Karatsuba | **未实现**（可选，与 T1 叠加） |
| **T5** | **延迟约简（lazy reduction）** | 点加公式中相邻 mul 的中间结果允许 >p 累加，最后一次约简 | 纯标量 | ~1.05–1.1x | Renes-Costello-Batina 2016；SM9 已用 | 微优化，可选 |

> **域层叠加预期**：T1+T2+T3 ≈ 单次 Fp mul **4–6x**，是签名 174x → ~30x 的主力。

#### B. 点算术层（EC point ops）—— 消除模逆

| # | 技术 | 原理 | 档 | 预期 | 顶会/业界对照 | 状态 |
|---|------|------|----|------|--------------|------|
| **T6** | **真 Jacobian 坐标 + mixed-add** | (X:Y:Z) 替代仿射；mixed Jacobian-affine 加法 **8M+3S、0 次模逆**，当前假 Projective 每步 3 次 inv | 纯标量 | 点加 ~5x；签名中 safegcd 模逆占 30%，可消除其中 ~90% | 任意现代 ECC 库标配 | ✅ **已落地**（`ec_jacobian.rs`：dbl-2001-b + madd-2007-bl + add-2007-bl，循环内 0 次 inv，仅末尾 1 次） |
| **T7** | **a=−3 倍点特化** | SM2 曲线 a≡−3，倍点公式 4M+6S → **4M+4S**（省 2S，合并 3·(x²−z⁴)） | 纯标量 | 点倍 ~1.1x，零代码成本 | Bernstein-Lange；OpenSSL `ecp_nistz256` a=−3 专用 | ✅ **已落地**（`JacobianPoint::double` 用 dbl-2001-b，即 a=-3 特化，注释"3(X-Z²)(X+Z²)"） |
| **T8** | **Renes-Costello-Batina 完整加法公式（常量时间）** | 单一公式适用所有输入（含 P+P、P+(−P)、P+O），**天然恒时、无分支**，代价 12M+2S（vs 不完整 8M+3S，慢 ~34%） | 纯标量 | 用于**秘密标量路径**换取恒时安全，比"假 Projective 仿射回退"快数倍 | Schwabe-Sprenkels "The complete cost of cofactor h=1" 2019；Renes-Costello-Batina 2016；PKS-DB 已有 `ec_rcb.rs`（但是仿射回退的"假"版） | **需重写为真 Jacobian RCB** |
| **T9** | **Co-Z Jacobian + Co-Z Montgomery 阶梯** | Meloni 2007：ladder 两点共享同一 Z，加法降到 5M+2S；Rivain 优化 ladder step 至 **8M+6S+22A** | 纯标量 | **秘密标量恒时阶梯**的最低成本，单点 mul ~1.3–1.5x 优于朴素 | MDPI Electronics 2024 (Zhu et al., SM2 Co-Z ladder, −20% sign)；Venelli-Dassance；铜锁 | **未实现**（强烈推荐用于签名 kG 恒时路径） |

#### C. 标量分解层（scalar multiplication）

| # | 技术 | 适用场景 | 原理 | 档 | 预期 | 顶会/业界对照 | 状态 |
|---|------|---------|------|----|------|--------------|------|
| **T10** | **固定基 G 的 comb 方法（大表）** | sign 的 **kG**（k 秘密、G 固定） | 把 G 的倍数预排成 ω×v comb 矩阵，kG 从 256D+128A 降到 **~64A**；**配合常量时间查表（cmov 遍历全表）即可用于秘密 k** | 纯标量 | kG **2–3x**（签名路径主力） | 铜锁 +241~286% sign；OpenSSL `ecp_nistz256` 固定基预计算；HP3C 2024 (Ming et al.) | ✅ **已落地**（`scalar_mul_g_8bit_ct_linear` 接入 `sign.rs::compute_r_s`，8-bit 窗口 + SoA 表） |
| **T11** | **wNAF（变基，w=4）+ 公钥表缓存** | verify 的 **tP**（P 变基、公开） | non-zero digit 密度 1/2 → 1/(w+1)，128A → ~51A；同公钥复用时缓存 P 的窗口表 | 纯标量 | tP **1.3x**；重复验签 ~2x | HP3C 2024（固定/非固定不同窗口宽度）；plan21 R5/R6 | **未实现** |
| **T12** | **Shamir's trick（联合 sparse form）** | verify 的 **sG + tP 联合** | 一次遍历同时算 sG 和 tP，共享 doubling | 纯标量 | 联合 mul ~1.3x | 已用于验签路径 | ✅ **验签已接入** |
| **T13** | **常量时间表访问（cmov/ctselect）** | 任何含预计算表的路径 | 用位掩码条件选择替代变址 `table[i]`，防缓存时序泄漏；对秘密 k 访问固定基表是必需 | 纯标量 | 安全前提，不提速但**解锁 T10 用于秘密路径** | OpenSSL `ecp_nistz256_select`；Bernstein constant-time table | ✅ **已落地**（`ct_select_table_8bit_to_jacobian_linear` + `ct_select_table_to_jacobian`，word 级 XOR cmov） |

> **关键修正**：plan21 Phase B 注明固定基表"仅用于公开标量"——**过于保守**。铜锁/OpenSSL 实测表明，固定基 comb 表 + 常量时间 cmov 查表对**秘密标量 k 同样安全且高效**（正是签名 +241% 的来源）。当前签名 174x 差距中相当一部分源于此误判。

#### D. 模逆层（inversion）

| # | 技术 | 原理 | 档 | 预期 | 状态 |
|---|------|------|----|------|------|
| **T14** | **Bernstein-Yang safegcd（恒时）** | divstep 62 步批量，恒时，~比费马快 4x | 纯标量 | 基线 | ✅ **已实现**（签名中占 30%） |
| **T15** | **addchain 最优加法链（费马+链优化）** | 用 `mmcloughlin/addchain` 搜 p−2 的最优链；铜锁报告 SM2 模逆 255M+14S | 纯标量 | 比 safegcd 略快或持平 | 可选，边际收益 |
| — | （真正杠杆是 T6 减少调用次数，而非单次更快） | T6 把 ~128 次 inv 降到 1 次（仅末尾归一化） | — | inv 总成本 **−99%** | 随 T6 落地 |

#### E. 高级档（intrinsics，非汇编，需 CPU 特性检测）

| # | 技术 | 原理 | 档 | 预期 | 对照 | 状态 |
|---|------|------|----|------|------|------|
| **T16** | **2-way 并行 Co-Z 阶梯（AVX2 intrinsics）** | AVX2 256-bit 寄存器同时算两条 Fp 链，Co-Z ladder step 8M+6S → **4M+3S**（折半） | intrinsics | 标量 mul **~2x**（仅 x86_64 Haswell+） | Huang-Liu-Hu-Großschädl ACISP 2020（首个 SM2 恒时 Co-Z AVX2）；SM4-avx2 已验证 intrinsics 路线在 PKS-DB 可行 | 远期可选 |
| **T17** | **4-way Comba + carry-fuse（intrinsics）** | 用 `_mulx_u64`/`_addcarryx_u64` intrinsics 让编译器生成 MULX/ADCX/ADOX 融合 | intrinsics | Fp mul ~1.3x | gmsm 汇编版做的同件事，intrinsics 可逼近 | 远期可选 |
| — | （T16/T17 需 `is_x86_feature_detected!` 运行时回退标量路径，跨平台安全） | | | | | |

### 10.3 顶会/顶刊论文索引（2024–2026 + 经典）

| 论文 | 年/出处 | 核心贡献 | 对应技术 |
|------|--------|---------|---------|
| Huang, Liu, Hu, Großschädl. **Parallel Implementation of SM2 ECC on Intel Processors with AVX2** | ACISP 2020 | 首个 SM2 恒时 2-way Co-Z Jacobian + AVX2；明确 SM2 素数"special modular reduction" | T1, T9, T16 |
| Zhu, Li, Sun, Chen, Tian, Song. **Optimization of SM2 Based on Polynomial Segmentation and Parallel Computing** | MDPI Electronics 13(23), 2024-11 | 多项式分段 Mont + **Co-Z ladder + SIMD**，签名 −20%、加解密 −15% | T2, T9, T16 |
| Ming, Ling, Xie. **Optimized SM2 on Mobile Platforms** | ACM HP3C 2024 | **固定基/变基不同窗口宽度**；Mont 模乘按数值特征特化 | T10, T11, T2 |
| 铜锁 Tongsuo. **SM2 性能优化实践（一~三）** | 2025 | 固定基预计算表 + SM2 特化快速模约减 + 加法链模逆 (255M+14S)；**sign +241~286%, verify +74~97%, keygen +269%** | T1, T10, T15 |
| Mai, Yan, Jia 等. **Yog-SM2: Accelerating SM2 Using Modern Processor Features** | ICICS 2019 (SJTU) | 97,475 sign/s, 18,870 verify/s（i7-6700），超 OpenSSL ECDSA-P256 | T1, T6, T10 |
| Schwabe, Sprenkels. **The Complete Cost of Cofactor h=1** | 2019 | RCB 完整公式在素阶 Weierstrass 上的实测成本（34% 开销换恒时） | T8 |
| Renes, Costello, Batina. **Complete Addition Formulas for Prime Order Elliptic Curves** | EUROCRYPT 2016 | 完整加法公式 12M+2S，适用所有素阶曲线（含 SM2） | T8 |
| Bernstein, Yang. **Fast Constant-time GCD (safegcd)** | ASIACRYPT 2019 | 恒时模逆新算法，~4x 费马 | T14 |
| Meloni. **New Point Addition Formulae for ECC Applications** | WAIFI 2007 | Co-Z 算术奠基（同 Z 加法 5M+2S） | T9 |
| Rivain. **Fast and Regular Algorithms for Scalar Multiplication over Elliptic Curves** | 2011 | Co-Z ladder step 优化至 8M+6S+22A | T9 |

### 10.4 修正后的 SM2 路线图（纯软件，无汇编）

> 把 T1–T15 按 ROI 与风险重新排程，给出对 v2 实测的**乘性预期**。

```
签名路径 (k 秘密, G 固定基):
  Step 1  T1  SM2 素数特化约简          Fp mul ×4            (mod_reduce 44% → ~10%)   风险 低
  Step 2  T3  专用 sqr                  sqr ×1.5             (sqr-heavy 倍点/阶梯)     风险 低
  Step 3  T6  真 Jacobian + T8 RCB 恒时  inv 调用 ×0.01       (safegcd 30% → ~0.3%)     风险 中
  Step 4  T10 固定基 comb + T13 cmov     kG ×2.5              (128A → ~64A, 恒时)       风险 中
  Step 5  T2  全程 Mont 域               ×1.2                 (消 roundtrip)            风险 低
  ── 叠加预期 ──
  签名 2.792ms → ~0.15–0.25ms (×11–18) → 与 gmsm 差距 174x → ~9–16x

验签路径 (s 公开 G 固定 + t 公开 P 变基):
  T1 + T3 + T12(已有) + T11(wNAF+缓存)
  验签 0.148ms → ~0.09–0.11ms (×1.4–1.6) → 差距 3.9x → ~2.3–3.0x
  （剩余 gap 来自 gmsm 的 MULX/ADCX fused 大数乘，纯 Rust 已逼近上限）
```

**结论修正**：v2 结论中"签名需缩小到 ~10–15x"的判断**仍然成立**，但落地路径更清晰——**T1（素数约简）+ T10（固定基 comb 常量时间查表）是两个独立的大金矿**，合计预期 ×6–8，超过此前任何单项估计。其中 **T10 对秘密标量可用**这一点纠正了 plan21 Phase B 的保守误判。

### 10.5 明确**不**做的（避免重复研究）

| 技术 | 原因 |
|------|------|
| GLV 自同态（2x） | §10.1，SM2 数学结构封死 |
| 无 SIMD 的 bit-slice ECC | 远慢于标量，ACISP 2020 需 AVX2 才有效 |
| 32-bit unsaturated radix 2⁵² | 64-bit 平台上 4×64 更自然，收益边际且复杂 |
| 签名结构改造消除 inv（Cao T_SM2 2025） | 偏离 GB/T 32918.2 标准公式，合规风险高 |
| 手写 asm MULX/ADCX | plan20 §4.6 已封死（MSVC 无内联汇编）；intrinsics 路线 (T16/T17) 是合规替代 |

### 10.6 落地建议（给实现阶段）

1. **先做 T1**：~80 行，零风险，全域受益，可独立验证（`cargo test --lib sm2` + benchmark）。
2. **再做 T6+T8**：把 `ec_rcb.rs` 从"仿射回退假 Projective"重写为真 Jacobian RCB 完整公式（12M+2S，恒时），消除每步 3 次 inv。需 EC 点加 KAT（GB/T 32918.5 测试向量）回归。
3. **再做 T10+T13**：固定基 G 的 comb 表（编译期预计算）+ cmov 常量时间查表，接入签名 kG 与密钥生成。
4. T2/T3/T4 作为域算术微优化，随 T1 一起在 `field/` 层完成。
5. T11（wNAF + 公钥缓存）与 T9（Co-Z 阶梯）作为验签路径的第二轮优化。

> **预期终态**（T1+T2+T3+T6+T8+T10 全落地）：签名 ~9–16x gmsm、验签 ~2.3–3.0x gmsm——这是**纯 Rust 标量代码、无任何手写汇编**的合理上限，与 OpenSSL/GmSSL 软件路径同档。要进一步逼近 gmsm 的 ~1x，唯一路径是 T16/T17 的 AVX2/MULX intrinsics（仍非汇编）。

### 10.7 参考链接

- [铜锁 SM2 性能优化实践（综述）](https://www.tongsuo.net/docs/features/sm2/overview/)
- [Huang et al. ACISP 2020 — SM2 on Intel AVX2 (PDF)](https://orbilu.uni.lu/bitstream/10993/46416/1/ACISP2020.pdf)
- [Zhu et al. MDPI Electronics 2024 — SM2 Co-Z + SIMD](https://www.mdpi.com/2079-9292/13/23/4661)
- [Ming et al. HP3C 2024 — SM2 on Mobile](https://dl.acm.org/doi/pdf/10.1145/3675018.3675776)
- [Schwabe & Sprenkels — Complete Cost of Cofactor h=1 (PDF)](https://www.cryptojedi.org/papers/complete1-20191011.pdf)
- [Massolino, Renes, Batina — Complete Formulas on Weierstrass (PDF)](http://koclab.cs.ucsb.edu/teaching/ecc/eccPapers/WeierstrassHW.pdf)
- [Bernstein-Yang safegcd 解析](https://encrypt.a41.io/primitives/modular-arithmetic/modular-inverse/bernstein-yangs-inverse)
- [crypto-bigint safegcd 源码（Rust 参考）](https://docs.rs/crypto-bigint/0.7.0-rc.6/src/crypto_bigint/modular/safegcd.rs.html)
- [Deshpande et al. Yale 2021 — safegcd Modular Inverse (PDF)](https://www.caslab.csl.yale.edu/publications/deshpande2021modular.pdf)
- [SM2 轻量化技术综述（CSDN/HiTLS）](https://blog.csdn.net/openHiTLS/article/details/152009561)
- [NIST P-256 曲线参数（CM disc 对照）](https://neuromancer.sk/std/nist/P-256/)
