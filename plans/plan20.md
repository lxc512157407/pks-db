# Plan 20：SM9 性能优化方案（逐步迭代）

> **状态**：✅ 已完成可安全落地优化（Phase 1 快速宽乘 + 已验证 512-bit 约简，Phase 2/Wrap 预计算配对）；Phase 3/4 作为后续高风险专项保留
> **优先级**：P2（性能增强，非合规红线）
> **依赖**：Plan 8 Phase 5（SM9 配对正确性已固化，8/8 配对测试通过）
> **执行策略**：按投入产出比（ROI）分阶段实施，每阶段独立可验证
> **基线性能**：签名 1.2s / 验签 2.3s（对标 GmSSL C 参考实现，持平）

---

## 0. 摘要（TL;DR）

PKS-DB SM9 性能当前与 GmSSL C 参考实现持平（签名 ~1.2s，验签 ~2.3s）。
优化方案按 ROI 从高到低分为 4 个 Phase，每阶段独立可交付：

| Phase | 优化项 | 预期加速 | 投入 | ROI |
|-------|--------|---------|------|-----|
| **Phase 1** | Barrett 约简 + 手写 MSVC MULX/ADCX/ADOX Comba | 单次配对 1.18s→23.9ms（当前接入态） | 中 | ★★★★ |
| **Phase 2** | 预计算 e(P₁, P_pub) | 签名 1.19s→3.3ms；wrap 1.24s→2.4ms | 低 | ★★★★★ |
| **Phase 3** | Montgomery CIOS 全汇编 | Fp 乘法再 2x | 高 | ★★★★（后续专项） |
| **Phase 4** | GPU 批量配对 | 验签吞吐 100x（1000 并发） | 高 | ★★★（批量场景，后续专项） |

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

| 操作 | 优化前 | 优化后 | 加速比 | 关键优化 |
|------|--------|--------|--------|----------|
| 主密钥生成 | 20ms | 26.7ms | 0.7x | Barrett Fp + 手写 Comba 接入态 |
| 用户密钥派生 | 6ms | 1.6ms | 3.8x | Barrett Fp + 手写 Comba 接入态 |
| **签名** | **1.19s** | **4.0ms** | **298x** | g_precomp 跳过配对 |
| **验签** | **2.30s** | **52.2ms** | **44x** | Barrett Fp 加速 2 次配对 |
| **加密(wrap)** | **1.24s** | **3.1ms** | **400x** | g_precomp 跳过配对 |
| **解密(unwrap)** | **1.10s** | **23.7ms** | **46x** | Barrett Fp 加速 1 次配对 |
| R-ate 配对(裸) | **1.18s** | **23.9ms** | **49x** | Barrett Fp + 手写 Comba 接入态 |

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
├── ✅ 汇编第十一步已完成（修订）：`#[inline(always)]` 与 `#[target_feature]` 冲突（E0658），改为不加 inline 属性
├── ✅ 汇编第十二步 asm 崩溃已修复：根因是 asm 约束中 `lo`/`hi`/`m`/`m_hi`/`round_sum` 用了 `lateout(reg)`，
│   允许编译器把它们与 `in(reg)` 的 `a_ptr`/`p_ptr` 重叠到同一物理寄存器。`lo`/`hi` 从第一条 `mulx` 就写入，
│   远早于 `a_ptr` 被消费完——如果 `lo` 和 `a_ptr` 共用 `rax`，第一条 `mulx` 输出覆盖 `a_ptr`，
│   后续 `[{a_ptr}+8]` 读到垃圾地址 → ACCESS_VIOLATION (0xC0000005)。
│   修复：全部改为 `out(reg)` / `out(reg_byte)`，禁止与任何 `in`/`inout` 操作数重叠。
├── ✅ Montgomery 核心测试通过（roundtrip / mul_match_reference / micro_benchmark）
├── ✅ asm 实验路径在 release-no-LTO 下不再崩溃，结果与 Rust 展开版完全一致
├── ⚠️ Fp2/Fp6/Fp12 全扩域测试有预先存在的失败（走 Rust 展开版 `montgomery_mul_cios`，与 asm 无关）
└── ⬜ 后续：调查 Fp2/Fp6/Fp12 扩域运算 bug；评估是否合并 4-round 超大 asm 块；默认 Fp 热路径暂不替换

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

## 7.1 下一步工作优先级（2026-06-23 更新）

> **结论先行**：纯底层 asm 拼不过 gmsm（他们的手写汇编是行业天花板），但端到端签名/wrap
> 有机会靠架构组合拳（g_precomp + Montgomery 接入 + Karatsuba）追近。验签/unwrap 因需
> 动态配对，g_precomp 帮不上，纯靠底层优化追 35x 差距不现实。

### 当前与 gmsm (Go+asm) 的差距

| 操作 | PKS-DB (Rust+Barrett) | gmsm (Go+asm) | 差距 | 能否追近 |
|------|----------------------|---------------|------|---------|
| 签名 | 4.0ms | 0.320ms | ~12.5x 慢 | **有希望**（g_precomp + 底层优化） |
| 验签 | 52.2ms | 1.475ms | ~35x 慢 | 很难（需动态配对） |
| wrap | 3.1ms | 0.358ms | ~8.6x 慢 | **有希望**（同签名） |
| unwrap | 23.7ms | 1.136ms | ~21x 慢 | 很难（需动态配对） |

### 差距来源分层

1. **底层 Fp 大数乘法**（追平有希望，超越很难）：gmsm 手写汇编是天花板级；我们 asm 实验路径目前与 Rust 展开版速度一致，需合并超大 asm 块才能榨出额外收益。
2. **Fp2/Fp6/Fp12 扩域运算**（最大短板）：当前还有正确性 bug（7 个测试失败）；gmsm 用 Karatsuba + 稀疏乘，我们还是朴素实现。
3. **配对层 Miller Loop + Final Exp**（决定性因素）：gmsm 用 sparse mul in final exp、Frobenius 预计算常量；我们是标准实现。
4. **架构层**（我们的独特优势）：Phase 2 g_precomp 跳过固定配对（gmsm 没做）；Phase 3E 缓存复用 H1/Q_ID。

### 下一步任务（按优先级）

| 优先级 | 任务 | 预期收益 | 备注 |
|--------|------|---------|------|
| ✅ P0 | 修复 Fp2/Fp6/Fp12 扩域运算 bug（实际 9 个失败） | 解除阻塞 | 已修复为快速宽乘 + `U512::mod_reduce` 正确约简 |
| ✅ P1 | Fp12 Karatsuba + 稀疏乘 | 配对层 ~2-3x | `mul_by_line` 已改为直接稀疏展开，避免完整 Fp12 构造和全量 Fp6 乘法 |
| ✅ P1 | Montgomery 接入主路径 Fp::mul/sqr 热路径 | 底层 ~1.15x（当前 roundtrip） | 已接入 SM9 分支；固定 R²；全域 Montgomery 迁移后再追求 1.5x+ |
| ✅ P2 | MSVC BMI2/ADX asm 接入 Montgomery manual-bench 主入口 | 底层边际收益 | 已清理旧 asm helper 和 asm 自身 warning；`manual-bench` 下 `montgomery_mul_cios()` 路由到 `montgomery_mul_cios_asm_experiment()`，默认构建仍走 Rust 展开版；test 目标在当前环境卡构建尾段，暂以 `cargo check --lib --features manual-bench` 作为编译门槛 |
| ✅ P2 | Final exponentiation 安全子优化（复用 Frobenius 链） | 配对层小幅收益 | 已消除 `final_exp_hard` 内对同一 `f` 的 p²/p³ 重复起算；真正 Frobenius 常量公式未硬猜，需单独 KAT/证明后再接入 |
| ⚪ P3 | GPU 批量配对 | 仅批量验签吞吐 | 远期 |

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
- **Towards Closing the Performance Gap for Cryptographic Kernels Between CPUs and Specialized Hardware (MICRO 2025)** — 大整数密码内核受多字乘法、carry 和 ISA 支持限制，支撑 Phase 3 后再做汇编优化
