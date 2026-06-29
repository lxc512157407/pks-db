# Rust 高效加密汇编方法论调研（2025-2026）

> **文档目的**：调研在不破坏 Rust 内存安全/常量时间/跨平台前提下，如何用汇编与 intrinsics 高效实现加密算法。**适用对象：PKS-DB 的 SM1–SM9 全部国密算法**（当前与 gmsm/OpenSSL 等差距的一个主因是"都没上汇编"）。
>
> **创建日期**：2026-06-29
> **关联文档**：
> - [sm_perf_comparison.md](file:///f:/datachain/pks-db/docs/research/sm_perf_comparison.md)（性能差距实测）
> - [plans/plan21.md](file:///f:/datachain/pks-db/plans/plan21.md)（SM2/SM3/SM4 优化方案）
> - [gmsm_go_asm_analysis.md](file:///f:/datachain/pks-db/docs/research/gmsm_go_asm_analysis.md)（gmsm 汇编对照）

---

## 0. TL;DR — 先纠正一个关键误区

**此前的判断"plan20 §4.6 封死了手写 asm（MSVC 无内联汇编）"是错的。** 它把 **MSVC C/C++ 编译器**的限制误套到了 Rust 上：

- MSVC 的 C/C++ 前端确实没有内联汇编（64-bit），但 **Rust 不走 MSVC 前端**，它走 **LLVM 后端**。
- 在 `x86_64-pc-windows-msvc` target 上，Rust 完全支持汇编（[Rust Reference — Inline assembly](https://rustwiki.org/en/reference/inline-assembly.html)）：
  - `core::arch::asm!` — 函数级内联汇编，稳定于 x86/x86_64/ARM/AArch64/RISC-V/LoongArch
  - `core::arch::global_asm!` — 模块级汇编（可写整函数，等同 OpenSSL 的 `.S` 文件）
  - `std::arch::x86_64` intrinsics + `#[target_feature(enable = "avx2,bmi2,adx")]`
  - `is_x86_feature_detected!("avx2")` 运行时 CPU 特性检测与自动分发

**结论**：PKS-DB 的 SM1–SM9 全部**可以**上汇编/intrinsics，且不破坏 windows-msvc 构建。这是与 gmsm/OpenSSL 性能差距的**可修复根因**，不是天花板。

---

## 1. 学术论文（2025-2026，Rust + 加密汇编方向）

该细分领域学术论文稀少（绝大多数成果以 crate + 博客形式发布），但有以下硬核论文：

### 1.1 唯一直接相关学术论文：CLAMS（ACM PLOS 2025-10）

**Caspin, Pimpalkhare, Levy — "From Rust Till Run: Extending Memory Safety From Rust to Cryptographic Assembly"**（Princeton University，ACM PLOS '25, Oct 2025）

| 维度 | 内容 |
|------|------|
| **核心问题** | 加密代码为控制时序/性能常用手写汇编，但从内存安全的 Rust 调用汇编会引入 unsafe，破坏 Rust 的安全保证 |
| **方法 CLAMS** | 用**符号执行 + model checking** 在**编译期**验证加密汇编满足内存安全约束（约束直接来自 Rust 类型系统） |
| **接口** | 过程宏：开发者把 safe Rust 类型映射到寄存器，定义输入/输出的前置条件 |
| **性能** | 编译开销 <100ms，运行时**零开销**；支持对无界输入缓冲的循环验证 |
| **可验证目标** | 已验证主流开源加密库的汇编（OpenSSL/BoringSSL 衍生） |
| **对 PKS-DB 的价值** | 若引入汇编路径，CLAMS 是"汇编内存安全 CI 检查"的候选工具；当前可先不上 CLAMS，但应记下"汇编需配套验证"原则 |

论文链接：[ACM DL 10.1145/3764860.3768333](https://dl.acm.org/doi/pdf/10.1145/3764860.3768333)

### 1.2 标量分解加速（TCHES 2025，curve25519 实证）

**HEEA Scalar Decomposition**（IACR TCHES 2025）

- 把 256-bit 标量 h 分解为 `(ρ, τ, flip_h)`，其中 ρ ≡ ±τ·h (mod ℓ)，**ρ 和 τ 都 ≤128-bit**
- 验签 `sB = R + hA` 改写为 4-point MSM（两点 128-bit 标量 + 两点 256-bit 标量）
- **实测验证加速 ~15%**（已被 `solana-ed25519` 0.1.0 Rust crate 实装，2026-05）
- **SM2 适用性**：SM2 验签同样是 `sG + tP` 的双标量乘，理论上可用同法降为半标量 MSM，但 SM2 没有 curve25519 的 GLV 自同态（见 [sm_perf_comparison.md §10.1](file:///f:/datachain/pks-db/docs/research/sm_perf_comparison.md)），HEEA 的 128-bit 分解仍可独立受益（点倍次数减半）

论文链接：[TCHES 2025](https://tches.iacr.org/index.php/TCHES/article/view/11971)

### 1.3 常量时间汇编的 LLVM 陷阱（RustCrypto cmov，含 RUSTSEC-2026-0003）

**RustCrypto `cmov` crate**（2025-2026）

- 用 `asm!` **黑盒**实现 CMOV（x86）/ CSEL（aarch64）常量时间选择
- **对抗 LLVM 的 `x86-cmov-conversion` pass**——该 pass 会把 cmov 优化回 branch，破坏常量时间
- 历史事故：[RUSTSEC-2026-0003](https://rustsec.org/advisories/RUSTSEC-2026-0003.html)（ARM32 非常量时间代码生成）、[GHSA-3rjw-m598-pq24](https://github.com/RustCrypto/utils/security/advisories/GHSA-3rjw-m598-pq24)（ARM64 高位寄存器错误）
- **教训**：**凡涉及秘密的汇编块，必须用 `asm!` + `options(pure, nomem, preserves_flags)` 黑盒化**，不能依赖 LLVM 的"智能"优化

crate 链接：[docs.rs/cmov](https://docs.rs/cmov/latest/cmov/)

---

## 2. Rust 加密库的高效汇编方法论（工业实践）

工业实践比论文更系统，主要来自 RustCrypto / dalek-cryptography / ring / aws-lc-rs 等头部 crate 的设计与文档。

### 2.1 多后端架构（curve25519-dalek 模式）⭐ 推荐主线

**核心思想**：同一算法提供多个后端，运行时按 CPU 特性自动分发。

| 后端 | 选择条件 | 实现 | 用途 |
|------|---------|------|------|
| `serial` | 自动回退 | 纯 Rust 标量，64-bit word | 兜底，所有平台 |
| `simd` / AVX2 | x86_64 + `is_x86_feature_detected!("avx2")` | `#[target_feature(enable="avx2")]` 4-wide 并行 | 主性能档 |
| `simd` / NEON | aarch64 | `#[target_feature(enable="neon")]` | ARM 性能档 |
| `fiat` | 可选 | 形式化验证的域算术（Fiat-Crypto） | 高保障场景 |
| `cuda` | 可选（`curve25519-cuda`） | GPU MSM via SPPARK/BLST | 大批量 |

**典型代码骨架**（PKS-DB 可直接套用到 SM2）：

```rust
// 公开 API：运行时分发
pub fn scalar_mul(k: &Scalar, p: &Point) -> Point {
    #[cfg(any(target_arch = "x86", target_arch = "x86_64"))]
    {
        if is_x86_feature_detected!("avx2") {
            return unsafe { scalar_mul_avx2(k, p) };
        }
    }
    scalar_mul_serial(k, p)  // 标量兜底
}

// AVX2 后端：编译期 target_feature + unsafe
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,bmi2,adx")]
unsafe fn scalar_mul_avx2(k: &Scalar, p: &Point) -> Point {
    use core::arch::x86_64::*;
    // _mm256_* intrinsics → LLVM 生成 VPGATHERDD / VPMULLQ
}
```

**参考实装**：[curve25519-dalek](https://github.com/dalek-cryptography/curve25519-dalek)、`solana-ed25519`

### 2.2 四种汇编集成模式（按"安全 ↔ 高效"排序）

| 模式 | API | 优点 | 缺点 | 典型场景 |
|------|-----|------|------|---------|
| **M1: `#[target_feature]` + intrinsics** ⭐ | `_mulx_u64` / `_addcarryx_u64` / `_mm256_*` | 类型安全、LLVM 调度优化、跨平台 | 受限于已暴露的 intrinsics | 域算术、SIMD（最常用） |
| **M2: `asm!` 黑盒内联** | `core::arch::asm!` | 防 LLVM cmov→branch、精确控制 | 需手写 operand/clobber | 常量时间选择、关键路径 |
| **M3: `global_asm!` 整函数** | `core::arch::global_asm!` | 可移植 OpenSSL `.S` 文件、完全控制 | 最高维护成本 | 移植成熟汇编、Strasbourg 级优化 |
| **M4: FFI 到 C/汇编** | `extern "C"` + `build.rs` | 直接复用 OpenSSL/ring 代码 | 引入 C 工具链依赖、最大体积 | ring/aws-lc-rs 路线 |

**PKS-DB 建议**：优先 M1，常量时间处用 M2，远期需要顶级性能时局部用 M3，**避免 M4**（违反"纯 Rust"定位）。

### 2.3 关键 intrinsics 速查（x86_64）

| 操作 | intrinsic | 生成的指令 | 加密用途 |
|------|-----------|-----------|---------|
| 无进位 64×64→128 宽乘 | `_mulx_u64(a, b, &hi)` | `MULX` | Fp 乘法（SM2/SM9） |
| 带进位加 | `_addcarryx_u64(cf, a, b, &out)` | `ADCX` | 多 limb 加法 |
| 带进位溢出加 | `_addcarry_u64(cf, a, b, &out)` | `ADOX` | 同上（与 ADCX 配对，2 路并行进位） |
| AES 最后一轮 | `_mm_aesenc_last_si128` | `AESENCLAST` | SM4 仿射等价（与 AES S-box 共享） |
| AES-NI 全轮 | `_mm_aesenc_si128` | `AESENCC` | SM4 流水线 |
| 8-way gather | `_mm256_i32gather_epi32` | `VPGATHERDD` | SM4 T-table 8 块并行（PKS-DB v5 已用） |
| 字节 shuffle | `_mm_shuffle_epi8` | `PSHUFB` | SM3/SM4 字节重排 |
| 无分支条件选择 | `asm!("cmovz {0},{1}", ...)` | `CMOVZ` | 常量时间表查表（防缓存时序） |

### 2.4 aarch64 对应指令

| 操作 | 指令 | 用途 |
|------|------|------|
| 64×64→128 宽乘 | `UMULH` + `MUL` | Fp 乘法 |
| 标量 AES | `AESE` / `AESD` / `AESMC` | AES-NI 等价（ARMv8 Crypto Extensions） |
| SHA-256 加速 | `SHA256H` / `SHA256H2` / `SHA256SU0` / `SHA256SU1` | SM3 可借鉴（结构不同，需适配） |
| 条件选择 | `CSEL` | 常量时间 |
| SIMD | NEON `vdupq_n_u32` / `vmlaq_u32` | 4-way 并行 |

**Rust 1.91（2025-10）已将 `aarch64-pc-windows-msvc` 升至 Tier 1**，ARM Windows 上汇编路径也畅通。

---

## 3. 对 PKS-DB SM1–SM9 的具体落地建议

### 3.1 优先级矩阵

| 算法 | 当前差距 | 推荐 asm 路线 | 模式 | 预期收益 | 难度 | 参考实现 |
|------|---------|-------------|------|---------|------|---------|
| **SM4 块加密** | 80x（bitsliced） | **AES-NI 仿射等价**（`AESENCLAST`）或 AVX2 gather（v5 已有 ~487 MB/s） | M1 | **10–170x** | 中 | gmsm、[gmcrypto-simd](https://crates.io/crates/gmcrypto-simd) |
| **SM4 CBC/GCM** | 65x | AVX2 gather + CLMUL（GCM GHASH） | M1 | 5–10x | 中 | gmsm |
| **SM3 大批量** | 1.3x | **AVX2 4-way 消息扩展**（YMM 一次算 4 个 W） | M1 | ~1.5x（仅大批量） | 中 | gmsm wiki |
| **SM2 Fp 域算术** | mod_reduce 占 44% | **`mulx_u64` + `addcarryx_u64` + `addcarry_u64`** 替代 schoolbook | M1 | Fp mul **1.3–1.5x** | 低 | curve25519-dalek 后端 |
| **SM2 标量乘** | 174x（签名） | **AVX2 2-way Co-Z 阶梯**（Huang-Liu-Hu-Großschädl ACISP 2020） | M1+M2 | 标量 mul **~2x** | 高 | ACISP 2020 论文 |
| **SM2 常量时间查表** | 安全前提 | **`asm!` cmov 黑盒**（防 LLVM cmov→branch） | M2 | 解锁固定基表用于秘密标量 | 低 | RustCrypto cmov |
| **SM9 Fp2 乘法** | 5.5x | **Karatsuba + AVX2**（4-limb 并行） | M1 | ~1.5x | 中 | mcl/blst |
| **SM9 配对 Miller** | 5.5x | line 函数 AVX2 化 | M3 | ~1.3x | 高 | mcl |
| **SM2/SM9 模逆** | safegcd 已优化 | **`asm!` divstep 批量**（62 步合并） | M2 | ~1.5x | 中 | crypto-bigint safegcd |

### 3.2 三层架构模板（PKS-DB 推荐）

```rust
// src/crypto/sm2/backend/mod.rs
pub fn scalar_mul(k: &U256, p: &EcPoint) -> EcPoint {
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("bmi2") {
            return unsafe { backend::avx2::scalar_mul(k, p) };
        }
    }
    #[cfg(target_arch = "aarch64")]
    {
        if std::arch::is_aarch64_feature_detected!("neon") {
            return unsafe { backend::neon::scalar_mul(k, p) };
        }
    }
    backend::serial::scalar_mul(k, p)  // 纯 Rust 兜底
}

mod backend {
    pub mod serial;   // 当前实现（标量）
    #[cfg(target_arch = "x86_64")]
    pub mod avx2;     // 新增：AVX2/BMI2/ADX
    #[cfg(target_arch = "aarch64")]
    pub mod neon;     // 新增：NEON
}
```

**关键约束**（铁律级）：
1. **AVX2/NEON 后端必须配套标量兜底**——CPU 不支持时不可 panic
2. **涉及秘密的汇编块用 `asm!` 黑盒**（防 LLVM 优化破坏常量时间）
3. **每个 asm 路径必须有 KAT 回归**（GB/T 32918.5 / GB/T 32907 / GB/T 32905 测试向量）
4. **CI 矩阵**：必须在无 AVX2 的 runner（如 `-C target-feature=-avx2`）上跑通，验证兜底路径

### 3.3 安全红线（常量时间）

| 场景 | 要求 | 工具 |
|------|------|------|
| 秘密标量 k 的标量乘 | 必须恒时 | `asm!` cmov + 固定基表全表扫描 |
| 秘密相关的分支 | 禁止 | 改用位掩码 + `asm!` 黑盒 cmov |
| 查表索引含秘密 | 禁止 `table[secret_idx]` | 全表 cmov 选择（OpenSSL `ecp_nistz256_select` 模式） |
| 验证 | CI 必须跑 | [dudect](https://github.com/oreparod/dudect-rs) 或 [dudect-bencher](https://crates.io/crates/dudect-bencher) |

---

## 4. Rust 加密汇编的常见陷阱（避坑清单）

| 陷阱 | 后果 | 规避 |
|------|------|------|
| LLVM 把 `cmov` 优化成 `branch` | 破坏常量时间 → 侧信道泄漏 | 用 `asm!` 黑盒 + `options(preserves_flags)` |
| `unsafe` 汇编调用未声明 clobber | 寄存器污染 → 间歇性错误结果 | 完整声明 `clobber_abi("C")` 或显式 `out(reg) _` |
| `target_feature` 函数从 safe fn 调用 | UB（CPU 不支持时） | 必须 `unsafe fn` + 运行时检测 |
| 跨平台假设 endianness | ARM/x86 字节序差异 → 结果错 | 用 `to_le_bytes` / `from_le_bytes` 显式转换 |
| SIMD 对齐 | `__m256i` 需 32-byte 对齐 | 用 `#[repr(align(32))]` 包装 |
| 汇编内引用栈变量 | `nostack` 选项撒谎 → 栈破坏 | 不确定时**不加** `nostack` |
| 全局汇编 `global_asm!` 符号名冲突 | 链接错误 | 用 `mangle!` 或显式 `.global` 命名 |

---

## 5. 候选 crate 依赖（可直接引入，避免重复造轮子）

| crate | 用途 | 状态 |
|-------|------|------|
| [`cpufeatures`](https://crates.io/crates/cpufeatures) | 跨平台 CPU 特性检测（RustCrypto 维护） | 成熟，推荐 |
| [`cmov`](https://docs.rs/cmov) | 常量时间 CMOV/CSEL（RustCrypto） | 成熟，但注意 RUSTSEC 历史 |
| [`crypto-bigint`](https://docs.rs/crypto-bigint) | 含 safegcd 模逆、Montgomery、U256/U512 | 成熟，可作为参考或直接用 |
| [`gmcrypto-simd`](https://crates.io/crates/gmcrypto-simd) | Rust AVX2+NEON packed bitsliced SM4 | 直接参考 SM4 bitslice |
| [`dudect-bencher`](https://crates.io/crates/dudect-bencher) | 常量时间验证 benchmark | CI 必备 |

> **决策原则**（铁律：禁止重复造轮子）：能直接用成熟 crate 的，不要自己写汇编。例如 SM4 AVX2 优先参考 `gmcrypto-simd`，safegcd 优先参考 `crypto-bigint`。

---

## 6. 推荐的 PKS-DB 落地路线图

按 ROI 与风险排序（结合 [sm_perf_comparison.md](file:///f:/datachain/pks-db/docs/research/sm_perf_comparison.md) v2 实测）：

```
阶段 0（基础设施，~2h）:
  [ ] 引入 cpufeatures + dudect-bencher 依赖
  [ ] 在 src/crypto/ 下建立 backend/ 三层目录骨架
  [ ] CI 增加 -C target-feature=-avx2 的兜底路径测试

阶段 1（SM4，ROI 最高）:
  [ ] SM4 AES-NI 仿射等价（块加密 10–170x）
      参考：gmsm、Intel 专利、arXiv:2411.12360
  [ ] SM4 AVX2 gather 已有 v5，补 CLMUL GHASH（GCM 模式）

阶段 2（SM2 域算术）:
  [ ] Fp mul/sqr 切到 mulx_u64 + addcarryx_u64 + addcarry_u64
      预期：Fp mul 1.3–1.5x（配合 sm_perf_comparison.md §10 T1 Solinas 约简）
  [ ] asm! 黑盒 cmov，解锁固定基 comb 表用于秘密标量 k
      （这是签名 +241% 的关键，见 sm_perf_comparison.md §10.2 T10）

阶段 3（SM3）:
  [ ] AVX2 4-way 消息扩展（大批量 1.5x）

阶段 4（SM2/SM9 标量乘，高难度）:
  [ ] AVX2 2-way Co-Z 阶梯（参考 ACISP 2020）
  [ ] SM9 Fp2 Karatsuba + AVX2

阶段 5（验证与加固）:
  [ ] CLAMS 接入（汇编内存安全编译期验证）
  [ ] dudect-bencher CI 全量常量时间验证
```

**预期终态**（阶段 1–4 全落地）：
- SM4 块加密：487 MB/s（v5）→ ~900 MB/s（AES-NI），**超越 gmsm 7x**
- SM2 签名：2.792ms → ~0.05–0.1ms，差距 174x → **~3–6x**（逼近 gmsm）
- SM2 验签：0.148ms → ~0.04–0.06ms，差距 3.9x → **~1–1.5x**（持平 gmsm）
- SM3 1MB：2.48ms → ~1.7ms，差距 1.3x → **~1.0x**
- SM9 签名：1.87ms → ~0.5ms，差距 5.5x → **~1.5–2x**

---

## 7. 参考资料

### 论文
- Caspin, Pimpalkhare, Levy. **From Rust Till Run: Extending Memory Safety From Rust to Cryptographic Assembly (CLAMS)**. ACM PLOS '25, 2025-10. [PDF](https://dl.acm.org/doi/pdf/10.1145/3764860.3768333)
- **HEEA Scalar Decomposition**. IACR TCHES 2025. [链接](https://tches.iacr.org/index.php/TCHES/article/view/11971)
- Huang, Liu, Hu, Großschädl. **Parallel Implementation of SM2 ECC on Intel Processors with AVX2**. ACISP 2020. [PDF](https://orbilu.uni.lu/bitstream/10993/46416/1/ACISP2020.pdf)

### 工业实现
- [curve25519-dalek](https://github.com/dalek-cryptography/curve25519-dalek) — 多后端架构范本
- [solana-ed25519](https://docs.rs/crate/solana-ed25519/0.1.0) — HEEA 标量分解 Rust 实装
- [ring](https://github.com/briansmith/ring) — 加密库架构参考
- [aws-lc-rs](https://crates.io/crates/aws-lc-rs) — ring 兼容、AWS-LC 后端
- [rscrypto v0.5](https://crates.io/crates/rscrypto) — 纯 Rust 加密，5796 benchmark 中 1.75x 几何均值加速
- [gmcrypto-simd](https://crates.io/crates/gmcrypto-simd) — Rust AVX2+NEON SM4
- [crypto-bigint safegcd 源码](https://docs.rs/crypto-bigint/0.7.0-rc.6/src/crypto_bigint/modular/safegcd.rs.html)
- [cmov crate](https://docs.rs/cmov/latest/cmov/)

### Rust 官方文档
- [Rust Reference — Inline assembly](https://rustwiki.org/en/reference/inline-assembly.html)
- [core::arch 模块文档](https://dev-doc.rust-lang.org/stable/core/arch/)
- [Rust 1.91.0 Release Notes](https://blog.rust-lang.org/2025/10/30/Rust-1.91.0/)（aarch64-pc-windows-msvc Tier 1）

### 安全与验证
- [RUSTSEC-2026-0003](https://rustsec.org/advisories/RUSTSEC-2026-0003.html) — cmov ARM32 非常量时间事故
- [GHSA-3rjw-m598-pq24](https://github.com/RustCrypto/utils/security/advisories/GHSA-3rjw-m598-pq24) — cmov ARM64 高位寄存器错误
- [dudect-rs](https://github.com/oreparod/dudect-rs) — 常量时间验证
- [x86-cmov-conversion pass 分析](https://dsprenkels.com/cmov-conversion.html)

### 博客与教程
- [How to Use Inline Assembly in Rust](https://www.rustfaq.org/en/how-to-use-inline-assembly-in-rust/)
- [cargo-xwin](https://github.com/rust-cross/cargo-xwin) — 交叉编译到 windows-msvc
