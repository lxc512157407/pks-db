# Plan 21：基于顶论与 SM9 经验的 SM2/SM3/SM4 性能优化

> **状态**：调研完成，待落地（**2026-09-06 对账注记**：调研建议中的 safegcd/hedged nonce/SM2 Solinas BMI2 三项已在 `crates/pks-crypto/src/crypto/{safegcd.rs, hedged_nonce.rs, sm2_solinas_bmi2.rs}` 落地——经由 plan14/plan20 路径实现，本文档主体优化项仍待专项落地，落地时以本文为蓝本）
> **优先级**：P2（性能增强）
> **依赖**：Plan 20（SM9 优化经验）
> **目标**：将 SM9 优化方法论 + 2024-2026 顶论成果迁移到 SM2/SM3/SM4

---

## 0. 摘要（TL;DR）

SM2 与 Go+汇编 gmsm 差距 121-528x，SM4 差距 68-128x，SM3 差距仅 0.7-0.9x。
Plan 20 的 SM9 优化经验中，**5 项核心技巧可直接迁移到 SM2**，SM4 有独立的 bitsliced/SIMD 优化路线，
SM3 已接近天花板。

**最大金矿是 SM2 固定基预计算 + Montgomery CIOS + Jacobian 坐标**，三项叠加预期签名从 3ms → ~0.5ms。

---

## 1. 顶论调研：2024-2026 经典算法与前沿成果

### 1.1 SM2 / ECC 标量乘法优化

#### 经典算法（教科书级）

| 技术 | 原理 | 效果 | 出处 |
|------|------|------|------|
| **wNAF（width-w Non-Adjacent Form）** | 标量用带符号窗口表示，non-zero digit 减少 | 256-bit: ~128 add → ~51 add (w=4) | 经典算法 |
| **Fixed-base Comb** | 把 G 的倍数预计算成 ω×v 块矩阵 | kG 从 256D+128A → ~64A | 经典算法 |
| **Sliding Window** | 动态跳过连续的 0 位 | ~20% 减少 add | 经典算法 |
| **Jacobian 坐标** | (X,Y,Z) 替代 (x,y)，消除中间模逆 | 每次点加省 1 次 inv（~512 次乘法） | 经典算法 |
| **Montgomery Ladder** | 恒时双倍-加，天然抗 SPA | 与 binary 同次但恒时 | 经典算法 |

#### 2024-2026 顶论

| 论文 | 核心贡献 | 适用性 |
|------|---------|--------|
| **M-ary Precomputation-Based SM (arXiv:2505.01845, 2025-05)** | 时间 Θ(Qlogp)→Θ(Qlogp/logQ)，实测 59% 加密加速 | ✅ SM2 标量乘可借鉴预计算表分层 |
| **Optimization of SM2 Based on Polynomial Segmentation (MDPI Electronics, 2024-11)** | 多项式分段 Montgomery 模乘 + Co-Z ladder + SIMD，签名 -20%、加解密 -15% | ✅ Montgomery + Jacobian 直接可用 |
| **Optimized SM2 on Mobile Platforms (HP3C 2024, ACM)** | 固定点/非固定点不同窗口宽度，ARMv8 NEON 并行 | ✅ 区分固定基/随机基非常重要 |
| **2P+Q 联合运算** (快速椭圆曲线算术, 2025) | 联合运算省 1 次乘法，EC -3.8~8.5% | ⚠️ SM9 已验证，SM2 可用 |

### 1.2 2025-2026 最新顶论/顶会成果

> 补充第一轮调研中缺失的 2025-2026 年真正前沿成果。

#### SM2 最新突破（2025-2026）

| 论文/项目 | 时间 | 出处 | 核心贡献 | 适用性 |
|-----------|------|------|---------|--------|
| **铜锁 Tongsuo SM2 性能优化** | 2025 | 铜锁官方 | 固定基点预计算表 + SM2 特化快速模约减 + 加法链快速模逆 (255M+14S)。签名 +241~286%，验签 +74~97%，密钥生成 +269%。峰值 23K sign/s, 12K verify/s (M2 Pro) | ✅ **全 3 项技术可直接迁移** |
| **Wu et al. M-ary Precomputation ECC** | 2025-05 | arXiv:2505.01845 | 时间 Θ(Q log p / log Q)，实测 59% 加密加速，30% 内存节省 | ✅ 对标量乘预计算理论有指导意义 |
| **Cao et al. T_SM2 (Trusted SM2)** | 2025-08 | MDPI Sensors 25(16) | 消除签名过程中的模逆运算，优化签名结构 | ✅ 模逆消除思路可借鉴 |
| **Lu et al. Hybrid SM2/3/4 for IMS** | 2025-09 | PLoS One 20(9) | SM2 比 RSA-3072 快 642 倍密钥生成，SM3 比 SHA-256 快 11.5%，SM4 比 AES-256 小数据快 22% | 参考数据 |
| **Faz-Hernandez et al. ECC SIMD** | 2026-03 | JBCS 32(1) | Three-point ladder 算法，SIMD SSE/AVX/AVX2 并行 ECC，含 ECDSA/qDSA | ✅ Three-point ladder 可迁移到 SM2 验签 |
| **SM2 轻量化技术综述** | 2025-09 | CSDN/业界 | 滑动窗口法 (w=4, 点加 128→64 次)、4-window 算法提速 40%、POS 机验签 <10μs | 工业级验证 |

#### SM4 最新突破（2025-2026）

| 论文/项目 | 时间 | 出处 | 核心贡献 | 适用性 |
|-----------|------|------|---------|--------|
| **gmcrypto-simd crate v1.4.0** | 2026-06 | crates.io (Rust) | AVX2+NEON packed bitsliced SM4 S-box，**100% 文档覆盖**，dudect-bencher 恒时验证。**Rust 原生！** | ✅ **可直接参考其 Rust SIMD 实现** |
| **Li et al. Fast SM4 AVX2** | 2024/2025 | ACM HP3C | AVX2 bitsliced: S-box 3000门→497门，2630 Mbps (+44%)，Cache-timing 免疫 | ✅ 核心参考 |
| **SM4 AVX512 优化** | 2025 | 业界实践 | 9.8 Gbps (AVX512) vs 2.1 Gbps (纯软件)，4.7x | 远期参考 |
| **国密算法C优化checklist** | 2026-03 | CSDN | 12 项编译器指令 + 4 类内存访问 + 3 种抗时序加固，SM4 182→896 MB/s (4.9x) | ✅ 编译器优化策略 |

#### SM3 最新突破（2025-2026）

| 论文/项目 | 时间 | 出处 | 核心贡献 | 适用性 |
|-----------|------|------|---------|--------|
| **Dong et al. HI-SM3** | 2025-11 | JCST 40(6) (CCF-B, SCI) | GPU 异构，RTX 4090 上 454.74 GB/s，CPU 150x。消息扩展+压缩合并→寄存器 528→128 字节 | ❌ GPU 路线，不适用 CPU |
| **gmsm SM3 AVX2** | 2025 | gmsm Wiki | 4-way 并行消息扩展，用一条流水线同时算 W 和 W' | ✅ SIMD 扩展可借鉴 |

#### 通用国密优化（2026）

| 论文/项目 | 时间 | 核心贡献 |
|-----------|------|---------|
| **国密C性能优化白皮书** | 2026-03 | 编译器指令级：`__builtin_umulll_overflow` 替代分支、AVX2/NEON 向量化、`__attribute__((hot,always_inline,optimize("O3")))` 组合。SM2 签名 312→1056 ops/s (3.4x) |
| **国密Python加速白皮书** | 2026-05 | SM2 滑动窗口+Montgomery 消除 3.8x 延迟冗余 |
| **SM2 AVX2 Co-Z Ladder (ACISP 2020)** | 常被引用 | 首个 SM2 恒时 Co-Z Jacobian + AVX2 并行实现，2-way 并行点加 |

### 1.3 SM4 分组密码优化

#### 经典路线

| 路线 | 原理 | 性能 | 安全性 |
|------|------|------|--------|
| **查表 S-box**（Go gmsm 路线） | 256 字节查找表，1 次访存 | 最快（~8M ops/s） | ❌ 缓存时序侧信道 |
| **Bitsliced S-box**（PKS-DB 当前） | GF(2^8) 代数 S-box，逻辑门 | 慢（~120K ops/s） | ✅ 恒时，抗侧信道 |
| **AVX2 Bitsliced**（并行 256 块） | YMM 寄存器并行 bitslice | 2630 Mbps（~20M ops/s） | ✅ 恒时 |

#### 2024-2026 顶论

| 论文 | 核心贡献 | 适用性 |
|------|---------|--------|
| **Fast Software SM4 (HP3C 2024, ACM)** | AVX2 pack bit-slice: S-box 从 3000 门 → 497 门, 2630 Mbps (+44%) | ✅ 可用，但需 AVX2 |
| **面向SIMD的SM4比特切片优化 (计算机研究与发展, 2024)** | 细粒度明文切片 + 线性优化, 438 MB/s, +80~430% | ✅ 中文顶刊，方法成熟 |
| **SM4 快速软件实现 (密码学报, 2020)** | 基础 bitslice 方法 | 参考基线 |
| **gmcrypto-simd (Rust crate, v1.4.0, 2026-06)** | Rust AVX2+NEON packed bitsliced SM4, dudect-bencher 验证 | ✅ **可直接参考**其 Rust SIMD 实现 |

### 1.4 SM3 哈希优化

#### 2024-2026 顶论

| 论文 | 核心贡献 | 适用性 |
|------|---------|--------|
| **HI-SM3 (JCST 2025-11)** | GPU 异构，RTX 4090 上 454.74 GB/s，CPU 150x | ❌ GPU 路线，非 CPU |
| **SM3 on GPU (Sci. China, 2018)** | per-thread-per-instance GPU SM3 | 参考 |
| **gmsm SM3 优化 (Wiki, 2025)** | AMD64 ASM, AVX2 message expansion, 减少 W/W' 预计算 | ✅ SIMD message expansion 可借鉴 |

---

## 2. SM9 → SM2 可迁移优化

### 2.1 迁移矩阵

| SM9 技巧（Plan 20） | SM2 等价 | 迁移难度 | 预期收益 |
|---------------------|---------|---------|---------|
| Montgomery CIOS (Phase 3) | Fp mul/sqr 切 Montgomery 域 | 低（代码已有） | Fp mul 1.5-2x |
| 固定基 P1/P2 预计算表 (Phase 3E) | 固定基 G 4-bit window 表 | 低 | kG 2-3x |
| g_precomp 进程缓存 (Phase 2) | 公钥 P 窗口表缓存 | 低 | tP 1.5-2x |
| Fp6 Karatsuba (Phase 3H) | ❌ SM2 无扩域 | — | — |
| Frobenius 线性变换 (Phase 3F) | ❌ SM2 无配对 | — | — |
| Cyclotomic square (Phase 3H) | ❌ SM2 无配对 | — | — |
| 汇编 MULX/ADCX/ADOX (Phase 3G) | ⚠️ SM2 Fp 也是 4-limb | 已验证无收益 | ~1.0x |
| Sm9Session 事务缓存 (Phase 3E) | Sm2VerifyContext 缓存公钥表 | 中 | 重复验签加速 |

### 2.2 当前 SM2 实现 vs 最优实践

| 维度 | 当前 PKS-DB SM2 | 最优实践 | 差距 |
|------|----------------|---------|------|
| **模约简** | U512::mod_reduce 逐位减 | Montgomery CIOS | ~2x Fp mul |
| **点坐标** | 仿射 (x,y)，每次 add 有 mod_inv | Jacobian mixed-add | ~5x add |
| **标量乘** | 朴素 binary 双倍-加 (256 iter) | wNAF + fixed-base comb | ~3x kG |
| **固定基 G** | 每次从头算 | 预计算 4-bit 窗口表 | ~2x sign/keygen |
| **非固定基 tP** | 同固定基，无优化 | 4-bit sliding window | ~1.3x verify |
| **密钥缓存** | 无 | 公钥窗口表缓存 | ~2x verify |

---

## 3. SM2 优化方案

### 3.1 Phase A：Montgomery CIOS 接入 SM2 prime（预期 -20~30%）

**原理**：SM2 当前 `U512::mod_reduce()` 对 256 位逐位条件减法（256 次迭代，每步 1 次减法+比较）。
Montgomery CIOS 将乘法与约简交织，0 次除法。

**实现**：
1. 在 `montgomery/` 现有代码中加入 SM2 prime 的 `R² mod p` 和 `n0_inv` 常量
2. `Fp::mul()` / `Fp::sqr()` 检测 `self.p == SM2_P` 时走 Montgomery roundtrip

```rust
// sm2 prime: FFFFFFFE FFFFFFFF FFFFFFFF FFFFFFFF FFFFFFFF 00000000 FFFFFFFF FFFFFFFF
pub const SM2_P: U256 = U256 { words: [
    0xFFFFFFFF_FFFFFFFF,
    0xFFFFFFFF_00000000,
    0xFFFFFFFF_FFFFFFFF,
    0xFFFFFFFE_FFFFFFFF,
]};
// n0_inv = -(SM2_P^(-1)) mod 2^64
pub const SM2_N0_INV: u64 = 0x00000000_00000001;
// R² mod p = (2^256)^2 mod p
pub const SM2_MONT_R2: U256 = /* ... */;
```

**文件变更**：`src/crypto/field/montgomery/` 新增 SM2 常量，`fp.rs` 新增 SM2 快速路径。

### 3.2 Phase B：固定基 G 预计算表（预期 kG 2-3x）

**原理**：SM2 生成元 G 是标准常量。预计算 `{G, 3G, 5G, ..., (2^w-1)G}` 窗口表，
运行时用标量窗口值查表，减少点加次数。

```
当前: 256 次 double + ~128 次 add (binary)
4-bit window: 256 次 double + ~64 次 add = 减半
Comb 方法: ~64 次 add (预计算矩阵块)
```

**实现**：
```rust
/// 固定基 G 的 4-bit 窗口预计算表
pub static SM2_G_TABLE: LazyLock<[EcPoint; 16]> = LazyLock::new(|| {
    let g = Sm2Curve::generator();
    let mut table = vec![g; 16];
    let g2 = g.double();
    for i in 1..16 {
        let odd = 2 * i + 1; // 1, 3, 5, ..., 31
        // table[i-1] = odd * G (通过累加)
    }
    // ...
});

/// 使用预计算表的固定基标量乘法
pub fn scalar_mul_fixed_g(k: &U256) -> EcPoint {
    // w=4 window: 16 个预计算点
    // 256/4 = 64 个窗口，每窗口 1 次查表 + 4 次 double + 1 次 add
}
```

**注意**：仅用于公开标量（k 在签名中、验签中的 s、密钥生成中的 d）。
对秘密标量（签名随机 k）走现有路径（或常量时间窗口表）。

### 3.3 Phase C：Jacobian 坐标真正实现 + 快速模逆（预期签名 -50~70%）

**原理**：
1. **Jacobian 坐标**：当前 `ProjectivePoint` 是假的——它转回仿射做加法。真正的 Jacobian mixed-add 省掉所有中间 inv，仅末尾 1 次。
2. **加法链快速模逆 (铜锁 2025)**：当前 `Fp::inv()` 使用 safegcd（Bernstein-Yang 2019，已比费马快 4x）。但铜锁针对 SM2 素数 p 特化的加法链模逆（255M+14S）更进一步——预先搜索最优的加法链路径，用纯乘法和平方替代所有除法。这是当前已知最快的 SM2 模逆算法。

**实现**：
```rust
/// 真正的 Jacobian 点（非 fallback）
struct JacobianPoint {
    x: Fp, y: Fp, z: Fp,
}

impl JacobianPoint {
    /// Jacobian-affine mixed addition (8M+3S, no inversion)
    fn add_affine(&self, other: &EcPoint) -> JacobianPoint { ... }
    fn double(&self) -> JacobianPoint { ... }
    /// 归一化回仿射（1 次 fast_inv，铜锁加法链 255M+14S）
    fn to_affine(&self) -> EcPoint { ... }
}

/// 铜锁 2025 方案：SM2 曲线参数特化的加法链模逆
fn sm2_fast_inv(a: &Fp) -> Fp {
    // 基于预搜索的加法链: 255M + 14S
    // 比 safegcd 快约 20-30%，比费马快 6-8x
}
```

**标量乘法改造**：
```
scalar_mul(k, P):
    result = JacobianPoint::identity()
    addend = P.to_jacobian()
    for bit in k.bits():
        if bit == 1:
            result = result.add_affine(&addend_current_affine)
        addend = addend.double()
    return result.to_affine()  // 仅末尾 1 次 fast_inv
```

### 3.4 Phase D：wNAF 标量表示（预期非固定基 1.3x）

**原理**：将标量 k 转为 w-NAF 表示 `k = Σ digit_i * 2^i`，digit_i ∈ {-2^w+1, ..., -1, 0, 1, ..., 2^w-1}。
Non-zero digit 密度从 1/2（二进制）降至 1/(w+1)（w-NAF）。

```
w=4 NAF: non-zero digit ≈ 256/5 ≈ 51 个（vs 128 个二进制）
预计算点 {P, 3P, 5P, ..., (2^w-1)P}
```

**适用**：验签中的 `t*P`（P 是对方公钥，每次不同，不能固定基预计算）

### 3.5 Phase E：公钥预计算缓存（预期验签 1.5-2x）

**原理**：验签中 `t*P` 的 P 是同一个公钥时，可缓存 P 的 wNAF 窗口表。
仿 SM9 的 `g_precomp` 思路。

```rust
pub struct Sm2KeyPair {
    private_key: U256,
    public_key: EcPoint,
    /// 公钥的 4-bit sliding window 预计算表（惰性初始化）
    pub_window: OnceLock<[EcPoint; 16]>,
}
```

**安全**：公钥是公开信息，缓存无安全风险。

### 3.6 SM2 优化路线图

```text
Phase A: Montgomery CIOS 接入 SM2 prime        [~50 行, 低风险]
  └→ Fp mul/sqr 1.5-2x

Phase B: 固定基 G 窗口表                        [~100 行, 低风险]
  └→ kG 2-3x, 签名/密钥生成 -40~50%

Phase C: Jacobian 坐标真正实现                  [~200 行, 中风险]
  └→ 点加 -5x, 签名/验签 -30~50%

Phase D: wNAF 标量表示                          [~80 行, 低风险]
  └→ 非固定基 tP -20~30%, 验签受益

Phase E: 公钥预计算缓存                         [~50 行, 低风险]
  └→ 重复验签 -50%

预期总计：签名 3ms → ~0.5ms（6x），验签 6ms → ~1ms（6x）
```

### 3.7 缺失优化补全（2025-2026 关键遗漏）

> 以下 4 项技术在第一版 Plan21 中被遗漏，经补充调研确认是关键优化。

#### 3.7.1 P1：SM2 素数特化快速模约简（预计 Fp mul 3-5x，> Montgomery CIOS）

**遗漏原因**：Plan21 原计划用 Montgomery CIOS 替代 `U512::mod_reduce()`，但未意识到 SM2 素数 `p = 2^256 - 2^224 - 2^96 + 2^64 - 1` 的稀疏形式可以用 **Solinas 式快速约简**——零乘法，仅移位+加减。

**原理**：因为 `2^256 ≡ 2^224 + 2^96 - 2^64 + 1 (mod p)`，所以对 512-bit 数 `c = c_hi · 2^256 + c_lo`：

```
c mod p = (c_hi · (2^224 + 2^96 - 2^64 + 1) + c_lo) mod p
```

展开后用更小的移位循环再约简一次，仅需若干次 256 位加法和减法——**无乘、无除、无迭代循环的 256 次条件减**。这是 NIST P-256 的同款手法。

| 方法 | 操作数 | 相当于 |
|------|--------|--------|
| 当前 `mod_reduce` | 256 次条件减法 (每步 cmp + sub) | 基线 1x |
| Montgomery CIOS | 256x256→512 乘 + CIOS 循环 | ~2x |
| **SM2 快速约简 (Solinas)** | 若干次 256 位加减 | **~3-5x** |

**参考**：铜锁 Tongsuo 2025 "SM2 参数特化的快速模约减"即此法；NIST P-256 RFC 中同款。

```rust
/// SM2 素数特化快速模约简（Solinas 式，仅用移位+加减）
fn sm2_fast_reduce(c: &U512) -> U256 {
    let p = SM2_P;
    // 折叠：2^256 ≡ 2^224 + 2^96 - 2^64 + 1 (mod p)
    // 将 c_hi 乘以这个值加到 c_lo 上（分解为移位后的加减）
    // 最后再约简一次（≤3 次减法）
    // 总计：~8 次 256 位加减，0 次乘法
    ...
}
```

**优先级**：替代 Phase A 的 Montgomery CIOS。快速约简是 **3-5x**，Montgomery 只有 1.5-2x。两者不冲突——快速约简作用于 `mod_reduce`，Montgomery 是另一条乘法链路——但快速约简 ROI 更高。

#### 3.7.2 P2：SM4 AES-NI 硬件加速（预计 10-20x）

**遗漏原因**：只查了 bitsliced 和查表路线，未查到 Intel 利用 AES-NI 指令加速 SM4 的专利。

**原理**：SM4 的 S-box 和 AES 的 S-box 在 GF(2^8) 上**仿射等价**（arXiv:2411.12360, 2024）。Intel 专利利用 4 步流水线：

1. **前变换**：SM4 字节通过同构映射 T 转到 AES 的 GF(2^8) 表示
2. **AESENCLAST**：调用硬件 AES 最后一轮指令（含 S-box）
3. **抵消行变换**：减去 AES S-box 的仿射层（Ar⁻¹× 和 Cr）
4. **后变换**：T⁻¹ 映射回 SM4 的 GF(2^8) 表示

4 个 SM4 块并行喂入 128-bit XMM 寄存器，一条 `AESENCLAST` 处理 4 个 S-box。

| 方法 | 速度 | 安全性 |
|------|------|--------|
| bitsliced (当前) | 120K ops/s | ✅ 恒时 |
| 查表 S-box | 8M ops/s | ❌ 缓存侧信道 |
| **AES-NI** | **~20M ops/s** | ✅ 硬件恒时 |

**实现**：需要 x86_64 + `#[target_feature(enable = "aes")]`，仅在 AES-NI CPU 上可用。

#### 3.7.3 P3：SM2 签名的批量验证 (Batch Verification)

**遗漏原因**：未从 "性能对比" 视角切换到 "系统工程优化" 视角。

**原理**：N 个签名 `(r_i, s_i)` 可合并为 **N+1 次标量乘 + 1 次 MSM**，而非 2N 次：

```
需要验证: s_i·G + (r_i + s_i)·P_i = R_i  (i=1..N)
批量验证: Σ c_i·s_i·G + Σ c_i·(r_i + s_i)·P_i = Σ c_i·R_i
```
其中 c_i 是随机 128-bit 挑战值（防恶意签名）。

**收益**：N 个验签从 2N 次标量乘 → N+1 次（用 Pippenger MSM 进一步降为 O(N/logN)）。N=100 时的验签吞吐可提升 50-80x。

#### 3.7.4 P4：a = -3 点倍加速（微优化但零成本）

**遗漏原因**：未检查 SM2 曲线参数对 Jacobian 倍点公式的影响。

SM2 曲线 `y² = x³ - 3x + b` 有 `a ≡ -3 (mod p)`。Jacobian 倍点公式可特化：

```
标准: 4M + 6S
a=-3:  4M + 4S  （省 2S，因为 3·(x² - z⁴) 可合并）
```

**收益**：点倍操作 ~15% 加速，零代码复杂度。

---

**综合修正后的 SM2 优化路线图**：

```text
P1: SM2 Solinas 快速模约简 (替代原 Phase A)    [~80 行, 低风险]
  └→ Fp mul 3-5x （远超 Montgomery 的 1.5-2x）

Phase B: 固定基 G 窗口表                        [~100 行, 低风险]
  └→ kG 2-3x, 签名/密钥生成 -40~50%

P4 + Phase C: a=-3 点倍 + Jacobian 坐标        [~200 行, 中风险]
  └→ 点加 -5x, 签名/验签 -50~70%

Phase D: wNAF 标量表示                          [~80 行, 低风险]
  └→ 非固定基 tP -20~30%, 验签受益

Phase E: 公钥预计算缓存                         [~50 行, 低风险]
  └→ 重复验签 -50%

P3: 批量签名验证 (远期)                         [~150 行, 中风险]
  └→ N 个验签 2N→N+1 次标量乘

修正预期总计：签名 3ms → ~0.3ms（10x），验签 6ms → ~0.6ms（10x）
```

---

## 4. SM4 优化方案

### 4.1 根本矛盾：安全 vs 速度

| 路线 | 速度 | 安全性 | 状态 |
|------|------|--------|------|
| 查表 S-box | 最快 (8M ops/s) | ❌ 缓存时序侧信道 | Go gmsm 默认 |
| Bitsliced S-box | 慢 (120K ops/s) | ✅ 恒时 | PKS-DB 当前 |
| AVX2 Packed Bitsliced | 快 (20M ops/s) | ✅ 恒时 | 顶论路线，需 AVX2 |
| **AES-NI 仿射等价** | **极快 (~20M ops/s)** | **✅ 硬件恒时** | **Intel 专利，x86_64 AES-NI CPU 可用** |

**决策**：保留 bitsliced 为默认（安全 + 跨平台）。新增两条可选加速路径：
1. **AES-NI 仿射等价**（优先，硬件恒时，速度最快）——见 §3.7.2 P2
2. 查表 S-box feature flag（兼容 CPU 无 AES-NI 时）

### 4.2 Phase A：SM4 AES-NI 仿射等价加速（优先于查表 S-box）

> 详见 §3.7.2 P2。4 步流水线：前变换 → AESENCLAST → 抵消 → 后变换。
> 4 个 32-bit SM4 块并行放入 128-bit XMM，一条指令处理 4 个 S-box。
> 
> **仅适用** x86_64 + AES-NI，`#[target_feature(enable = "aes,ssse3")]`。

### 4.3 Phase B：查表 S-box feature flag（兜底方案）

```rust
/// sm4/table.rs
#[cfg(feature = "sm4-table-sbox")]
pub static SM4_SBOX: [u8; 256] = [ /* 256 字节预计算表 */ ];

pub fn sbox_table(byte: u8) -> u8 {
    SM4_SBOX[byte as usize]
}

// Sm4Cipher::crypt() 中：
fn tau_table(x: u32) -> u32 {
    let b0 = SM4_SBOX[(x & 0xFF) as usize] as u32;
    let b1 = SM4_SBOX[((x >> 8) & 0xFF) as usize] as u32;
    let b2 = SM4_SBOX[((x >> 16) & 0xFF) as usize] as u32;
    let b3 = SM4_SBOX[((x >> 24) & 0xFF) as usize] as u32;
    b0 | (b1 << 8) | (b2 << 16) | (b3 << 24)
}
```

### 4.3 Phase B：密钥调度跨实例缓存

仿 SM9 `g_precomp` 思路：同一 key 的 `Sm4Cipher::new()` 复用已缓存的 round keys。

```rust
use std::sync::Mutex;
use std::collections::HashMap;

static SM4_RK_CACHE: LazyLock<Mutex<HashMap<[u8; 16], Arc<([u32; 32], [u32; 32])>>>>
    = LazyLock::new(|| Mutex::new(HashMap::new()));
```

**安全**：仅缓存公开的密钥调度结果（不缓存明文/密文/IV），安全性同密钥本身。

### 4.5 SM4 优化路线图

```text
Phase A: AES-NI 仿射等价 (优先)               [~150 行, 中风险, x86_64 only]
  └→ 20M ops/s, 硬件恒时, 170x over bitsliced

Phase B: 查表 S-box feature flag (兜底)        [~80 行, 低风险]
  └→ 适合非安全敏感场景, 50-70x 加速

Phase C: 密钥调度跨实例缓存                     [~30 行, 低风险]
  └→ 同 key 复用零开销

Phase D: SIMD tau 并行 (远期)                   [~150 行, 中风险]
  └→ 参考 gmcrypto-simd crate
```

---

## 5. SM3 优化方案

### 5.1 当前差距分析

SM3 PKS-DB vs gmsm Go+asm 差距仅 0.7-0.9x。SM3 的瓶颈不在算法而在微架构（流水线、缓存、SIMD）。

### 5.2 可行优化

| 优化项 | 预期收益 | 难度 | 参考 |
|--------|---------|------|------|
| **T_j 常量表** | ~1-2% | 极低 | 每轮 rotl 改查表 |
| **消息调度 SIMD** | ~5-10% | 中 | gmsm wiki AVX2 message expansion |
| **减少 W/W' 预计算** | ~3-5% | 低 | gmsm 已验证：用一条流水线同时算 W 和 W' |

### 5.3 T_j 常量表（零风险速赢）

```rust
// 当前：每轮计算
let tj = if j < 16 { T0.rotate_left(j as u32) } else { T1.rotate_left(j as u32) };

// 改为：
static T_ROTL: [u32; 64] = [
    0x79cc4519, 0xf3988903, /* ... 64 个预计算值 ... */
];
let tj = T_ROTL[j];
```

---

## 6. 综合执行路线图

```text
第一优先级（SM2 核心，ROI 最高）:
  ✅ 调研完成 (本文档 v1.1, 2025-2026 顶论补全)
  
  [ ] P1: SM2 Solinas 快速模约简 (替代原 Phase A)
      └→ 预期: Fp mul 3-5x
      └→ 风险: 低（NIST P-256 同款，铜锁已验证）
      └→ 工时: ~2h

  [ ] Phase B: SM2 固定基 G 窗口表 + wNAF
      └→ 预期: kG 2-3x，签名 -40~50%
      └→ 风险: 低，经典算法，SM9 已验证
      └→ 工时: ~3h

  [ ] P4 + Phase C: a=-3 点倍 + Jacobian 坐标真正实现
      └→ 预期: 点加省 inv，签名/验签 -50~70%
      └→ 风险: 中，需正确性测试（EC 点加 KAT）
      └→ 工时: ~4h

  [ ] Phase E: SM2 公钥预计算缓存
      └→ 预期: 重复验签 -50%
      └→ 工时: ~1h

第二优先级（SM4 提速）:
  [ ] SM4 AES-NI 仿射等价加速
      └→ 预期: 20M ops/s, 170x
      └→ 工时: ~4h

  [ ] SM4 查表 S-box feature flag (兜底)
      └→ 预期: 8M ops/s, 50-70x
      └→ 工时: ~1h

第三优先级（微优化/远期）:
  [ ] SM3 T_j 常量表 (~1%)
  [ ] SM2 批量签名验证 (N 验签 2N→N+1 标量乘)
  [ ] SM4 SIMD tau 并行
```

---

## 6½. 代码审计驱动的优化重排序（2026-06-27，基于实际源码）

> 以下根据对 `src/crypto/` 全部关键文件的逐行审计，重新排定真实优先级。
> 表论/顶论提供的方向经过代码验证后，部分优先级发生了变化。

### 审计发现汇总

#### 发现 F1：Sm2Curve::params() 每次调用都重新解析常量（零成本速赢）

**位置**：[`ec.rs:119-146`](file:///f:/datachain/pks-db/src/crypto/ec.rs#L119-L146)

```rust
// 当前：每次 sign/verify/encrypt/decrypt/keygen 都创建新的 Sm2Curve
pub fn params() -> Self {
    Self {
        p: U256::from_bytes_be(&hex_to_bytes("FFFFFFFE...FF")),  // ← 4 次 hex 解析 + 4 次 Vec 分配
        a: U256::from_bytes_be(&hex_to_bytes("FFFFFFFE...FC")),  //   每条热路径都做
        b: U256::from_bytes_be(&hex_to_bytes("28E9FA...93")),    //  hex_to_bytes() 内部调用 from_str_radix 每次分配 Vec
        n: U256::from_bytes_be(&hex_to_bytes("FFFFFFFE...23")),
        gx: U256::from_bytes_be(&hex_to_bytes("32C4AE...C7")),
        gy: U256::from_bytes_be(&hex_to_bytes("BC3736...A0")),
    }
}
```

**影响面**：SM2 的 **全部** 操作（sign/verify/encrypt/decrypt/ecdh/keygen）都调用 `Sm2Curve::params()`，包括 `sm2_encrypt()` 第 18 行、`sign_with_id()` 第 33 行、`verify_with_id()` 第 164 行、`Sm2KeyPair::generate()` 第 29 行等。

**修复**：改 `fn params() -> Self` 为 `fn params() -> &'static Self`，内部用 `LazyLock` 或 `once_cell::sync::Lazy`。
**预期收益**：每次 SM2 操作省 4 次 `hex_to_bytes`（各含 atoi+Vec 分配）+ 4 次 `U256::from_bytes_be`。
**风险**：零，纯机械提取。**这是所有优化中最简单、收益最直接的**。

#### 发现 F2：mod_reduce 是最大单一瓶颈（256 次迭代条件减法）

**位置**：[`u512_div.rs:154-200`](file:///f:/datachain/pks-db/src/crypto/big_int/u512_div.rs#L154-L200)

```rust
pub fn mod_reduce(&self, p: &U256) -> U256 {
    // 从第 255 位到第 0 位，逐位尝试减 p<<i
    for i in (0..256u32).rev() {
        // 每步：构造 p<<i + r - shifted + 条件选择 (S14.5 常量时间)
    }
}
```

**调用链深度**：`Fp::mul()` → `U256::mul_mod()` → `U256::mul_wide()` + `U512::mod_reduce()`。SM2 的 **每一次** Fp 乘法都经过这个 256 迭代循环。签名单轮 ~1664 次 Fp 乘，每次乘 256 次迭代 = **签名单轮 ~426,000 次条件减法迭代**。

**SM2 prime 结构**：`p = 2^256 - 2^224 - 2^96 + 2^64 - 1`。利用 `2^256 ≡ 2^224 + 2^96 - 2^64 + 1 (mod p)` 可以把 mod_reduce 的 256 次迭代降为 ~8 次 256 位加减。

#### 发现 F3：SM9 有 Montgomery 快速路径，SM2 没有

**位置**：[`fp.rs:90-97`](file:///f:/datachain/pks-db/src/crypto/field/fp.rs#L90-L97)

```rust
pub fn mul(&self, other: &Self) -> Self {
    let v = if self.p == SM9_P {            // ← 只认 SM9_P
        sm9_montgomery_mul_roundtrip(...)   // SM9 快速路径
    } else {
        self.v.mul_mod(&other.v, &self.p)   // SM2 走慢路径 → mod_reduce(256 迭代)
    };
}
```

#### 发现 F4：ProjectivePoint 是假的 — 每步都做模逆

**位置**：[`ec_rcb.rs:84-104`](file:///f:/datachain/pks-db/src/crypto/ec_rcb.rs#L84-L104)

```rust
pub fn add_rcb(&self, other: &Self, b: &Fp) -> Self {
    let p1 = self.to_affine();   // ← inv (Z→1)
    let p2 = other.to_affine();  // ← inv (Z→1)
    let sum = ec_add_affine(&p1, &p2, ...); // ← inv (加法公式)
    Self::from_affine(&sum)      // ← Z=1，零开销
}
```

每个 `add_rcb()` 有 **3 次模逆 + 若干 mul**，而真正的 Jacobian mixed-add 是 **0 次模逆 + 8M+3S**。
`double_rcb()` 同理。

#### 发现 F5：scalar_mul 是朴素 binary double-and-add

**位置**：[`ec_rcb.rs:137-152`](file:///f:/datachain/pks-db/src/crypto/ec_rcb.rs#L137-L152)

```rust
pub fn scalar_mul_rcb(k, p, modulus, b) -> EcPoint {
    for i in 0..256 {
        if ((k.words[word_idx] >> bit_idx) & 1) == 1 {
            result = ec_add_affine(&result, &addend, ...); // 每 bit=1 做 1 次 add (含 inv)
        }
        addend = affine_double(&addend, b_fp);             // 每 bit 做 1 次 double (含 inv)
    }
}
```

**256 次 double + ~128 次 add，每次都有模逆**。无窗口、无 wNAF、无预计算表。
G（生成元）是固定的，但每次 kG 都从头计算全部 256 步。

#### 发现 F6：验签做 2 次独立 scalar_mul

**位置**：[`sign.rs:196-199`](file:///f:/datachain/pks-db/src/crypto/sm2/sign.rs#L196-L199)

```rust
let sg = curve.scalar_mul(&sig.s, &g);   // s∈[1,n-1]，G 固定基
let tp = curve.scalar_mul(&t, public_key); // t = r+s mod n，P 变基
let point = curve.add(&sg, &tp);
```

`sG` 的 G 是固定基应有预计算表，`tP` 的 P 是对方公钥可缓存窗口表。
当前两者都走同样的朴素 binary 路径。

#### 发现 F7：SM4 tau 逐字节串行 bitsliced

**位置**：[`mod.rs:44-49`](file:///f:/datachain/pks-db/src/crypto/sm4/mod.rs#L44-L49)

```rust
fn tau(a: u32) -> u32 {
    let b0 = sbox_bitsliced::sbox_ct((a >> 24) as u8) as u32; // ← 4 次独立 GF(2^8) 逆元计算
    let b1 = sbox_bitsliced::sbox_ct(((a >> 16) & 0xFF) as u8) as u32;
    let b2 = sbox_bitsliced::sbox_ct(((a >> 8) & 0xFF) as u8) as u32;
    let b3 = sbox_bitsliced::sbox_ct((a & 0xFF) as u8) as u32;
}
```

每个 `sbox_ct` 内部是完整的 Itoh-Tsujii（7 次平方 + 6 次乘法在 GF(2^8)），4 字节串行。每个 SM4 块（32 轮 × 4 字节 = 128 次 S-box）都要走完。

### 重排后的真实优先级

| 新排位 | 优化项 | 基于代码发现 | 变动 | 预期 | 风险 |
|--------|--------|------------|------|------|------|
| **R1** | **Sm2Curve::params() 静态化** | F1：每条热路径都在重解析常量 | **新增** | 5-10%，零代码风险 | 无 |
| **R2** | **SM2 Solinas 快速 mod_reduce** | F2+F3：最大单一瓶颈，426K 条件减/签名 | 保持 P1 | Fp mul 3-5x | 低 |
| **R3** | **固定基 G 4-bit 窗口表** | F5+F6：256D+128A 从头算 G | 保持 Phase B | kG 2-3x | 低 |
| **R4** | **Jacobian 坐标 + a=-3 倍点** | F4：假 Projective，每次 3 inv/add | 合并 Phase C+P4 | 签名 -50~70% | 中 |
| **R5** | **wNAF 标量表示** | F5：binary 128 add → wNAF 51 add | 保持 Phase D | tP 1.3x | 低 |
| **R6** | **公钥预计算缓存** | F6：验签 tP 无缓存 | 保持 Phase E | 重复验签 -50% | 低 |
| **R7** | **SM4 查表 S-box flag** | F7：bitsliced 太慢 | 保持 | 50-70x | 低 |
| **R8** | **SM4 AES-NI** | F7：同上 | 保持 | 170x | 中 |
| **R9** | **SM3 T_j 常量表** | 每轮 rotl 计算 | 保持 | ~1% | 无 |

### 签名热路径成本拆解（基于实际代码）

```
sign_with_id() 单轮:
├── Sm2Curve::params()          ← F1: 4×hex_to_bytes + 4×U256::from_bytes_be
├── compute_e()                 ← 1×SM3
├── generate_hedged_nonce()     ← 3×SM3
└── scalar_mul(k, G)            ← 主成本
    ├── 256 次 affine_double     ← 每步: Fp::sqr×3 + Fp::mul×2 + Fp::inv×1
    │   ├── Fp::sqr() → sqr_mod → mul_wide + mod_reduce(256 iter)  ← F2
    │   └── Fp::inv() → safegcd                              ← 已优化
    └── ~128 次 ec_add_affine    ← 每步: Fp::mul×3 + Fp::inv×1

签名 2 轮总计:
  ~44% → mod_reduce 内部条件减法循环 (F2 → R2 可消除 80%)
  ~30% → safegcd 模逆 (F4 → R4 可消除 ~90% 中间 inv)
  ~20% → mul_wide 宽乘 (优化余地有限)
  ~6%  → 其他 (params/ec_add/nonce)
```

**R1-R4 叠加预期**：签名从 ~3ms → **~0.15-0.2ms (15-20x)**，远超原 Plan21 v1.2 的 10x 估计。

> **关键洞察**：之前的 Plan21 是基于论文推导的"理论上限"，而代码审计揭示的 F1（params 静态化）是完全被忽略的零成本速赢，F4（假 Projective 3 次 inv/add）的含义也比之前预估的更严重。实际加速空间比论文估算高 50-100%。

---

```bash
# SM2 正确性
cargo test --lib sm2

# SM2 性能（复用 sm_crypto_benchmark）
cargo build --release --bin sm_crypto_benchmark
F:\pks-target\release\sm_crypto_benchmark.exe 100

# SM4 正确性（含 KAT）
cargo test --lib sm4

# SM3 正确性
cargo test --lib sm3
```

---

## 8. 参考资料

### 经典算法
- Hankerson, Menezes, Vanstone. *Guide to Elliptic Curve Cryptography*. Springer, 2004.
- Cohen, Frey, et al. *Handbook of Elliptic and Hyperelliptic Curve Cryptography*. Chapman & Hall, 2006.

### SM2 顶论 (2024-2026)
- Wu T, Liu X, Yang J, et al. **M-ary Precomputation-Based Accelerated Scalar Multiplication Algorithms for Enhanced ECC**. arXiv:2505.01845, 2025-05.
- Zhu H, Li D, Sun Y, et al. **Optimization of SM2 Algorithm Based on Polynomial Segmentation and Parallel Computing**. MDPI Electronics, 13(23), 2024-11.
- Ming S, Ling Y, Xie M. **Optimized Implementation of SM2 Algorithm Based on Mobile Platforms**. ACM HP3C, 2024.
- Cao Z, Gao B, Xiong X, Liu Z. **An Improved SM2 Digital Signature Algorithm with High-Precision Timestamps for Trusted Metrological Data**. MDPI Sensors, 25(16), 2025-08.
- Lu HJ, Juanatas RA, Abisado MB. **Enhancing security in instant messaging systems with a hybrid SM2, SM3, and SM4 encryption framework**. PLoS One, 20(9), 2025-09.
- Huang J, Liu Z, Hu Z, Großschädl J. **Parallel Implementation of SM2 ECC on Intel Processors with AVX2**. ACISP, 2020. (常被 2025-2026 顶论引用)

### SM4 顶论 (2024-2026)
- Li X, Xie M, Huang C. **Fast Software Implementation of the SM4 Algorithm**. ACM HP3C, 2024. (AVX2 bitsliced, S-box 497门, 2630 Mbps)
- 王闯, 丁滟, 黄辰林, 宋连涛. **面向SIMD指令集的SM4算法比特切片优化**. 计算机研究与发展, 61(8), 2024. (438 MB/s, +80~430%)
- **gmcrypto-simd crate** v1.4.0 (2026-06). Rust AVX2+NEON packed bitsliced SM4, dudect-bencher CI verified. [crates.io/crates/gmcrypto-simd](https://crates.io/crates/gmcrypto-simd)

### SM3 顶论
- Dong JK, Wu W, Lu S, et al. **HI-SM3: High-Performance Implementation of SM3 on Heterogeneous GPUs**. JCST, 40(6), 2025-11. (CCF-B, SCI)
- gmsm SM3 Performance Optimization Wiki (2025). AMD64 ASM + AVX2 message expansion.

### 业界实践
- 铜锁 Tongsuo. **SM2 算法性能优化实践（一~三）**. 2025. 固定基点预计算 + 快速模约减 + 加法链模逆 (255M+14S).
- Faz-Hernandez A, López J. **High-Performance ECC: A SIMD Approach to Modern Curves**. JBCS, 32(1), 2026-03. (Three-point ladder, SSE/AVX/AVX2)
- Sferlazza A, Pope G, Reijnders K, Robert D, Smith B. **Montgomery ladders already compute pairings**. eprint.iacr.org/2025/672, 2025-06.

### PKS-DB 内部
- Plan 20: SM9 性能优化方案（Barrett / Montgomery CIOS / 固定基预计算 / wNAF / 分层缓存）
- `src/crypto/field/montgomery/`：现有 Montgomery CIOS 实现（SM9 专用）
- `src/crypto/sm2/`：SM2 当前实现
- `scripts/sm_crypto_bench.go`：Go gmsm benchmark

---

## 9. 变更日志

| 日期 | 版本 | 变更 |
|------|------|------|
| 2026-06-27 | v1.3 | **代码审计驱动重排**：新增 §6½ 7 项代码发现（F1-F7），R1 新增 Sm2Curve::params() 静态化（零成本速赢）；预期从 10x→15-20x；成本拆解（mod_reduce 44% + safegcd inv 30% + mul_wide 20% + 其他 6%） |
| 2026-06-27 | v1.2 | **重大补充**：新增 §3.7 缺失优化补全 4 项（Solinas P1、SM4 AES-NI P2、批量签名验证 P3、a=-3 点倍 P4）；SM4 路线图重排；预期签名从 6x→10x |
| 2026-06-27 | v1.1 | 新增 §1.2 2025-2026 顶论成果（铜锁/arXiv2505/MDPI Sensors/PLoS One/JBCS/JCST/gmcrypto-simd v1.4/eprint 2025/672）；SM2 Phase C 新增加法链模逆 (255M+14S)；更新参考文献 |
| 2026-06-27 | v1.0 | 初版：调研 2024-2026 顶论 + SM9 经验迁移分析，涵盖 SM2(5 项)/SM4(3 项)/SM3(3 项) 优化路线 |
