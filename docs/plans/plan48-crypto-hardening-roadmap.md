# Plan 48 — 国密硬化路线图（2026-09-05 登记，GLM 免费窗口 codeview 产出）

> 来源：09-05 夜 deep codeview 三轮扫描（TODO 普查 + 隐形桩 + 注释引用核验）
> 扫出的两条真实缺口。**性质：专项级密码学工程，非代码窗口顺手活**——
> 每条都需要独立立项 + KAT/规范对拍验证 + 专项评审，做快了是静默灾难。
> 终验回填（2026-09-24）：**条目 1 已被后续实现取代，可结案**——CRYPTO-001 落地，sm2 encrypt/sign 生产路径走 `scalar_mul_ct` 常量时间 Montgomery ladder + 固定基 comb 表（`ec_jacobian.rs` 已备 ladder/ct_select 基建）；条目 2（SM9 G2 批量配对）仍待做（`sm9/sign.rs` 批量验签现状为逐个）。
> **BATCH-49a（2026-09-25，条目 2 第一阶段）**：`Sm9Signature::batch_verify_signatures_cpu` 落地——rayon 并行逐个验签（对齐 SM2 同名先例），密码学语义与逐个完全等价（无合并等式），非 gpu 编译面亦可调；`batch_verify` 两条 CPU 臂均切并行。**数学合并批量配对（真·G2 批量）仍挂账**：随机线性合并方案存在安全性争议（Ristenpart et al.），按本 plan 纪律需专项立项 + KAT 对拍 + 评审，不做顺手实现。测试 `batch_verify_cpu_matches_individual`（等价性+篡改精确拒绝+长度不齐防御）。
> **BATCH-46 立项回填（2026-09-25）**：数学合并批量配对已按本纪律专项立项 → [`plan58`](plan58-crypto-sm9-batch-pairing.md)（Task 0 文献复核 → 评审门 → KAT/全等性对拍 → 吞吐 ≥2x 门；**评审门未过禁写实现**）。挂账转入 plan58 跟踪，本条目待 plan58 结案后一并闭环。
> **引用勘误（2026-09-25，plan58 Task 0 证伪）**：本条目与条目 2 正文中的"随机线性合并方案存在安全性争议（Ristenpart et al.）"——**"Ristenpart et al." 为误引**（其 135 篇论文目录全查无批量验证主题）；争议本身真实，正主文献 = Bellare-Garay-Rabin EUROCRYPT'98 + Camenisch-Hohenberger-Pedersen EUROCRYPT'07 + Ferrara et al. CT-RSA'09，逐条来源与攻击面清单见 plan58 附录 A。

## 条目 1：SM2/SM4/SM9 秘密标量常量时间乘法

- **位置**：`crates/pks-crypto/src/crypto/ec_jacobian.rs:253`
  （`scalar_mul` 注释：公开标量适用；秘密标量（签名 k）待接入常量时间版本）
- **风险**：签名 nonce k 经非常量时间 Jacobian 点乘——时序侧信道可恢复 k → 私钥全毁。
  专利池在案方向（GM 密码学常量时间/批验证交底书候选）。
- **正确姿势**：
  1. Montgomery ladder / 固定窗口 w/ 完整公式（completeness：过零点、无穷远点）
  2. **KAT 对拍**：国标 GM/T 0003 测试向量 + 与既有 scalar_mul 输出全等性 fuzz（proptest 数亿轮）
  3. 性能回归面 A/B（SM2 签名 TPS 不得跌出基线 10%）
- **不做**：不用 bit-slicing 重写全栈（收益不确定、维护成本高）；先只做秘密标量路径。
- **验证门**：KAT 全过 + proptest 等价性 + 分支分析（无二进制秘密相关分支）+ 盲化可选。

## 条目 2：SM9 G2 批量配对验签

- **位置**：`crates/pks-crypto/src/crypto/sm9/sign.rs:275/315`（H49：批量 ≥ 阈值现回退逐个验签）
- **收益**：批量签名验证吞吐（Raft/审计链批量验签场景）
- **正确姿势（plan58 Task 1 改定，2026-09-25）**：原姿势 1"配对合并恒等式"经推导**结构性不适用**——SM9 判定是哈希等式 h ?= H₂(M‖w′)，配对值进哈希，无跨签名代数等式可合并（plan58 §3.1，含对原记等式形态的勘误）。可行加速 = per-ID Miller 线表缓存批验（plan58 候选 D，无争议面），失败定位不再是问题（每签名独立完整验证）。
- **不做**：不改单签路径语义；不引入随机系数合并（无等式可乘）；任何把哈希判定改代数判定的"优化"都是语义变更直接拒。
- **验证门（plan58 §5 改定）**：比特级全等 + 缓存命中正确性 + KAT + 吞吐分场景（同 ID 批 ≥1.5x）+ 单签零改动 + 哈希等式形态红线。

## 执行窗口建议

夜间免费窗口（9-03~9-20 每日 23:00–09:00）+ 专项工作日交叉：
每个条目预估 1.5–2 人日（实现 0.5d + 验证 1d + 评审 0.5d）。
先条目 1（安全面优先），条目 2 视批量验签的实际热点数据再定。

## 不做清单（防跑偏）

- 不为"看起来先进"换库（ring/boringssl 无国密）
- 不引入外部密码学审计（SOW 成本，先内部 KAT 榨干）
- 不动签名格式（线格式兼容硬约束）
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`acdc0312b`（Batch 4 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-crypto/src/crypto/crypto_sm4_gcm_tests.rs:1`
  - `crates/pks-crypto/src/crypto/sm4/cipher.rs:1`
  - `crates/pks-crypto/src/crypto/sm4/coverage_tests.rs:1`
- **登记册 note**：条目1/2结案(经plan58);其余独立立项跟踪
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

