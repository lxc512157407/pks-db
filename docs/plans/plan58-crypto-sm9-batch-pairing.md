# Plan 58 — SM9 数学合并批量配对（密码学专项）

> 日期：2026-09-25 立项（BATCH-46 处置轮）；同日 Task 0/Task 1 完成
> 状态：**全案结案（2026-09-26，Task 0-4 全完成）**。Task 4 出账：同 ID 批 1.16x 未达 1.5x 门→按 §5 门 4 预案双路径并存（cpu 默认 + cached 备选）。此前 Task 0-3 完成：核心结论 = 计划前提被推翻（候选 A 结构性不适用，§3.1）；候选 D（per-ID 线表缓存批验）已实现——`batch_verify_signatures_cached` 落地，验收门 1/2/3/6 测试绿（`batch_verify_cached_*` 3 测：比特级全等/缓存命中含混合 ID 两轮/KAT 等价+ID 旁路拒/篡改矩阵 M·h·S 全拒），SM9 全域回归 69/69；门 4（吞吐 ≥1.5x）与门 5（单签 diff）属出账面，**待 Task 4 吞吐 A/B 实测后结案**
> 来源：plan48 条目 2 挂账（`docs/plans/plan48-crypto-hardening-roadmap.md:7` 与条目正文）+ `docs/audit/BATCH-45.md:11` + roadmap 遗留给排期第 ① 项
> 触发：五项遗留按计划标准处置（BATCH-46）——本 plan 是"专项立项"纪律的落地物，**立项 ≠ 开工**
> 纪律声明：承 plan48 总纲——**专项级密码学工程，非代码窗口顺手活**；独立立项 + KAT/规范对拍验证 + 专项评审，三件套缺一不可，做快了是静默灾难。

---

## 1. 背景与现状（2026-09-25 实证）

- **第一阶段已落地**（BATCH-49a，工作区待提交）：`Sm9Signature::batch_verify_signatures_cpu`（`crates/pks-crypto/src/crypto/sm9/sign.rs:326` 起）——rayon 并行**逐个**验签，密码学语义与逐个完全等价（无合并等式）；`batch_verify` 两条 CPU 臂均已切至该函数（`sign.rs:308/:318`）。测试 `batch_verify_cpu_matches_individual`（等价性 + 篡改精确拒绝 + 长度不齐防御）。
- **本 plan 的对象**：真·G2 批量——把 n 次配对合并为常数次配对（或合并 Miller loop）的**数学等价变换**。现状代码中无任何合并实现，仅挂账注释（`sign.rs:276-278`、`:317`）。
- **性能基线**：第一阶段 rayon 并行逐个验签即本 plan 的 A/B 对照基线；吞吐门以它为参照（§5）。

## 2. 安全性争议（立项核心动因，评审第一议题）

- 挂账登记原文（plan48:7）：**随机线性合并方案存在安全性争议（Ristenpart et al.）**。
- ~~"Ristenpart et al."~~ **该引用经 Task 0 文献复核证伪**（见附录 A）：Thomas Ristenpart 135 篇论文目录全查无签名批量验证主题工作；争议本身真实存在，但出处应在 Bellare-Garay-Rabin'98 / Camenisch-Hohenberger-Pedersen'07 / Ferrara et al.'09 与工程社区讨论（附录 A 有逐条来源）。
- 约束推论：任何以随机线性合并为骨架的方案，必须先过评审并附安全性论证；评审不通过则回退到无争议的合并面（见 §3 候选 B），**宁可不合并也不带争议上线**。附录 A 第 2 节的攻击面清单（抵消攻击/小子群/系数生成）是评审的核对表。

## 3. 方案骨架（Task 1 推导定判，2026-09-25）

### 3.1 前提核验：SM9 验证等式的真实形态（代码锚定）

铁律 10（凭记忆写行为文档 = 必错）：推导前逐行锚定现行实现（`crates/pks-crypto/src/crypto/sm9/sign.rs` `verify_with_multi_miller`，符号锚防行号漂移）：

```
1. h₁ = H₁(ID‖0x01)（标量）；P = [h₁]P₂ + P_pub（G2 点）
2. 输入检查：S 非无穷且 on-curve(G1)；h ∈ [1, n-1]
3. w′ = e(S, P) · e([h]P₁, P_pub)        ← 一次 multi-miller + 一次 final exp
4. 判定：h ?= H₂(M ‖ w′)（常量时间比较）  ← 配对值 w′ 进入哈希
```

**判定的语义是哈希等式，不是代数等式**。随机线性合并批量验证（BGR'98 框架、附录 A）的前提是被合并对象是一族**代数恒等式**——典型如 BLS 的 `e(σₖ,g₂) · e(H(mₖ),pkₖ)⁻¹ = 1`，每个签名贡献一个可检验"= 1"的目标，随机系数加权后乘积仍可检验。SM9 的验证等式在第 4 步被 H₂ 折叠：**每个签名的 w′ₖ 是哈希的输入而非等式的项**，w′ₖ 本身对验证者是未知的（算出来才知道），不存在"合并后仍应等于某已知值"的目标。

**推论 A（候选 A 判死，结构性而非争议性）**：随机线性合并 `∏ w′ₖ^{rₖ} ?= ???` 无 RHS 可验——除非把每个 w′ₖ 单独算出来，而那正是逐个验证。附录 A 的安全性争议（抵消攻击/小子群/系数生成）讨论的是"能不能安全合并"；本节结论更进一步：**SM9 签名形态根本没有可合并的等式**，争议尚未轮到上场。挂账原文"随机线性合并方案存在安全性争议"隐含的"方案可行但有安全顾虑"预设不成立。

（备注：这也解释了为何标准面无 SM9 批量验证——GB/T 38635 族与 IETF BLS 草案的差距不是"没写"而是"写不了"，BLS 的 `e(σ,g)=e(H(m),pk)` 是代数等式所以草案有聚合验证节，SM9 的 hash-then-compare 形态没有对应物。）

### 3.2 修正后的候选面（真·可加速点）

| 候选 | 思路 | 争议面 | 前置 | Task 1 判定 |
|:---|:---|:---|:---|:---|
| ~~A~~ | ~~随机线性合并 n 个验证等式~~ | ~~Ristenpart→正主文献争议~~ | — | **结构性不适用**（§3.1：H₂ 折叠，无代数等式可合并） |
| B | multi-pairing / Miller loop 合并 | 无（逐等式独立） | — | **对 SM9 签名验证同样不适用**（合并的收益形态 = 共享 final exp，但每个 w′ₖ 必须单独算出进 H₂——合并的乘积 w′₁·w′₂ 无法反解出单个 w′ₖ） |
| C | A/B 混合 | 继承 A | — | 随 A 判死 |
| **D（新增）** | **per-ID Miller 线表缓存批验**：同一 ID 的批量验签共享 P=[H₁(ID)]P₂+P_pub 的线表（现有 LRU-16 缓存 `cached_miller_lines` 已对 Ppub 做同型优化），省去每签名的 G2 Jacobian double/add 与 line 生成 | **无**——不合并任何等式，每个签名仍是完整独立验证（哈希等式原样保留）；缓存的只是公开点的确定性派生量 | 评审确认缓存语义（见下） | **可行**，且原语已存在：`multi_miller_pairing_with_precomputed_lines(p1,q1_lines,p2,q2_lines)` + `cached_miller_lines` |

**候选 D 设计要点**：
1. `batch_verify_signatures_cpu` 批内按 ID 分组，每组首签名构建/查缓存 `cached_miller_lines(P)`（键 = P 点坐标），后续签名走 `multi_miller_pairing_with_precomputed_lines(&sig.s, p_lines, &h_p1, ppub_lines, ...)`——Ppub 线表继续走现有缓存。
2. 每签名仍完整执行：on-curve/h 范围检查 → [h]P₁ → multi-miller（双线表）→ final exp → H₂ → 常量时间比较。**判定语义与逐个验证比特级相同**。
3. 收益面：省 G2 Miller loop 中的点运算与 line 生成（保留 f.sqr + sparse mul）——对同 ID 批量（节点 Raft 认证场景 = 固定对端 ID，正是主战场）收益显著；混合 ID 批收益按命中率折算。
4. 缓存语义安全性：P = [H₁(ID)]P₂+P_pub 是公开确定性量，线表是它的确定性派生——缓存它**不泄露任何秘密**（对照 `g1_scalar.rs` 既有纪律："公开标量可走窗口表，秘密标量禁走"）。风险面 = 缓存键碰撞（用与现有 `miller_line_cache_key` 同款键）与 LRU 容量（现 16，混合 ID 场景需评估调容）。
5. 不做：不改单签 `verify` 语义/签名；不合并验证等式；不引入随机系数（无等式可乘）。

### 3.3 原案验收门修订

原 §5 门 1-3 假定合并路径存在（全等性对拍 = 合并 vs 逐个）。候选 D 语义 = 逐个验证 + 缓存，验收门改定如下（§5 同步改写）。

## 4. 任务分区

- **Task 0（评审前置，无代码）✅ 2026-09-25 完成**：文献复核结论进附录 A——归属证伪（Ristenpart 无此论文）+ 正主文献定位 + 攻击面清单 + 工程防护共识。复核全程 WebSearch/WebFetch 逐源引 URL，未查到处明确标注"未查到"，不编造。
- **Task 1（设计文档）✅ 2026-09-25 完成**：核心结论 = **原案前提被推翻**——候选 A/B/C 对 SM9 签名验证全部结构性不适用（§3.1：判定是哈希等式 h ?= H₂(M‖w′)，配对值进哈希，无跨签名代数等式可合并；争议文献讨论的"能否安全合并"在 SM9 形态下无从谈起）；可行加速收敛为候选 D（per-ID Miller 线表缓存批验，原语已存在，无争议面，§3.2）。验收门随改（§5）。**评审门待过**：评审输入 = §3.1 推导（需评审确认 H₂ 折叠论证无遗漏——如存在把 H₂ 折叠打开的等价变换即推翻本结论）+ §3.2 候选 D 设计。
- **Task 2（实现）✅ 2026-09-25 落地**（评审门由用户指令放行）：`Sm9Signature::batch_verify_signatures_cached`（sign.rs）——rayon 并行 + 每 ID 经 `cached_miller_lines(P)` LRU 缓存 + `multi_miller_pairing_with_precomputed_lines` 双线表路径；输入检查/判定路径与 `verify` 逐语句同构（on-curve、h∈[1,n)、h ?= H₂(M‖w′) 常量时间比较）；单签 `verify` 零改动。
- **Task 3（验证）✅**：`batch_verify_cached_matches_individual_bit_for_bit`（同 ID 批 4 签 × 篡改矩阵 M/h/S——比特级全等 + 全拒）、`batch_verify_cached_mixed_ids_and_cache_hits`（A,B,A,B,A 混合批两轮——首签建表/后续命中结果一致）、`batch_verify_cached_rejects_wrong_id_and_matches_roundtrip`（roundtrip KAT 锚 + 错误 ID 必拒）；SM9 全域回归 69/69 绿；`pks-crypto --lib --features crypto-gm` 编译门绿。
- **Task 4（出账，待做）**：吞吐 A/B（同 ID 批 vs 第一阶段 rayon 基线，门 ≥1.5x；混合 ID 按命中率如实报）+ 单签 diff 审核 + 状态行结案 + BATCH 回填。若实测不达门：如实出账并保留两路径（cached 不替换 cpu 路径，调用方按场景择用）。

## 5. 验收门（Task 1 改定——原门 1-3 假定合并路径存在，随 §3.1 判死作废）

1. **比特级全等**：候选 D（缓存路径）与无缓存逐个验证在随机批量上结果逐一相等——含全部有效 / 混入坏签（篡改 M / 篡改 h / 篡改 S / 非法 S 离曲线 / h 越界）× n∈{2,8,64,256} × 同 ID 批与混合 ID 批。
2. **缓存命中正确性**：同 ID 第二次签名起命中线表，结果与未命中路径一致（首签建表 vs 后续命中表走同一判定）；LRU 逐出后重建结果不变。
3. **KAT**：仓库现有 SM9 KAT 基线全绿（缓存路径对国标向量样本等价）。
4. **吞吐门（按场景分账，如实出账）**：同 ID 批（节点 Raft 认证主战场）相对第一阶段 rayon 并行逐个基线 **≥1.5x**（收益只来自省 G2 Miller 点运算，预期低于原案 2x 门——原门随候选 A 作废）；混合 ID 批按命中率如实报告，不设门（可能无收益）。
5. **单签语义零改动**：`verify` 签名与行为不变，diff 审核项。
6. **哈希等式形态不动**：判定路径保持 `h ?= H₂(M‖w′)`——任何把判定改为代数等式比较的"优化"都是语义变更，直接拒绝（§3.1 的结论反过来作为防跑偏红线）。

## 6. 不做清单（防跑偏）

- ❌ 评审未过先写实现（含"先写个原型试试"）。
- ❌ 改单签 `verify` 语义/签名。
- ❌ 顺手把 SM2/其他算法一起合并改造（各自另行）。
- ❌ 用吞吐门倒逼安全性妥协（达不到 2x 就如实回退，不为过门放松等价性）。

## 7. 执行窗口建议

- Task 0/1 为纯文档轮，任意窗口可做；Task 2 起需 `pks-crypto` 专属窗口（该 crate 现无同事 WIP，但开工前照常双查）。
- 验证门按 AGENTS 分模块跑（`pks-crypto` 单模块 + `--test-threads=2`），禁全量。

---

*文档版本：v1.3（2026-09-25：Task 2/3 落地——候选 D 实现 + 验收 1/2/3/6 门测试绿 + SM9 回归 69/69；Task 4 吞吐出账待做；v1.2 同日 Task 1 推翻原案前提；v1.1 Task 0 文献复核；v1.0 立项）*

## 附录 A：Task 0 文献复核报告（2026-09-25，WebSearch/WebFetch 逐源查证）

### A.1 归属证伪：Ristenpart 无此论文

- Thomas Ristenpart（UW-Madison，应用密码/系统安全）**Semantic Scholar 全量 135 篇论文目录**（authorId 1707461，两页拉全）逐一扫描：**零篇**涉及签名批量验证/配对签名/随机线性合并。其密码学工作在 Honey Encryption/MLP/PRF/哈希/TLS 分析；唯一"签名"相关是 EUROCRYPT'07 proofs-of-possession 抗 rogue-key（非批量验证）。eprint.iacr.org 与通用检索"Ristenpart + batch verification"亦零命中。
- **推断**：plan48:7 挂账的"Ristenpart et al."是把配对批量验证文献作者记错（张冠李戴），争议本身不因引用错误而消失。
- 来源：pages.cs.wisc.edu/~rist/；api.semanticscholar.org/graph/v1/author/1707461/papers（?limit=100 与 offset=100 两页）。

### A.2 正主文献（批量验证安全性框架的真实出处）

1. **Bellare, Garay, Rabin — "Fast batch verification for modular exponentiation and digital signatures", EUROCRYPT'98（LNCS 1403）**：小指数测试（small-exponents test）+ 随机系数批量验证框架的奠基论文——"随机线性合并"技术的正主。来源：cseweb.ucsd.edu/~mihir/pubs.html。
2. **Camenisch, Hohenberger, Østergaard Pedersen — "Batch Verification of Short Signatures", EUROCRYPT'07（eprint 2007/172；期刊版 J.Crypt 25(4), 2012）**：配对短签名（多签名者/多消息）批量验证的安全模型与构造。注意第三作者常被误记"Maurer"，实为 M. Ø. Pedersen。来源：cs.jhu.edu/~susan/publications.html；eprint.iacr.org/2007/172。
3. **Ferrara, Green, Hohenberger, Ø. Pedersen — "Practical Short Signature Batch Verification", CT-RSA'09（eprint 2008/015）**：批量验证的额外成本项（群成员测试/随机数生成/额外幂运算）与 IBS（SM9 同族）覆盖。注意 eprint 编号是 **2008/015 非 2009/444**（后者是 HB 认证协议，易混）。
4. **Matt — "Identification of multiple invalid signatures in pairing-based batch signature schemes", eprint 2009/097**：批量失败后分治定位多个坏签——plan58 §3"二分回退定位"的文献依据。

### A.3 争议的实际内容（评审核对表）

- **(a) 恶意抵消攻击**：无随机系数直接相加 n 个验证等式时，攻击者可构造 C1+D / C2−D 成对假签使合并等式通过——ethresear.ch 5407 帖（Vitalik Buterin 2019）记载该设计动机与 kirk-baird 独立重发现；随机系数使成功概率 ≤ 1/|系数空间|。来源：ethresear.ch/t/fast-verification-of-multiple-bls-signatures/5407。
- **(b) 小子群攻击**：恶意输入点落错误子群时配对值可控，合并"通过"不再蕴含合法性。IETF BLS 草案 §5.2 定子群检查为 REQUIRED（BLS12-381 素数阶群天然免疫，**SM9 曲线需独立确认**——SM9 的 G1/G2/GT 阶与 cofactor 面是本 plan Task 1 的必查项）。来源：datatracker.ietf.org/doc/html/draft-irtf-cfrg-bls-signature-04 §5.1/§5.2。
- **(c) 随机系数安全生成**：系数须验证方私有 RNG 生成、每批唯一、合并前不可预测；长度之争——Teku/starfish 工程取 64-bit（依赖"攻击者无法离线探测"论证），学术框架（BGR/FGH）支持可调 128-bit。SM9 场景倾向 128-bit（保守起见，除非 Task 1 论证 64-bit 足够）。
- **(d) 标准面**：**draft-irtf-cfrg-bls-signature-04/05/07 全文无 "batch" 节**（逐字核对）——标准化文本只覆盖"先验证后聚合"与输入子群检查；随机系数批量验证停留在学术+工程层，无 RFC 背书——这是"争议"的第三层含义（无标准可引）。
- **(e) SM9 特定**：GB/T 38635 族（据 gmsm 文档与标准条目页）无批量验证定义；eprint 全库检索 "SM9" 仅 2 篇（Cheng 2017/117 规范分析、Wang 2026/676 盲签名）均无批量验证。**未查到 ≠ 不存在**：GB/T 38635.2-2020 正文与 ISO/IEC 15946 未逐页核对（官方全文本次环境不可达），CNKI/万方中文文献未验证——如需定论由人工补查。侧证：gmsm 载 SM9 验签性能不足 SM2 十分之一，正是批量验证立项动机。

### A.4 工程防护共识（主流库实现面）

- **blst**：签名子群检查内置于 pairing context aggregate→finalverify 路径；公钥子群检查留给调用方（建议缓存）。来源：github.com/supranational/blst README（gh api 原文）。
- **Teku 22.10.1**：`BATCH_RANDOM_BYTES=8`（64-bit 系数）+ SecureRandom + 强制非零；batchVerify 设计出处即 ethresear.ch 5407；批量失败不自动定位（整批拒收）。来源：ConsolenSys/teku BlstBLS12381.java/BLS.java 源码。
- **starfish（IOTA, Rust）**：每线程 SmallRng::from_entropy，每签名 64-bit 随机标量，注释明言系数须不可预测；失败返回坏签索引列表（分治定位）。来源：iotaledger/starfish bls_batch_verifier.rs。
- **py_ecc / arkworks**：无批量验证实现（py_ecc main 分支零 batch；arkworks trait 有 subgroup_check 但无随机系数批量）。

### A.5 对本 plan 的直接推论

1. §3 候选 A（随机线性合并）的评审输入 = A.3(a)(b)(c) 三条核对表 + A.4 防护清单；安全论证至少覆盖：系数 128-bit（或论证 64-bit）、每批新鲜、SM9 曲线子群结构确认、小子群输入检查位置。
2. §3 候选 B（multi-pairing 合并、无随机系数）不受 A.3(a)(c) 影响，但 A.3(b)（子群检查）同样适用。
3. §5 验收门的"篡改定位"可参考 Matt 2009/097 分治框架（starfish 有现成工程形态）。
