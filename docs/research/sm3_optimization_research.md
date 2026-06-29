# SM3 优化顶论与实现调研报告

> **调研日期**：2026-06-29
> **调研目标**：为 PKS-DB SM3 纯 Rust 实现寻找可落地的优化技术，缩小/超越 Go gmsm（AVX2 汇编）的 1.3x 差距
> **适用场景**：纯 Rust + CPU（无 C/汇编依赖，无 GPU），x86_64 / ARM64 双平台
> **关联文档**：
> - 性能对比基线：[`sm_perf_comparison.md`](file:///f:/datachain/pks-db/docs/research/sm_perf_comparison.md)
> - 优化路线图：[`plans/plan21.md`](file:///f:/datachain/pks-db/plans/plan21.md) §5 SM3 优化方案

---

## 一、当前差距与优化空间

### 1.1 现状（v2，2026-06-28）

| 输入大小 | PKS-DB (MB/s) | gmsm (MB/s) | 差距 |
|---------|--------------|------------|------|
| 16B | 93.4 | 76.3 | PKS-DB 更快 |
| 64B | 198.1 | 404.4 | **2.0x** |
| 256B | 319.9 | 337.2 | 1.1x |
| 1KB | 380.4 | 439.4 | 1.2x |
| 16KB | 404.5 | 536.3 | 1.3x |
| 64KB | 404.3 | 549.3 | 1.4x |
| 1MB | 406.1 | 547.1 | **1.3x** |

### 1.2 gmsm 1.3x 优势的来源

gmsm 的优势**几乎全部来自 AVX2 SIMD**（单消息 W 扩展并行 + 寄存器级优化）。其标量路径与 PKS-DB 差距很小。因此：

- **纯标量优化天花板**：约 1.1-1.2x（消除分支 + 减少寄存器压力 + 零拷贝）
- **要真正缩小/超越 gmsm，必须上 AVX2 multi-buffer**

---

## 二、顶论与实现调研结果

### 2.1 HI-SM3 (JCST 2025-11, CCF-B / SCI) ⭐ 最有价值

- **论文**：Dong JK, Wu W, Lu S, et al. *HI-SM3: High-Performance Implementation of SM3 Hash Function on Heterogeneous GPUs*. **JCST 40(6): 1546-1562, 2025-11**. DOI: 10.1007/s11390-025-4285-7
- **成果**：RTX 4090 上 **454.74 GB/s**（是 OpenSSL 16 核 CPU 的 150x）；Hygon DCU 113.77 GB/s；比已知最快 GPU SM3 快 3.12x
- **GPU 路径不适用 PKS-DB**，但有一个**关键技术可迁移到 CPU**：

  > **合并消息扩展和压缩函数**：用 32 个字同时替代 W[68] + W'[64]，寄存器占用从 **528 字节 → 128 字节**（降 76%）

  这个思路对 CPU 标量实现同样有效。PKS-DB 当前 [`core.rs`](file:///f:/datachain/pks-db/src/crypto/sm3/core.rs) 预计算 `w[68]` + `w1[64]` = 132 个 u32 = 528 字节，完全可采纳此优化。

### 2.2 gmsm SM3 AVX2 (Wiki 2025) ⭐ 直接对标对象

- **来源**：[emmansun/gmsm SM3 性能优化 Wiki](https://github-wiki-see.page/m/emmansun/gmsm/wiki/SM3%E6%80%A7%E8%83%BD%E4%BC%98%E5%8C%96)（最后更新 2025-10）
- **内容**：AMD64 手写 ASM + AVX2 message expansion，4-way 并行
- 作者明确指出 SM3 与 SHA256 的两个关键差异：
  1. `W[i+3]` 依赖 `W[i]`，**不能一次生成 4 个 DWORDs**（但可生成 2 个）
  2. 比 SHA256 多算 4 个 DWORDs
- Wiki 公开了完整的 AVX2 SM3 message scheduler 汇编（`VPALIGNR`/`VPSLLD`/`VPSRLD`/`VPSHUFB`/`VPERM2I128`）
- **可直接迁移为 Rust `std::arch::x86_64` intrinsics**
- 作者原话："SM3 的第一版，比 SHA256 复杂，不知道有没有继续优化的空间" —— **说明 gmsm 的 SM3 AVX2 仍是初版，存在超越空间**

### 2.3 Intel SHA-256 Multi-buffer ⭐⭐ 高价值（可迁移到 SM3）

- **论文**：Guilford J, et al. *Fast SHA-256 Implementations on Intel Architecture Processors*. Intel 白皮书（multi-buffer crypto library for IPSec）
- **Linux Kernel 实现**：[crypto: SHA256 multibuffer implementation (lwn.net)](https://lwn.net/Articles/681476/)（2016 patch）
- **核心思想**：8 个独立消息块同时压缩（AVX2 256-bit = 8 个 u32 lane）
- **实测数据**：
  - Linux kernel：AVX2 多消息 **2.2x 提升**（vs 单消息 AVX2）
  - minio/sha256-simd AVX512（16 块并行）：**7.8x 提升**（448 → 3498 MB/s）
- **可迁移性**：SM3 的 FF/GG/P0/P1 都是逐字位运算，**天然适合 SIMD lane 并行**
- **适配场景**：PKS-DB 的 `smart_batch_hash` 是天然的 multi-buffer 入口

### 2.4 ARM NEON 4-way 并行（CSDN 2026-03）

- **来源**：[国密SM3 哈希吞吐量从 42MB/s 到 216MB/s — SIMD 向量化手记](https://blog.csdn.net/LiteCode/article/details/159295605)
- **成果**：ARM Cortex-A72 上 42 → 216 MB/s（5.14x）；AVX2 在 i7-11800H 上 295 MB/s
- **关键策略**：4 个独立消息块打包进 NEON 寄存器，同步执行消息扩展与压缩
- 与 multi-buffer 同思路，只是寄存器宽度不同（NEON 128-bit = 4 lane）

### 2.5 AVX512 通用哈希优化（c13n 2025-05）

- **来源**：[用 AVX512 指令集优化哈希算法](https://c13n.club/blog/2025-05-31/index.pdf)
- 提到 SM3 的"消息重排序可增强向量化效率"；VPGATHERDD / VPMADD52 / VPTESTLOG 指令
- **❌ 不推荐**：Windows Rust AVX512 intrinsics 支持差 + CPU 普及率低 + AVX512 会触发降频

### 2.6 SPHINCS⁺-SM3 on DCU（计算机研究与发展 2026-02）

- **论文**：宁一鸣, 董建阔, 等. *基于国产深度计算单元的 SPHINCS⁺-SM3 高性能优化*. 计算机研究与发展, 63(2): 405-418, 2026-02. DOI: 10.7544/issn1000-1239.202440789
- 后量子签名场景的 SM3 优化，主要在 DCU（国产 GPU）上
- **不适用 PKS-DB CPU 场景**，仅作参考

### 2.7 Hashing Multiple Messages with SM3 on GPU（Sci. China 2018）

- **论文**：Sun SZ, Zhang R, Ma H. *Hashing multiple messages with SM3 on GPU platforms*. Science China Information Sciences, 2018
- 最早的 SM3 GPU 多消息并行工作，per-thread-per-instance 模型
- **不适用 PKS-DB CPU 场景**，仅作历史参考

---

## 三、按 PKS-DB 适配度分级

### 3.1 评估矩阵

| Tier | 技术 | 预期收益 | 风险 | 平台 | 推荐 |
|------|------|---------|------|------|------|
| **T1** | ROTL_T_J 预计算表（Plan 21 R9） | ~1-2% | 零 | 全平台 | ✅ 已完成 |
| **T1** | 拆分 compress 前16/后48轮（消除 ff/gg 条件分支） | ~2-5% | 零 | 全平台 | ✅ 推荐 |
| **T1** | 即时算 `W'[j] = w[j] ^ w[j+4]`，删除 w1 数组（HI-SM3 启发） | ~3-5% | 零 | 全平台 | ✅ 推荐 |
| **T1** | `update()` 用 `try_into()` 零拷贝 cast 64B 块 | ~1-3% | 零 | 全平台 | ✅ 推荐 |
| **T2** | AVX2 单消息 W 扩展并行（gmsm 方案） | ~10-15% | 中 | x86_64 | ⚠️ 可选 |
| **T3** | **AVX2 8 块 multi-buffer（Intel SHA256 迁移）** | **大批量 2-4x** | 中 | x86_64 | ⭐ **强烈推荐** |
| ❌ | GPU（已有 `gpu` feature 路径） | — | — | — | 不做（已有） |
| ❌ | AVX512 | 边际收益低 | 高 | 少 | 不做 |

### 3.2 T1 标量优化详解（零风险速赢）

#### T1-1：ROTL_T_J 预计算表（已完成）

SM3 压缩函数每轮需要 `rotl(t_j, j%32)`。`t_j` 只有两个值，`j ∈ [0,64)`，共 64 种组合，可编译期全部预计算。

- 位置：[`optimization.rs`](file:///f:/datachain/pks-db/src/crypto/sm3/optimization.rs) `ROTATED_T_J`
- 收益：消除每轮 `j%32 + rotate_left` → 一次数组查表

#### T1-2：拆分 compress 循环为前 16 轮 + 后 48 轮

当前 [`core.rs:92`](file:///f:/datachain/pks-db/src/crypto/sm3/core.rs#L92) 的主循环每轮都判断 `j < 16` 来选择 FF/GG 分支。拆分后：
- 前 16 轮：FF = `x^y^z`，GG = `x^y^z`（无分支）
- 后 48 轮：FF = `(x&y)|(x&z)|(y&z)`，GG = `(x&y)|(!x&z)`（无分支）

消除 64 次条件分支。

#### T1-3：即时算 W'，删除 w1 数组（HI-SM3 启发）

当前预计算 `w1[64]` 占 256 字节栈空间。但 `w1[j] = w[j] ^ w[j+4]` 可在压缩循环内即时计算，无需预存。

- 收益：栈占用 528B → 272B（降 48%），缓存压力降低
- 来源：HI-SM3 论文 §3.3 "合并消息扩展和压缩"

#### T1-4：update() 零拷贝 cast

当前 [`hash.rs:66-69`](file:///f:/datachain/pks-db/src/crypto/sm3/hash.rs#L66) 每次都 `block.copy_from_slice()`。改为 `data[offset..offset+64].try_into()` 直接得到 `&[u8; 64]` 引用，零拷贝。

### 3.3 T3 AVX2 Multi-buffer 详解（高收益）

#### 核心思想（Intel SHA-256 multi-buffer）

```
传统：1 个消息块串行压缩 64 轮
multi-buffer：8 个独立消息块打包成 8 个 SIMD lane，同步压缩 64 轮
```

8 个消息块的状态 (A~H) 各占 1 个 lane，用 `__m256i`（256-bit = 8×u32）存储。
每条 `vpsubd` / `vpxor` / `vprold` 指令同时处理 8 个消息块的对应状态字。

#### 为什么 SM3 适合 multi-buffer

- FF/GG/P0/P1 都是**逐字位运算**，无跨字依赖，天然 SIMD 友好
- `wrapping_add` 对应 `VPADDD`，`xor` 对应 `VPXOR`，`rotl` 对应 `VPROLD`/`VPSLLD+VPSRLD+VPOR`
- 唯一复杂点：消息扩展 W 的 SIMD 化（gmsm Wiki 已给出参考汇编）

#### 预期收益

- 大批量（≥8 个消息）：**2-4x**（Intel SHA-256 multi-buffer 实测 2.2x，SM3 结构类似）
- 单消息：无收益（回退标量路径）
- 适配入口：`Sm3Hash::smart_batch_hash()` 已存在，天然适合

#### 实现风险

- 需要处理消息长度不齐 8 的倍数的尾部
- 需要 `is_x86_feature_detected!("avx2")` 运行时分发
- 代码复杂度较高（~300-400 行 intrinsics）

---

## 四、关键结论

1. **gmsm 的 1.3x 优势几乎全部来自 AVX2 SIMD**，其标量路径与 PKS-DB 差距很小。因此**纯标量优化天花板约 1.1-1.2x**（T1 全做完）。

2. **要真正缩小/超越 gmsm，必须上 AVX2 multi-buffer**（T3）：
   - gmsm 自己承认 SM3 AVX2 是"第一版，不知道有没有继续优化空间"
   - Intel SHA-256 multi-buffer 已证明 8 块并行可达 2.2x
   - PKS-DB 的 `smart_batch_hash` 是天然的 multi-buffer 入口

3. **HI-SM3 的"合并消息扩展+压缩"是跨平台都能用的好思路**（T1-3），可让寄存器压力降 48-76%，即使不上 SIMD 也有收益。

4. **不推荐 AVX512**：Windows Rust 支持差 + CPU 普及率低 + 触发降频。

---

## 五、建议执行路径

### Phase A：标量优化（零风险，全平台受益）

| 步骤 | 技术 | 预期累计收益 |
|------|------|------------|
| A1 | ROTL_T_J 预计算表 | ~1-2% |
| A2 | 拆分 compress 前16/后48轮 | ~3-5% |
| A3 | 即时算 W'，删 w1 数组 | ~5-8% |
| A4 | update() 零拷贝 cast | ~6-10% |

**Phase A 完成后预期**：1MB 吞吐 406 → ~440-450 MB/s，差距从 1.3x 缩小到 ~1.2x。

### Phase B：AVX2 Multi-buffer（高收益，x86_64 专属）

| 步骤 | 技术 | 预期收益 |
|------|------|---------|
| B1 | 实现 AVX2 8 块并行 compress | 大批量 2-4x |
| B2 | `smart_batch_hash` 接入 CPU 特性自动分发 | 自动选优 |

**Phase B 完成后预期**：大批量场景**追平甚至超越 gmsm AVX2**（因 gmsm SM3 AVX2 仍是初版）。

### 执行顺序建议

按 **A → B** 顺序推进：
1. Phase A 是 Phase B 的基础（拆分循环后更容易 SIMD 化）
2. Phase A 零风险，先拿稳收益
3. Phase B 收益最大但复杂度高，需要 Phase A 的代码结构铺垫

---

## 六、参考文献

1. Dong JK, Wu W, Lu S, et al. **HI-SM3: High-Performance Implementation of SM3 Hash Function on Heterogeneous GPUs**. *Journal of Computer Science and Technology*, 40(6): 1546-1562, 2025-11. (CCF-B, SCI) DOI: 10.1007/s11390-025-4285-7
2. **gmsm SM3 性能优化 Wiki**. emmansun/gmsm, 2025-10. https://github-wiki-see.page/m/emmansun/gmsm/wiki/SM3%E6%80%A7%E8%83%BD%E4%BC%98%E5%8C%96
3. Guilford J, et al. **Fast SHA-256 Implementations on Intel Architecture Processors**. Intel 白皮书 (multi-buffer crypto library for IPSec).
4. Dey M. **crypto: SHA256 multibuffer implementation**. Linux kernel patch, 2016. https://lwn.net/Articles/681476/
5. **sha256-simd: AVX512 8x improvement over AVX2**. minio/sha256-simd. https://github.com/minio/sha256-simd
6. **国密SM3 哈希吞吐量从 42MB/s 到 216MB/s — SIMD 向量化手记**. CSDN, 2026-03. https://blog.csdn.net/LiteCode/article/details/159295605
7. **国密SM3 算法汇编加速优化思路及开源代码实现**. CSDN, 2025-08. https://blog.csdn.net/openHiTLS/article/details/150451395
8. Sun SZ, Zhang R, Ma H. **Hashing multiple messages with SM3 on GPU platforms**. *Science China Information Sciences*, 2018.
9. 宁一鸣, 董建阔, 等. **基于国产深度计算单元的 SPHINCS⁺-SM3 高性能优化**. *计算机研究与发展*, 63(2): 405-418, 2026-02.
10. **用 AVX512 指令集优化哈希算法**. c13n.club, 2025-05. https://c13n.club/blog/2025-05-31/index.pdf
