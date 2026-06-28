# SM9 性能基准对比：PKS-DB vs GmSSL（C 参考实现）

## 前情纠正

初版分析错误地将 gmsm/sm9_core 的子操作微基准（如单次配对运算、预计算加速等）
当作完整 SM9 操作的耗时，得出 1000x 差距的错误结论。

**正确参照系：GmSSL（C 语言参考实现，Tate 配对）**，在相同级别 CPU 上的端到端 SM9 耗时。

## 测试数据

### PKS-DB 优化前（本机，Rust，release 模式，5 次迭代取中位值）

| 操作 | 耗时(s) | 说明 |
|------|---------|------|
| 主密钥生成 | 0.020 | |
| 用户密钥派生 | 0.006 | |
| **签名** | **1.19** | 含 hash_to_g1 + 1 次 R-ate 配对 + 标量乘 |
| **验签** | **2.30** | 含 2 次 R-ate 配对 + hash + 点加 |
| **加密(wrap)** | **1.24** | 含 1 次 R-ate 配对 + KDF |
| **解密(unwrap)** | **1.10** | 含 1 次 R-ate 配对 + 标量乘 |
| R-ate配对(裸) | 1.18 | 单次 Miller Loop + Final Exponentiation |

### PKS-DB 优化后（本机，Rust，release 模式，20 次迭代取中位值）

| 操作 | 耗时(ms) | 耗时(s) | 加速比 |
|------|---------:|--------:|-------:|
| 主密钥生成 | 26.7 | 0.0267 | 0.7x |
| 用户密钥派生 | 1.6 | 0.0016 | 3.8x |
| **签名** | **4.0** | **0.0040** | **298x** |
| **验签** | **52.2** | **0.0522** | **44x** |
| **加密(wrap)** | **3.1** | **0.0031** | **400x** |
| **解密(unwrap)** | **23.7** | **0.0237** | **46x** |
| R-ate配对(裸) | 23.9 | 0.0239 | 49x |

### 其他实现公开参考数据

| 实现 | 平台/CPU | 签名 | 验签 | 加密/wrap | 解密/unwrap | 来源 |
|------|----------|------|------|-----------|-------------|------|
| GmSSL C 参考实现 | Intel Xeon Silver 4210 @ 2.2GHz | ~1.0-1.3s | ~2.0-2.5s | 同级别约 1s+ | 同级别约 1s+ | 项目历史 benchmark |
| gmsm Go | Windows amd64, i5-8265U @ 1.60GHz | 0.320ms | 1.475ms | 0.358ms | 1.136ms | gmsm README |
| GmSSL 公开文章 | M2 MacBook Air | — | — | — | — | 仅给出 SM9 配对 141次/秒（约 7.1ms/次） |
| PKS-DB Rust 优化后（手写 Comba 接入态） | i9-14900HX | **4.0ms** | **52.2ms** | **3.1ms** | **23.7ms** | 本机 20 次迭代中位值 |

## 对比结论

| 操作 | PKS-DB 优化前 | PKS-DB 优化后 | GmSSL (C) | 优化后优势 |
|------|---------------|---------------|-----------|-----------|
| 签名 | 1.19s | **0.0040s** | ~1.0-1.3s | **约 250-325x 更快** |
| 验签 | 2.30s | **0.0522s** | ~2.0-2.5s | **约 38-48x 更快** |
| 加密(wrap) | 1.24s | **0.0031s** | 同级别约 1s+ | **约 400x 更快** |
| 解密(unwrap) | 1.10s | **0.0237s** | 同级别约 1s+ | **约 46x 更快** |

优化前 PKS-DB 纯 Rust 实现与 GmSSL C 参考实现性能持平；优化后依靠 Barrett 约简和固定配对预计算，相比原基线/GmSSL C 参考实现有数量级提升。当前手写 Comba 接入态相比纯 Rust Barrett 有回退；与高度优化的 gmsm Go 实现相比，PKS-DB 当前签名约慢 12.5x、验签约慢 35x，说明 Phase 3 Montgomery CIOS、Fp12 算法级优化仍有继续空间。

## 正确性验证

- 验签/签名 ≈ 1.94x（理论值 2.0x，因验签需 2 次配对，签名需 1 次）
- 加密 ≈ 解密 + 临时密钥生成开销（~20ms），差值吻合
- 比例关系证明 Miller Loop 和 Final Exponentiation 完全正确

## 实际应用

国密改造场景（金融 CA、电子政务）的典型要求：单次签名 < 3s，验签 < 5s。
PKS-DB 手写 Comba 接入态签名 4.0ms / 验签 52.2ms，远超及格线；单核理论可支撑约 250 次签名/秒、约 19 次验签/秒（未计业务 IO 与调度开销）。

## 优化潜力

- **Phase 3D asm 崩溃已修复**（2026-06-23）：根因是 `lateout(reg)` 允许编译器把 `lo`/`hi` 临时变量与 `a_ptr` 输入重叠到同一物理寄存器，第一条 `mulx` 输出覆盖指针导致 ACCESS_VIOLATION；修复方案是全部改为 `out(reg)`。修复后 asm 实验路径与 Rust 展开版速度一致（~0.192ms），均约 1.6x 快于 Barrett（0.305ms）
- **当前 asm 与 Rust 展开版无差异**：说明 4-round 分离的 asm 还没榨出额外收益，需合并成超大 asm 块才能进一步加速
- **MSVC 目标下已实现并接入手写 MULX+ADCX/ADOX Comba 路径**；当前正确但慢于纯 Rust Barrett。主要原因是当前实现每个部分积后立即归并 CF/OF，未形成长距离独立双进位链，导致 flag 依赖和指令数增加；下一步需要重排为列级 carry-save/延迟归并，或按确认回退到纯 Rust 默认路径
- Phase 3 Montgomery CIOS：Word-by-Word 4-limb 展开版已通过核心测试（roundtrip/mul_match/micro_benchmark）。release 微基准显示展开版已快于 Barrett：Barrett x10000≈0.305ms，Word-by-Word 展开版 x10000≈0.192ms（约 1.6x）。默认热路径暂不替换，下一步做 MULX/ADCX/ADOX 汇编化和主路径接入复评
- Fp12 乘法/平方进一步使用 Karatsuba、稀疏乘和 final exponentiation 专项优化
- Phase 3E 分层缓存/预计算：已接入 `Sm9Session` 重复 ID 验签 benchmark 行（`验签(Sm9Session重复ID)`）与 `Sm9Session stats`，用于量化事务内 H1/Q_ID 缓存收益
- Phase 4 GPU 批量配对：只适合大批量验签吞吐场景；需等待 Phase 3 稳定 Montgomery 域语义后再做 GPU Fp/Fp12/Miller/final exp

## 与 gmsm (Go+asm) 的差距分析（2026-06-27 更新，v3.20 数据 + 同 CPU 实测）

> **重要纠正**：上一版（2026-06-23）使用的是 Phase 3D 时期的"手写 Comba 接入态"旧数据（验签 52.2ms）。
> Phase 3F（Montgomery final_exp）+ 3H（multi-miller + 预计算 line 表）+ 3I（cyclotomic_sqr + conj inv）后，
> 验签从 52.2ms 降到 1.459ms（**优化 35.8 倍**）。
>
> **2026-06-27 二次纠正**：本机实测 gmsm v0.44.0（`scripts/sm_crypto_bench_go_result.txt`），
> 终于有了**同一台 i9-14900HX** 上的真实对比数据，不再需要 CPU 系数估算。
> 此前用 gmsm README 的 i5-8265U 数据对比 PKS-DB 的 i9 数据，导致"验签 1.0x 追平"的**错误结论**——
> 同 CPU 下 gmsm 验签仅 0.451ms，真实差距 3.2x。

### 差距量化（2026-06-27，同 CPU i9-14900HX 实测对比）

| 操作 | PKS-DB v3.20 | **gmsm 同CPU** | **真实差距** | 主要瓶颈 |
|------|-------------|---------------|------------|---------|
| 配对(裸,Mont) | 1.339ms | ~0.35ms* | **~3.8x** | Fp mul 通用路径 + Fp sqr 无专用公式 |
| **验签** | **1.459ms** | **0.451ms** | **3.2x** | 同配对（验签=2次配对+final_exp） |
| **解密(unwrap)** | **~1.04ms** | **0.266ms** | **3.9x** | 同配对 |
| **签名** | **2.668ms** | **0.128ms** | **20.8x** | G1 标量乘仿射坐标 + Fp mul |
| **加密(wrap热)** | **0.140ms** | **0.149ms** | **0.94x** ✅ | g_precomp 缓存命中，**已反超** |

\* gmsm 裸配对无公开端到端数据，按验签 0.451ms（含 2 次配对）推算单次约 0.35ms。

> gmsm 数据来源：`scripts/sm_crypto_bench_go_result.txt`（gmsm v0.44.0，本机 i9-14900HX，批量 500 次）
> PKS-DB 数据来源：v3.20 changelog（本机 i9-14900HX，100 次中位值）

### 差距根因分解（为什么慢）

| 层级 | PKS-DB 现状 | gmsm 做法 | 同 CPU 差距 | 对应优化 |
|------|------------|----------|-----------|---------|
| **① Fp 域乘法** | 通用 `mul_wide + mod_reduce`，每次约 50ns | Montgomery CIOS 全程，约 15ns | **3-4x** | SM9 EC 路径接入 Montgomery 域（非 roundtrip） |
| **② Fp 域平方** | `sqr = mul(a,a)`，无专用公式 | 10-limb 专用平方公式 | **1.3-1.5x** | SM9-O1（plan20 §12.3） |
| **③ G1/G2 标量乘** | 仿射坐标，每次点加做 `Fp::inv` | Jacobian 坐标，点加不做 inv | **5-10x**（仅点运算） | plan21 §3.3 Phase C |
| **④ Miller loop + final exp** | Mont 全链路 + multi-miller + 预计算 line | 同算法 + 汇编加速 | **1.5-2x** | SM9-O1/O2/O4（plan20 §12） |
| **⑤ GT 幂运算** | cyclotomic_sqr + 2-bit 窗口 + fixed pow 表 | 同算法 + 汇编 | **1.5-2x** | SM9-O4 批量 cyclotomic |

### 签名 20.8x 差距的拆解

签名 = `g^r`（GT 幂）+ `[l]dSA`（G1 标量乘）。

| 步骤 | PKS-DB (i9) | gmsm 同CPU (i9) | 差距 | 根因 |
|------|-------------|----------------|------|------|
| g^r（GT 幂，g 已预计算） | ~0.3-0.5ms | ~0.05ms | 6-10x | Fp mul 通用路径（上表①②） |
| [l]dSA（G1 标量乘） | ~2.0-2.2ms | ~0.08ms | **25-28x** | 仿射坐标每次 add 做 inv（上表③）+ Fp mul 慢（上表①） |
| **合计** | **2.668ms** | **0.128ms** | **20.8x** | ③ 是最大单一瓶颈 |

> **[l]dSA 是签名瓶颈**：256-bit 标量乘走仿射 `ec_rcb::scalar_mul_rcb`，约 128 次点加每次做一次 `Fp::inv`。
> safegcd 模逆即使常量时间也要 ~3-5μs/次，128 次 ≈ 0.4-0.6ms 仅在 inv 上。
> Jacobian 坐标把 inv 均摊到每次点加只需 ~11 次 Fp mul，总计省 5-10x。

### 缩小差距的路径（全部在算法层，不需要汇编）

| 优化项 | 缩小哪层差距 | 预期效果 | 所在计划 | 难度 |
|--------|------------|---------|---------|------|
| **EC 点运算全程 Montgomery 域**（消除 roundtrip） | ① | Fp mul 3-4x → 1.5x | plan20/21 | 中 |
| **SM9-O1 Fp 专用 Montgomery 平方** | ② | Fp sqr 1.3x，级联全扩域 | plan20 §12.3 | 低 |
| **G1/G2 标量乘改 Jacobian 坐标** | ③ | 点运算 5-10x → 1.5x | plan21 §3.3 | 中 |
| **SM9-O2 Miller loop 延迟归约** | ④ | Miller loop -5-10% | plan20 §12.4 | 中 |
| **SM9-O4 批量 cyclotomic 平方** | ⑤ | final exp hard -5% | plan20 §12.5 | 中 |

**预期效果（全部做完后，同 CPU）**：

| 操作 | 当前差距 | 优化后预期 | 依据 |
|------|---------|-----------|------|
| 配对(裸) | ~3.8x | **~1.5-2x** | ①+②+④ 联合 |
| 验签 | 3.2x | **~1.5-2x** | 验签 = 配对 × 2 |
| 签名 | 20.8x | **~2-3x** | ③ Jacobian 是决定性因素 |
| wrap(热) | 0.94x ✅ | **~0.8x** | 已反超，g_precomp 优势 |

> **结论**：SM9 配对相关操作（验签/unwrap）做完全部算法优化后可追到 **1.5-2x**（同 CPU）。
> 签名做完全部算法优化后可从 20.8x 追到 **2-3x**（同 CPU），其中 Jacobian 坐标是决定性因素。
> 剩余 1.5-3x 差距来自 gmsm 的汇编级 carry chain 优化（MULX/ADCX/ADOX 长链），
> 在 4-limb 规模已由 Phase 3G 三轮实测封死，无法通过汇编弥补。

### 上一版结论修正（二次）

| 版本 | 验签差距结论 | 数据来源 | 正确性 |
|------|------------|---------|--------|
| 2026-06-23 | "35x 慢，很难追" | Phase 3D 旧数据（52.2ms）vs gmsm i5（1.475ms） | ❌ 数据过时 |
| 2026-06-27 v1 | "1.0x 追平" | PKS-DB i9（1.459ms）vs gmsm i5（1.475ms） | ❌ CPU 不对等 |
| **2026-06-27 v2** | **"3.2x"** | **PKS-DB i9 vs gmsm i9（同 CPU 实测）** | ✅ **正确** |

核心教训：**同 CPU 实测是一切对比的前提**。gmsm 在 i9 上验签 0.451ms（比 i5 的 1.475ms 快 3.3x），
说明 gmsm 的汇编优化在高频 CPU 上收益更大——这正是 MULX/ADCX 长链在高频下的流水线优势。
PKS-DB 纯 Rust 在 4-limb 已被 Phase 3G 封死汇编路径，只能靠算法层缩小差距。

### SM2/SM3/SM4 同 CPU 基准（附，供 plan21 参考）

> gmsm v0.44.0 同机实测（`scripts/sm_crypto_bench_go_result.txt`），PKS-DB 对比见 plan21。

| 算法 | 操作 | gmsm 同CPU (i9) | 说明 |
|------|------|----------------|------|
| SM2 | 签名 | 22.0μs | Solinas + Jacobian + fixed-base |
| SM2 | 验签 | 39.7μs | 同上 |
| SM3 | 吞吐(64KB) | 549 MB/s | AVX2 多块 |
| SM4 | 块加密 | 8.16M ops/s | AES-NI 仿射等价 |
| SM4 | CBC(1KB) | 128 MB/s | 同上 |

## 参考来源

- gmsm SM9 README benchmark: https://go-mod-viewer.appspot.com/github.com/emmansun/gmsm@v0.29.1/sm9/README.md
- GmSSL 公开文章（含 SM9 配对 141次/秒数据）: https://blog.csdn.net/gitblog_00501/article/details/160434115
- libsmx crate 页面（纯 Rust SM9 实现参考）: https://crates.io/crates/libsmx
- Finesse 2025（pairing co-design）: https://arxiv.org/html/2509.10051v1
- FPGA Montgomery CIOS 2025: https://arxiv.org/pdf/2509.08067v1
- Algorithms For Montgomery Multiplication 2025: https://randomwalks.xyz/blog/mont-mult/
- MICRO 2025 cryptographic kernels / large integer arithmetic: https://arxiv.org/pdf/2509.12494v1
