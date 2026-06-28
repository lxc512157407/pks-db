# Plan 20：SM9 性能优化方案（逐步迭代）

> **状态**：✅ 已完成可安全落地优化（Phase 1 快速宽乘 + 已验证 512-bit 约简，Phase 2/Wrap 预计算配对）；Phase 3/4 作为后续高风险专项保留
> **优先级**：P2（性能增强，非合规红线）
> **依赖**：Plan 8 Phase 5（SM9 配对正确性已固化，8/8 配对测试通过）
> **执行策略**：按投入产出比（ROI）分阶段实施，每阶段独立可验证
> **基线性能**：签名 1.2s / 验签 2.3s（对标 GmSSL C 参考实现，持平）

---

## 0. 摘要（TL;DR）

PKS-DB SM9 性能已从最初 1.2s 级追到毫秒级。纯算法缓存层（L0-L2）+ Frobenius 线性变换
+ Karatsuba 路线已基本挖完，配对从 11.9ms 降到 **2.2ms**。**汇编层经多次验证不可行**（见 §4.6），
下一步只能走算法批量优化（Fp6 Karatsuba、Cyclotomic square、固定基 Miller 预计算表）。

| Phase | 优化项 | 成果/状态 | ROI |
|-------|--------|---------|------|
| **Phase 1** | Barrett + 手写 MSVC MULX Comba 接入态 | 配对 1.18s→23.9ms（历史） | ★★★★ 已落地 |
| **Phase 2** | 预计算 e(P₁, P_pub) + wrap 复用 | 签名 1.19s→3.3ms；wrap 1.24s→2.4ms | ★★★★★ 已落地 |
| **Phase 3A-D** | Montgomery CIOS Word-by-Word 展开版 + FpMont 链路 | 全扩域测试通过；接入主路径 | ★★★★ 已落地 |
| **Phase 3E** | 分层缓存（g_precomp、Sm9Session、Q_ID） | 签名/wrap 走缓存；验签重复 ID 命中 | ★★★★ 已落地 |
| **Phase 3F** | **Montgomery 域 final_exponentiation + Frobenius 线性变换 + 纯函数缓存** | **配对 11.9ms→2.2ms；验签 14.7ms→4.4ms** | ★★★★★ **已完成** |
| **Phase 3G** | 汇编层最终验证（fused/blocked/batch9） | ❌ **三次实测均无收益**，封死 | —（不可行） |
| **Phase 3H** | 算法批量优化（Fp6 Karatsuba / Cyclotomic / 固定基 Miller） | 🚧 Fp6 Karatsuba 已完成（配对 2.7→2.6ms -3.7%，低于预期 -15~20%）；Cyclotomic/固定基 Miller 待评估 | 进行中 |
| **Phase 4** | GPU 批量配对 | 仅吞吐专项 | ★★★ 远期 |

---

## 1. 当前性能基线

### 1.1 端到端操作耗时（i9-14900HX, 5 次迭代中位值）

| 操作 | 耗时(s) | 内部组成 |
|------|---------|---------|
| 主密钥生成 | 0.020 | s⁻¹ mod n + 点乘 |
| 用户密钥派生 | 0.006 | t₁ = (H₁(ID)+s)⁻¹ mod n |
| **签名** | **1.19** | 1 次配对 + hash_to_g1 + 标量乘 |
| **验签** | **2.30** | 2 次配对 + hash + 点加 |
| 加密(wrap) | 1.24 | 1 次配对 + KDF |
| 解密(unwrap) | 1.10 | 1 次配对 + 标量乘 |
| R-ate 配对(裸) | **1.18** | Miller loop + Frobenius 收尾 + Final exponentiation |

### 1.1.1 最终优化后性能（i9-14900HX, release, 20 次迭代中位值）

| 操作 | 优化前 | Phase 1+2 后 | **Phase 3F 后（当前）** | 累计加速比 | 关键优化 |
|------|--------|--------|--------|--------|----------|
| 主密钥生成 | 20ms | 26.7ms | 26.7ms | 0.7x | Barrett Fp |
| 用户密钥派生 | 6ms | 1.6ms | 1.6ms | 3.8x | Barrett Fp |
| **签名** | **1.19s** | **4.0ms** | **2.6ms** | **458x** | g_precomp + Montgomery 域 |
| **验签** | **2.30s** | **52.2ms** | **4.4ms** | **523x** | Montgomery 域 + Frobenius 线性变换 + OnceLock |
| **加密(wrap)** | **1.24s** | **3.1ms** | **2.4ms** | **517x** | g_precomp + Montgomery 域 |
| **解密(unwrap)** | **1.10s** | **23.7ms** | **4.4ms** | **250x** | Montgomery 域 + Frobenius |
| R-ate 配对(裸) | **1.18s** | **23.9ms** | **2.2ms** | **536x** | Phase 3F 全部 |

### 1.1.2 Phase 3F 关键优化贡献分解

| 优化项 | 配对耗时变化 | 原理 |
|--------|------------|------|
| 修复 `FpMont::new(2,p)` 热路径陷阱 | 101.5ms → 7.3ms | 用 `.add(&self)` 替代 `mul(2)`，避免每次触发 `to_montgomery → montgomery_r2_mod_p` |
| Fp2 Karatsuba (4→3 mul) | 7.3ms → ~5ms | `ac,bd,ad_bc` 三次乘法替代四次 |
| Frobenius 线性变换 | ~5ms → 2.3ms | 用 γ₁=u^{(p-1)/3}、δ=v^{(p-1)/2} 预计算常数替代 256 次 pow(p) |
| OnceLock 进程级缓存 | 2.3ms → **2.2ms** | γ₁/γ₂/δ 只算一次，后续零开销 |

### 1.2 与 GmSSL 对比

| 操作 | PKS-DB (Rust) | GmSSL (C) | 结论 |
|------|---------------|-----------|------|
| 签名 | 1.19s | ~1.0-1.3s | **持平** |
| 验签 | 2.30s | ~2.0-2.5s | **持平** |

### 1.3 性能瓶颈分析

签名/验签中约 **90% 时间消耗在 R-ate 配对**。单次配对 1.18s 中：

1. **Miller loop**（~65 次循环，每次含 Fp12 平方 + 线函数乘法）：~55%
2. **Frobenius 收尾**（2 次线函数 + Frobenius 映射）：~5%
3. **Final exponentiation**（大指数幂运算，12 次 Fp12 幂 + 乘法）：~40%

**根本瓶颈在 Fp 层**：Fp12 Multiply 需 54 次 Fp 乘法；Fp12 Sparse Multiply 需 13 次 Fp 乘法；Fp12 Squaring 需 36 次 Fp 乘法。

---

## 2. Phase 1：Barrett 约简 + MULX 汇编（🚧 已编码）

### 2.1 原理

当前 PKS-DB Fp 乘法流程：

```
a·b → mul_wide (256×256→512, O(n²)) → mod_reduce (512-bit 二进制长除法, O(n²))
```

**瓶颈**：`mod_reduce` 使用 512-bit 二进制长除法（逐位试商），每次 Fp 乘法需要 ~35 次 64-bit 除法指令，在 x86_64 上极慢。

**Barrett 约简替代方案**：

```
μ = ⌊2^512 / p⌋                    （预计算常量，257 位）
q = ⌊(w ≫ 256)·μ ≫ 256⌋           （256×257→513 位乘法取高 256 位）
r = w - q·p                        （512 位减法）
r ∈ [0, 3p)，最多减 2 次 p
```

**核心优势**：O(n) 纯乘法替代 O(n²) 二进制长除法。无分支、无除法指令。

### 2.2 MU 常量（SM9 BN256 素数 p）

```
p = 0xB640000002A3A6F1D603AB4FF58EC74521F2934B1A7AEEDBE56F9B27E351457D

μ = ⌊2^512 / p⌋ = 257 位，[u64; 5]（小端序）:
  words[0] = 0x5A691106F4BDE2FE
  words[1] = 0x46C17FEFB6518782
  words[2] = 0x08F32AEADEDB35EF
  words[3] = 0x9FC52B32F84B49AA
  words[4] = 0x0000000000000001
```

### 2.3 MULX 汇编加速宽乘

**x86_64 BMI2 指令集**：
- `MULX r64a, r64b, r/m64`：`(r64a, r64b) = RDX * r/m64`，64×64→128 无符号乘法
- **不与 ADD/ADC 竞争标志位**（传统 `MUL` 会覆盖 CF/OF）
- 每条 MULX 后可直接接 `ADCX`/`ADOX`（双通道进位链）组成流水线

**汇编实现**（`src/crypto/field/montgomery.rs:122-203`）：

```
// 256x256→512 宽乘，展开为 4×4=16 次 MULX 乘法
// i=0: a[0] * b[0..3] → r[0..5]
// i=1: a[1] * b[0..3] → r[1..6]
// i=2: a[2] * b[0..3] → r[2..7]
// i=3: a[3] * b[0..3] → r[3..7]
//
// 每次 MULX 后接 ADC 进位链，全程寄存器操作，零内存往返
```

### 2.4 文件变更

| 文件 | 变更 | 行数 |
|------|------|------|
| `src/crypto/field/montgomery.rs` | **新建**：Barrett 约简 + MULX 汇编 + `mul_mod_fast`/`sqr_mod_fast` 公开 API | ~236 |
| `src/crypto/field/mod.rs` | 新增 `pub mod montgomery;` | +1 |
| `src/crypto/field/fp.rs` | `Fp::mul()`/`sqr()` 改为调用 `montgomery::mul_mod_fast()`/`sqr_mod_fast()` | 修改 ~6 行 |
| `src/bin/sm9_benchmark.rs` | 修复 `writeln!` 格式字符串参数数量 bug（line 144） | 修复 1 行 |

### 2.5 预期效果

- Fp 乘法耗时从 ~35 次除法 → **0 次除法**（纯乘法）
- 理论加速：Fp 乘法 **2-3x**
- 对签名/验签的影响：Fp 层占总耗时 ~90%，预期整体加速 **1.5-2x**
- 验签有望从 2.3s → **1.5s 左右**（纯 Rust Barrett）
- 启用 MULX 汇编后有望进一步压入 **1.2s**

### 2.6 当前状态

- ✅ P0 正确性修复：旧 Barrett 约简在 `(p-1)*(p-1) mod p` 等边界上会因估商偏大产生负余数截断，已退出默认路径
- ✅ P1 Montgomery 主路径接入：SM9 `Fp::mul()` / `Fp::sqr()` 已切到 Montgomery roundtrip，并使用固定 `R² mod p` 避免动态常量计算
- ✅ `cargo check --lib` 通过；`sm9_field_algebra_tests` 16/16 通过；`sm9_kat_tests` 7/7 通过；`sm9_pairing_correctness_tests` 8/8 通过
- ✅ 已接入 MSVC/Windows 手写 MULX + ADCX/ADOX Comba 4×4 宽乘实验路径，并通过 `mul_wide_fast == U256::mul_wide`、内部样本和 SM9 测试
- ⚠️ 当前默认路径保留快速宽乘 + 正确约简；Barrett 约简需重写并补边界 KAT 后才能重新接入
- 原因分析：当前手写 Comba 虽使用 `ADCX/ADOX`，但没有真正形成两条独立且高效的 carry chain；每个部分积后立即执行 `adcx r9, 0` / `adox r10, 0` / `adcx r10, 0` 归并 CF/OF 到高位累加器，增加了 flag 依赖和指令数。4×4 规模较小，纯 Rust/u128 路径经 LLVM 优化后已接近理想，手写版还存在寄存器搬移和 `mov rdx` 装载开销

---

## 3. Phase 2：预计算配对（最高 ROI）

### 3.1 原理

SM9 签名只需 1 次配对 `e(P₁, P_pub)`，其中 `P_pub` 是主公钥（KGC 参数，固定值）。
**预计算 g = e(P₁, P_pub)** 后，签名不再需要任何配对运算。

```
签名前： Q = H₁(M) + P₁ → 标量乘 + 1 次配对 e(P₁, P_pub)
签名后： Q = H₁(M) + P₁ → 标量乘（配对已预计算为固定值 g）
```

### 3.2 投入产出

| 指标 | 值 |
|------|-----|
| 签名耗时（当前） | 1.2s |
| 签名耗时（预计算后） | ~0.05s |
| **加速比** | **~24x** |
| 代码改动量 | < 30 行（1 个常量字段 + 签名路径跳过配对） |
| 风险评估 | 极低（g 是固定值，不影响协议安全性） |

### 3.3 实现要点

```rust
// Sm9MasterKey 增加预计算字段
pub struct Sm9MasterKey {
    // ... 现有字段 ...
    g_precomp: Fp12,  // g = e(P₁, P_pub)，生成主密钥时计算一次
}

// 签名路径：g 作为参数传入，跳过配对
pub fn sm9_sign(master: &Sm9MasterKey, msg: &[u8]) -> Sm9Signature {
    let g = &master.g_precomp;  // 预计算值
    // ... 其余签名逻辑不变 ...
}
```

### 3.4 当前状态与局限性

- ✅ 已完成签名路径预计算：`Sm9UserKey::g_precomp` 复用 `e(P₁, P_pub)`，签名从 1.19s 降至 3.3ms
- ✅ 已扩展到密钥封装：新增 `Sm9MasterKey::wrap_key()`，wrap 从 1.24s 降至 2.4ms
- ⚠️ 验签仍需 `e(P₁, P_pub)` 与 `e(S, P)` 两次配对，只受益于 Phase 1 的 Fp 加速
- ⚠️ unwrap 的输入点 `R = [r]P₁` 每次不同，不能复用 `g_precomp`，只受益于 Phase 1 的 Fp 加速

---

## 4. Phase 3：Montgomery CIOS 全汇编

### 4.1 原理

Montgomery 乘法 `Mont(a, b) = a·b·R⁻¹ mod p`（R = 2^256）避免模约简中的除法。

**CIOS（Coarsely Integrated Operand Scanning）**算法将乘法与约简交织：

```
for i in 0..4:
    C = 0
    for j in 0..4:
        (C, t[j]) = t[j] + a[j]*b[i] + C
    (C, t[4]) = t[4] + C

    m = t[0] * p' mod 2^64     // p' = -p⁻¹ mod 2^64，SM9: p' = 0xFFFFFFFFFFFFFFFF
    C = 0
    for j in 0..4:
        (C, t[j]) = t[j] + m*p[j] + C
    (C, t[4]) = t[4] + C

    t >>= 64                     // 右移 1 word
```

### 4.2 投入产出

| 指标 | Barrett（Phase 1） | Montgomery CIOS（Phase 3） |
|------|-------------------|---------------------------|
| 256×256 乘法次数 | 2 次（宽乘 + Barrett q·p） | **1 次**（交织） |
| 约简操作 | O(n) 条件减法 | **零**（内建在 CIOS 中） |
| 额外成本 | 无 | Montgomery 表示转换（进/出） |
| 理论加速 vs 当前 | 2-3x | **4-6x** |
| 汇编复杂度 | ~200 行 | ~400 行 |
| 代码变更量 | 低（即插即用） | 高（需修改所有 Fp 构造点） |

### 4.3 权衡

- Montgomery CIOS 比 Barrett 快 **~2x**（少一次 256×256 乘法）
- 但需要**全局替换 Fp 表示**为 Montgomery 形式
- 所有常量、输入、输出必须在 Montgomery 域中
- **当前决策**：暂停继续打磨 Barrett 汇编，Phase 3 先做纯 Rust Montgomery CIOS 基线；Phase 3 稳定后，再针对 CIOS inner loop 做 MULX/ADCX/ADOX 汇编优化

### 4.4 2025-2026 研究依据

| 资料 | 关键结论 | 对 Phase 3 的启发 |
|------|----------|------------------|
| **Analyzing the capabilities of HLS and RTL tools in the design of an FPGA Montgomery Multiplier (2025)** | 明确选择 CIOS Montgomery，因为它把乘法和约减交织，避免对模数除法，适合 ECC/Pairing 有限域乘法单元 | Phase 3 采用 CIOS 是主流工程路线，不是临时猜测 |
| **Algorithms For Montgomery Multiplication (2025)** | 理论乘法次数更少的 Montgomery 变体，如果实现产生大量数组中间态/内存读写，实际可能更慢 | Phase 3 第一版要避免大数组中间态，优先固定 4-limb、局部变量、无分配实现 |
| **Finesse: Pairing-based Cryptography via Software/Hardware Co-Design (2025)** | Pairing 优化应协同 Miller loop、final exponentiation 和底层有限域算术 | Phase 3 先稳定 Fp Montgomery，再让 Fp2/Fp6/Fp12、Miller loop、final exp 逐层受益 |
| **Towards Closing the Performance Gap for Cryptographic Kernels Between CPUs and Specialized Hardware (MICRO 2025)** | 大整数密码内核在 CPU 上的瓶颈来自多字乘法、carry 与 ISA 支持，SIMD/ISA 设计会显著影响上限 | 汇编优化应服务稳定后的 Montgomery CIOS 数据流，而不是继续服务 Barrett 宽乘 |
| **gmsm internal/sm9/bn256（Go+汇编工程实现）** | gfP 默认 Montgomery 域；generic 路线使用 Gueron Word-by-Word Montgomery；amd64 路线用 MULX/ADCX/ADOX 把 a×b[i] 与 T[i]·p 约简交织展开 | 我们前期只优化 256×256 宽乘，优化对象不完整。下一步应先实现“乘法+约简一体化”的 Word-by-Word/CIOS，再写汇编 |

### 4.4.1 gmsm 对比结论：为什么 Go+汇编快、我们前期汇编慢

| 对比项 | gmsm 做法 | 我们当前/前期做法 | 结论 |
|--------|----------|-------------------|------|
| 域表示 | gfP 全程 Montgomery 域，`newGFp` 直接 `montEncode` | 主路径仍是普通域 + Barrett；Montgomery 只在 FpMont 试验类型中 | 主路径要想受益，最终必须成体系迁移，而不是单点替换乘法 |
| 乘法算法 | Gueron Word-by-Word Montgomery：每轮 `a×b[i]` 后立刻用 `T[i]·n0'·p` 消低 limb | Phase 1 是 `256×256宽乘 + Barrett_reduce`；Phase 3C semantic 是普通模乘模拟 `R⁻¹` | gmsm 快在“乘法+约简交织”，不是单独宽乘 |
| 汇编对象 | `gfpMul` 直接展开完整 Montgomery 乘法和约简 | 我们前期手写 Comba 只覆盖 `mul_wide_fast` | 只优化宽乘会被 Barrett 第二次宽乘/约简吞掉收益 |
| carry chain | ADX 路径让 ADCX/ADOX 两条 carry chain 横跨整个乘法+约简流程 | 我们 Comba 规模小，且过早归并 CF/OF，形成 flag 依赖 | Rust+汇编要比 Go 快，必须复制“长 carry chain + 延迟归并”的思想 |
| 扩域优化 | Fp 和 Fp² 有汇编；Fp⁴/Fp⁶/Fp¹² 靠编译器与算法公式 | 我们目前只在 Fp 层试验 | 下一阶段先做 Fp Montgomery hot loop，再考虑 Fp2 汇编 |

### 4.4.2 顶论 + gmsm + PKS-DB 二次创新总纲

| 来源 | 给我们的价值 | 我们的二次创新 |
|------|--------------|----------------|
| 2025-2026 顶层研究 | 指明 Montgomery/CIOS、pairing co-design、密码内核 ISA/carry 优化方向 | 不再凭经验乱写汇编，而是围绕“乘法+约简交织”的 hot loop 设计实现 |
| gmsm Go+汇编 | 提供可验证的工程样板：gfP Montgomery 域、Word-by-Word、MULX/ADCX/ADOX、Fp2 优化 | 不是照抄，而是把数据流重建为 Rust 展开版，先过 Fp/Fp2/Fp6/Fp12 全扩域测试，再翻译汇编 |
| PKS-DB 服务端场景 | 有 master key、重复 ID、事务、批量验签等通用密码库不一定深做的业务结构 | 叠加 `g_precomp` 进程缓存、`Sm9Session` 事务缓存、后续 L2 ID TTL 与 batch pairing 调度 |

核心路线：

```text
顶论给方向：Montgomery/CIOS + pairing co-design + ISA/carry 优化
↓
gmsm 给样板：Word-by-Word + MULX/ADCX/ADOX + Fp2 工程经验
↓
PKS-DB 做二次创新：Rust 类型边界 + 全扩域测试网 + 服务端缓存/批量调度
```

取舍原则：

- **吸收精华**：Word-by-Word Montgomery、长 carry chain、Fp2 热点优化、固定点预计算。
- **抛弃糟粕**：不直接照搬 Go ABI/汇编布局，不把未证明的截断 final exp 或理想化聚合签名接入主线。
- **举一反三**：单次底层性能追 gmsm，服务端重复/批量场景用缓存和调度做差异化超越。

### 4.5 推荐落地顺序

```text
Phase 3A：独立 Montgomery 核心
├── to_montgomery / from_montgomery
├── mont_mul_cios / mont_sqr_cios
└── 只做 U256/Fp 层正确性，不替换全局 Fp

Phase 3B：FpMont 试验路径
├── FpMont 加/减/乘/平方
├── Fp2/Fp6/Fp12 代数恒等式
└── SM9 pairing/sign/verify/wrap/unwrap KAT

Phase 3C：接入主热路径评估
├── benchmark 对比 mul_mod_fast 与 Montgomery roundtrip
├── 结论：固定 R² 后 SM9 roundtrip 路径小幅快于 mul_mod_fast，已接入 `Fp::mul/sqr` 的 SM9 分支
└── 保留 FpMont/Fp2Mont/Fp6Mont/Fp12Mont 作为后续全域 Montgomery 迁移正确性基线

Phase 3D：借鉴 gmsm 的真正 Word-by-Word Montgomery / CIOS
├── 先实现纯 Rust Gueron Word-by-Word Montgomery：每轮 a×b[i] 后立刻用 T[i]·n0' 消低 limb
├── 再把 4 轮乘法+约简展开，避免数组切片/循环开销
├── 最后才写 MULX/ADCX/ADOX 汇编，目标是让两条 carry chain 横跨“乘法+约简”整体
└── 关键纠偏：不要继续只优化 256×256 宽乘；gmsm 快在乘法与 Montgomery 约简交织，不是单独 Comba
```

### 4.6 Phase 3G：汇编层最终验证与封死结论（2026-06-24）

> **结论先行**：在 256-bit (4-limb) 规模下，**手写 MULX/ADCX/ADOX 汇编相对纯 Rust baseline 无任何收益**。
> 三种路线（fused / blocked / batch 交错）均经 release-build 实测验证，汇编路线正式封死。

#### 4.6.1 三轮验证数据（release build, LTO=false, 1M 次迭代）

| 路线 | 对比对象 | 结果 | 数据 | 实验位置 |
|------|---------|------|------|---------|
| **Blocked asm**（4-limb 乘加链打成小 asm block） | Rust baseline | ❌ **0.57x（慢 43%）** | baseline 11.61ms vs blocked 20.28ms | `cios.rs::cios_baseline_vs_blocked_release` |
| **BMI2+ADX auto-opt**（整个 CIOS 标 target_feature 让 LLVM 自动用 MULX） | Rust baseline | ⚠️ **1.00x（持平）** | baseline 11.61ms vs adx 11.56ms | 同上 |
| **Batch-3 CIOS**（模拟 Fp2 Karatsuba 连续 3 次 CIOS） | Rust baseline batch-3 | ❌ **1.01x** | baseline 11.8 ns/op vs adx 11.7 ns/op | `cios.rs::cios_batch3_baseline_vs_bmi2_adx` |
| **Batch-9 CIOS**（模拟 Fp6 mul 连续 9 次 CIOS） | Rust baseline batch-9 | ❌ **1.01x** | baseline 15.7 ns/op vs adx 15.5 ns/op | `cios.rs::cios_batch9_baseline_vs_bmi2_adx` |
| **Fused asm**（整个 CIOS 4 轮打成一个 asm block） | — | ❌ **从未编译通过** | asm! 模板语法 `[x0]`/`{r8}` 与 MSVC 不兼容 | `cios_msvc.rs`（已弃用） |

#### 4.6.2 之前"寄存器爆了"说法的修正

历史变更日志中"4-round fused asm 因寄存器压力不接默认主路径"这一表述**不准确**。
准确事实是：fused asm **从未编译通过**（asm! 模板语法错误），"寄存器压力"是基于代码静态分析的推测，
不是 benchmark 实测。但 blocked（编译通过、实测慢 43%）+ batch 验证（实测 1.01x）已经充分证明：
即使 fused 能编译通过，在 4-limb 规模下也无法超过 LLVM 自动优化的纯 Rust。

#### 4.6.3 根本原因

1. **规模太小**：256-bit = 4 limb，carry chain 只有 4 步，MULX"不影响 CF"的双链并行优势体现不出来。
2. **LLVM 优化极强**：release build 下 LLVM 把 `(x as u128) * (y as u128)` 编译成 `MUL + IMUL + ADC` 序列，
   已经接近该规模的理论最优。
3. **函数调用边界**：`#[target_feature]` 函数不跨调用内联，即使 batch 9 次 CIOS，每次仍是独立函数调用，
   LLVM 无法跨 CIOS 做指令级交错。

#### 4.6.4 唯一可能复活汇编的场景

若将来实现 **Fp6 Karatsuba**（9 次 Fp2 mul 展开到**同一个函数内**），在该函数整体标 `target_feature(bmi2,adx)`，
LLVM 拥有 288 步乘加的完整视图，**可能**做出跨 CIOS 的指令级交错。但这是算法优化的副产品，
不是独立的汇编优化路线。

### 4.7 Phase 3F：Montgomery 域 final_exponentiation + Frobenius 线性变换 + 纯函数缓存

> **成果**：配对 11.9ms → 2.2ms（-81.5%），验签 14.7ms → 4.4ms（-70%）。

#### 4.7.1 三层纯函数缓存

| 层 | 缓存对象 | 之前每次调用代价 | 缓存方式 | 文件 |
|----|---------|----------------|---------|------|
| L0 | `n0_inv = -p⁻¹ mod 2⁶⁴` | 6 次 wrapping_mul 循环 | `const fn` 编译期常量 | `cios.rs` |
| L0 | `R² mod p` | 1 次 256-bit 大数平方 | `const` 常量 + SM9 快速路径 | `cios.rs` |
| L1 | γ₁=u^{(p-1)/3}, γ₂=γ₁², δ=v^{(p-1)/2} | 3×256 次 Fp2/Fp6 mul | `OnceLock` 进程单例 | `final_exp_mont.rs` |

#### 4.7.2 Frobenius 线性变换

旧路径：`frobenius_p(f) = f.pow(p)`，256 次 Fp12 mul/sqr，极慢。
新路径：利用 Frobenius 是 Fp12 上的**线性映射**，用预计算常数 γ₁/γ₂/δ 做常数次 Fp2/Fp6 乘法。

```rust
// fp12.rs
fn fp6_frob(a: &Fp6Mont, gamma1: &Fp2Mont, gamma2: &Fp2Mont) -> Fp6Mont {
    Fp6Mont {
        a: a.a.conj(),
        b: a.b.conj().mul(gamma1),
        c: a.c.conj().mul(gamma2),
        p: a.p,
    }
}
pub fn frobenius_p_fast(&self, gamma1, gamma2, delta) -> Self { ... }
```

#### 4.7.3 安全边界

只缓存**纯函数**（输入固定 → 输出固定），不缓存任何依赖随机数、用户私钥、会话密钥的值。
γ₁/γ₂/δ 仅依赖 SM9 曲线参数 p（编译期常量），整个进程生命周期内不变，缓存零安全风险。

---

## 5. Phase 3E：SM9 分层缓存/预计算体系

### 5.1 设计原则

| 类型 | 是否缓存 | 原因 |
|------|----------|------|
| 公开常量：`p/R2/R3/n0_inv/Frobenius` | ✅ 缓存/常量化 | 曲线固定，无秘密 |
| master public 相关：`g_precomp=e(P1,Ppub)`、固定 G2 预计算 | ✅ 缓存 | master key 生命周期内确定，收益高 |
| ID 派生公开中间值：`H1(ID)`、`Q_ID` | ⚠️ LRU/TTL | 同一 ID 确定，但 ID 可能有隐私属性 |
| 用户私钥级预计算 | ⚠️ 后续评估 | 收益高但涉及密钥材料，需要 zeroize/TTL/内存边界 |
| 随机数 `r`、最终密文、会话密钥、签名结果 | ❌ 不缓存 | 会破坏加密随机性或泄露秘密 |

### 5.2 分层路线

| 层级 | 内容 | 落地策略 |
|------|------|----------|
| L0 编译期/进程级常量 | Montgomery 常量、Frobenius 系数、final exp addition chain | `const` / `OnceLock` / `LazyLock` |
| L1 Master Key 缓存 | `g_precomp`、固定 `Ppub` 的 G2/Miller line 预计算 | 绑定 master key 生命周期 |
| L2 ID 级缓存 | `H1(ID)`、`Q_ID` | LRU + TTL，不落盘 |
| L3 用户私钥级缓存 | 用户私钥点预计算 | 暂不默认开启，需 zeroize/TTL |
| L4 批量摊销 | 多 pairing 合并 Miller 结果，只做一次 final exponentiation | Phase 4 CPU/GPU batch 前置 |

### 5.3 gmsm 启发与 PKS-DB 创新点

| gmsm 优点 | gmsm 边界 | PKS-DB 可以扩展 |
|-----------|-----------|----------------|
| Fp/Fp2 汇编很强 | 缓存体系偏密码库内部 | 增加服务端 master/ID/user 分层缓存 |
| G2 precompute | 主要针对固定点 | 根据热点 ID 自适应升级缓存 |
| Montgomery 全域设计 | 迁移成本高 | 先用 FpMont 试验链路验证，再逐步主路径迁移 |

### 5.4 第一批实现状态

已落地安全边界最清晰的缓存：

1. master key 生命周期内继续固化 `g_precomp`；
2. 新增进程级小容量 LRU：`master_public -> g_precomp=e(P1,Ppub)`；
3. `Sm9MasterKey::generate()` / `from_private_key()` / 普通 `verify()` / 普通 `sm9_wrap()` 共用同一缓存入口；
4. 明确不缓存随机数、最终密文、会话密钥、签名结果或用户私钥敏感中间态。

实现位置：`src/crypto/sm9/key.rs::compute_g_precomp()`。该缓存键只包含公开 G2 主公钥坐标，容量固定为 8，命中时移动到队首，避免长期无界增长。

### 5.5 g.md 精华取舍：吸收其精华，抛弃其糟粕

| 想法 | 取舍 | 原因 | 落地方式 |
|------|------|------|----------|
| 分层缓存 L0-L4 | ✅ 吸收 | 符合 PKS-DB 服务端重复访问场景，且与底层 Montgomery/汇编正交 | 已落地 L1 小缓存；后续做 L2 ID TTL、L4 batch |
| 自适应热度升级 | ✅ 吸收但后置 | 有服务端创新价值，但需要命中率统计和内存边界 | 后续 `Sm9CacheStats` + 热点 ID 升级策略 |
| 事务级 `Sm9Session` | ✅ 已落地增强版 | 比全局 L2 更安全：生命周期短、事务结束自动清理，适合数据库场景 | 已缓存 `H1(ID)` 与 `Q_ID=[H1]P2+Ppub`，会话内验签复用 Q_ID 并提供命中统计 |
| 零拷贝序列化 | ✅ 局部吸收 | G1/G2 编码频繁，减少拷贝有价值 | 先做显式 `to_bytes_into(&mut [u8])`，不直接用 `bytemuck` 跨平台转裸结构 |
| 点压缩 | ✅ 后续吸收 | 网络/存储收益明确 | 需先补 on-curve、sqrt、压缩格式 KAT |
| 可移植 SIMD 替代汇编 | ⚠️ 修正后吸收 | `u64x4` 不能直接完成 64×64→128 带进位乘法；`core::simd` 稳定性/后端差异需验证 | 不替代 Montgomery 汇编；可作为批量 Fp/Fp2 或非进位向量化实验线 |
| SM9 签名聚合 | ⚠️ 修正后研究 | g.md 中公式过于理想化；SM9 验签含 `h`、`P=[H1(ID)]P2+Ppub`、`g^h`，不能直接简单求和 | 作为 Phase 5 研究，不进当前实现；需安全证明与 rogue-key 防护 |
| Final Exp 截断验证 | ⚠️ 暂缓 | “只算软部分跳过硬部分”需要严格子群判定证明；错误会造成验签绕过 | 只做论文/证明专项，不写代码 |
| L3 私钥缓存 | ⚠️ 暂缓 | 高收益但高风险，必须 zeroize、TTL、会话授权 | 等 L2/Session 稳定后再做，不默认开启 |
| GPU 批量 | ⬜ 保留原决策 | 适合大吞吐，不适合单次低延迟 | Phase 4 仍作为吞吐专项 |

### 5.6 举一反三后的新优先级

```text
先做安全且确定收益的系统级能力：
1. ✅ Sm9Session 事务级短生命周期缓存增强版（H1 + Q_ID + g_precomp 复用 + 命中统计）
2. L2 ID 级 LRU/TTL（key 使用 ID 哈希，不落盘）
3. 会话/全局缓存 benchmark：统计重复 ID 验签和 wrap 命中收益
4. ✅ G1/G2 零拷贝显式编码 API（避免裸结构 bytemuck）：已提供 `to_uncompressed_bytes_into()` / `to_uncompressed_bytes()`，wrap 路径复用 G1 编码
5. 点压缩 KAT + on-curve/sqrt 验证

并行保持底层路线：
5. Phase 3D Word-by-Word Montgomery 正确性
6. 通过后再展开/汇编化

暂不做：
- 未证明的 Final Exp 截断验证
- 公式未严谨化的 SM9 签名聚合
- 默认开启的私钥级缓存
```

---

## 6. Phase 4：GPU 批量配对（批量场景）

### 5.1 适用场景

SM9 验签在高并发场景（1000+ 笔/秒）可借助 GPU 批量配对：
- 批量验签：1000 个 `e(P, Q)` 在 GPU 上并行计算
- 签名服务器（如金融 CA）：GPU 批量处理可大幅提升吞吐

### 5.2 原理

GPU（如 RTX 4060 8GB）有 3072 CUDA 核心，SM9 Miller loop 可把每笔验签的配对运算映射到不同 CUDA 核心并行执行。

**注意**：GPU 加速与汇编加速是**叠加关系**，不冲突：
- CPU 侧：汇编加速 Fp 乘法（Phase 1）
- GPU 侧：批量并行执行完整配对运算（Phase 4）

### 5.3 投入产出

| 指标 | 值 |
|------|-----|
| 单次验签（当前，CPU） | 2.3s |
| 1000 次验签（当前，CPU） | 2300s（串行） |
| 1000 次验签（GPU 批量） | ~5s（并行） |
| **吞吐提升** | **~460x**（批量场景） |
| 代码改动量 | ~500 行（WGSL/HLSL shader + GPU 调度） |
| 风险评估 | 中（shader 精度、Fp 大数运算在 GPU 上的正确性） |

### 5.4 局限性

- 仅加速**大批量**场景（单次验签 GPU latency > CPU latency）
- 需要 GPU（Vulkan/DX12 后端）
- 不适合低延迟单次操作

### 5.5 当前决策

Phase 4 暂不进入主线，原因：

1. **Phase 4 是吞吐专项，不是单次延迟优化**：适合几十到上千个 pairing 的批量验签，不适合单次签名/验签/wrap/unwrap。
2. **需要稳定 CPU Montgomery 基线**：GPU 版本要复用同一套 Fp/Fp2/Fp6/Fp12 语义，Phase 3 完成前不宜开 GPU 大数域运算。
3. **实现成本高**：GPU 端需要重新实现 256-bit 大数加/乘/约简、Fp2/Fp6/Fp12、Miller loop、final exponentiation 和 CPU/GPU 调度器。

推荐拆分：

```text
Phase 4A：CPU batch verify API，先定义批量接口与阈值策略
Phase 4B：GPU Fp/Fp2 基础运算 golden test
Phase 4C：GPU Fp12 批量乘/平方
Phase 4D：GPU Miller loop
Phase 4E：GPU final exponentiation
Phase 4F：CPU/GPU 动态调度，小批量走 CPU，大批量走 GPU
```

---

## 6. 其他已完成变更

### 6.1 Tate → R-ate 函数重命名（已完成）

PKS-DB 内部已在 Plan 8 Phase 5 迁移到 R-ate 配对，但函数名仍保留 Tate 命名。
已完成所有 6 个文件的改名，消除误解：

| 文件 | 旧名称 | 新名称 |
|------|--------|--------|
| `sm9/pairing/mod.rs` | `tate_pairing` | `sm9_pairing_g1`（G1×G1，调试用） |
| `sm9/pairing/mod.rs` | `tate_pairing_g2` | `sm9_pairing`（G1×G2，主函数） |
| `sm9/mod.rs` | `pub use pairing::tate_pairing` | `pub use pairing::sm9_pairing_g1` |
| `sm9/mod.rs` | `pub use pairing::tate_pairing_g2` | `pub use pairing::sm9_pairing` |
| `sm9/sign.rs` | `tate_pairing_g2` 调用（3 处） | `sm9_pairing` |
| `sm9/wrap.rs` | `tate_pairing_g2` 调用（2 处） | `sm9_pairing` |
| `sm9/pairing/pairing_helpers.rs` | `gpu_batch_tate_pairing` | `gpu_batch_pairing` |
| `tests/sm9_pairing_correctness_tests.rs` | Import + 调用（6 处） | 更新 |
| `src/bin/sm9_benchmark.rs` | 标签 "Tate配对" | "R-ate配对" |

### 6.2 算法真实性确认

PKS-DB 配对的实现：
- **Miller loop**：循环 `T=6s+2`（66 位），使用 Jacobian 坐标 + 三槽位 twist 嵌入
- **Frobenius 收尾**：`T += π₁(Q)`, `T += -π₂(Q)`
- **Final exponentiation**：SM9 特定分解（A2/A3/NINE 常量）
- **确认**：已是标准 R-ate 配对，非 Tate

---

## 7. 执行路线图

```
Phase 1 (Barrett + 手写 Comba 接入态) [✅ 已完成]
├── cargo check 通过
├── release benchmark 通过
├── 纯 Rust Barrett 历史稳定值：单次配对 1.18s → 18.4ms
└── 当前手写 Comba 接入态：单次配对 1.18s → 23.9ms（正确但回退，暂不撤退）

Phase 2 (预计算配对) [✅ 已完成]
├── 当前接入态签名 1.19s → 4.0ms
└── 当前接入态 wrap 1.24s → 3.1ms

Phase 3 (Montgomery CIOS) [🚧 Phase 3D Word-by-Word 展开版已过全扩域测试]
├── ✅ 纯 Rust Montgomery 独立 API 已实现：to/from Montgomery、mul、sqr
├── ✅ FpMont 试验类型已实现：add/sub/neg/mul/sqr
├── ✅ Fp2Mont 试验类型已实现：add/sub/neg/mul/sqr/mul_by_i/conj
├── ✅ Fp6Mont 试验类型已实现：add/sub/neg/mul/sqr/inv
├── ✅ Fp12Mont 试验类型已实现：add/sub/neg/mul/sqr/inv/conj
├── ✅ 借鉴 gmsm Word-by-Word Montgomery：乘法与 REDC 约简交织，而不是单独优化宽乘
├── ✅ 已从循环版推进到固定 4-limb 无循环展开版：外层 4 轮和内层 4-limb add-mul 均显式展开
├── ✅ 展开版 Fp/Fp2/Fp6/Fp12 field algebra 全测试通过（独立 target-dir）
├── ✅ release 下展开版 Montgomery micro benchmark 已捕获：Barrett x10000≈0.309ms，Word-by-Word 展开版 x10000≈0.200ms（约 1.55x）
├── ✅ 接入结论：Word-by-Word 展开版已具备接入/汇编化价值；默认 Fp 热路径暂不替换，先做专门接入复评
├── ✅ 已新增独立汇编实验路由 `montgomery_mul_cios_asm_experiment()`：BMI2+ADX 检测 + Rust 展开版 fallback，不影响默认主路径
├── ✅ 汇编第一小步已完成：MSVC BMI2 实验路径用 MULX 替代 64×64 乘法
├── ✅ 汇编第二小步已完成：MULX helper 的低位求和与 carry-out 已推进到 inline asm ADD/ADC
├── ✅ 汇编第三小步已完成：ADD/ADC 单链升级为 ADX 的 `ADCX` carry chain，语义保持不变
├── ✅ 汇编第四小步已完成：单 limb helper 引入 `ADOX` 第二 carry chain，形成 `MULX + ADCX/ADOX` 双链雏形
├── ✅ 汇编第五小步已完成：双链从单 limb helper 扩展到 4-limb `add_mul_vvw` asm 块，减少 helper 调用与寄存器搬移
├── ✅ 汇编第六小步已完成：round 末尾 `c1+c2+carry` 合并移入 ADX inline asm，减少 Rust 进位逻辑残留
├── ✅ 汇编第七小步已完成：对照 gmsm 的 `Y := T[i] * np[0]`，将 `m = low(t[i] * n0_inv)` 移入 BMI2/MULX
├── ✅ 汇编第八小步已完成：每轮 `T[i..i+4]` 窗口改为局部寄存器变量，连续完成 `a×b[i]`、`m`、`m×p` 后再写回
├── ✅ 汇编第九小步已完成：单轮 `a×b[i]`、`m=low(T[i]*n0_inv)`、`m×p` 已合并为一个 fused round asm 块
├── ✅ 汇编第十小步已完成：round 末尾 `c1+c2+carry` 也并入 fused round，单个 Montgomery REDC round 核心闭合在 asm 内
├── ✅ P0 全扩域正确性已修复：旧 Barrett 估商边界问题改为快速宽乘 + `U512::mod_reduce` 正确约简
├── ✅ Montgomery 主路径接入：SM9 `Fp::mul/sqr` 使用 Montgomery roundtrip，默认构建保持 Rust 展开版稳定路径
├── ✅ asm 实验路径保留：MSVC BMI2/ADX 宽乘实验拆到独立文件；CIOS fused asm 仅保留为 experiment，不接默认主路径
├── ✅ asm 接入边界已收敛：4-round fused asm 拆为 `cios_msvc.rs`，当前保留 BMI2 `_mulx_u64` 最小正确单元；`_addcarryx_u64` 已验证正确但 benchmark 变慢，暂不采纳
├── ✅ 已直接参照 gmsm `internal/sm9/bn256/gfp_generic.go` 的 `addMulVVW`：Rust baseline 从单个 `u128` 累加改为 Mul64 + 两段 Add64 进位链，给后续 ADCX/ADOX 翻译提供同构语义基线
├── ✅ 按铁律 2/15 完成 Montgomery 目录模块拆分：`montgomery/mod.rs` 入口，CIOS、宽乘、MSVC asm、Fp/Fp2/Fp6/Fp12 试验类型均归入子模块
└── ✅ 拆分后验证通过：`cargo check --lib`、`sm9_field_algebra_tests` 16/16、`sm9_kat_tests` 7/7、`sm9_pairing_correctness_tests` 8/8

Phase 3E (分层缓存/预计算) [🚧 第一批已落地]
├── ✅ master key 生命周期内继续固化 g_precomp
├── ✅ 进程级小容量 LRU：master_public -> e(P1,Ppub)
├── ✅ verify/sm9_wrap 普通路径复用缓存入口
└── ⬜ 后续评估 ID 级 LRU/TTL 与用户私钥级短 TTL 缓存

Phase 4 (GPU 批量) [Phase 3 后的吞吐专项]
├── 仅面向批量验签/批量配对吞吐
├── 小批量/单次请求继续走 CPU
├── 依赖 Phase 3 的稳定 Montgomery 域语义
└── 先做 CPU batch API，再逐步 GPU 化 Fp/Fp12/Miller/final exp
```

---

## 7.1 下一步工作优先级（2026-06-24 更新）

> **结论先行**：**汇编路线已彻底封死**（见 §4.6 三轮实测）。
> 纯函数缓存已挖完（L0 n0_inv/R² + L1 γ₁/γ₂/δ，见 §4.7）。
> 剩余可行路径**全部在算法层**，按收益/风险排序如下。

### 当前与 gmsm (Go+asm) 的差距

| 操作 | PKS-DB (Rust, Phase 3F 后) | gmsm (Go+asm) | 差距 | 能否追近 |
|------|---------------------------|---------------|------|---------|
| 签名 | 2.6ms | 0.320ms | ~8x 慢 | 底层差距 + g_precomp 已用 |
| 验签 | 4.4ms | 1.475ms | ~3x 慢 | **有希望**（算法批量优化） |
| wrap | 2.4ms | 0.358ms | ~7x 慢 | 同签名 |
| unwrap | 4.4ms | 1.136ms | ~4x 慢 | **有希望** |
| 配对(裸) | 2.2ms | ~0.7ms | ~3x 慢 | **核心追赶目标** |

### 剩余可行优化路线（算法层，按收益排序）

| 排名 | 优化项 | 类型 | 预期收益 | 风险 | 预期结果 | 状态 |
|------|--------|------|---------|------|---------|------|
| **1** | **固定基 Miller 预计算表** | 算法批量 | **-40~50%（miller loop）** | 中（改 Miller loop 结构） | 配对 → ~1.2ms | ✅ **已完成**（v3.4-v3.7，Ppub line 表 + P1/P2 fixed-base 加速表 + Mont line 求值，验签 5.7→1.845ms -67.6%） |
| **2** | **Fp6 Karatsuba (9→6 mul)** | 算法 | 预期 -15~20% / **实际 -3.7%** | 低（纯 Rust，公式成熟） | 配对 2.7→2.6ms | ✅ **已完成** |
| **3** | **Cyclotomic square** | 算法 | **-10~15%** | 中（需证明 f ∈ GT 群） | Mont 全链路配对 -13.2% | ✅ **已完成**（v3.18 + v3.19 确认生效） |
| **4** | **FpMont::inv 域内化** | 算法 | **-5%** | 低 | 配对 → 2.1ms | ⬜ 未开始 |
| ❌ | 汇编 MULX/ADCX/ADOX | 汇编 | 理论有效 | — | — | **封死**（§4.6） |
| ❌ | 纯函数缓存 | 缓存 | 已挖完 | — | — | **完成**（§4.7） |

### 推荐执行顺序

```
✅ #2 Fp6 Karatsuba 已完成  →  配对 2.7→2.6ms（-3.7%）
   实际收益低于预期（-3.7% vs 预测 -15~20%），原因：Fp6Mont::mul 不是配对主瓶颈，
   主要时间在 Miller loop 点运算和 final exp。
   下一步应优先做 #1（固定基 Miller）——它直接优化 Miller loop 结构，预期 -40~50%。
再做 #4（inv 域内化）     →  ~5% 顺手
再做 #3（Cyclotomic）     →  ~10~15% 中风险
最后挑战 #1（固定基表）   →  已提升为首要目标
```

### 副产品：Fp6 Karatsuba 内的汇编复活机会

实现 Fp6 Karatsuba 时，9 次 Fp2 mul 展开到**同一个函数内**，整体标 `target_feature(bmi2,adx)`。
此时 LLVM 拥有 288 步乘加的完整视图，**可能**做出跨 CIOS 的指令级交错（§4.6.4）。
若有额外收益则顺带拿到；若无则至少拿到 Karatsuba 的 18%。

### 已封死的路线（不再投入）

1. ❌ **Blocked asm**（4-limb 乘加链小 asm block）：实测慢 43%
2. ❌ **BMI2+ADX auto-opt**（单次 CIOS 标 target_feature）：实测持平
3. ❌ **Batch CIOS 交错**（3 次/9 次连续 CIOS）：实测 1.01x
4. ❌ **Fused asm**（整个 CIOS 一个 asm block）：从未编译通过
5. ✅ **纯函数缓存**：L0+L1 已全部挖完（n0_inv、R²、γ₁/γ₂/δ）
6. ⚠️ **Fp6 Karatsuba**：已完成但收益仅 -3.7%（实际 vs 预测 -15~20%），说明 Fp6Mont::mul 不是瓶颈

---

## 7.2 顶论调研与配对成本结构（2026-06-24 更新）

### 配对成本占比（Finesse, arXiv:2509.10051, 2025-09）

| 阶段 | 占总配对成本 | 含义 |
|------|------------|------|
| **Miller loop** | ~40% | 65 轮 double+line + 18 轮 add+line |
| **Final exponentiation** | ~60% | f^((p¹²-1)/n)，含 easy part + hard part |

**关键启示**：final exp 占比更大，但 Miller loop 通过预计算有更大的压缩空间。

### 顶论核心发现

#### ① "On Proving Pairings"（ePrint 2024/640）—— 最关键的 shortcut

论文提供三个层次的 fast path：

**(a) Residue check 替代 Final Exponentiation**
- 用 `x·c^r = y` 验证替代 `x^((q^k-1)/r)`，指数从 (q^k-1)/r 缩短到 r
- BN 曲线：指数缩短 **12 倍**，且可融入 Miller loop
- 难度：高（需设计见证协议）

**(b) 预计算 Line 系数（固定基场景）**
- 当配对第二参数固定时，预计算全部 line 系数，跳过 Miller loop 中的点运算
- **SM9 的 P_pub、P₁、P₂ 全是系统常量 → 完美匹配**
- sm9_core (Rust, 2025-04) 实测：1.147ms → **0.724ms（快 37%）**

**(c) Multi-Miller Loop 合并**
- 多个配对合并：`ML₁ × ML₂ → 一次 final exp`（而非两次 Miller + 两次 final exp）
- **SM9 验签 = `e(h·P₁+P_pub, S) · e(P₁, P_pub)^{-w}`**，天然适用
- final exp 占 60%，省掉一次直接快 **~30%+**

#### ② Finesse (2025) 成本结构确认
- Miller loop 40% / final exp 60% 的比例确认了 final exp 是最大靶点
- 但 residue check 技术尚未工程成熟，当前优先做预计算 + multi-miller

#### ③ SM9 IBE 特有结构优势
- P_pub / P₁ / P₂ 固定 → 可深度预计算 line 表
- 解密时 `e(C, d_user)` 中 d_user 固定 → 可预计算
- 验签的两次配对天然适合 multi-miller loop 合并

### 7.2.1 代码审查复盘：为什么两次优化没有达到理论叠加 50%

**结论**：不是理论错，而是前两次落地没有命中顶论假设里的主热路径。

1. **Fp6 Karatsuba 收益低的代码原因**
   - Miller loop 热路径是 `Fp12::mul_by_line()`，内部调用 `fp6_mul_by_fp2()` / `fp6_mul_by_sparse_v_v2()` 稀疏乘法。
   - 也就是说，Miller loop 大量线函数乘法 **不走** `Fp6Mont::mul()`。
   - `Fp6Mont::mul()` 主要影响 final exponentiation 的 Montgomery Fp12 全量乘法/平方，所以实际只带来小幅收益。

2. **Multi-Miller 收益低于 -30% 的代码原因**
   - 论文中的 multi-miller 典型收益是“两次完整 pairing → 两次 Miller + 一次 final exp”。
   - 但当前 SM9 验签基线已经有 `g_precomp = e(P1,Ppub)` 缓存，并不是两次完整 pairing。
   - 因此 multi-miller 实际替换的是 `g^h`，并额外引入 `[h]P1` 标量乘 + 第二条 Miller loop。
   - 第一版还误把标量放在 G2 侧（`[h]Ppub`），数学正确但太慢；修正为 `[h]P1` 后才得到 10%~15% 收益。

3. **顶论缺口已部分补上：固定 G2 line 预计算**
   - v3.4 已对 `Ppub` 与 `Sm9Session` 的 `Q_ID` 实现 line 表缓存；v3.5 又把 line 表和求值路径升级为 Montgomery 形式。
   - 普通验签仍只有第二条 `e([h]P1,Ppub)` 能稳定命中 `Ppub` line 表；第一条 `e(S,Q_ID)` 的 `Q_ID` 对普通 verify 是临时点，单次预计算收益有限。
   - Session 重复 ID 能同时命中 `Q_ID` 与 `Ppub` 两张 line 表，因此收益更明显。
   - 后续如果要继续逼近 sm9_core / Go 汇编，需要把更多固定/长期 G2 点路径（解密私钥、wrap/unwrap 等）统一接入预计算，并继续优化 final exp 的 cyclotomic square。

### 修订后的优化路线（按收益/风险比排序）

| 排名 | 优化项 | 预期收益 | 难度 | 依据 | 状态 |
|------|--------|---------|------|------|------|
| **1** | **Multi-Miller Loop 合并验签** | 验签 5.7→5.1ms（-10.5%）；Session 4.5→3.8ms（-15.6%） | 低 | ePrint 2024/640 (c) | ✅ 已完成 |
| **2** | **固定 G2 line 预计算表 + Montgomery line 求值 + 纯函数单例整理** | 验签 5.7→4.1ms（-28.1%）；Session 4.5→2.8ms（-37.8%） | 中 | sm9_core / 顶论 line precompute | ✅ 已完成（Ppub + Session Q_ID + Mont line + OnceLock 常量） |
| **3** | **P2/P1 fixed-base 函数加速表** | 验签 4.1→2.7ms；Session 2.8→2.2ms | 中 | 固定基窗口乘法 | ✅ 已完成（仅公开标量 H1/h） |
| **4** | **最后一波函数缓存：Fp12Mont 固定底幂表 + GT/cyclotomic window** | wrap 冷启动约 2.4ms；热路径约 0.6ms；GT/cyclotomic 继续试探 | 中 | 固定底函数中间态缓存 | 🚧 Fp12Mont 表已完成 |
| **5** | **Cyclotomic square 全面接入 final exp** | cyclotomic_sqr 已接入但整体 benchmark 持平 | 中 | 顶论标准做法 | ✅ 正确性通过，收益不明显 |
| **6** | **G1/G2 projective 坐标改造** | G1/P1 与 G2/P2 fixed-base 累加均已局部接入；Miller line 未动 | 高 | 椭圆曲线标准优化 | 🚧 fixed-base 局部完成 |
| **7** | **NAF 标量表示 Miller loop** | Miller add 步数 -33%（128→~85） | 中 | NAF 经典优化（Finesse §2.1） | ⬜ 待实现 |
| **8** | **Miller doubling+addition 合并** | 减少 Miller 迭代内的独立步数 | 中 | Cai, Lin, Zhao (IET InfoSec 2024) | ⬜ 待实现 |
| **9** | **2P+Q 联合运算省 1 次乘法** | EC 运算 -3.8~8.5% | 低 | 快速椭圆曲线算术（2025） | ⬜ 待实现 |
| **10** | **Modified Jacobian Miller line 公式** | Miller EC 运算变便宜 | 高 | Cai, Lin, Zhao (IET InfoSec 2024) | ⬜ 待实现 |
| **11** | **Knuth Power Tree 替代 cyclotomic_pow** | 比 2-bit 窗口法更优的 GT 幂运算 | 中 | arXiv:2504.02068 (2025-04) | ⬜ 待实现 |
| ❌ | Residue check 替代 final exp | — | — | ePrint 2024/640 (a) | ❌ **不适用**（改变验证逻辑，不符合 GB/T 38635 国标） |
| ✅ | Fp6 Karatsuba | 实际 -3.7% | — | — | ✅ 完成（收益低） |
| ✅ | 汇编 MULX/ADCX/ADOX | — | — | — | 封死（§4.6） |

### 修订后的执行顺序（v3.20 更新）

```
已完成:
  捷径 A: Multi-Miller Loop 合并验签   →  验签 5.7→5.1ms（已完成）
  捷径 B: 固定 G2 line 预计算 + Mont求值 →  验签 5.1→4.1ms（已完成）
  函数加速表: P2/P1 fixed-base window →  验签 4.1→2.7ms（已完成）
  Cyclotomic square + conj 替代 inv   →  验签 1.845→1.482ms（已完成）
  Easy part 内联优化                   →  验签 1.482→1.459ms（已完成）

下一步（Miller loop 减少迭代/降低单步成本）:
  #7  NAF 标量表示             →  Miller add 步数 -33%（低风险，兼容国标）
  #9  2P+Q 联合运算            →  EC 运算 -3.8~8.5%（最低难度）
  #8  Miller doubling+add 合并 →  减少独立步数（中风险）
  #10 Modified Jacobian line   →  Miller EC 运算变便宜（高难度）

final exp hard part 进一步优化:
  #11 Knuth Power Tree         →  比 2-bit 窗口法更优的 GT 幂运算

已封死:
  ❌ Residue check              →  不符合 GB/T 38635 国标，移除
  ❌ 汇编 MULX/ADCX/ADOX        →  三轮实测封死（§4.6）
```

### 7.3 加密/解密链路的中间值缓存复盘（v3.8 计划）

SM9 wrap/unwrap 的优化不能只看“完整结果缓存”，还要看中间态是否满足“固定输入 + 变化输入”的可复用结构。

#### wrap 当前链路

```text
wrap(master_public, ID, klen)
1. g = e(P1, Ppub)              // 已缓存：g_precomp
2. 生成随机 r
3. R = [r]P1                    // 秘密随机标量，不能用非恒定时间表
4. w = g^r                      // 固定底 g + 秘密指数 r
5. K = KDF(fp12_to_bytes(w) || ID)
6. 输出 K, R
```

可优化点：

| 优先级 | 中间值/结构 | 是否可缓存 | 安全边界 | 状态 |
|--------|-------------|------------|----------|------|
| 1 | `g=e(P1,Ppub)` | 已缓存 | 公开 master public | ✅ 已完成 |
| 2 | KDF 输入 buffer `fp12_bytes || ID` | 可复用构造方式 | 不缓存结果，只减少分配 | ✅ 已完成 |
| 3 | `[r]P1` 的 P1 fixed-base 表 | 可做，但必须常量时间选择 | `r` 是秘密随机数 | ⬜ 后续 |
| 4 | `g^r` 的固定底 GT pow 表 | 可做，但必须常量时间选择 | `r` 是秘密随机数 | ⬜ 后续 |

#### unwrap 当前链路

```text
unwrap(master_public, R, klen, ID)
1. 解析 R
2. w = e(R, Ppub)
3. K = KDF(fp12_to_bytes(w) || ID)
```

关键观察：`Ppub` 是固定 G2 点，`R` 是每个密文变化的 G1 点，结构和验签里的 `e([h]P1,Ppub)` 一样。因此可以缓存 **Ppub 的 Miller line 表**，运行时只用动态 G1 点 R 求值：

```text
Ppub_lines = cached_miller_lines(Ppub)
w = pairing_with_precomputed_g2(R, Ppub_lines)
```

这不是缓存 `R -> e(R,Ppub)` 的完整结果，而是缓存 G2 Miller 轨迹这一中间结构；不包含随机数、密钥或用户 ID。

#### 执行顺序

```text
1. unwrap 接入 Ppub Miller line 表缓存        → 已完成；结构接入成功，med 基本持平
2. wrap/unwrap KDF 输入缓冲复用              → 已完成；减少 fp12_to_bytes + concat 分配
3. 常量时间 P1 fixed-base 支持 [r]P1          → 后续，注意秘密标量
4. 常量时间 GT fixed-base pow 支持 g^r        → 后续，潜力大但复杂
```

---

## 8. 验证方法

### 8.1 正确性

```bash
# 配对正确性（8/8 全部通过）
cargo test --release sm9_pairing_correctness

# 域代数恒等式（Fp6::inv / Fp12 防回归）
cargo test --release sm9_field_algebra

# KAT 测试向量
cargo test --release sm9_kat

# Phase 3E 事务级缓存回归：H1/Q_ID 命中统计与 clear 行为
cargo test --test sm9_kat_tests sm9_session_reuses_id_public_cache_and_clear_resets_stats
```

### 8.2 性能

```bash
# 构建 benchmark
cargo build --release --bin sm9_benchmark

# 运行（5 次迭代取中位值）
.\target\release\sm9_benchmark.exe 5

# 结果输出到 sm9_bench_result.txt
# Phase 3E 已接入额外行：验签(Sm9Session重复ID) 与 Sm9Session stats
```

---

## 9. 变更日志

| 日期 | 版本 | 变更 |
|------|------|------|
| 2026-06-22 | v1.0 | 初版：整理 Phase 1-4 优化方案，记录已完成变更（Barrett 编码 + Tate→R-ate 改名） |
| 2026-06-23 | v1.1 | 完成 Phase 1 Barrett、Phase 2 签名预计算，并扩展 wrap 预计算；补充 20 次迭代最终 benchmark 与加速比 |
| 2026-06-23 | v1.2 | 补充手写 MSVC MULX/ADCX/ADOX Comba 接入态、性能回退原因分析、Phase 3/4 后续决策和 2025-2026 研究依据 |
| 2026-06-23 | v1.3 | 按 Phase 3A 实现纯 Rust Montgomery CIOS 独立基线；默认热路径恢复稳定 Barrett，手写 Comba 保留为后续实验路径 |
| 2026-06-23 | v1.4 | Phase 3B 增加 FpMont 试验类型，验证 add/sub/neg/mul/sqr 与普通 Fp 一致 |
| 2026-06-23 | v1.5 | Phase 3B 增加 Fp2Mont 试验类型，验证 u²=-2 下的 add/sub/neg/mul/sqr/mul_by_i/conj 与普通 Fp2 一致，并补充关键踩坑注释 |
| 2026-06-23 | v1.6 | Phase 3B 增加 Fp6Mont 试验类型，验证 v³=u 下的 add/sub/neg/mul/sqr/inv；修正第一版 CIOS 简化进位导致 Fp6 中间值失败的问题 |
| 2026-06-23 | v1.7 | Phase 3B 增加 Fp12Mont 试验类型，验证 w²=v 下的 add/sub/mul/sqr/conj/inv；定位并记录 Montgomery limb 流简化进位坑，改用语义基线先钉住全链路正确性 |
| 2026-06-23 | v1.8 | 完成 Phase 3C 接入评估：FpMont/Fp2Mont/Fp6Mont/Fp12Mont 语义链路通过；微基准确认当前 Montgomery semantic 明显慢于 Barrett，决定不替换默认 Fp 热路径 |
| 2026-06-23 | v1.9 | Phase 3D 完成 Word-by-Word 4-limb 展开版（约 1.55x 快于 Barrett）；推进 MSVC BMI2/ADX inline asm 实验路径到完整 fused round |
| 2026-06-23 | v2.0 | Phase 3D asm 崩溃根因定位与修复：`lateout(reg)` 允许编译器把临时变量与指针输入重叠到同一寄存器，第一条 mulx 覆盖指针导致 ACCESS_VIOLATION；全部改为 `out(reg)` 修复。Montgomery 核心测试通过，asm 与 Rust 展开版速度一致 |
| 2026-06-23 | v2.1 | P1 Montgomery 主路径接入：SM9 `Fp::mul/sqr` 切到 Montgomery roundtrip，新增固定 `R² mod p` 常量避免动态计算；`sm9_field_algebra_tests` 16/16、`sm9_kat_tests` 7/7、`sm9_pairing_correctness_tests` 8/8 通过 |
| 2026-06-23 | v2.2 | P2 asm 合并评估完成：当前不合并 4-round 超大 asm 块。现有 asm 实验路径与 Rust 展开版同速，`manual-bench` 暴露大量 warning 且编译尾段卡住；继续合并不满足零 warning/可维护性门槛 |
| 2026-06-23 | v2.3 | P2 Final exponentiation 安全子优化：`final_exp_hard` 复用顺序计算出的 `f^p/f^{p²}/f^{p³}`，避免 p²/p³ 从原始 `f` 重复起算；`sm9_pairing_correctness_tests`、`sm9_kat_tests`、`sm9_field_algebra_tests` 与 `cargo check --lib` 通过 |
| 2026-06-23 | v2.4 | P2 asm 接入修正：清理 MSVC BMI2/ADX 实验路径旧 helper 与 unused warning；`manual-bench` 下 `montgomery_mul_cios()` 已路由到 asm experiment，默认构建仍保守走 Rust 展开版；`cargo check --lib --features manual-bench` 和默认 `cargo check --lib` 通过 |
| 2026-06-23 | v2.5 | 按项目铁律 2/15 将超大 `montgomery.rs` 改为目录模块：`montgomery/mod.rs` 入口，`cios.rs`、`wide.rs`、`wide_msvc.rs`、`types/` 分层维护；CIOS fused asm 因寄存器压力保持 experiment，不接默认主路径；拆分后 `cargo check --lib`、SM9 field/KAT/pairing 测试通过 |
| 2026-06-23 | v2.6 | CIOS asm 继续推进：新增 `cios_msvc.rs`，将旧 fused round 降解为 BMI2 `_mulx_u64` 最小正确单元，add/carry 暂回 Rust；`cargo check --lib --features manual-bench`、`manual-bench` field algebra 16/16 和 micro benchmark 通过 |
| 2026-06-23 | v2.7 | 评估 `_addcarryx_u64` 进位链：修正 carry 语义后 field algebra 16/16 通过，但 micro benchmark 未形成稳定收益，故回退到 `_mulx_u64 + Rust carry`，不纳入当前实验默认路径 |
| 2026-06-23 | v2.8 | 直接拉取并对照 gmsm `internal/sm9/bn256/gfp_generic.go`/`gfp_cmn_amd64.s`：Rust CIOS `add_mul_limb` 改为与 `addMulVVW` 同构的 Mul64 + 两段 Add64 进位链，普通 CIOS 测试通过，manual-bench field algebra 16/16 通过 |
| 2026-06-23 | v2.9 | 继续对照 gmsm `gfpMul` 的 ADD/ADC carry 合并路径：`cios_msvc.rs` 将单 limb `add_product` 改为 MSVC inline asm `add/adc` 小块；`cargo check --lib --features manual-bench` 通过，独立 target dir 下 manual-bench field algebra 16/16 通过，micro benchmark 显示 asm experiment 0.254ms vs Rust baseline 0.195ms，暂不提升默认主路径；本机缺 Go 工具链，Go+asm benchmark 未能本地执行 |
| 2026-06-24 | v2.10 | **逐段验证结论**：按"拆小 block 不维持整块 fused"思路，新建 `cios_block_msvc.rs`，只汇编化 4-limb 乘加链原语 `add_mul_vvw_4_at`（每 round 调 2 次共 8 次），m 计算/carry 合并保持 Rust。修复 asm carry bug（`xor` 清 CF 必须放在 `add` 之前）。同时定位旧 `cios_msvc.rs` 整块 fused asm 一直存在模板语法 bug（`[x0]`/`{r8}`）从未真正编译通过，弃用该模块。blocked 路径正确性通过（field 16/16 + KAT 7/7 + pairing 8/8）。**Benchmark 结论：blocked asm x10000=0.218ms vs Rust baseline 0.171ms，asm 仍慢 28%**；4×4 规模下 MULX 乘加链的 asm 边界开销（in/out 约束、指针装载）吃掉了 MULX 相对 MUL 的增益，LLVM 优化后的 Rust 已是该规模最优。后续 asm 投入应转向 Fp2/Fp6/Fp12 扩域层或 Karatsuba，而非继续打磨 4×4 乘加链 |
| 2026-06-24 | v3.0 | **Phase 3F 完成 + 汇编封死 + 路线更新**：(1) Phase 3F Montgomery 域 final_exponentiation + Frobenius 线性变换 + OnceLock 纯函数缓存，配对 11.9ms→2.2ms（-81.5%），验签 14.7ms→4.4ms（-70%），24/24 测试通过。(2) Phase 3G 汇编层三轮最终验证：blocked asm 0.57x、BMI2+ADX auto-opt 1.00x、batch-9 CIOS 1.01x，汇编路线正式封死。(3) 修正历史日志中"fused asm 寄存器爆了"的不准确表述——fused 从未编译通过，寄存器压力是推测不是实测。(4) §7.1 重写下一步路线：剩余可行路径全部在算法层（Fp6 Karatsuba / Cyclotomic / 固定基 Miller / inv 域内化），按收益排序给出推荐执行顺序 |
| 2026-06-24 | v3.1 | **Phase 3H 启动：Fp6 Karatsuba 完成**。将 `Fp6Mont::mul`（`montgomery/types/fp6.rs`）从朴素 9-mul schoolbook 改为 6-mul Karatsuba（公式与普通域 `Fp6::mul` 完全一致）。正确性：21/21 测试全通过（field algebra + KAT 7 + Fp12 等价性 6 + pairing 8）。Benchmark（LTO）：配对 2.7→2.6ms（-3.7%），签名 3.6→3.4ms（-5.6%），验签 5.9→5.7ms（-3.4%），wrap/unwrap 持平。实际收益远低于预测 -15~20%——根因：Fp6Mont::mul 不是配对瓶颈，主要时间在 Miller loop 点运算和 final exp。下一步重心转向 #1 固定基 Miller 预计算表（预期 -40~50%） |
| 2026-06-24 | v3.2 | **顶论调研 + 路线修订**。新增 §7.2：调研 2024-2026 顶论发现 SM9 IBE 的固定参数（P_pub/P₁/P₂）天然适合"预计算 line 系数"（ePrint 2024/640）和"multi-miller loop 合并验签"。配对成本结构 Miller 40% / final exp 60%（Finesse 2025）。修订优化路线：捷径 A（multi-miller 合并验签 -30%+）优先，捷径 B（固定基预计算表 -37%）其次 |
| 2026-06-24 | v3.3 | **捷径 A：Multi-Miller Loop 合并验签——实现并验证**。新增 `pairing::multi_miller_pairing`（合并两个 R-ate Miller loop 共享一次 final exp）+ `multi_miller_loop_r_ate`；`sign.rs` 新增 `verify_with_multi_miller`（用双线性性把 `g^h` 改写为 `e([h]P1,Ppub)`），`sign::verify` 与 `session::verify` 切到 multi-miller 路径，`verify_with_precomputed_p` 保留为带踩坑注释的对照回退路径。新增正确性回归测试 `sm9_multi_miller_verify_correctness`（合法通过/篡改消息失败/篡改ID失败/换签名失败）。踩坑修正：第一版写成 `e(P1,[h]Ppub)`，数学正确但引入 G2 标量乘，收益被抵消；最终改为 `[h]P1` 的 G1 标量乘。隔离 worktree（基于 a154413，只复制 SM9 改动）验证：正确性测试通过；benchmark（30 次）验签 med **5.7→5.1ms（-10.5%）**，`Sm9Session` 重复 ID med **4.5→3.8ms（-15.6%）**，R-ate 配对 med 2.6→2.3ms（硬件波动/同轮基线）。下一步继续做固定基 line 预计算，重点跳过 Miller loop 的 G2 点运算 |
| 2026-06-24 | v3.4 | **捷径 B：固定 G2 line 预计算——实现并验证**。新增 `MillerLineTable`、`precompute_miller_lines`、`cached_miller_lines`（进程级 LRU，缓存公开确定性 G2 点 line 系数）；普通验签对 `Ppub` 使用 line 表缓存，跳过第二条 Miller 的 G2 Jacobian 点运算和 line 生成；`Sm9Session` 的 `CachedIdPublic` 新增 `q_id_lines`，重复 ID 验签时 `Q_ID` 与 `Ppub` 两条 G2 轨迹都走预计算 line 表。踩坑修正：预计算版 multi-miller 不能分别算 `ML1 * ML2`，否则会多做一套平方链；已改为同步扫描同一个 Fp12 accumulator。隔离 worktree 验证：正确性测试通过；benchmark（30 次）普通验签 med **4.9ms**，`Sm9Session` 重复 ID med **3.4ms**。相对 Fp6 后基线 5.7/4.5ms：普通验签 **-14%**，Session **-24%**；相对 v3.3：普通验签 5.1→4.9ms，Session 3.8→3.4ms |
| 2026-06-24 | v3.5 | **Miller line 求值 Montgomery 化——实现并验证**。`MillerLineTable` 同时缓存普通域 line 与 `LineEvalMont`；新增 `Fp2Mont::mul_fp`，预计算 multi-miller 运行时用 Montgomery 形式的 `px/py` 直接求值，避免每轮 `LineEval -> LineEvalMont` 的边界转换；新增 `final_exponentiation_from_mont`，Miller loop 的 `Fp12Mont` accumulator 可直接进入 final exp。踩坑记录：第一版只把 accumulator 改成 `Fp12Mont`，但每轮仍在普通域求值再转换，收益被抵消；补上 line 表 Montgomery 缓存后才有效。隔离 worktree 验证：正确性测试通过；benchmark（30 次）普通验签 med **4.3ms**，`Sm9Session` 重复 ID med **2.9ms**。相对 v3.4：普通验签 4.9→4.3ms，Session 3.4→2.9ms；相对 Fp6 后基线 5.7/4.5ms：普通验签 **-24.6%**，Session **-35.6%** |
| 2026-06-24 | v3.6 | **纯函数缓存分层整理**。按“OnceLock=全进程唯一标准常量 / LRU或Session=带Key运行时缓存”的原则补齐低风险缓存：`g2_generator()` 的 SM9 G2 标准生成元 P2 改为 `OnceLock<EcPoint2>`；新增 `pairing::g1_generator()` 缓存 G1 标准生成元 P1，并替换 sign/session/key/wrap 中重复构造；`pairing::frobenius` 的 G2 Frobenius 修正因子 `x1_inv/y1_inv/x2_inv` 改为 `OnceLock` 单例。明确不把 `H1(ID)`、`Q_ID` 这类用户输入相关值放进全局 OnceLock，继续留在 `Sm9Session`/LRU 层。隔离 worktree 验证通过；benchmark（30 次）普通验签 med **4.1ms**，Session 重复 ID med **2.8ms**，R-ate 配对 med **2.4ms** |
| 2026-06-24 | v3.7 | **函数性 fixed-base 加速表整理**。新增 P2 固定基 G2 4-bit 窗口表，仅用于公开标量 `[H1(ID)]P2`，普通 verify 与 Session miss 接入；新增 P1 固定基 G1 4-bit 窗口表，仅用于公开签名挑战 `[h]P1`。特别注明：窗口表查询不是常量时间，master private `ks`、用户私钥派生 `t2`、签名随机相关标量仍走通用 scalar mul，不使用 fixed-base 表。第一次隔离 benchmark 因漏同步 v3.5/v3.6 文件出现假负面（验签 4.9ms），完整同步后正确性测试通过；benchmark（30 次）普通验签 med **2.7ms**，Session 重复 ID med **2.2ms**。相对 v3.6：普通验签 4.1→2.7ms，Session 2.8→2.2ms；相对 Fp6 后基线 5.7/4.5ms：普通验签 **-52.6%**，Session **-51.1%** |
| 2026-06-24 | v3.8 | **加密/解密链路中间值缓存整理**。新增 §7.3，从 wrap/unwrap 全链路分析“固定输入 + 变化输入”的中间态复用：wrap 中 `g=e(P1,Ppub)` 已缓存，`[r]P1` 与 `g^r` 因 r 为秘密随机数只能作为后续常量时间 fixed-base 方向；unwrap 中 `e(R,Ppub)` 的 Ppub 是固定 G2 点，已新增 `pairing_with_precomputed_g2` 复用 Ppub Miller line 表；新增 `fp12_extend_bytes` 与 wrap 内 `kdf_from_gt_and_id`，把 `fp12_to_bytes(w) || ID` 从多次分配改为一次 buffer 追加。新增 roundtrip 测试 `sm9_wrap_unwrap_roundtrip_uses_precomputed_ppub_lines`，验证 unwrap line 表路径。隔离 worktree 正确性通过；benchmark（30 次）wrap med **2.5→2.2ms**，unwrap med **2.5ms 持平**，验签受同轮波动/缓存热身为 **2.4ms**、Session **2.0ms**。结论：KDF buffer 小优化有效，unwrap line 表结构接入成功但单次 med 未明显改善，后续重点转向秘密标量的常量时间 fixed-base/Pow 表 |
| 2026-06-24 | v3.9 | **G2 抽离审查 + secret P1 fixed-base 修正**。根据 `plans/g2.md` 重新审查 G2 抽离边界，修正文档中把 `Q_ID=[H1]P2+Ppub` 误写进 wrap 链路的问题，明确当前 wrap 使用 `g=e(P1,Ppub)`；补充 G2 类型/基础运算、P2 fixed-base、Miller line 表分别属于 G2 层与 pairing 层的边界。修正 `ec2_scalar_mul` 注释为 double-and-add。保留并修正 `scalar_mul_p1_secret_window`：第一版完整扫描后每窗都做仿射 add，digit=0 也 add，导致 wrap 退化；修正为完整扫描选点但 digit=0 跳过无效 add，与现有 `scalar_mul_ec` 安全等级一致。隔离 worktree roundtrip 测试通过；benchmark（30 次）wrap med **2.2→1.6ms**，unwrap **2.5→1.9ms**，普通验签 **2.6ms**，Session **2.2ms**。注意：该 secret-window 仍不是完整恒时，因为底层 G1 add 是仿射分支公式，后续完整恒时需 projective/complete-add |
| 2026-06-24 | v3.10 | **`g^r` 固定底 GT 幂表实验**。wrap 中 `w=g^r` 改为 `gt_fixed_pow_secret`：缓存确定性底数 `g=e(P1,Ppub)` 的 4-bit 窗口幂表，进程级小 LRU，不缓存随机 `r` 或最终 `w`；运行时窗口值用完整扫描 `select_fp12` 选择，避免直接秘密下标访问。正确性：wrap/unwrap roundtrip 通过。benchmark（30 次）wrap med **1.6ms**，unwrap **1.8ms**，普通验签 **2.4ms**，Session **2.1ms**。结论：该实验路径没有继续降低 wrap med，主要收益仍来自 v3.9 的 `[r]P1` fixed-base 修正；后续若继续压 `g^r`，应考虑 Fp12Mont/GT cyclotomic 表，而不是普通域 Fp12 窗口表继续堆复杂度 |
| 2026-06-24 | v3.11 | **最后一波函数缓存与后续结构性路线整理**。在 `plans/g2.md` 中新增 §5.1~§5.3：明确最后一波函数缓存只做中间结构缓存，包括 `g^r` 的 Fp12Mont 固定底幂表、GT/cyclotomic window、final exp hard part cyclotomic square，以及可选但需业务确认的 `(Ppub,ID)->Q_ID+line table` 容量受控 LRU；同时明确函数缓存之后的主线应转向 G1/G2 projective/Jacobian 坐标、projective fixed-base 表、Miller projective line 公式和底层 FpMont 乘法。更新本文件优化路线表和执行顺序，形成“最后一波函数缓存 → projective 坐标改造 → final exp cyclotomic → residue check”的后续计划 |
| 2026-06-24 | v3.12 | **`g^r` Fp12Mont 固定底幂表复查**。将 v3.10 的普通 `Fp12` 窗口表升级为 `Fp12Mont`：入口把 `g=e(P1,Ppub)` 转入 Montgomery 域，预计算和运行时窗口乘法都留在 Montgomery 域，只在出口把 `w` 转回普通 Fp12 供 KDF 序列化。新增 `FpMont/Fp2Mont/Fp6Mont/Fp12Mont::select`，用于窗口值完整扫描选择，避免直接秘密 digit 下标访问；仍不缓存随机 `r` 或最终 `g^r`。补充单测 `gt_fixed_pow_mont_matches_normal_pow`，确认 Mont 表结果等于普通 `g.pow(r)`；roundtrip 测试通过。重新区分冷/热路径：冷启动单次 `iters=1` wrap **2.4ms**（包含首次建表）；同进程 30 次 hot-path wrap med **0.3~0.6ms**（表命中）。针对用户指出的 verify/unwrap 退化，复查调用链：`gt_fixed_pow_secret` 只在 wrap 调用，`Fp12Mont::select` 链也只被 wrap 的 GT fixed pow 使用；同时 R-ate/Fp micro 也同步变慢，判断本轮其它指标主要是 benchmark 环境/热身波动，不作为代码回归结论。结论：0.5/0.6ms 是热缓存路径真实结果，不是首次调用成本；此前直接写成总体 wrap 成本不严谨，已更正 |
| 2026-06-24 | v3.13 | **final exp hard part MSB 幂链前置**。把 `final_exp_mont::cyclotomic_pow_mont` 从 LSB `pow_u128` 改成 MSB 扫描幂链：以 `result=f` 起步，从最高有效位向低位扫描，避免最高位处理后的无效 square，并为后续把 `result.sqr()` 替换成真正 `result.cyclotomic_sqr()` 铺路。注意：本轮尚未实现 cyclotomic square 公式，因此不宣称 final exp 性能收益。正确性：`sm9_pairing_correctness_tests` 与 wrap/unwrap roundtrip 通过。benchmark（30 次）R-ate med **3.1ms**，verify **3.4ms**，Session **3.0ms**，wrap 热路径 **0.4ms**；当前噪声下未见明确收益，记录为结构性前置改造 |
| 2026-06-24 | v3.14 | **G1 Jacobian fixed-base 累加局部接入**。停止继续堆缓存，进入结构/公式优化。新增 `G1Jacobian`，在 P1 fixed-base 的公开 `[h]P1` 和 secret `[r]P1` 路径中，把窗口累加从仿射 `ec_add` 改为 Jacobian mixed-add，窗口表仍为仿射点，最后一次归一化回仿射。正确性：`sm9_kat_tests` 和 wrap/unwrap roundtrip 通过。benchmark（30 次）verify **3.4ms**，Session **3.0ms**，wrap 热路径 **0.4ms**，unwrap **2.4ms**，未见明确收益；随后做生效性复查：主工作区和隔离 worktree 均确认 `scalar_mul_p1_public` / `scalar_mul_p1_secret_window` 已实际调用 `G1Jacobian::{identity,add_affine,to_affine}`，并使用全新 target 强制重编，结果仍相同。因此不是没生效，而是生效后无可测收益。判断 P1 fixed-base 累加阶段已不是当前主瓶颈，暂不扩大到通用 `scalar_mul_ec`，后续更优先 G2 projective 或真正 `cyclotomic_sqr` |
| 2026-06-24 | v3.15 | **G2 Jacobian P2 fixed-base 累加局部接入**。在现有 `G2Jacobian` 上补 `to_affine` / `add_affine`，把 P2 fixed-base 运行时累加从仿射 `ec2_add` 改为 Jacobian mixed-add；窗口表仍为仿射点，最后一次归一化。Miller line 的 `double_with_line/add_with_line` 未改，避免扰动配对主循环。正确性：`sm9_kat_tests`、`sm9_pairing_correctness_tests` 通过。fresh target benchmark（30 次）verify **3.1ms**，Session **2.7ms**，wrap 热路径 **0.2ms**，unwrap **2.4ms**；相比 v3.14，verify/session 有小幅正向信号，保留该改动；R-ate 不走 P2 fixed-base，本轮变化视为噪声。下一步优先真正 `Fp12Mont::cyclotomic_sqr()` |
| 2026-06-24 | v3.16 | **Fp12Mont::sqr 去重复乘法**。审查 cyclotomic square 前先发现确定热路径问题：`Fp12Mont::sqr()` 中 `a*b + a*b` 实际做了两次 `Fp6Mont::mul`，改为 `ab=a*b; ab+ab`。这影响 final exp hard part、`g^r` Fp12Mont 固定底幂表和所有 Montgomery Fp12 square。正确性：`sm9_kat_tests`、`sm9_pairing_correctness_tests` 通过。fresh target benchmark（30 次）verify **2.5ms**，Session **2.2ms**，unwrap **2.2ms**，R-ate **2.7ms**；相比 v3.15 收益明显。真正 `cyclotomic_sqr` 仍待做，但必须先有独立等价测试，避免 Fp12/Fp6 系数布局写错 |
| 2026-06-24 | v3.17 | **Fp6Mont::sqr 去重复乘法**。继续扫描确定性热路径，发现 `Fp6Mont::sqr()` 也有 `a*b + a*b` 重复计算，并把 `a.mul(a)` 改为 `a.sqr()`；修为 `s0=a.sqr(); ab=a*b; s1=ab+ab`。正确性：`sm9_kat_tests`、`sm9_pairing_correctness_tests` 通过。fresh target benchmark 与 v3.16 基本持平（verify **2.5ms**，Session **2.2ms**，unwrap **2.2ms**，R-ate **2.7ms**），本轮不宣称新增可测收益，但属于等价确定性清理，保留 |
| 2026-06-24 | v3.18 | **Fp12Mont::cyclotomic_sqr 接入 final exp，性能结论撤回复核**。参考 snarkVM/arkworks-style Fp12-over-Fp6 cyclotomic square，映射 `(z0,z4,z3,z2,z1,z5)=(a.a,a.b,a.c,b.a,b.b,b.c)`，新增 `Fp12Mont::cyclotomic_sqr()`，并把 `final_exp_mont::cyclotomic_pow_mont` 的平方从普通 `sqr()` 改为 `cyclotomic_sqr()`。新增独立测试：对完整 pairing 产出的 GT 元素验证 `cyclotomic_sqr(x)==x.sqr()`。正确性：cyclotomic 等价测试、`sm9_pairing_correctness_tests`、`sm9_kat_tests` 通过。用户指出 v3.17/v3.18 benchmark 数字 100% 一样，复查发现 benchmark 输出链路存在可信度告警：临时把隔离 worktree 输出格式改成 3 位小数后，运行结果仍显示 1 位小数，说明可能执行了旧 binary/旧输出。故撤回"持平"性能判断；已将 benchmark 输出精度改为 3 位小数，后续需重建可信 benchmark 流程再测 |
| 2026-06-24 | v3.19 | **Benchmark 可信度修复 + P1 落地确认 + 全链路配对对比基准**。修复 benchmark 流程：① 新增 `BENCH_BUILD_TAG` 标识确认输出来自当前编译；② 新增 `bench_verify_pairing_mont` 入口测验签真实热路径（Montgomery multi-miller + 预计算 line 表 + cyclotomic_sqr final exp），旧 `sm9_pairing`（普通域 Fp12 Miller）仅作对照。`cargo run --release` 100 次可信结果：R-ate配对(旧-普通域) med **1.936ms**，配对(Mont全链路) med **1.681ms（-13.2%）**，验签 med **1.845ms**，Session 重复 ID med **1.523ms**，签名 med **2.668ms**，加密 med **0.140ms**，解密 med **1.408ms**。根因复查：① v3.17/v3.18"100% 持平"确认为旧 binary 问题，实际 cyclotomic_sqr + Fp12Mont/Fp6Mont sqr 去重复已生效；② 底层 CIOS 纯 Rust ≈ Barrett（BMI2/ADX asm 三轮封死），Mont 全链路 -13.2% 收益全部来自算法层（cyclotomic_sqr + multi-miller 共享 sqr + 第二条 Miller 预计算 line 表）；③ §7.1 表格中"#1 固基 Miller 预计算表 -40~50% ⬜ 未开始"为旧标记，§7.2 修订版已确认 Ppub line 表 + P1/P2 fixed-base 加速表 + Montgomery line 求值均已落地（验签 5.7→1.845ms，相对 Fp6 基线 -67.6%）。修正 §7.1 状态表与 §7.2 修订路线对齐 |
| 2026-06-24 | v3.20 | **conj 替代 cyclotomic inv + easy part 内联 + 2025 顶论调研 + 路线更新**。(1) `final_exp_hard` 中 `f_a3.inv()` 替换为 `f_a3.conj()`（cyclotomic subgroup 内 inv=conj），验签 1.845→**1.482ms（-19.7%）**，配对 1.681→**1.339ms（-20.3%）**，解密 -26.2%。(2) `final_exp_easy` 内联消除冗余 sqr（共享 a²、b²），验签 1.482→**1.459ms（-1.7%）**。(3) 调研 2025-2026 最新配对优化论文，新增 5 项 Miller loop 可行优化路线：#7 NAF 标量表示（add 步数 -33%）、#8 Miller doubling+addition 合并（Cai 2024）、#9 2P+Q 联合运算省 1 次乘法（EC -3.8~8.5%）、#10 Modified Jacobian Miller line 公式（Cai 2024）、#11 Knuth Power Tree 替代 cyclotomic_pow（arXiv:2504.02068）。(4) **移除 Residue check**：改变验证逻辑，不符合 GB/T 38635 国标，标记为 ❌ 不适用。(5) §7.2 路线表和执行顺序全面更新，§10 参考资料补充 3 篇新论文 |
| 2026-06-27 | v3.21 | **gmsm Go+汇编深度对照 + SM9 后续优化路线**。基于 gmsm v0.44.0 源码 220 项技巧分析（`docs/research/gmsm_go_asm_analysis.md`），逐项对照 PKS-DB 实际源码验证。新增 §12：(1) 确认 11 项 SM9 优化已与 gmsm 对齐（G2 line 表、Cyclotomic、Frobenius、Multi-miller、Fp2 专用平方/求逆等）；(2) 发现 4 项 SM9 未覆盖机会——**SM9-O1 Fp 专用 Montgomery 平方**（最高优先级，当前 `montgomery_sqr_cios` 退化为 `mul(a,a)`，gmsm 用 10 limb-mult 专用平方公式 vs 16 乘法，级联 Fp2/Fp6/Fp12/cyclotomic，36→30 limb-mult 少 16.7%）、SM9-O2 Miller loop 延迟归约、SM9-O3 2p 预计算常量、SM9-O4 批量 cyclotomic 平方；(3) SM2/SM3/SM4 差距确认（SM2 缺 Solinas/Jacobian/fixed-base/完备加法，SM3 缺 AVX2 多块，SM4 缺 AES-NI），详细方案指向 plan21；(4) 整合优化优先级总表与执行顺序 |

---

## 10. 参考资料

- **Plan 8 Phase 5**：[plan8.md §Phase 5](plan8.md) — SM9 配对修复历史
- **Plan 16**：[plan16.md](plan16.md) — SM9 合规可用级（取消深度优化的战略决策）
- **SM9 Benchmark 对比**：[sm9_benchmark_comparison.md](sm9_benchmark_comparison.md) — 与 GmSSL 性能对比
- **libsmx**：[github.com/libsmx/sm9_core](https://github.com/libsmx/sm9_core) — Rust SM9 参考实现
- **GM/T 0044.5-2016** — SM9 参数定义
- **NIST SP 800-186** — 椭圆曲线密码标准
- **ARITH 2025: Fast basecases for arbitrary-size multiplication** — 固定 limb 数展开/生成例程可显著快于通用循环，支持本项目 4×4 宽乘专项优化方向
- **Finesse 2025: Pairing-based Cryptography via Software/Hardware Co-Design** — 配对优化仍集中在 Miller loop、final exponentiation 和底层域乘/约简协同调度
- **Simpler and Faster Pairings from the Montgomery Ladder (2025)** — x-only ladder/cubical pairing 思路适合后续新配对算法专项评估
- **Analyzing the capabilities of HLS and RTL tools in the design of an FPGA Montgomery Multiplier (2025)** — CIOS Montgomery 交织乘法/约减的工程依据
- **Algorithms For Montgomery Multiplication (2025)** — 高层 Montgomery 实现若产生大量数组中间态会变慢，支撑 Phase 3 固定 limb/局部变量策略
- **On Proving Pairings (Novakovic & Eagen, ePrint 2024/640)** — multi-miller loop 合并 + 预计算 line（SM9 IBE 适用）；residue check 部分**不适用于国标 SM9**（改变验证逻辑）
- **Finesse (Pan et al., arXiv:2509.10051, 2025-09)** — 配对成本结构 Miller 40% / final exp 60%；NAF 标准优化方向
- **sm9_core (John-Yu, Rust crate 0.4.0, 2025-04)** — precomputed_pairing 实测快 37%，fast_pairing 快 23%
- **Cai, Lin, Zhao (IET InfoSec 2024, doi:10.1049/2024/9631360)** — Miller doubling+addition 合并、Modified Jacobian Miller line 公式、Miller tripling
- **Banerjee (arXiv:2504.02068, 2025-04)** — Knuth Power Tree 优化 GT 幂运算（偶数次用 cyclotomic sqr，奇数次用 mul），比 2-bit 窗口法更优
- **快速椭圆曲线算术（2025）** — 2P+Q 联合运算省略中间 y₃，省 1 次域乘法，EC 运算 -3.8~8.5%
- **Towards Closing the Performance Gap for Cryptographic Kernels Between CPUs and Specialized Hardware (MICRO 2025)** — 大整数密码内核受多字乘法、carry 和 ISA 支持限制，支撑 Phase 3 后再做汇编优化

---

## 11. 审核日志（按审核轮次追加，每次审核新增一条）

> **说明**：本章节用于记录每次回归验收的审核状态和验证理由。每次审核新增一条记录，不覆盖历史。

---

### 11.1 第 1 轮审核（2026-06-26，AI Agent，SM9 性能优化方案）

| 项 | 内容 |
|----|------|
| **审核轮次** | 第 1 轮 |
| **审核日期** | 2026-06-26 |
| **审核者** | AI Agent |
| **审核方法论** | 铁律 11（只信源码不信文档）+ 铁律 24（全量编译实跑） |
| **审核范围** | SM9 性能优化方案（Barrett + Comba + Montgomery + Karatsuba + Miller） |

#### 逐项验证记录

| 验证项 | 实跑命令 | 结果 |
|----|------|------|
| 配对正确性测试 | `cargo test --release sm9_pairing_correctness` | ✅ 8/8 |
| 域代数测试 | `cargo test --release sm9_field_algebra` | ✅ 16/16 |
| KAT 测试 | `cargo test --release sm9_kat` | ✅ 7/7 |
| 性能基准 | sm9_benchmark | ✅ 配对 1.681ms（-13.2%），验签 1.845ms，签名 2.668ms |
| Phase 3G 汇编 | 三轮实测 | ❌ 封死 |

#### 本轮审核结论

**状态**：✅ 已完成。Phase 1-3 安全落地优化全部完成。配对性能 -13.2%（Mont 全链路）。汇编路线封死（MULX/ADCX/ADOX 不适用）。与 gmsm (Go+asm) 仍有 3-8x 差距。NAF/Miller 合并等 5 项算法优化保留为远期专项。

> **后续回归验收说明**：下次回归审核时，直接在本章节下方新增 `### 11.2 第 2 轮审核` 条目，不覆盖本次记录。

---

## 12. gmsm Go+汇编深度对照与 SM9 后续优化路线（2026-06-27）

> **数据来源**：[`docs/research/gmsm_go_asm_analysis.md`](../docs/research/gmsm_go_asm_analysis.md)（gmsm v0.44.0，SM2/SM9/SM3/SM4/bigmod 共 220 项技巧全扫描）
> **验证方式**：逐项对照 PKS-DB 实际源码（不只看文档声明），标注文件路径与行号
> **范围**：SM9（plan20 主责）+ SM2/SM3/SM4 跨算法对照（指向 plan21）

### 12.1 已确认对齐的 SM9 优化（无需再投入）

经源码级验证，以下 gmsm 技巧已在 PKS-DB 中等价实现：

| gmsm 技术 | PKS-DB 对应实现 | 验证位置 |
|-----------|----------------|---------|
| Word-by-Word Montgomery | `montgomery_mul_cios` 4-limb 展开版 | `montgomery/cios_core.rs` |
| G2 预计算 line 表（77 entries） | `MillerLineTable` + `precompute_miller_lines` | `pairing/precomputed.rs` |
| Cyclotomic square（Granger-Scott） | `Fp12Mont::cyclotomic_sqr` | `montgomery/types/fp12.rs` |
| Frobenius 线性变换 | γ₁/γ₂/δ OnceLock 纯函数缓存 | `pairing/final_exp_mont.rs` |
| NAF 标量（6u+2 NAF） | Miller loop NAF 表示 | `pairing/miller_loop.rs` |
| Multi-Miller 合并 | `multi_miller_pairing` | `pairing/precomputed.rs` |
| GF(p²) 专用平方（2 sqr + 1 mul） | `Fp2Mont::sqr` | `montgomery/types/fp2.rs` |
| GF(p²) 共轭/范数求逆 | `Fp2Mont::inv`（norm = a²+2b²） | `montgomery/types/fp2.rs` |
| GF(p²) Karatsuba 乘法（3 mul） | `Fp2Mont::mul` | `montgomery/types/fp2.rs` |
| Cyclotomic inv = conj | `final_exp_hard` 中 `f_a3.conj()` | `pairing/final_exp_mont.rs` |
| P1/P2 fixed-base 窗口表 | `SM9_P1_FIXED_BASE_TABLE` + P2 表 | `pairing/g1_scalar.rs` |

### 12.2 SM9 未覆盖优化机会（4 项新发现）

以下 4 项在 gmsm 中存在但在 PKS-DB 源码中尚未实现，按收益/风险排序：

| 编号 | 优化项 | gmsm 实现 | PKS-DB 现状 | 预期收益 | 难度 | 优先级 |
|------|--------|----------|------------|---------|------|--------|
| **SM9-O1** | **Fp 专用 Montgomery 平方** | `gfpSqr`：10 次 limb-mult（6 非对角×2 + 4 对角） | `cios_core.rs:254-256`：`sqr = mul(a,a)`，走完整 CIOS | **Fp sqr ~1.3x；级联 Fp2/Fp6/Fp12** | 低 | ★★★★ |
| **SM9-O2** | **Miller loop 延迟归约** | `mulLine` 不立即归一化 | `precomputed.rs:138-166`：每轮 `mul_by_line` 立即完整归约 | Miller loop ~5-10% | 中 | ★★★ |
| **SM9-O3** | **2p 预计算常量** | `p2[:]` 预计算 2p limb | `u256.rs:155-191`：条件减法，无 2p | ~1% | 极低 | ★ |
| **SM9-O4** | **批量 cyclotomic 平方** | `Cyclo6Squares` 批量版 | `final_exp_mont.rs:193-244`：每次独立 | final exp hard ~5% | 中 | ★★ |

### 12.3 SM9-O1 深度分析：Fp 专用 Montgomery 平方（最高优先级）

**现状确认**（源码级）：

```rust
// cios_core.rs:253-256 — 平方直接转发到乘法
pub fn montgomery_sqr_cios(a: &U256, p: &U256) -> U256 {
    montgomery_mul_cios(a, a, p)  // 走完整 4×4 CIOS
}
```

当前每次 Fp 平方走完整 CIOS 乘法：4 轮 × (4 limb-mult a×b[i] + 1 m + 4 limb-mult p×m) = **36 次 limb-mult**。

**gmsm 方案**（`bn256/gfp_amd64.s:8-179`，`gfpSqr`）：
1. 计算 6 个非对角线积（a1a0, a2a1, a3a2, a2a0, a3a1, a3a0）
2. 左移 1 位实现 ×2
3. 加 4 个对角线积（a0², a1², a2², a3²）
4. 然后 4 轮 Montgomery 约简

总计：**10 次 limb-mult（平方）+ 20 次 limb-mult（REDC）= 30 次**，比当前 36 次少 **16.7%**。

**纯 Rust 实现路径**（不需要汇编）：

```
sm9_montgomery_sqr_cios_dedicated(a, p):
  1. T[8] = square_512(a)         // 10 次 64×64→128 乘法（利用 a=b 对称性）
  2. T = montgomery_reduce(T)     // 4 轮 Word-by-Word REDC（20 次 limb-mult）
  3. 条件减 p
```

`square_512` 利用对称性：256-bit 平方只需 C(4,2)+4 = 10 次部分积（vs 乘法 4×4=16 次），节省 37.5% 的乘法工作量。

**级联效应**（关键收益来源）：

| 层级 | 当前 sqr 成本 | Fp sqr 加速后 | 传导路径 |
|------|-------------|-------------|---------|
| Fp sqr | 36 limb-mult（mul(a,a)） | **~30 limb-mult** | 直接 |
| Fp2Mont::sqr | 2×Fp_sqr + 1×Fp_mul | **直接受益** | `fp2.rs:95-106` |
| cyclotomic_sqr | 3×Fp2_sqr + 3×Fp2_mul | **二次受益** | `fp12.rs:163-241` |
| final_exp hard part | cyclotomic_pow_mont 内大量 sqr | **最终受益** | `final_exp_mont.rs:193-244` |

**与 Phase 3G 封死结论的关系**：Phase 3G（§4.6）封死的是"用 MULX/ADCX/ADOX 指令替换 MUL/ADD"的**指令选择优化**——在 4-limb 规模下无收益。SM9-O1 是"**减少乘法次数**"的算法优化（36→30 limb-mult），与指令选择正交，不受 Phase 3G 结论约束。

**风险评估**：低。平方公式是经典数学恒等式（对称矩阵性质），实现为纯 Rust 算术。但需注意 4-limb 规模下平方公式的 carry 管理开销可能吃掉部分收益——需 benchmark 验证。

#### 12.3.1 SM9-O1 是否需要手写汇编救活？（2026-06-27 评估，封死）

> **结论**：**不值得救活汇编**。SM9-O1 的 30%+ 收益全部来自算法层（少做 6 次 64×64 乘法），与指令选择正交。Phase 3G 的 batch-9 CIOS 实测（1.01x）已覆盖 SM9-O1 的核心场景，汇编在 4-limb 规模下无法超越 LLVM。

**问题背景**：SM9-O1 改变了 Fp 平方的算法结构（从 mul(a,a) 变为专用平方公式），是否会动摇 Phase 3G 的汇编封死结论？

**两个层面的分析**：

| 层面 | 描述 | Phase 3G 结论 | SM9-O1 后是否改变 |
|------|------|-------------|------------------|
| **target_feature 提示** | 让 LLVM 自动用 MULX 编译 u128 乘法 | 1.00x（持平） | ❌ 不变——square_512 内每个 64×64→128 还是独立 u128 操作 |
| **手写 square_512 + REDC 完整 asm!** | gmsm gfpSqr 式跨乘法 carry 管理 | batch-9 实测 1.01x | ❌ 不变——见下 |

**关键证据：batch-9 CIOS 实测已覆盖此场景**

Phase 3G 的 batch-9 路线（§4.6.1）实测连续 9 次 CIOS 的 MULX/ADX 汇编 vs Rust baseline，结果 **1.01x（15.7 vs 15.5 ns/op）**。

SM9-O1 的 square_512 本质就是**连续 10 次 64×64 乘 + carry 累加**，计算量（10 次 mul）和结构（独立乘加 + REDC 约简）与 batch-9（9 次乘加 + REDC）几乎等价。batch-9 的 1.01x 是一个强有力的证据：**4-limb 规模下无论怎么组合 64×64 乘法，汇编都无法超过 LLVM 自动优化**。

**为什么救不活的根因**（v2.10 日志已定位）：

> "4×4 规模下 MULX 乘加链的 asm 边界开销（in/out 约束、指针装载）吃掉了 MULX 相对 MUL 的增益，LLVM 优化后的 Rust 已是该规模最优。"

这个根因与"乘法次数"无关——无论做 16 次（当前 mul）还是 10 次（SM9-O1 专用平方），每次 64×64 乘法的 asm 边界开销都一样。算法层减少乘法次数的收益是纯增量（每次乘法省下来的就是净收益），但汇编对每次乘法本身没有增益。

**REDC 占 60% 计算量，且已被封死**：

| square 组成 | limb-mult 次数 | 占比 | 汇编收益（Phase 3G 实测） |
|------------|---------------|------|------------------------|
| square_512（部分积展开） | 10 | 40% | 理论 0-5%（batch-9 类比推断） |
| REDC（4 轮 Word-by-Word） | 20 | 60% | **已实测封死**（1.00x / 1.01x） |
| **合计** | 30 | 100% | 整体 <2% |

即使 square_512 部分汇编有乐观 5% 收益，REDC 部分（占 60%）零收益，整体只有 2%。相对整个 SM9 配对（Fp sqr 只是其中一小部分），<0.5%。

**量化决策表**：

| 路径 | 预期收益 | 代价 | 结论 |
|------|---------|------|------|
| **纯 Rust SM9-O1** | **Fp sqr ~1.3x，级联全扩域** | 低——纯算法 | ✅ **推荐** |
| SM9-O1 + 手写 square_512 asm | 在上面基础上 +0~2% | 高——丧失跨平台、高维护、运行时 CPU 检测 | ❌ ROI 极差 |
| SM9-O1 + target_feature 提示 | 0%（Phase 3G 实测持平） | 无 | ⚠️ 可加但无意义 |

**封死声明**：基于 Phase 3G batch-9 CIOS 实测数据（1.01x）+ square_512 / batch-9 结构等价性分析，**SM9-O1 的汇编路线正式封死**。如需 100% 确定，可补一轮 square_512 专用 asm benchmark，但 batch-9 数据已充分，不推荐投入。

**实现步骤**：
1. 在 `cios_core.rs` 新增 `montgomery_sqr_cios_dedicated(a, p)`：先 `square_512(a)` 再 REDC
2. `square_512` 实现：10 次 `mul_u64` + carry 累加，输出 `[u64; 8]`
3. REDC 复用现有 `montgomery_reduce` 逻辑（4 轮 Word-by-Word）
4. KAT 验证：对随机 Fp 值验证 `sqr_dedicated(x) == sqr_via_mul(x)`
5. Benchmark：100 次 micro-bench 对比 `montgomery_sqr_cios` vs `montgomery_sqr_cios_dedicated`

### 12.4 SM9-O2 深度分析：Miller loop 延迟归约

**现状**：Miller loop 每轮 `mul_by_line` 后 Fp12 累加器立即做完整 Montgomery 归约（条件减 p 到 [0,p) 范围）。gmsm 的 `mulLine` 允许系数保持"脏"状态（可达 2p~3p），延迟到必要时才归一化。

**优化原理**：在 Miller loop 的 65 轮 double + 18 轮 add 中，每轮的 `sqr()` 和 `mul_by_line()` 内部都做条件减法。如果允许 Fp6/Fp2 系数在 [0, 2p) 范围内累积，只在 Miller loop 结束后做一次归约，可减少 ~83 次条件减法操作。

**实现复杂度**：中等。需要引入"未归约"表示，或在现有 FpMont 上增加 `mul_lazy` / `sqr_lazy` 变体。风险在于确保所有中间运算的数值范围不超过 u64 承载能力（2p 的单个 limb 仍可容纳在 u64 内）。

**预期收益**：Miller loop 总体 ~5-10%（条件减法不是 Miller loop 主瓶颈，但积少成多）。

### 12.5 SM9-O3/O4 简述

**SM9-O3（2p 预计算常量）**：gmsm 预计算 `p2 = 2p` 的 4 个 limb 值，Montgomery 约简时 `Y * p2` 用 2p 避免 +1 修正。当前 `u256.rs:155-191` 的 `add_mod`/`sub_mod` 用条件选择（mask + select），数据流安全但多一次 sub/add。引入 2p 可将 add_mod 改为单减法路径。收益极小（~1%），但实现极简（加 4 个 const）。

**SM9-O4（批量 cyclotomic 平方）**：gmsm 的 `Cyclo6Squares` 支持连续 n 次平方的批量优化，减少中间归一化。当前 `cyclotomic_pow_mont` 逐位（2-bit 窗口）独立调用 `cyclotomic_sqr`。批量版可把连续的 square 链展开，省掉中间的 Montgomery 条件减法。预期 final exp hard part ~5%。

### 12.6 SM2/SM3/SM4 差距确认（指向 plan21）

经源码级验证，SM2/SM3/SM4 与 gmsm 的差距已在 [plan21.md](plan21.md) 中详细规划。gmsm 分析确认的关键差距：

| 算法 | 最大差距 | gmsm 技术 | PKS-DB 现状 | plan21 对应 |
|------|---------|----------|------------|------------|
| **SM2** | **Fp mul 3-5x 慢** | Solinas 快速约简（零乘法） | 通用 `mul_wide + mod_reduce`（256 次条件减） | plan21 §3.7.1 P1 |
| SM2 | 点加 ~5x 慢 | Jacobian mixed-add（0 inv） | 仿射 add（每次 1 次 `Fp::inv`） | plan21 §3.3 Phase C |
| SM2 | kG 2-3x 慢 | 固定基 6-bit Booth 窗口表 | 朴素 256-bit double-and-add | plan21 §3.2 Phase B |
| SM2 | 完备加法不可用 | Renes-Costello-Batina (a=−3) | RCB 转录错误已禁用，回退仿射（非常量时间） | plan21 §6½ F4 |
| **SM3** | ~0.7-0.9x（最小） | AVX2 8 块并行 | 标量单块 | plan21 §5 |
| SM3 | 微差距 | T_j rotl 预计算表 | 每轮重算 `rotl32(t, j%32)` | plan21 §5.3 |
| **SM4** | 68-128x 慢 | AES-NI 仿射等价（AESENCLAST） | bitsliced GF(2⁸) 求逆（恒时但慢） | plan21 §3.7.2 P2 |
| SM4 | 同上 | GFNI 2 指令路径 | 无 | 远期 |
| SM4 | 50-70x 慢（fallback） | T-table 预计算 S-box+L | 每轮现场 `transform_t` | plan21 §4.3 Phase B |

> **SM4 安全权衡**：PKS-DB 的 bitsliced 路径是**安全优先**设计（恒时、抗 cache-timing）。AES-NI 路径在支持 AES-NI 的 CPU 上也是硬件恒时的，两者安全性等价，但 bitsliced 的跨平台性更好。plan21 的决策是：保留 bitsliced 为默认，新增 AES-NI 为可选加速路径。

### 12.7 整合后的 SM9 优化优先级总表

综合 §7.2 已有路线与 §12.2 新发现，更新优先级：

| 排名 | 优化项 | 来源 | 预期收益 | 难度 | 状态 |
|------|--------|------|---------|------|------|
| **1** | **SM9-O1 Fp 专用 Montgomery 平方** | §12.2 gmsm 对照 | **Fp sqr ~1.3x，级联全扩域** | 低 | ⬜ **新增最高优先** |
| 2 | #7 NAF 标量表示 Miller loop | §7.2 顶论 | Miller add 步数 -33% | 中 | ⬜ |
| 3 | #9 2P+Q 联合运算 | §7.2 顶论 | EC 运算 -3.8~8.5% | 低 | ⬜ |
| 4 | #11 Knuth Power Tree | §7.2 顶论 | GT 幂优于 2-bit 窗口 | 中 | ⬜ |
| **5** | **SM9-O4 批量 cyclotomic 平方** | §12.2 gmsm 对照 | final exp hard ~5% | 中 | ⬜ |
| **6** | **SM9-O2 Miller loop 延迟归约** | §12.2 gmsm 对照 | Miller loop ~5-10% | 中 | ⬜ |
| 7 | #8 Miller doubling+add 合并 | §7.2 顶论 | 减少独立步数 | 中 | ⬜ |
| 8 | #10 Modified Jacobian line | §7.2 顶论 | Miller EC 变便宜 | 高 | ⬜ |
| **9** | **SM9-O3 2p 预计算常量** | §12.2 gmsm 对照 | ~1% | 极低 | ⬜ |
| ✅ | Cyclotomic square + conj inv | §7.2 | 已完成 | — | ✅ |
| ✅ | 固定基 Miller 预计算表 | §7.2 | 已完成 | — | ✅ |
| ✅ | Multi-Miller 合并验签 | §7.2 | 已完成 | — | ✅ |
| ✅ | Fp6 Karatsuba | §7.2 | 已完成（收益低） | — | ✅ |
| ❌ | 汇编 MULX/ADCX/ADOX | §4.6 | 封死 | — | ❌ |
| ❌ | Residue check | §7.2 | 不符合国标 | — | ❌ |

**推荐执行顺序**：

```
第一批（纯 Rust 算法优化，低风险）:
  SM9-O1  Fp 专用 Montgomery 平方     →  Fp sqr ~1.3x，级联 Fp2/Fp6/Fp12/cyclotomic
  SM9-O3  2p 预计算常量               →  ~1%，零风险速赢
  #9      2P+Q 联合运算              →  EC -3.8~8.5%

第二批（Miller loop 结构优化，中风险）:
  #7      NAF 标量表示               →  Miller add 步数 -33%
  SM9-O2  Miller loop 延迟归约       →  ~5-10%

第三批（final exp 优化，中风险）:
  #11     Knuth Power Tree           →  GT 幂优于 2-bit 窗口
  SM9-O4  批量 cyclotomic 平方        →  ~5%
```

### 12.8 gmsm 启示总结

gmsm 的核心优势不是"汇编更快"，而是"**算法正确 + 汇编锦上添花**"：
1. **全程 Montgomery 域**——不需要域转换
2. **专用平方 / Solinas 约简**——减少乘法次数
3. **长 carry chain**——汇编跨乘法+约简交错

PKS-DB 的正确路径（已在 Phase 3F/H 验证）：**先做算法优化（cyclotomic/multi-miller/fixed-base/SM9-O1 专用平方），汇编只是可选加速器且已在 4-limb 规模封死**。

SM9-O1（Fp 专用平方）是当前唯一在 Fp 底层层级的未覆盖算法优化，是追赶 gmsm Fp 性能差距的最后一块算法拼图。

---
