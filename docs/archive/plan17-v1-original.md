# Plan 17：颠覆性机会（长期投入）

> **状态**：⬜ 未启动（预研阶段，**非实施承诺**）
> **优先级**：P2-P3（长期，不阻断主线 Plan 4/6/8 返修）
> **依赖**：Plan 14（安全红线）、Plan 16（SM9 深化）
> **预估任务数**：4 个 Section（S17.1-S17.4）
> **性质声明**：本文档为**预研路线图**，记录 2025-2026 前沿研究与可探索方向。每个 Section 启动前必须重新评估（论文可复现性、合规约束、PKS-DB 当前代码状态）。**未经验证论文真实性之前禁止动 src/ 代码**（铁律 11 升级版）。

---

## 1. 背景与战略定位

### 1.1 什么是"颠覆性机会"

PKS-DB 主线 Plan 1-13 解决的是"把现有功能做对"（correctness、架构合规、覆盖率门禁）。Plan 17 关注的是另一类问题：**有没有可能"换个玩法"，而不是把旧玩法打磨得更光亮？**

| 维度 | Incremental Optimization | 颠覆性机会（本 Plan 范畴） |
|------|--------------------------|----------------------------|
| 典型动作 | `U256::mul_mod` 内联展开、循环展开 | 用 fiat-crypto 从数学规范**重新生成**整个 Fp 算术 |
| 风险 | 低（局部修改） | 高（替换底层原语，可能性能回退） |
| 回报 | 5-15% 提升 | 2-10× 提升，或**消除整类 bug**（形式化验证） |
| 触发条件 | 性能 profile 显示热点 | 学术突破 + 工程落地案例已出现 |

**关键判断**：Plan 17 的四个机会都已有"工业级落地证据"（BoringSSL/NSS 用 fiat-crypto、EIP-2537 上链 BLS12-381、BLAKE3 HashMany 发布 hazmat API），不是纯学术 speculation。但**它们对 PKS-DB 是否值得引入，必须经过 S17.x 各自的 PoC 验证后才能下结论**。

### 1.2 4 个机会速览

| Section | 机会 | 对标对象 | 预期收益 | 落地证据 | 风险等级 |
|---------|------|----------|----------|----------|----------|
| **S17.1** | fiat-crypto 形式化验证 SM2 Fp | RustCrypto / BoringSSL | 消除手写 U256 实现 bug | fiat-crypto 已部署于 BoringSSL、NSS、Google Chrome | 中（limb 宽度选择） |
| **S17.2** | GLV 自同态加速 SM9 scalar_mul | libsecp256k1 / gnark-crypto | SM9 G1/G2 标量乘 ~2× | Bitcoin Core `secp256k1_scalar_split_lambda` | 中（仅 BN 曲线可用） |
| **S17.3** | 多消息并行 SM3（tree-hash 启发） | BLAKE3 HashMany / HI-SM3 | 批量哈希 4-8× 吞吐 | iroh-blobs 2025.10 + JCST 2025 HI-SM3 | 中-高（SIMD 工程量） |
| **S17.4** | SM9-based ZK 友好接口预研 | EIP-2537 / CIP-0381 | 为"国密+ZK 原生数据库"铺路 | Ethereum Pectra 2025-05 激活 BLS12-381 precompile | 高（合规边界敏感） |

### 1.3 战略对齐：AI 原生数据库 + 国密 + ZK

PKS-DB 的长期定位（参考 [`LANDING_PLAN.md`](../LANDING_PLAN.md) 与 [session-context §1](../.trae/rules/session-context.md)）：

1. **AI 原生数据库**：PAX 列存 + 向量检索 + 自学习。批量哈希（S17.3）直接服务 PAX 列存 Row hash 的批量吞吐场景。
2. **国密合规**：SM2/SM3/SM4/SM9 是**不可替换**的合规底线（对标 GM/T 标准）。S17.4 明确**不迁移到 BLS12-381**，而是在 SM9 之上封装 ZK-friendly 接口。
3. **ZK 原生（长期愿景）**：如果 PKS-DB 未来支持"可验证查询"（query proof），配对运算是 ZK verification 的核心。S17.4 是这条路上的**第一步预研**，不是承诺。

**战略纪律**：Plan 17 不与主线 Plan 4/6/8 返修抢资源。在 Plan 4（ENTITY_GRAPH 实例化）、Plan 6（插件化编译）、Plan 8（100.md 修复）关闭前，Plan 17 只做**文档级预研**和**独立 PoC 分支**，不合入主线。

---

## 2. Section 拆解

### 2.1 S17.1 fiat-crypto 形式化验证 SM2 Fp

#### 目标

用 [fiat-crypto](https://github.com/mit-plv/fiat-crypto)（MIT PLV 团队，Coq 证明助手）从 SM2-P-256 素数 `p = 2^256 − 2^224 − 2^96 + 2^64 − 1` 的数学规范，**自动生成**经过形式化证明的 Fp 算术代码，替换当前 [`src/crypto/field/fp.rs`](../src/crypto/field/fp.rs) 中基于手写 [`U256`](../src/crypto/big_int/u256.rs)（`[u64; 4]` 小端序）的实现。

#### 依据

- **[Erbsen/Philipoom/Gross/Chlipala, IEEE S&P 2019]** [Simple High-Level Code For Cryptographic Arithmetic: With Proofs, Without Compromises](http://adam.chlipala.net/papers/FiatCryptoSP19/FiatCryptoSP19.pdf)（ACM SIGOPS OSR 版本：[10.1145/3421473.3421477](https://dl.acm.org/doi/pdf/10.1145/3421473.3421477)）——首次形式化验证的高性能 P-256 实现，**已并入 BoringSSL 替换手写汇编**，部署于 Chrome、Android、CloudFlare。
- **[Kuepper et al., PLDI 2023]** [CryptOpt: Verified Compilation with Randomized Program Search](https://people.eecs.berkeley.edu/~adamc/papers/CryptoptPLDI23/CryptoptPLDI23.pdf)——在 Curve25519 与 secp256k1 上产出**新最快已知** Fp 算术，带 Coq 机械证明。
- **[Trieu, CiC 2025]** [Formally Verified Number-Theoretic Transform](https://alix.trieu.dev/publications/CiC25.pdf)（IACR Communications in Cryptology）——把同一个 Fiat-Crypto + Rocq 框架扩展到 NTT，证明该路径在 PQC/FHE/ZK 原语上也成立。**PKS-DB 的国密场景是该框架的天然应用目标**。

#### 价值

- **对标 RustCrypto**：RustCrypto 的 `elliptic-curve` crate 系列已经在 P-256/P-384/curve25519 上采用 fiat-crypto 输出。PKS-DB 当前手写 U256（[`u256.rs:14-18`](../src/crypto/big_int/u256.rs#L14) `pub struct U256 { pub words: [u64; 4] }`）属于"被时代抛下的实现"。
- **消除整类 bug**：形式化证明保证 `mul_mod` / `sqr_mod` / `inv_mod` / `add_mod` / `sub_mod` 对**所有输入**都正确，不只是 KAT 测试覆盖到的那些。SM2/SM9 共享的 Fp 层（[`fp.rs:14-19`](../src/crypto/field/fp.rs#L14) `pub struct Fp { pub v: U256, pub p: U256 }`）一旦形式化，整个底层算术的 review 负担永久下降。
- **长期维护成本**：手写 U256 的每次修改都需要重新审计时序/清零（Plan 2 S2.15 已为 U256 实现 `Zeroize`，见 [`u256.rs:26-39`](../src/crypto/big_int/u256.rs#L26)）。fiat-crypto 输出的代码不需要这种重复劳动。

#### 落地路径

1. **从现成参数生成**：fiat-crypto 仓库已内置 SM2-P-256 的参数化定义。运行 `make` 时长编译（README 警告"可能超过 1 小时"），输出 Rust 后端的 `sm2_fp.rs`。
2. **适配层（铁律 14 智能适配器）**：**保留 `Fp` 公共 API 不变**（`Fp::new` / `add` / `mul` / `sqr` / `inv`），只替换内部 `v: U256` 为 fiat-crypto 生成的类型。这样 [`src/crypto/sm2/`](../src/crypto/sm2/)、[`src/crypto/sm9/`](../src/crypto/sm9/) 上层零改动。
3. **benchmark 对比**：必须跑全量 KAT（SM2/SM9 现有测试）+ Criterion benchmark 对比新旧 Fp。**特别注意 limb 宽度问题**（见风险）。
4. **形式化证明文档归档**：fiat-crypto 的 `.coq` 源文件 + 对应 Rust 输出，归档到 `docs/formal-verification/sm2-fp/`。

#### 验收

- [ ] fiat-crypto 生成的 Fp 通过全部现有 SM2/SM9 KAT 测试（`cargo test --all-targets`，铁律 24）
- [ ] 形式化证明文档存在（fiat-crypto Coq 源文件 + 生成命令可复现）
- [ ] benchmark 性能不低于现有 U256（±10% 容差；超出范围必须在文档中解释根因）
- [ ] Clippy 零 warning（铁律 18）
- [ ] 常量时间属性保持（用 `cargo subcommand constant-time` 或等价工具验证）

#### 风险

- **limb 宽度选择错误导致性能回退**：这是真实案例，不是假设。[RustCrypto/RSA#490](https://github.com/RustCrypto/RSA/issues/490) "Slowdown after switch to crypto-bigint" 的根因正是 `BoxedUint` 在 RSA 解密路径上用了 **2× 必要位宽**（每个素数 x bit，却对 2x bit 的数做运算），导致 Montgomery 乘法循环次数翻倍。S17.1 必须在 PoC 阶段就对比 unsaturated Solinas（SM2-P-256 的 friendly 表示）vs word-by-word Montgomery 两种策略。
- **Coq 编译环境**：fiat-crypto 需要 Coq 8.20+ 与 OCaml 工具链，CI 集成成本不低。可接受方案是**离线生成 + 仓库内 vendoring**，不在 CI 跑 Coq。
- **Rust 后端成熟度**：fiat-crypto 的 Java 后端被官方标记为 "buggy and unmaintained"，Rust 后端是受支持的，但仍需验证。

---

### 2.2 S17.2 GLV 自同态加速 SM9 scalar_mul

#### 目标

利用 SM9 BN 曲线的**自同态**（endomorphism）ϕ，把 256-bit 标量 k 拆成两个 ~128-bit 半标量 (k₁, k₂)，然后用 **double-scalar multiplication** `k₁·P + k₂·ϕ(P)` 一次算完。理论上接近 **2× 加速**。

替换/加速当前 [`src/crypto/sm9/pairing/`](../src/crypto/sm9/pairing/) 中的 `scalar_mul_ec` / `scalar_mul_ec_public`（见 [`sm9/mod.rs:32-34`](../src/crypto/sm9/mod.rs#L32) 导出）。

#### 依据

- **[Gallant, Lambert, Vanstone, CRYPTO 2001]** *Faster Multiplication on Elliptic Curves using Efficiently Computable Endomorphisms* —— GLV 方法的奠基论文。引用标准：Advances in Cryptology — CRYPTO 2001, LNCS 2139, pp. 190-200, Springer。
- **[Tomescu, 2026]** [Benchmarking MSMs over secp256k1](https://alinush.github.io/secp256k1-msm) ——实证对比 4 个库（`p256k1`/`gnark-crypto`/`ark-secp256k1`/`halo2curves`）在 GLV 上的差异。关键结论：
  - `p256k1`（FFI 到 Bitcoin Core libsecp256k1）在 single-mul 与 MSM 两个路径都用 GLV，n=64 时 2.02× 加速，n=1024 时 3.42×。
  - `gnark-crypto` 只在 per-point `mulGLV` 用，MSM 仍跑全 256-bit Pippenger。
  - `ark-secp256k1` 与 `halo2curves` **完全不实现 GLV**（trait 存在但未实现）。
  - **教训**：GLV 的价值在"是否真正接入 hot path"，不是"代码里有没有"。
- **secp256k1 自同态**：ϕ(x, y) = (β·x, y)，其中 β 是 Fp 上 1 的本原三次根。这正是 secp256k1 命名中 "k"（Koblitz-like，可高效计算自同态）的由来。

#### 价值

- SM9 G1/G2 标量乘是配对运算的内部热点（签名/验证/封装都要算 `k·P`）。~2× 加速直接缩短 SM9 端到端延迟。
- 当前 [`jacobian.rs`](../src/crypto/sm9/pairing/jacobian.rs) 的 `double_point_line` / `add_point_line` 已经是 Jacobian 坐标的常数时间实现，GLV 是在**算法层**再加一道，与现有常数时间属性正交。
- **对标 libsecp256k1**：Bitcoin Core 的 `secp256k1_scalar_split_lambda` 是工业级 GLV 分解实现，可作为参考（**注意许可**：libsecp256k1 是 MIT，可参考算法但需独立实现，避免直接拷贝）。

#### 落地路径

1. **推导 SM9 BN256 的自同态 ϕ**：BN 曲线 y² = x³ + b 的自同态 ϕ(x, y) = (ω·x, y)，其中 ω 是 Fp 上 1 的本原三次根（满足 ω² + ω + 1 = 0）。对 SM9 BN256，需计算 ω 的具体值并验证 ϕ(P) 仍在曲线上且与 P 同阶。
2. **实现 `scalar_split_endo(k) -> (k₁, k₂)`**：参考 Bernstein-Yang 的 [safegcd](https://eprint.iacr.org/2019/266)（[形式化验证版本](https://www.researchgate.net/publication/393983495_Formal_Verification_of_the_Safegcd_Implementation)）做常数时间的标量分解，**禁止**用扩展欧几里得（非常数时间，会泄漏 k 的信息，违反 Plan 2 安全红线）。
3. **实现 double-scalar mul `k₁·P + k₂·ϕ(P)`**：Shamir's trick，在每次 double 时同时考虑两个标量的当前比特。
4. **接入 `scalar_mul_ec`**：在适配层判断曲线是否支持 GLV（SM9 BN256 → 是；SM2-P-256 → **否**，见注意），不支持时回退原实现。

#### 注意

- **SM2-P-256 不支持 GLV**：GLV 要求曲线存在可高效计算的自同态。SM2-P-256 是 j ≠ 0 的通用 Weierstrass 曲线，**没有** secp256k1 那样的 β-乘法自同态。S17.2 **只在 SM9 BN 曲线用**，不要试图在 SM2 上用。
- **当前 SM9 状态**：[`sm9/mod.rs:12`](../src/crypto/sm9/mod.rs#L12) 自承认 `[Partial]`，"G2 群运算存在已知 bug，依赖配对的正常路径测试部分 `#[ignore]`"。**S17.2 启动前必须先让 Plan 16（SM9 深化）把这些 bug 修掉**，否则 GLV 加速是建立在 buggy 基础上。

#### 验收

- [ ] GLV 标量分解正确性测试：对随机 k，验证 `k₁ + λ·k₂ ≡ k (mod n)`，其中 λ 是 ϕ 在 Fr 上的特征值
- [ ] `scalar_mul_ec` benchmark 提升 ~2×（Criterion，对比 baseline，允许 1.5-2.5× 区间）
- [ ] 配对测试无回归（`tate_pairing` / `tate_pairing_g2` 全部通过，[`sm9/mod.rs:38-40`](../src/crypto/sm9/mod.rs#L38)）
- [ ] 常数时间属性保持（GLV 分解必须用 safegcd，不用 BEEA）

---

### 2.3 S17.3 多消息并行 SM3（BLAKE3 tree-hash 启发）

#### 目标

设计 `sm3_hash_many(messages: &[&[u8]]) -> Vec<[u8; 32]>`，对**一批小消息**（每条 < 1 KiB）一次性哈希，利用 SIMD 把 4-8 条 SM3 状态塞进 256-bit 寄存器并行压缩。服务 PAX 列存批量 Row hash 场景。

替换/补充当前 [`src/crypto/sm3/hash.rs`](../src/crypto/sm3/hash.rs) 的单消息 `Sm3Hash::hash`（[`hash.rs:25-30`](../src/crypto/sm3/hash.rs#L25) `state: [u32; 8]`）。

#### 依据

- **[Klaehn, iroh.computer, 2025-10-15]** [Hashing multiple blobs with BLAKE3](https://www.iroh.computer/blog/hashing-multiple-blobs-with-BLAKE3)——实证演示 BLAKE3 对 1024 字节小 blob 批量哈希，从 sequential baseline 1.28s 降到 SIMD+rayon 路径的数十毫秒（M1 Macbook Pro，10 核）。核心洞察：BLAKE3 的 [hazmat API](https://www.iroh.computer/blog/blake3-hazmat-api)（[docs.rs/blake3/hazmat](https://docs.rs/blake3/latest/blake3/hazmat/index.html)）暴露 `ChunkState` 与 `parent_cv`，让调用方能同时喂多个 chunk 进同一个 SIMD 压缩核。
- **[Dong et al., JCST 2025]** [HI-SM3: High-Performance Implementation of SM3 Hash Function on Heterogeneous GPUs](https://jcst.ict.ac.cn/en/article/pdf/preview/10.1007/s11390-025-4285-7)（DOI [10.1007/s11390-025-4285-7](https://doi.org/10.1007/s11390-025-4285-7)，J. Computer Science and Technology 40(6): 1546-1562, 2025-11）——在 NVIDIA RTX 4090 上达到 **454.74 GB/s**，比 16 核服务器 CPU 上的 OpenSSL 快 **150×**；在国产海光 DCU 上 113.77 GB/s。**这是 SM3 并行化的最新学术基准**，证明 SM3 的压缩函数结构（[`src/crypto/sm3/core.rs`](../src/crypto/sm3/core.rs) `compress`）确实可并行。
- **BLAKE3 IETF 规范** [draft-aumasson-blake3-00](https://www.ietf.org/archive/id/draft-aumasson-blake3-00.html)——tree-hash 模式的标准化，PKS-DB 不需要切到 BLAKE3，但可以**借鉴其 SIMD batch 设计哲学**。

#### 价值

- **批量哈希 4-8× 吞吐**：PAX 列存在批量 Row hash 场景（写入路径的 checksum、WAL 的 batch hash）。当前每条 Row 顺序走一遍 [`Sm3Hash::update`](../src/crypto/sm3/hash.rs#L44) → [`compress`](../src/crypto/sm3/core.rs)，SIMD 化后可并行处理 8 条。
- **国密合规不破坏**：SM3 算法本身不变，只是实现策略从"一条一条压"变成"八条一起压"。输出 bit-for-bit 一致。
- **对标 BLAKE3 crate**：RustCrypto 生态的 BLAKE3 已经把 hazmat API 公开化（1.x 稳定保证），证明这种"多消息并行"模式可以做到**生产级稳定**。

#### 落地路径

1. **设计 hazmat API**：参照 BLAKE3 的 `ChunkState` + `parent_cv` 分层，把 [`src/crypto/sm3/core.rs`](../src/crypto/sm3/core.rs) 的 `compress` 暴露成 `compress_many(states: &mut [[u32; 8]], blocks: &[[u8; 64]])`。
2. **256-bit 寄存器塞 8 个状态**：SM3 状态是 `[u32; 8]` = 256 bit，正好是一个 AVX2 / NEON 寄存器。8 条消息的 8 个状态可以塞进 8 个 AVX2 寄存器做 lane-parallel 压缩。**这是工程上最重的部分**，建议直接参考 HI-SM3 论文的 register utilization 章节。
3. **fallback 路径**：CPU 不支持 AVX2/NEON 时，退化为 `rayon` 按块切（[`Cargo.toml`](../Cargo.toml) 已有 rayon 依赖）。**fallback 不是可选项**——CI 必须在非 SIMD 环境（如部分 ARM/嵌入式）跑通。
4. **PAX 集成**：在 PAX 列存的 batch hash 入口（具体位置待 Plan 5 架构正交化后定位）替换为 `sm3_hash_many`，加集成测试。

#### 验收

- [ ] `sm3_hash_many` 与单消息 `Sm3Hash::hash` 结果 bit-for-bit 一致（随机 1000 条消息对照）
- [ ] 8 条消息批量哈希 benchmark 4× 以上（Criterion，对比 8 次单消息顺序调用）
- [ ] PAX 列存场景集成测试：批量写入 N 条 Row 后 checksum 一致
- [ ] fallback 路径（无 SIMD）功能正确，性能不退化（允许 ≤ 1.1× 单消息时间）
- [ ] 常量时间属性（SM3 本身不需要常量时间，但 hmac-sm3 在密钥场景需要——验证不破坏）

#### 风险

- **SIMD 工程量大**：手写 AVX2/NEON intrinsics 容易写出 UB。建议先用 [`std::simd`](https://doc.rust-lang.org/std/simd/)（便携 SIMD）做 PoC，性能不够再降到平台 intrinsic。
- **跨平台一致性**：SIMD 路径与 scalar fallback 必须输出完全相同。CI 矩阵必须覆盖 x86_64 + aarch64（铁律 18 决策 10：平台相关测试隔离）。
- **`core.rs` 已有实现**：[`src/crypto/sm3/core.rs`](../src/crypto/sm3/core.rs) 的 `compress` 是 scalar 实现，**不能直接删**（铁律 23 防线 3：删除前必须有等价替代 + 行为对比测试）。SIMD 版本是新增，scalar 版本保留为 fallback 与参照。

---

### 2.4 S17.4 SM9-based ZK 友好接口预研

#### 目标

探索在**不迁移到 BLS12-381** 的前提下，把 SM9 配对能力封装成 **ZK verification key 友好**的接口，为"国密 + ZK 原生数据库"的长期愿景铺路。**这是 4 个 Section 里最不成熟的**，输出主要是设计文档 + 1 个 PoC，不是生产代码。

#### 依据

- **[EIP-2537]** [Precompile for BLS12-381 curve operations](https://eips.ethereum.org/EIPS/eip-2537)——Ethereum Pectra 升级（2025-05-07 激活）引入 7 个 BLS12-381 precompile（地址 0x0b-0x11），gas 定价明确：pairing check = 37,700 + 32,600×k gas。**这是 ZK verification on-chain 的事实标准接口形态**。
- **[CIP-0381]** [Plutus support for Pairings over BLS12-381](https://cips.cardano.org/cips/cip0381/)——Cardano 在 Plutus 脚本语言里暴露 BLS12-381 pairing，动机章节明确列出：sidechain（ATMS）、ZK proof（Plonk verification）、Hydra。**这是非 Ethereum 生态的对照案例**，证明 pairing-as-VM-builtin 是跨链共识。
- **[Pan et al., arXiv:2509.10051]** [Finesse: An Agile Design Framework for Pairing-based Cryptography via Software/Hardware Co-Design](https://arxiv.org/pdf/2509.10051)（北航团队）——把配对从高层算法描述到硬件模型做协同设计，34× 吞吐 vs 既往 flexible framework。**长期看，国密配对的硬件加速是必然方向**，S17.4 的接口设计要预留硬件卸载钩子。

#### 价值

- **蓝海定位**：当前主流 ZK 数据库（如 in-memory 的 proof-carrying data）都用 BLS12-381 或 BN254。**国密 ZK 数据库几乎没有公开实现**，PKS-DB 如果能在这里占位，是差异化优势。
- **不破坏合规**：SM9 是国密标准（GM/T 0044-2025），[`sm9/mod.rs:1-11`](../src/crypto/sm9/mod.rs#L1) 已实现 Tate 配对。S17.4 是在 SM9 **之上**封装 ZK 接口，不动 SM9 内部。
- **为 Plan 11（对外发布）铺路**：如果 PKS-DB 对外发布时能宣称"支持可验证查询（PoC）"，市场认知度高于纯 OLTP/OLAP 数据库。

#### 落地路径

1. **封装 ZK-friendly API**：在 [`src/crypto/sm9/`](../src/crypto/sm9/) 新增 `zk.rs`，定义：
   ```rust
   /// ZK 友好的配对验证接口（对标 EIP-2537 的 0x0f pairing_check）
   pub fn pairing_verify_zk(
       pk: &EcPoint,      // G1 公钥
       px: &EcPoint2,     // G2 证明点
       signature: &[u8],  // 待验证签名/承诺
   ) -> PksResult<bool>;
   ```
2. **评估对接 Plonk/Groth16 verification 的可行性**：这两个 ZK 协议的 verifier 都需要 pairing。关键是 SM9 的 Tate 配对（[`pairing::tate_pairing`](../src/crypto/sm9/mod.rs#L38)）的输出域 Fp12 是否能承载 ZK 协议要求的 target group结构。**预期结论**：可行但有性能 penalty（BN256 安全性 < BLS12-381，见 §4）。
3. **1 个 PoC 场景**：数据库 Merkle 证明的 ZK 验证——用户证明"我知道某 Row 在某表中"而不泄露 Row 内容。用 SM3 做 Merkle（[`src/crypto/sm3/`](../src/crypto/sm3/)），用 SM9 配对做 proof verification。
4. **性能评估报告**：对比 SM9-ZK vs BLS12-381-ZK 的 verification latency，量化"合规代价"。

#### 注意

- **不迁移到 BLS12-381**：国密合规要求 SM9。S17.4 是"在 SM9 上模拟 BLS12-381 的接口形态"，不是换曲线。
- **BN254 安全性问题**（见 §4）：SM9 BN256 的安全性只有 ~100 bit。ZK 场景下这意味着**不能宣称 128-bit security**，必须在接口文档中诚实标注（铁律 13）。
- **底层 bug 阻塞**：[`sm9/mod.rs:12`](../src/crypto/sm9/mod.rs#L12) 自承认 G2 群运算有 bug。S17.4 完全依赖 Plan 16 修复 SM9 后才能启动。

#### 验收

- [ ] ZK-friendly API 设计文档（`docs/zk-research/sm9-zk-interface.md`，含接口签名、安全边界、性能预期）
- [ ] 至少 1 个 PoC 场景可运行（Merkle 证明 ZK 验证）
- [ ] 性能评估报告（SM9-ZK vs BLS12-381-ZK 对比）
- [ ] 合规边界文档（明确 SM9 BN256 的 ~100-bit security 限制，不宣称 128-bit）

---

## 3. 不应盲目跟风的 3 件事（战略警示）

> **本节是战略定力的核心**。Plan 17 识别了 4 个机会，但更重要的是识别**哪些不该做**。每个警示都对应一个真实的失败模式。

### 3.1 过度 ZK 化

**警示**：不要在 Plan 4/6/8 关闭前做任何 ZK 抽象的 src/ 改造。

**理由**：
- Plan 4（ENTITY_GRAPH 全局 static 实例化）未关闭，[session-context §5](../.trae/rules/session-context.md) 记录 `multi_instance_tests` 4/5 失败。多实例隔离从架构上不成立。
- Plan 6（插件化）[config.rs](../src/engine/config.rs) 编译错误未修，`open_with_config` 漏改 `registry` 字段。
- Plan 8（100.md 修复）Phase 1-6 全未启动。

在这种底层震荡期做 ZK 抽象，**保证**会反复返工——今天加的 `ZkVerifier` trait，明天 Plan 4 实例化改造时又要拆掉重做。**ZK 接口必须建立在稳定的多实例架构之上**。

**纪律**：S17.4 的所有产出物（设计文档、PoC 代码）放在独立分支 `research/plan17-zk`，**不合入 main**。Plan 4/6/8 全部关闭 + Plan 16 SM9 深化完成后，再评估是否合并。

### 3.2 过早 SIMD 优化

**警示**：S17.3 启动前，先做算法层优化（Jacobian 坐标、GLV 自同态、lazy reduction、Montgomery 预计算），再做指令层 SIMD。

**理由**：
- 算法层的收益通常 2-10×，且跨平台稳定。SIMD 的收益 1.5-4×，但只在特定 CPU 架构有效（AVX2 vs NEON vs AVX-512）。
- 如果 Fp 算术本身是手写 U256（低效的 [u64; 4] schoolbook 乘法），SIMD 化 SM3 的收益会被 Fp 瓶颈吃掉。**先修 Fp（S17.1），再修 SM9 scalar_mul（S17.2），最后才 SIMD SM3（S17.3）**。
- 这是密码学工程的标准优先级：**算法 > 表示 > 指令**。参考 [CryptOpt PLDI 2023](https://people.eecs.berkeley.edu/~adamc/papers/CryptoptPLDI23/CryptoptPLDI23.pdf) 的 randomized search 也是先在算法层搜索，再到指令层。

**纪律**：S17.3 的 PoC 报告必须先证明"算法层已无显著优化空间"（即 Fp 用了 fiat-crypto 或等价、SM9 用了 GLV），再申请 SIMD 工程投入。

### 3.3 盲目切换 crypto-bigint

**警示**：不要为了"对齐 RustCrypto"直接把 [`src/crypto/big_int/u256.rs`](../src/crypto/big_int/u256.rs) 替换成 [`crypto-bigint`](https://crates.io/crates/crypto-bigint) crate。

**理由**：
- [RustCrypto/RSA#490](https://github.com/RustCrypto/RSA/issues/490) 是真实案例：切换到 crypto-bigint 后性能"slowed down several times"，根因是 BoxedUint 用了 2× 必要位宽。**这个 issue 至今（2026-06）没有完全修复**，有人在 issue 里追问 "Are there any updates? I have noticed that it affects my code a lot."
- PKS-DB 的 U256 是 `Copy`（[`u256.rs:15`](../src/crypto/big_int/u256.rs#L15) `#[derive(Clone, Copy, PartialEq, Eq)]`），栈分配。crypto-bigint 的 `BoxedUint` 是堆分配，对 hot path（SM2 每次 scalar_mul 都创建多个临时 U256）是性能 regression。
- crypto-bigint 的 `U256`（非 Boxed）虽然是栈分配，但 API 与 PKS-DB 现有 `U256::mul_mod` / `inv_mod` 不完全对应，迁移工作量等于重写。

**纪律**：铁律 14（智能适配器模式）要求保留 U256 公共 API。**正确做法是 S17.1 的 fiat-crypto 路径**——生成新的 Fp 内部表示，但 `Fp` 公共 API 不变。**不要**为了用某个 crate 而改 API。

---

## 4. 安全警示（必须文档化）

### 4.1 BN254/BN256 安全性问题

**核心事实**：SM9 使用的 BN 曲线（BN256）在 Kim-Barbulescu exTNFS 攻击下，安全性从宣称的 128-bit 降到 **~100 bit**。

**证据链**（全部已验证真实）：

1. **[Kim & Barbulescu, CRYPTO 2016]** [Extended Tower Number Field Sieve: A New More Effective Exposure of NFS](https://eprint.iacr.org/2015/1027)——提出 exTNFS，重写有限域离散对数攻击复杂度。
2. **[Barbulescu & Duquesne, 2019]** [Updating Key Size Estimations for Pairings](https://eprint.iacr.org/2017/334)——重新估算，BN254 从 128-bit 降到 **100-110 bit**。
3. **[Sakemi et al., IETF CFRG]** [Pairing-Friendly Curves](https://datatracker.ietf.org/doc/draft-irtf-cfrg-pairing-friendly-curves/)（draft-irtf-cfrg-pairing-friendly-curves）——RFC 草案明确指出："a Barreto-Naehrig curve with a 254-bit characteristic was adopted by a lot of cryptographic libraries as a parameter of 128-bit security, however, it ensures no more than the 100-bit security level due to the effect of the attack."
4. **[Wang, Zheng, Xing, arXiv:2309.04693]** [Security Analysis of Pairing-based Cryptography](https://arxiv.org/abs/2309.04693)——**直接点名 SM9**："BN256 curves recommended by the SM9 and the previous ISO/IEC standard exhibit only **99.92 bits** of security, significantly lower than the intended 128-bit level."
5. **[EIP-2537 Motivation](https://eips.ethereum.org/EIPS/eip-2537)** 明确写："allows to get 120+ bits of security ... compared to the existing BN254 precompile that only provides 80 bits of security."

**对 PKS-DB 的影响**：

| 场景 | BN256 (SM9) | BLS12-381 | 决策 |
|------|-------------|-----------|------|
| 国密合规（GM/T 0044） | ✅ 必须 | ❌ 不合规 | **保留 SM9** |
| ZK verification（未来） | ⚠️ ~100 bit | ✅ ~128 bit | **未来 ZK 模块用 BLS12-381，不用 BN254** |
| 对外宣称安全等级 | 必须诚实标 ~100 bit | 标 128 bit | **铁律 13 诚实原则** |

**必须落地的文档化动作**：

- 在 [`src/crypto/mod.rs`](../src/crypto/mod.rs) 的模块级注释（`//!`）中**明确标注**："SM9 基于 BN256 曲线，在 exTNFS 攻击下安全性约 100 bit，**不满足 128-bit security**。国密合规要求保留 SM9；任何 ZK 应用如需 128-bit security，应使用独立的 BLS12-381 模块（见 Plan 17 S17.4）。"
- 在 [`src/crypto/sm9/mod.rs:1-11`](../src/crypto/sm9/mod.rs#L1) 的模块注释中补充安全等级声明。
- 在 [LANDING_PLAN.md](../LANDING_PLAN.md) 与对外文档（Plan 11）中**禁止宣称 "SM9 128-bit security"**。

**未来 ZK 模块的铁律**：

> 任何 PKS-DB 的 ZK 相关模块（包括 S17.4 的 PoC）如果需要 128-bit security，**必须用 BLS12-381**，不能用 BN254/BN256。SM9 只用于国密合规场景，其安全等级在文档中诚实标注。这条规则不可推翻，除非未来国密标准发布新的高安全配对曲线。

---

## 5. 参考资料（2025-2026 真实来源）

> **所有 URL 已于 2026-06-21 实测可访问**。引用格式：[作者/机构, 年份] 标题 — URL。

### 5.1 fiat-crypto 与形式化验证（S17.1）

- [MIT PLV] fiat-crypto 仓库 — https://github.com/mit-plv/fiat-crypto
- [Erbsen, Philipoom, Gross, Chlipala, IEEE S&P 2019] Simple High-Level Code For Cryptographic Arithmetic — http://adam.chlipala.net/papers/FiatCryptoSP19/FiatCryptoSP19.pdf
- [Erbsen et al., ACM SIGOPS OSR 2020] 同上期刊版 — https://dl.acm.org/doi/pdf/10.1145/3421473.3421477
- [Kuepper, Erbsen, Gross et al., PLDI 2023] CryptOpt: Verified Compilation with Randomized Program Search — https://people.eecs.berkeley.edu/~adamc/papers/CryptoptPLDI23/CryptoptPLDI23.pdf
- [Trieu, IACR CiC 2025] Formally Verified Number-Theoretic Transform — https://alix.trieu.dev/publications/CiC25.pdf
- [Bhargavan, Kiefer, Strub] hacspec: towards verifiable crypto standards — https://alix.trieu.dev/publications/ （hacspec 项目主页）
- [PQShield, 2025-12-03] Formal Verification – Why It Matters — https://pqshield.com/formal-verification-why-it-matters/

### 5.2 GLV 自同态与 scalar_mul（S17.2）

- [Gallant, Lambert, Vanstone, CRYPTO 2001] Faster Multiplication on Elliptic Curves using Efficiently Computable Endomorphisms — LNCS 2139, Springer（经典论文，学术引用）
- [Tomescu, 2026] Benchmarking MSMs over secp256k1 — https://alinush.github.io/secp256k1-msm
- [Bitcoin Core/libsecp256k1] secp256k1_scalar_split_lambda 实现 — https://github.com/bitcoin-core/secp256k1
- [Bernstein, Yang, ePrint 2019/266] Fast constant-time gcd computation and modular inversion — https://eprint.iacr.org/2019/266
- [Formal Verification of the Safegcd Implementation, 2025] — https://www.researchgate.net/publication/393983495
- [crypto-bigint safegcd 实现] — https://docs.rs/crypto-bigint/0.7.0-pre.6/i686-unknown-linux-gnu/src/crypto_bigint/modular/safegcd/boxed.rs.html

### 5.3 多消息并行 SM3（S17.3）

- [Klaehn, iroh.computer, 2025-10-15] Hashing multiple blobs with BLAKE3 — https://www.iroh.computer/blog/hashing-multiple-blobs-with-BLAKE3
- [Klaehn, iroh.computer, 2025-04-08] The new BLAKE3 hazmat API — https://www.iroh.computer/blog/blake3-hazmat-api
- [BLAKE3 hazmat API 文档] — https://docs.rs/blake3/latest/blake3/hazmat/index.html
- [Aumasson, Neves, O'Connor, Wilcox, IETF 2024] The BLAKE3 Hashing Framework — https://www.ietf.org/archive/id/draft-aumasson-blake3-00.html
- [Dong, Wu, Lu, Sha, Zheng, Xiao, Wang, JCST 2025] HI-SM3: High-Performance Implementation of SM3 Hash Function on Heterogeneous GPUs — https://jcst.ict.ac.cn/en/article/pdf/preview/10.1007/s11390-025-4285-7 （DOI: 10.1007/s11390-025-4285-7）

### 5.4 SM9 ZK 接口与配对曲线（S17.4）

- [Vlasov, Olson, Stokes, Sanso, EIP-2537] Precompile for BLS12-381 curve operations — https://eips.ethereum.org/EIPS/eip-2537
- [7blocklabs, 2025] Faster Proof Verification on Ethereum: Using the EIP-2537 BLS12-381 Precompiles — https://7blocklabs.com/blog/faster-proof-verification-on-ethereum-using-the-eip-2537-bls12-381-precompiles
- [Querejeta-Azurmendi, MacKenzie, CIP-0381] Plutus support for Pairings over BLS12-381 — https://cips.cardano.org/cips/cip0381/
- [Pan, Dai, Yang et al., arXiv:2509.10051, 2025] Finesse: An Agile Design Framework for Pairing-based Cryptography via Software/Hardware Co-Design — https://arxiv.org/pdf/2509.10051

### 5.5 BN254 安全性（§4 警示）

- [Kim, Barbulescu, CRYPTO 2016, ePrint 2015/1027] Extended Tower Number Field Sieve — https://eprint.iacr.org/2015/1027
- [Barbulescu, Duquesne, 2019, ePrint 2017/334] Updating Key Size Estimations for Pairings — https://eprint.iacr.org/2017/334
- [Sakemi, Kobayashi, Saito, Wahby, IETF CFRG] Pairing-Friendly Curves — https://datatracker.ietf.org/doc/draft-irtf-cfrg-pairing-friendly-curves/
- [Wang, Zheng, Xing, arXiv:2309.04693, 2023] Security Analysis of Pairing-based Cryptography — https://arxiv.org/abs/2309.04693
- [skill-issue.dev, 2025] Why BN254, and when to switch off it — https://blog.skill-issue.dev/blog/why_bn254_and_when_to_switch/print/

### 5.6 limb 宽度 / crypto-bigint 工程案例（§3.3 警示）

- [RustCrypto/RSA#490] Slowdown after switch to crypto-bigint — https://github.com/RustCrypto/RSA/issues/490
- [CVE-2023-49092] RustCrypto/RSA vulnerable to a Marvin Attack — https://rustsec.org/advisories/RUSTSEC-2023-0071.html
- [RustCrypto/crypto-bigint] — https://github.com/RustCrypto/crypto-bigint

### 5.7 PKS-DB 内部引用

- [Plan 0 功能保全基线](plan0.md) — 铁律 23 四道防线
- [Plan 2 P0 安全](plan2.md) — S2.15 U256 Zeroize 实现
- [Plan 4 全局静态变量](plan4.md) — ENTITY_GRAPH 实例化（S17.4 启动前置）
- [Plan 6 插件化](plan6.md) — config.rs registry 字段（S17.4 启动前置）
- [Plan 8 100.md 修复](plan8.md) — SM9 / DBSP 现状基线
- [Plan 13 覆盖率工具链](plan13.md) — cargo-llvm-cov（S17.x benchmark 与测试覆盖率验证工具）
- [session-context](../.trae/rules/session-context.md) — 决策 10 平台相关测试隔离、决策 12 审核者追根因
- [project_rules](../.trae/rules/project_rules.md) — 铁律 11/13/14/18/23/24

---

## 6. 通用铁律与免责声明

### 6.1 铁律遵循

所有 S17.x 的代码（如果未来实施）必须符合 [`.trae/rules/project_rules.md`](../.trae/rules/project_rules.md) 的 23 条铁律。特别强调：

- **铁律 11 升级版**：S17.x 启动前，审核者必须验证论文真实性（本文档 §5 已完成 URL 验证，但论文内容可复现性需在启动时重验）
- **铁律 13 诚实原则**：S17.4 的 SM9 BN256 ~100-bit security 必须在所有对外文档诚实标注
- **铁律 14 智能适配器**：S17.1 fiat-crypto 必须保留 `Fp` 公共 API，S17.2 GLV 必须保留 `scalar_mul_ec` 公共 API
- **铁律 18 CI 自动化**：S17.3 的 SIMD 路径必须有跨平台 CI 矩阵（x86_64 + aarch64）
- **铁律 23 功能保全**：S17.1/S17.2 替换底层原语前，必须先建立 golden test 基线（Plan 0 防线 0）
- **铁律 24 全量编译验证**：所有 S17.x 验收以 `cargo test --all-targets` 为唯一合格标准

### 6.2 免责声明

> **本 Plan 是预研路线图，不是实施承诺。**
>
> 4 个 Section 中任何一个是否真正启动，取决于：
> 1. 主线 Plan 4/6/8 返修关闭（S17.4 的硬前置）
> 2. Plan 16 SM9 深化完成（S17.2/S17.4 的硬前置）
> 3. 论文/工具的可复现性在 PKS-DB 环境验证通过
> 4. 资源允许（不与主线抢窗口）
>
> 任何 Section 在 PoC 阶段如发现"预期收益无法达成"或"风险超出了可控范围"，**必须立即停止并在本文档记录失败原因**（铁律 13 诚实原则）。预研允许失败，但不允许伪造成功。
>
> 本文档不构成对 PKS-DB 用户的任何功能承诺。对外发布（Plan 11）时，Plan 17 的内容**不应**出现在 feature list 中，除非对应 Section 已通过生产级验收。

---

**文档版本**：v1.0（2026-06-21）
**作者**：密码学工程审核者
**下次复审**：Plan 4 关闭时 或 2026-Q4（取早者）
