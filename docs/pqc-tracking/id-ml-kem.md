# ID-ML-KEM 学术评估报告（SM9 的 PQC 接班储备）

> Plan 17 §S17.6 跟踪产出。**纪律：2028 年前禁止实现任何生产代码**（国密 PQC
> 国标 NGCC 预计 2027-2028 发布前，自研"国密 PQC"即违规——plan17 §3.6/§6.1）。
> 复审节奏：每半年一次（下次 2027-03）。
> [实测] 标记 = 本会话实际抓取论文原文核验（arxiv.org HTML 版，2026-09-06）。

## 1. 论文核心贡献（≤500 字）[实测]

主论文：**"Post-Quantum Identity-Based TLS for 5G Service-Based Architecture and
Cloud-Native Infrastructure"**（arXiv:2602.04238v1，Rathi & Rajput，德里大学
Ramanujan 学院 + Chopra，coRAN Labs）。

四大贡献：①面向私有分布式系统的免证书认证架构——以门限私钥生成器（T-PKG）
取代 CA 的 IBE-based PKI；②**IBE-TLS 协议**（含双向认证变体）：保留 TLS 1.3
记录层与密钥调度，删除 Certificate/CertificateRequest/CertificateVerify 三条
消息，认证改由身份 KEM 隐式完成，临时密钥交换仍用未修改的 ML-KEM；③落地 5G
服务化架构（含 QORE 后量子 5G 核），满足 3GPP TS 33.501 认证/机密性/完整性
要求；④落地 Kubernetes 控制面，替换其私有 PKI 并保持信任域语义。

构造上，身份基能力在 **GPV 格 trapdoor 框架**下实现：复用标准 ML-KEM/ML-DSA
（FIPS 203/204）参数，用 ModFalcon 的 Module-NTRU（MNTRU）trapdoor 做密钥
提取；四算法 Setup/Extract/Encrypt/Decrypt——Encrypt 直接向身份封装，Decrypt
与 ML-KEM 解密一致。握手集成：ClientHello 经新扩展 `ibe_identity_auth` 携带
发往服务器身份的密文，handshake_secret = HKDF-Extract(derived, eph ∥ ss_s ∥ ss_c)。

## 2. 与 SM9（配对 IBE）对比表

| 维度 | SM9（GM/T 0044，配对 IBE） | ID-ML-KEM（本论文） | 判定 |
|---|---|---|---|
| 数学难题 | 双线性对（BN 曲线配对） | 决策性 Ring-LWE + Module-NTRU trapdoor | 论文抗量子，SM9 属 ECC 族（2030/2035 淘汰表内） |
| 安全等级 | IND-ID-CCA 级（标准模型可达） | **IND-sID-CPA**（选择身份、CPA 级）+ 随机预言机模型 | **论文弱于 Boneh-Franklin 经典目标**——短板 |
| 密钥托管 | 有（PKG 主密钥派生） | 同样有，靠 T-PKG 门限缓解（门限运算有性能开销） | 语义同源，无差别优势 |
| 计算成本 | 配对昂贵但成熟优化 | 自述比经典 DH 类 IBE 高数倍；复用 NTT 栈接近 ML-DSA 部署特征 | 量级可接受，但无配对同等优化生态 |
| 认证带宽 | —（非 TLS 场景） | IBE-TLS ~5 KB vs 证书 PQ-TLS 11-21 KB | **论文核心卖点：PQ 证书链巨大时 IBE 免证书收益显现** |
| 国标地位 | GM/T 0044.5-2025 在役 | 无国标；NGCC 候选未知 | 2028 国标发布前不可实施（合规红线） |

## 3. 可行性评估（对 PKS-DB）

- **语义契合**：SM9 的"身份即公钥"与论文 IBE-TLS 的隐式认证同构，若国密 PQC
  国标最终采纳格基 IBE/KEM 路线，本论文架构是直接参照系；但**国标方向未知，
  禁止抢跑**（plan17 §1.5）。
- **工程切入点**（若 2028 国标允许）：sm9_auth_middleware（用户会话认证面）与
  node_auth（Raft 节点认证面）是 IBE 语义的现役落点；TLS 集成本身不在 plan17
  范围（§3.5），IBE-TLS 若跟进属新立项。
- **风险**：IND-sID-CPA 弱安全等级 + 随机预言机依赖，距生产级 KEM（IND-CCA2）
  有学术距离；论文场景（5G SBA/K8s 控制面）与本仓 TLS/数据库面不完全重合。
- **结论**：**维持跟踪档，不启动任何实现**；2028 国标窗口重评。届时优先核对
  NGCC 候选与本构造的亲缘度，再决定是否立项 PoC。

## 4. 引用（≥3 篇）

1. Rathi, V. K., Rajput, N. K., & Chopra, L. — *Post-Quantum Identity-Based TLS
   for 5G Service-Based Architecture and Cloud-Native Infrastructure*,
   arXiv:2602.04238v1, 2026. https://arxiv.org/html/2602.04238v1 [实测 2026-09-06]
2. Gentry, C., Peikert, C., & Vaikuntanathan, V. — *How to Use a Short Basis:
   Trapdoors for Hard Lattices and New Cryptographic Constructions*（GPV 框架，
   论文 trapdoor 构造的基础），STOC 2008.
3. Ducas, L., Lyubashevsky, V., & Prest, T. — *Efficient Identity-Based
   Encryption over NTRU Lattices*, ASIACRYPT 2014（plan17 §7.3 原列，Module-NTRU
   IBE 先声）.
4. NIST — *FIPS 203: Module-Lattice-Based Key-Encapsulation Mechanism Standard*,
   2024-08-13（论文复用的 KEM 基座）.
5. Boneh, D., & Franklin, M. — *Identity-Based Encryption from the Weil Pairing*,
   CRYPTO 2003（配对 IBE 安全级别对照基准，IND-ID-CCA）.

## 5. 复审记录

| 日期 | 变更 | 备注 |
|---|---|---|
| 2026-09-06 | 首建并完成首轮评估（论文原文实测抓取）；验收四项（核心贡献/对比表/可行性/引用 5 篇）全满足 | 与 plan17 原引用的差异：论文主轴是 IBE-TLS 协议而非孤立 KEM 构造——对"SM9 接班"的参照价值反而更高（认证面语义同构） |
