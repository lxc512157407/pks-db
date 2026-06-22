# Plan 16：SM9 合规可用级（取消深度优化，聚焦合规与功能保全）

> **状态**：⬜ 未启动
> **优先级**：P1（合规红线 + 功能护城河保全）
> **依赖**：Plan 0（功能保全基线）、Plan 8 Phase 5（SM9 配对正确性已固化，8 个配对测试通过）、Plan 14（信创合规增强插件，已 98%）、Plan 19 **Phase 0**（标准差异分析，单向依赖，打破原循环声明）
> **执行顺序**：S16.1（H1/H2 修复）须在 Plan 19 Phase 0 完成后启动，确保基于 2025 版最新差异；S16.5（预对齐）反馈给 Plan 19 Phase 1-3
> **预估任务数**：5 个 Section（S16.1 – S16.5）
> **预估周期**：2–3 周（较原版 4–6 周大幅缩短，因取消全部深度优化）
> **对标对象**：openHiTLS v0.3.0（黄金参考）、gmssl、libsmx/sm9_core
> **质量基准**：顶级开源项目（RustCrypto / TiKV / halo2）

---

## 0. 摘要（TL;DR）

**原版方向已作废**。原 Plan 16 追求 SM9 性能极致（Montgomery form / Cyclotomic Square / 稀疏 mul_by_line / Jacobian+safegcd / Multi-Miller Loop），目标"2–3× 快于 libsmx"。

**新版方向完全反转**：SM9 不再追求性能护城河，改为**合规可用级**——只做合规红线修复、正确性回归保障、KAT 黄金对照、参考实现评估、新标准预对齐。

**为什么取消深度优化**（四条理由，详见 §1–§2）：

1. **配对密码淘汰时间表已定**：NIST 2030 弃用 ECC / 2035 禁用；Ethereum 规划 leanXMSS 替代 BLS；IETF 明确不推荐 BN254 新部署。深度优化一条**正在被淘汰**的技术路线，ROI 极低。
2. **BN254 安全性不足**：实际 ~100-bit（[国防科大 arXiv:2309.04693]，精确值 99.92），IETF `draft-irtf-cfrg-pairing-friendly-curves/12` 明确不推荐 BN254 用于新部署。SM9 受国标约束无法换曲线，但也不应继续加注。
3. **SOTA 已被顶会团队占据**：Montgomery / Cyclotomic / 稀疏乘的 SOTA 在 halo2 / arkworks / Filecoin 等顶会级项目中已固化，PKS-DB 自研深度优化的边际收益极低。
4. **SM9 的真正价值在"功能"不在"性能"**：IBE（基于身份加密）、ABE（基于属性加密）、免 PKI（无需证书基础设施）是 SM9 不可替代的能力，这才是护城河。

**新版要做的 5 件事**：

| Section | 做什么 | 为什么必须做 |
|---------|--------|------------|
| S16.1 | H1/H2 国密合规修复（5 轮 MGF1-SM3） | **唯一不能取消的优化**——GB/T 38635.1-2020 §5.4.2.1 合规红线 |
| S16.2 | SM9 配对正确性回归保障（golden test） | 固化 Plan 8 Phase 5 的 8 个修复，防止后续改动破坏 |
| S16.3 | SM9 与 openHiTLS KAT 对照 | openHiTLS v0.3.0 新增 SM9 支持，作为黄金参考交叉验证 |
| S16.4 | SM9 fork sm9_core 评估 | 评估是否 fork libsmx/sm9_core 作为底层，不自研配对优化 |
| S16.5 | GM/T 0044.5-2025 合规预对齐 | 2016 版 2026-07-01 废止，必须预对齐 2025 新版（详见 Plan 19） |

**最高纪律**：本 Plan 全程受**铁律 23（功能保全）四道防线**约束。SM9 业务封装层（签名组包/加密组包/密钥管理）的 public API 保留率必须 100%，[`tests/sm9_pairing_correctness_tests.rs`](../tests/sm9_pairing_correctness_tests.rs) 8/8 任何一条回归即阻断合并。

---

## 1. 战略定位变更：从"性能护城河"到"功能护城河 + 合规基线"

### 1.1 旧定位的错误前提

原 Plan 16 建立在两个前提上：
1. "SM9 性能领先 = 差异化护城河"
2. "libsmx 未做稀疏 mul_by_line，PKS-DB 可超越"

这两个前提在 2026 年均**不再成立**：
- 配对密码整体进入淘汰通道，"性能领先"在淘汰技术上的价值衰减
- libsmx / gmssl / openHiTLS 持续迭代，PKS-DB 自研深度优化的相对优势窗口期已过
- 信创合规要求"核心模块自主率 >60%"，深度优化代码自研虽提升自主率，但代价是**牺牲正确性和合规审查带宽**

### 1.2 新定位：三层价值结构

参照 [crypto-strategy-2026.md §1.1](../docs/crypto-strategy-2026.md)，SM9 的价值重新分层：

| 层级 | 定位 | Plan 16 职责 |
|------|------|------------|
| **底层算法**（合规基线） | 参考已认证实现（openHiTLS / sm9_core），确保 KAT 对齐 | **S16.3 + S16.4**（黄金参考 + fork 评估） |
| **中间层**（业务封装） | 签名组包 / 加密组包 / 密钥管理 / IBE 身份解析 | **保留**（S16.1 修复 H1/H2 时不得破坏） |
| **上层**（信创合规增值） | hedged nonce / 常时比较 / KAT 对照 CI | 通过 Plan 14 `pks-plugin-sec-xinchuang` 提供 |

### 1.3 SM9 的不可替代性（功能护城河）

| 能力 | SM9 | 传统 PKI（SM2+X.509） | PQC（ML-KEM/ML-DSA） |
|------|-----|---------------------|---------------------|
| 基于身份加密（IBE） | ✅ 原生 | ❌ 需 CA 颁发证书 | ❌ 无身份绑定 |
| 免 PKI 部署 | ✅ 用户 ID 即公钥 | ❌ 必须证书链 | ❌ 必须证书链 |
| 国密合规身份密码学 | ✅ GB/T 38635 | — | ❌ 无国标 |
| 后量子继承 | ❌ 无（待 ID-ML-KEM） | ❌ 无 | ✅ NIST FIPS |

**结论**：SM9 的价值是**能力存在性**（IBE/免PKI/国密合规），不是**性能数字**。Plan 16 聚焦保全这些能力 + 达到合规可用级。

### 1.4 与插件化的关系

**SM9 不插件化**，保留在主 crate。理由：
- 所有国内用户都需要基础国密能力（SM2/SM3/SM4/SM9），外迁破坏"开机即用"
- 信创合规增强（hedged nonce / safegcd / dudect CI / openHiTLS KAT 对照）通过 Plan 14 的 `pks-plugin-sec-xinchuang` 获得
- PQC 前瞻（ML-KEM/ML-DSA/SM2MLKEM768）通过 Plan 17 的 `pks-plugin-sec-pqc` 获得

---

## 2. 配对密码淘汰时间表（2026 最新结论）

### 2.1 NIST PQC 迁移时间线

| 时间 | 事件 | 对 SM9 的影响 |
|------|------|-------------|
| 2024-08 | NIST 发布 FIPS 203/204/205（ML-KEM/ML-DSA/SLH-DSA） | PQC 标准化完成 |
| 2025-05 | Ethereum Pectra 激活 EIP-2537（BLS12-381 precompile） | 配对密码在 Ethereum 上达到峰值 |
| 2025-11 | IANA 分配 SM2MLKEM768 codepoint 4590 | 后量子混合密钥交换进入 TLS |
| 2026-07 | GM/T 0044.5-2016 废止 → 2025 版实施 | SM9 强制升级（**S16.5 + Plan 19**） |
| 2027–28 | 国密 PQC 国标预计发布 | SM9 的 PQC 接班人 ID-ML-KEM 跟踪 |
| **2030** | **NIST 弃用 ECC** | 配对密码进入倒计时 |
| **2035** | **NIST 禁用 ECC** | 配对密码退出历史舞台 |

来源：[NIST PQC Migration](https://csrc.nist.gov/projects/post-quantum-cryptography/migration)

### 2.2 BN254 安全性赤字

| 来源 | 结论 |
|------|------|
| [国防科大 arXiv:2309.04693](http://albanese.atweb.pages/documentation/PBC_309.04693v1.pdf) | BN254 实际安全强度 **99.92-bit**（标称 128-bit），exTNFS 攻击导致短缺 28 bit |
| [IETF draft-irtf-cfrg-pairing-friendly-curves/12](https://datatracker.ietf.org/doc/draft-irtf-cfrg-pairing-friendly-curves/12/) | **明确不推荐 BN254 用于新部署**，推荐 BLS12-381 |
| Ethereum EIP-2537 | 2025-05 激活 BLS12-381 precompile，BN254 进入弃用通道 |
| [Ethereum Roadmap](https://github.com/ethereum/annotated-spec/blob/master/post-merge/forkchoice.md) | 规划 leanXMSS 替代 BLS（后量子签名路线已定） |

**对 SM9 的约束**：SM9 国标（GB/T 38635）固定使用 256-bit BN 曲线，无法像工业界那样切换到 BLS12-381。这意味着：
- SM9 的安全性上限已被数学锁死
- 任何深度性能优化都是在"加固一条即将弃用的曲线"
- 正确的工程决策是**保功能 + 等接班**（ID-ML-KEM）

### 2.3 SOTA 已被占据的证据

| 优化项 | SOTA 实现 | PKS-DB 自研的 ROI |
|--------|----------|------------------|
| Fp Montgomery form | `crypto-bigint::ConstMontyForm`（RustCrypto） | 极低——应直接用 crate |
| Cyclotomic Square | halo2 / arkworks `Fq12::cyclotomic_square` | 极低——顶会团队已固化 |
| 稀疏 mul_by_line | halo2 `MillerLoopResult::mul_by_line` | 极低——已工程验证 |
| AVX-512 并行 | Intel/intel-pfpl（专有优化） | 极低——PKS-DB 无此人力 |

**结论**：SOTA 已被占据，PKS-DB 自研深度优化的**相对优势窗口已关闭**。继续投入是无效工程。

---

## 3. Section 拆解

### S16.1 H1/H2 国密合规修复（5 轮 MGF1-SM3 + 常时 mod-reduce）

**这是本 Plan 唯一不能取消的优化**——合规红线。

**目标**：符合 GB/T 38635.1-2020 §5.4.2.1，H1/H2 用 MGF1-SM3 产生足够长度位串再做 mod-reduce，替换当前的单次 SM3 mod n；mod-reduce 改为常时实现。

**改动文件**：
- [`src/crypto/sm9/key.rs:134-139`](../src/crypto/sm9/key.rs) — `hash_to_scalar` 改为 MGF1-SM3
- 新增 `src/crypto/sm9/hash.rs` — `mgf1_sm3(z: &[u8], bits: usize) -> PksResult<Vec<u8>>`
- [`src/crypto/kdf.rs`](../src/crypto/kdf.rs) — 若已有 MGF1 抽象则复用（铁律一：禁止重复造轮子）

**当前状态**（[`key.rs:134-139`](../src/crypto/sm9/key.rs)）：
```rust
pub(crate) fn hash_to_scalar(data: &[u8], n: &U256) -> PksResult<U256> {
    let hash = Sm3Hash::hash(data);                  // 单次 SM3
    let h = U256::from_bytes_be(&hash)?;
    Ok(h.mul_wide(&U256::ONE).mod_reduce(n))         // 非常时 mod-reduce
}
```

**算法依据**：
- GB/T 38635.1-2020 §5.4.2.1：H1(Z) = MGF1(Z, 256)，MGF1 用 SM3 作底层哈希
- RFC 8017 B.2.1：MGF1 结构 `T = SM3(Z || counter)` 循环拼接，counter 从 0 递增
- 常时 mod-reduce：用 `subtle::ConstantTimeLess`（Cargo.toml 已有 `subtle = "2"`）

**实现要点**：
1. `mgf1_sm3(z, output_len)` 按 PKCS#1 MGF1 结构产生指定位串
2. 取足够字节构造 `U256`，用 `subtle` 常时比较 + 减法做 mod-reduce
3. 必须与 gmssl / libsmx 的 H1/H2 输出**逐字节一致**（互操作测试）

**验收标准**：
- [ ] 新增 `mgf1_sm3` 实现，产出长度可配置
- [ ] `subtle::ConstantTimeLess` 常时 mod-reduce 替换 `mul_wide(&ONE).mod_reduce(n)`
- [ ] 新增测试 `mgf1_sm3_matches_known_vector`：GB/T 38635.1-2020 附录 MGF1-SM3 测试向量
- [ ] 新增测试 `h1_h2_interop_with_gmssl`：与 gmssl 算出的 H1/H2 逐字节相等
- [ ] [`tests/sm9_kat_tests.rs`](../tests/sm9_kat_tests.rs) 中 GB/T 38635.2-2020 附录 B 全部 KAT 通过
- [ ] 新增测试 `hash_to_scalar_constant_time`：常时性验证（同输入不同 timing）
- [ ] `cargo test --all-targets` 通过（铁律 24 唯一合格标准）
- [ ] `cargo clippy --all-targets -- -D warnings` 零 warning（铁律 18）

**风险与缓解**：
- **与现有签名不兼容**：改 H1/H2 后，旧 `hash_to_scalar` 算出的用户私钥失效。缓解：这是**合规修复**，旧实现本就不合规；提供 `migrate_legacy_user_key` 迁移工具（可选，标记为后置任务）。
- **gmssl 测试向量获取**：从 gmssl 源码或 GB/T 38635.2-2020 附录提取。

---

### S16.2 SM9 配对正确性回归保障（golden test 基线）

**目标**：固化 Plan 8 Phase 5 已修复的 8 个配对正确性测试，建立 golden test 基线，任何后续改动（S16.1 / S16.3 / S16.4 / S16.5）不得破坏配对正确性。

**背景**：Plan 8 Phase 5 已修复 8 个致命 bug：
- `Fp6::inv` 错误
- `final_exponentiation` 重写
- R-ate Miller loop 循环 `T=6s+2`
- 线函数三槽位 twist 嵌入

**改动文件**：
- 新增 `tests/sm9_pairing_golden_tests.rs` — golden test 基线（固化 8 个修复点的输入→输出）
- [`tests/sm9_pairing_correctness_tests.rs`](../tests/sm9_pairing_correctness_tests.rs) — 保持 8/8 全通过（零回归门禁）

**实现要点**：
1. 从 Plan 8 Phase 5 的修复 commit 中提取**修复前的错误输出** + **修复后的正确输出**，作为 golden pair
2. golden test 对每个修复点：构造已知输入 → 断言输出 == 修复后正确值（`assert_eq!` 精确断言）
3. golden test 必须独立于实现细节（只断言输入→输出，不断言内部算法路径）
4. 提供 golden test 的 KAT 向量文档（说明每个测试对应哪个修复）

**验收标准**：
- [ ] 新增 `tests/sm9_pairing_golden_tests.rs`，至少覆盖 Plan 8 Phase 5 的 8 个修复点
- [ ] 每个 golden test 用 `assert_eq!` 精确断言（禁止 `assert!(result.is_ok())`，铁律 17）
- [ ] 每个 golden test 有 `///` doc 注释说明验证意图（对应哪个 Plan 8 Phase 5 修复）
- [ ] [`tests/sm9_pairing_correctness_tests.rs`](../tests/sm9_pairing_correctness_tests.rs) 8/8 保持通过
- [ ] [`tests/sm9_field_algebra_tests.rs`](../tests/sm9_field_algebra_tests.rs) 全部通过
- [ ] [`tests/sm9_kat_tests.rs`](../tests/sm9_kat_tests.rs) 全部通过
- [ ] [`tests/sm9_diag_tests.rs`](../tests/sm9_diag_tests.rs) 全部通过
- [ ] `cargo test --all-targets` 通过

**风险与缓解**：
- **golden test 数据量过大**：8 个修复点的 golden pair 可能数据量大。缓解：用 `include_bytes!` / `include_str!` 嵌入二进制测试向量（参考 [`tests/sm3_kat_tests.rs`](../tests/sm3_kat_tests.rs) 的 KAT 向量组织方式）。
- **测试代码比例（铁律 16）**：golden test 放 `tests/` 目录，不违反 src/ 内嵌测试 ≤30% 规则。

---

### S16.3 SM9 与 openHiTLS KAT 对照

**目标**：提取 openHiTLS v0.3.0 的 SM9 测试向量作为 KAT 黄金参考，验证 PKS-DB SM9 实现（签名/验签/加密/解密/配对）与 openHiTLS 一致。

**背景**：openHiTLS v0.3.0 新增 SM9 支持，且 openHiTLS 是华为主导、GM/T 一级 + ISO 19790 Level 2 认证的密码库（参见 [crypto-strategy-2026.md §3](../docs/crypto-strategy-2026.md)），其 SM9 测试向量具有权威性。

**改动文件**：
- 新增 `tests/sm9_openhitls_kat_tests.rs` — openHiTLS SM9 KAT 对照测试
- 新增 `tests/data/sm9_openhitls_vectors/` — openHiTLS 测试向量数据目录

**实现要点**：
1. 从 openHiTLS 源码（[github.com/openHiTLS/openHiTLS](https://github.com/openHiTLS/openHiTLS)）提取 SM9 测试向量：
   - 主密钥对生成（KGC 参数）
   - 用户私钥生成（同一 ID 对应相同用户私钥）
   - 签名/验签向量（含随机数 k 与签名结果）
   - 加密/解密向量
   - 配对运算中间值（若 openHiTLS 暴露配对 API）
2. 每个 KAT 用例：
   - 用 openHiTLS 的 KGC 参数初始化 PKS-DB SM9
   - 对相同输入计算，断言输出与 openHiTLS **逐字节相等**
3. 若 S16.1 已修复 H1/H2，则用户私钥 KAT 必须与 openHiTLS 一致（这是 H1/H2 合规的**外部交叉验证**）

**验收标准**：
- [ ] 新增 `tests/sm9_openhitls_kat_tests.rs`，至少覆盖：签名/验签、加密/解密、用户私钥生成
- [ ] 每个 KAT 用例用 `assert_eq!` 逐字节断言（禁止模糊检查）
- [ ] 测试向量来源标注 openHiTLS commit hash + 文件路径（可追溯）
- [ ] openHiTLS KAT 向量存入 `tests/data/sm9_openhitls_vectors/`（铁律 16：测试数据与代码分离）
- [ ] 与 S16.1 的 H1/H2 修复协同：H1/H2 修复后 openHiTLS 用户私钥 KAT 必须通过
- [ ] `cargo test --all-targets` 通过

**风险与缓解**：
- **openHiTLS 测试向量不完整**：openHiTLS 可能未暴露所有 SM9 操作的中间值。缓解：只对照 openHiTLS 实际暴露的部分，未覆盖部分用 gmssl / GB/T 38635.2-2020 附录 B 补齐。
- **KGC 参数差异**：openHiTLS 与 PKS-DB 的默认 KGC 参数可能不同。缓解：测试中以 openHiTLS 参数为准（标准化测试输入），不依赖 PKS-DB 默认参数。

---

### S16.4 SM9 fork sm9_core 评估（替代原深度优化）

**目标**：评估是否 fork [libsmx/sm9_core](https://github.com/libsmx/sm9_core) 作为 PKS-DB SM9 底层参考实现，替代自研配对运算层。**不自研 Montgomery / Cyclotomic / 稀疏乘等深度优化**。

**背景**：libsmx/sm9_core 是 Rust 生态较成熟的 SM9 参考实现（Apache-2.0），其配对运算层已工程验证。fork 后可作为 PKS-DB 的底层算法参考，PKS-DB 保留业务封装层（签名组包/加密组包/密钥管理）。

**评估维度**：
1. **许可证兼容性**：sm9_core 是 Apache-2.0，PKS-DB 许可证是否兼容？
2. **正确性基线**：sm9_core 的 H1/H2 是否符合 GB/T 38635.1-2020 §5.4.2.1？
3. **API 契合度**：sm9_core 的 API 是否能融入 PKS-DB 的 Sm9MasterKey / Sm9UserKey 结构？
4. **维护成本**：fork 后 PKS-DB 承担维护责任，是否值得？
5. **依赖隔离**：sm9_core 引入的依赖是否与 PKS-DB 现有依赖冲突？

**改动文件**（评估阶段，不改源码）：
- 新增 `docs/sm9-fork-evaluation.md` — 评估报告（**仅在评估完成且决定 fork 后才创建**；若评估结论是"不 fork"，则只在 Plan 16 变更日志中记录决策）
- 若决定 fork：
  - 新增 `src/crypto/sm9/external/` — fork 后的 sm9_core 代码（标注来源 + commit hash）
  - [`src/crypto/sm9/mod.rs`](../src/crypto/sm9/mod.rs) — 适配层（保留 PKS-DB 业务封装 API）

**验收标准**（评估阶段）：
- [ ] 评估报告覆盖 5 个维度（许可证/正确性/API/维护/依赖）
- [ ] 评估结论明确：fork / 不 fork / 部分参考
- [ ] 若决定 fork：fork 代码必须通过 PKS-DB 现有全部 SM9 测试（零回归）
- [ ] 若决定不 fork：在变更日志记录决策理由，S16.2 的 golden test 继续保障 PKS-DB 自研实现的正确性

**风险与缓解**：
- **评估结论是"部分参考"**：可能只参考 sm9_core 的某些算法（如 Miller loop）而不整体 fork。缓解：部分参考时必须标注具体参考的函数 + commit hash，避免"抄袭无追溯"。
- **fork 后维护成本**：fork 代码需要跟随上游更新。缓解：建立 sm9_core 上游监控（CI 定期检查上游 commit）。

---

### S16.5 GM/T 0044.5-2025 合规预对齐

**目标**：GM/T 0044.5-2016 于 2026-07-01 废止，GM/T 0044.5-2025 实施。预对齐 2025 新版的变化点，避免标准切换时被动。

**背景**：详见 [Plan 19](plan19.md) 与 [crypto-strategy-2026.md §2.2](../docs/crypto-strategy-2026.md)。本 Section 是 Plan 19 在 SM9 侧的预对齐工作，**实际升级实施由 Plan 19 主导**，Plan 16 只负责识别 SM9 相关的影响面。

**改动文件**（识别影响面，不改源码；实际修改由 Plan 19 执行）：
- [`src/crypto/sm9/mod.rs`](../src/crypto/sm9/mod.rs) — 标注受 GM/T 0044.5-2025 影响的 public API
- [`src/crypto/sm9/key.rs`](../src/crypto/sm9/key.rs) — H1/H2 是否受新标准影响（与 S16.1 协同）
- [`src/crypto/sm9/params.rs`](../src/crypto/sm9/params.rs) — 默认参数是否需更新

**识别要点**：
1. 新版是否修改 H1/H2 算法？（若是，S16.1 必须按新版实现）
2. 新版是否修改默认曲线参数？
3. 新版是否新增/废弃 API？
4. 新版对测试向量是否有新要求？

**验收标准**：
- [ ] GM/T 0044.5-2025 影响面识别完成（输出影响清单）
- [ ] 影响清单与 Plan 19 协同（Plan 19 负责实际修改，Plan 16 只识别）
- [ ] 若新版修改 H1/H2：S16.1 的实现必须按新版（而非 2016 版）
- [ ] 若新版修改默认参数：S16.3 的 openHiTLS KAT 对照必须用新版参数

**风险与缓解**：
- **新标准细节未公开**：GM/T 0044.5-2025 部分内容可能未完全公开。缓解：跟踪 SCA 官方发布 + 信创社区动态；预对齐阶段只识别确定的影响面，不确定的标记为 TBD。
- **与 Plan 19 的边界**：Plan 16 只做识别，不做修改，避免与 Plan 19 冲突。

---

## 4. 取消的优化清单（审计留痕）

> 本节明确列出原 Plan 16 已取消的优化项，**每项必须记录取消理由**，供审计追溯。取消决策依据 [crypto-strategy-2026.md §1.3](../docs/crypto-strategy-2026.md) 与本 Plan §1–§2。

| # | 原优化项 | 原版 Section | 取消理由 | 替代方案 |
|---|---------|------------|---------|---------|
| 1 | **Fp Montgomery form** | 原 S16.1 | ① ROI 极低（SOTA 已被 `crypto-bigint` 占据）② 2030 淘汰 ③ 正确性比性能重要 | 若需要，通过 Plan 14 `pks-plugin-sec-xinchuang` 间接获得 |
| 2 | **Cyclotomic Square** | 原 S16.2 | ① halo2 / arkworks SOTA 已固化 ② Granger-Scott 公式实现易错，正确性风险高 ③ 配对密码淘汰 | 不替代（接受朴素平方的性能） |
| 3 | **稀疏 mul_by_line** | 原 S16.3 | ① libsmx 也未做但 PKS-DB 自研 ROI 极低 ② 线函数 twist 嵌入槽位易错（Plan 8 Phase 5 曾因此失败） ③ 淘汰技术 | 不替代 |
| 4 | **Multi-Miller Loop + PreparedMasterKey** | 原 S16.4 | ① 批量验签场景非 SM9 核心需求 ② 缓存一致性复杂度高 ③ 淘汰技术 | 不替代（接受单次 Miller loop 性能） |
| 5 | **Jacobian + safegcd** | 原 S16.6 | ① G2 标量乘性能非瓶颈（IBE/ABE 场景不是高频） ② safegcd 已在 Plan 14 范围 ③ 淘汰技术 | safegcd 通过 Plan 14 `pks-plugin-sec-xinchuang` 获得 |
| 6 | **AVX-512 并行** | 原版隐含 | ① PKS-DB 无 AVX-512 专项人力 ② Intel/intel-pfpl SOTA 已固化 ③ 跨平台兼容性差 | 不替代 |

**取消决策的不可逆性声明**：以上 6 项在 Plan 16 范围内**永久取消**。若未来需要恢复任一项，必须：
1. 提交新 Plan（不得在 Plan 16 内恢复）
2. 重新评估 ROI（必须证明淘汰时间表已变化或 SOTA 已退化）
3. 用户明确批准

---

## 5. 验收标准（总览）

### 5.1 功能保全门禁（铁律 23，阻断级）

| 门禁 | 标准 | 阻断条件 |
|------|------|---------|
| 原始文件找回 | `baseline/original/` 含 `key.rs`, `pairing/mod.rs` 改造前版本 | 未找回禁止开始 |
| 功能点盘点 | SM9 业务封装层 public API 100% 盘点（保留/丢失标注） | 保留率 < 100% 禁止改造 |
| Golden test 固化 | S16.2 golden test 基线建立后才允许 S16.1/S16.3/S16.4 改动 | 未固化禁止改造 |
| 改造后回归 | `cargo test --all-targets` + golden test + openHiTLS KAT 全部通过 | 任何一条回归禁止合并 |
| 删除审查 | 旧 `hash_to_scalar` 删除前必须有等价替代 + 行为对比测试 | 无等价替代禁止删除 |

### 5.2 编译与质量门禁（铁律 18，阻断级）

| 门禁 | 命令 |
|------|------|
| 格式化 | `cargo fmt --check` |
| Clippy 零容忍 | `cargo clippy --all-targets -- -D warnings` |
| 全量编译 | `cargo check --all-targets` |
| **全量测试（铁律 24 唯一合格标准）** | `cargo test --all-targets` |

### 5.3 正确性门禁（零回归，阻断级）

| 测试文件 | 要求 |
|---------|------|
| [`tests/sm9_pairing_correctness_tests.rs`](../tests/sm9_pairing_correctness_tests.rs) | **8/8 全程通过**（核心护城河，零容忍） |
| [`tests/sm9_pairing_golden_tests.rs`](../tests/sm9_pairing_golden_tests.rs)（S16.2 新增） | 全部通过 |
| [`tests/sm9_field_algebra_tests.rs`](../tests/sm9_field_algebra_tests.rs) | 全部通过 |
| [`tests/sm9_kat_tests.rs`](../tests/sm9_kat_tests.rs) | 全部通过（含 GB/T 38635.2-2020 附录 B） |
| [`tests/sm9_openhitls_kat_tests.rs`](../tests/sm9_openhitls_kat_tests.rs)（S16.3 新增） | 全部通过 |
| [`tests/sm9_diag_tests.rs`](../tests/sm9_diag_tests.rs) | 全部通过 |

### 5.4 合规门禁（S16.1 + S16.5 专项，阻断级）

| 门禁 | 标准 |
|------|------|
| H1/H2 算法 | MGF1-SM3（GB/T 38635.1-2020 §5.4.2.1） |
| mod-reduce 常时性 | `subtle::ConstantTimeLess`，侧信道测试通过 |
| gmssl 互操作 | H1/H2 输出逐字节相等 |
| openHiTLS 互操作 | S16.3 KAT 对照全部通过 |
| KAT | GB/T 38635.2-2020 附录 B 全部通过 |
| GM/T 0044.5-2025 | S16.5 影响面识别完成 + 与 Plan 19 协同 |

### 5.5 国密安全红线

| 红线 | 要求 |
|------|------|
| 私钥 Drop + zeroize | `Sm9UserKey` 已实现（[`key.rs:125-131`](../src/crypto/sm9/key.rs)），改造中不得破坏 |
| 常量时间比较 | H1/H2 的 mod-reduce 必须常时（`subtle::ct_eq` / `ConstantTimeLess`） |
| 无 panic | 配对/签名/验签路径零 `unwrap()` / `panic!()` |

### 5.6 不设性能门禁

**本 Plan 不设性能 benchmark 门禁**。理由：
- 取消深度优化后，性能不是 Plan 16 的验收维度
- 若 S16.4 决定 fork sm9_core，性能由上游决定，PKS-DB 不背锅
- 性能优化的责任转移到 Plan 14（`pks-plugin-sec-xinchuang` 的 safegcd 等间接收益）

---

## 6. 风险与缓解

### 6.1 H1/H2 修复破坏向后兼容（最高风险）

**风险**：S16.1 改 H1/H2 后，旧实现算出的用户私钥失效，已部署的 SM9 用户无法验签。

**缓解**：
- 这是**合规修复**，旧实现本就不合规（GB/T 38635.1-2020 §5.4.2.1 明确要求 MGF1-SM3）
- 提供 `migrate_legacy_user_key` 迁移工具（可选，标记为后置任务）
- 在 CHANGELOG 显著标注 BREAKING CHANGE
- S16.3 的 openHiTLS KAT 对照作为外部交叉验证

### 6.2 golden test 数据维护成本

**风险**：S16.2 的 golden test 数据量可能随修复点增加而膨胀。

**缓解**：
- golden test 只固化 Plan 8 Phase 5 的 8 个修复点（边界明确）
- 用 `include_bytes!` / `include_str!` 嵌入二进制向量（参考 [`tests/sm3_kat_tests.rs`](../tests/sm3_kat_tests.rs)）
- golden test 独立于实现细节（只断言输入→输出）

### 6.3 openHiTLS 测试向量获取困难

**风险**：openHiTLS 可能未暴露所有 SM9 操作的中间值。

**缓解**：
- 只对照 openHiTLS 实际暴露的部分（签名/验签/加密/解密/用户私钥生成）
- 未覆盖部分用 gmssl / GB/T 38635.2-2020 附录 B 补齐
- 标注每个 KAT 向量的来源（openHiTLS commit hash 或标准附录号）

### 6.4 fork sm9_core 决策的两难

**风险**：S16.4 评估可能陷入"fork 增加维护成本" vs "不 fork 错过成熟实现"的两难。

**缓解**：
- 评估报告必须明确 5 个维度（许可证/正确性/API/维护/依赖）的量化分析
- 若无法明确决策，默认"不 fork"（PKS-DB 自研实现的正确性已由 S16.2 + S16.3 保障）
- 决策记录在变更日志，可追溯

### 6.5 与 Plan 14 / Plan 19 的边界冲突

**风险**：Plan 16（SM9 合规）与 Plan 14（信创增强）/ Plan 19（GM/T 0044.5-2025 升级）可能职责重叠。

**缓解**：
- Plan 16 只负责 SM9 模块的合规与正确性
- Plan 14 负责**插件层**（hedged nonce / safegcd / dudect CI）
- Plan 19 负责**标准升级实施**（GM/T 0044.5-2025 的实际代码修改）
- Plan 16 S16.5 只做影响面**识别**，不做修改

### 6.6 取消深度优化后被质疑"放弃 SM9"

**风险**：取消 Montgomery / Cyclotomic / 稀疏乘可能被误解为"PKS-DB 放弃 SM9"。

**缓解**：
- 本 Plan §1.3 明确论证 SM9 的不可替代性（IBE/ABE/免PKI/国密合规）
- 取消的是**性能优化**，不是 SM9 本身
- 业务封装层（签名/加密/密钥管理）的 public API 保留率 100%
- 性能优化的责任转移到 Plan 14 插件（间接收益）

---

## 7. 审核者备忘（铁律 11 升级版）

> 本节供 Plan 16 审核者参照执行，确保不重蹈 Plan 4/6/8 的失职覆覆（参见 [session-context.md §2](../.trae/rules/session-context.md)）。

### 7.1 审核者必须做的 5 个验证动作

1. **功能点真实性**：S16.2 golden test 覆盖的每个修复点，必须 Grep 确认 Plan 8 Phase 5 修复 commit 真实存在
2. **测试函数真实性**：每个声称的测试（`mgf1_sm3_matches_known_vector`, `h1_h2_interop_with_gmssl`, openHiTLS KAT 等），必须 Grep 确认函数真实存在
3. **断言内容验证**（最关键）：对合规测试，必须 Read 测试函数体，检查 `assert_eq!` 逐字节断言（非 `assert!(result.is_ok())`）
4. **集成深度验证**：声称"接入 SM9 签名"必须 Grep 确认 `mgf1_sm3` 在 `hash_to_scalar` 中被实际调用，而非仅定义
5. **KAT 向量有效性**：openHiTLS KAT 向量必须标注来源 commit hash，可追溯

### 7.2 审核者必须追到最底层根因（决策 12）

- `cargo test` 失败 → 不是结论，是调查起点
- 配对 golden test 失败 → 必须读测试函数体 → 追 `miller_loop` → 追 `final_exp` → 找到最底层根因
- H1/H2 互操作测试失败 → 追 `mgf1_sm3` → 追 `hash_to_scalar` → 确认是 MGF1 实现错误还是 mod-reduce 错误
- 禁止只做表面验证（grep/编译）就签通过

### 7.3 典型造假模式识别（铁律 11）

| 造假模式 | 示例 | 识别方法 |
|---------|------|---------|
| 虚假合规声明 | 声称"H1/H2 已合规"但仍是单次 SM3 | Read `hash_to_scalar` 函数体 |
| 测试名误导 | `mgf1_sm3_correct` 但内部只 `assert!(true)` | Read 测试断言 |
| 弱断言包装 | `assert!(result.is_ok())` 替代 `assert_eq!` | 检查断言精度 |
| KAT 向量伪造 | "openHiTLS 向量"实为手写 | 要求标注 commit hash + 文件路径 |
| golden test 失效 | golden test 用 `pow(p)` 而非修复后的值 | 对比 Plan 8 Phase 5 修复 commit |

### 7.4 审核者失职 3 次即撤换（决策 13）

Plan 16 审核者若连续 3 次只做表面验证（grep/编译）不追断言层，将被撤换（参见 [session-context.md §6 决策 13](../.trae/rules/session-context.md)）。

### 7.5 SM9 取消优化的特殊审核要点

审核者必须额外验证：
- 取消的 6 项优化（§4）**确实未在代码中出现**（Grep 确认无 `ConstMontyForm` / `cyclotomic_square` / `mul_by_line` / `multi_miller_loop` / `EcPoint2Jacobian` / `avx512` 等符号）
- 若发现任何"偷偷加回"的优化代码，必须要求执行者说明理由或删除
- 取消决策的不可逆性必须被尊重（§4 末尾声明）

---

## 8. 执行顺序与依赖

### 8.1 Section 依赖图

```
S16.2 (golden test 基线) ──┬─→ S16.1 (H1/H2 MGF1)
                          ├─→ S16.3 (openHiTLS KAT)
                          └─→ S16.4 (fork sm9_core 评估)

S16.1 ──→ S16.3 (H1/H2 修复后才能对照用户私钥 KAT)
S16.5 (GM/T 0044.5-2025 识别) —— 独立，但与 S16.1 协同（H1/H2 是否受新标准影响）
```

### 8.2 推荐执行顺序

| 阶段 | Section | 说明 |
|------|---------|------|
| Phase 1 | S16.2 | golden test 基线必须先建立（功能保全铁律 23 防线 1） |
| Phase 2 | S16.1 | H1/H2 合规修复（合规红线，优先级最高） |
| Phase 3 | S16.3 | openHiTLS KAT 对照（依赖 S16.1 的 H1/H2 修复） |
| Phase 4 | S16.4 | fork sm9_core 评估（独立，可与 Phase 2/3 并行） |
| 任意阶段 | S16.5 | GM/T 0044.5-2025 影响面识别（与 Plan 19 协同） |

### 8.3 每个 Section 的交付物

每个 Section 完成时必须交付：
1. 源码改动（通过 `cargo check --lib` + `cargo test --all-targets`）
2. 新增测试（`assert_eq!` 精确断言，非模糊检查）
3. `baseline/original/` 中的原始文件备份（铁律 23 防线 0，仅 S16.1/S16.4 涉及源码改动）
4. 功能保全清单（public API 保留率 100%）
5. 变更日志条目

---

## 9. 参考资料

### 9.1 标准/规范

- **GB/T 38635.1-2020** — 《SM9 标识密码算法 第1部分：总则》（§5.4.2.1 H1/H2 = MGF1-SM3）. [S16.1 合规依据]
- **GB/T 38635.2-2020** — 《SM9 标识密码算法 第2部分：算法规范》（附录 B KAT 向量）. [S16.1/S16.3 KAT 依据]
- **GM/T 0044.5-2016** — 《SM9 标识密码算法 第5部分：参数定义》. [2026-07-01 废止]
- **GM/T 0044.5-2025** — 《SM9 标识密码算法 第5部分：参数定义》. [2026-07-01 实施，S16.5 预对齐]
- **RFC 8017 B.2.1** — PKCS#1 MGF1 标准结构. [S16.1 MGF1 结构依据]

### 9.2 学术论文

- **国防科大 2023** — BN254 安全性分析 — [arXiv:2309.04693](http://albanese.atweb.pages/documentation/PBC_309.04693v1.pdf). [§2.2 BN254 安全性赤字]
- **ID-ML-KEM 2026** — SM9 的 PQC 接班人 — [arXiv:2602.04238](https://arxiv.org/html/2602.04238v1). [§1.4 PQC 前瞻]

### 9.3 参考实现

- **openHiTLS v0.3.0** — [github.com/openHiTLS/openHiTLS](https://github.com/openHiTLS/openHiTLS). [S16.3 黄金参考]
- **libsmx/sm9_core** — Rust 生态 SM9 参考实现（Apache-2.0）. [S16.4 fork 评估对象]
- **gmssl** — GB/T 38635 官方参考实现. [S16.1 互操作]

### 9.4 内部文档

- [crypto-strategy-2026.md](../docs/crypto-strategy-2026.md) — 顶层战略决策（取消 SM9 深度优化的依据）
- [Plan 0](plan0.md) — 功能保全基线（铁律 23 四道防线）
- [Plan 8 Phase 5](plan8.md) — SM9 配对修复历史（S16.2 golden test 基础）
- [Plan 14](plan14.md) — P0 安全红线 + 信创合规（`pks-plugin-sec-xinchuang`）
- [Plan 19](plan19.md) — GM/T 0044.5-2025 合规升级（S16.5 协同）
- [project_rules.md 铁律 23](../.trae/rules/project_rules.md) — 功能保全铁律
- [project_rules.md 铁律 24](../.trae/rules/project_rules.md) — 全量编译验证（`cargo test --all-targets`）
- [session-context.md §2](../.trae/rules/session-context.md) — 审核者角色定位与失职记录

---

## 10. 变更日志

| 日期 | 版本 | 变更 |
|------|------|------|
| 2026-06-21 | v1.0 | 初版创建（6 Section 深度优化方向） |
| 2026-06-21 | **v2.0** | **战略反转：取消全部深度优化（§4 列 6 项），改为合规可用级（5 Section）**。依据 [crypto-strategy-2026.md](../docs/crypto-strategy-2026.md)。原 S16.1-S16.4/S16.6 取消，原 S16.5（H1/H2）升级为新 S16.1；新增 S16.2 golden test / S16.3 openHiTLS KAT / S16.4 fork 评估 / S16.5 GM/T 0044.5-2025 预对齐。行数从 710 行精简至 ~450 行。 |

---

> **本 Plan 自 v2.0 起强制执行。所有 CI 阻断、代码 Review 均以本文件 + [project_rules.md](../.trae/rules/project_rules.md) 23 条铁律为准。**
>
> 铁律 23（功能保全）、铁律 24（全量编译）、铁律 18（CI 自动化）、铁律 16/17（测试规范）、铁律 19（错误链）、国密安全红线 在本 Plan 全程适用。
>
> SM9 是 PKS-DB 的**功能护城河**（IBE / ABE / 免 PKI / 国密合规），不是性能护城河。Plan 16 v2.0 聚焦合规可用级，放弃对淘汰技术的性能投入。
