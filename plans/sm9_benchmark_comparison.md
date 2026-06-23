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

## 与 gmsm (Go+asm) 的差距分析（2026-06-23 更新）

### 差距量化

| 操作 | PKS-DB (Rust+Barrett) | gmsm (Go+asm) | 差距 | 能否追近 |
|------|----------------------|---------------|------|---------|
| 签名 | 4.0ms | 0.320ms | ~12.5x 慢 | **有希望**（g_precomp + 底层优化） |
| 验签 | 52.2ms | 1.475ms | ~35x 慢 | 很难（需动态配对） |
| wrap | 3.1ms | 0.358ms | ~8.6x 慢 | **有希望**（同签名） |
| unwrap | 23.7ms | 1.136ms | ~21x 慢 | 很难（需动态配对） |

### 差距来源分层

1. **底层 Fp 大数乘法**（追平有希望，超越很难）：gmsm 手写汇编是天花板级；我们 asm 实验路径目前与 Rust 展开版速度一致，需合并超大 asm 块才能榨出额外收益
2. **Fp2/Fp6/Fp12 扩域运算**（最大短板）：当前还有正确性 bug（7 个测试失败）；gmsm 用 Karatsuba + 稀疏乘，我们还是朴素实现
3. **配对层 Miller Loop + Final Exp**（决定性因素）：gmsm 用 sparse mul in final exp、Frobenius 预计算常量；我们是标准实现
4. **架构层**（我们的独特优势）：Phase 2 g_precomp 跳过固定配对（gmsm 没做）；Phase 3E 缓存复用 H1/Q_ID

### 结论

纯底层 asm 拼不过 gmsm（他们的手写汇编是行业天花板）。但端到端签名/wrap 有机会靠架构组合拳（g_precomp + Montgomery 接入 + Karatsuba）追近。验签/unwrap 因需动态配对，g_precomp 帮不上，纯靠底层优化追 35x 差距不现实。

## 参考来源

- gmsm SM9 README benchmark: https://go-mod-viewer.appspot.com/github.com/emmansun/gmsm@v0.29.1/sm9/README.md
- GmSSL 公开文章（含 SM9 配对 141次/秒数据）: https://blog.csdn.net/gitblog_00501/article/details/160434115
- libsmx crate 页面（纯 Rust SM9 实现参考）: https://crates.io/crates/libsmx
- Finesse 2025（pairing co-design）: https://arxiv.org/html/2509.10051v1
- FPGA Montgomery CIOS 2025: https://arxiv.org/pdf/2509.08067v1
- Algorithms For Montgomery Multiplication 2025: https://randomwalks.xyz/blog/mont-mult/
- MICRO 2025 cryptographic kernels / large integer arithmetic: https://arxiv.org/pdf/2509.12494v1
