# PKS-DB 并行开发计划总览

> **⚠️ 历史档案注记（2026-09-06 全量验证后回填）**：本目录是 2026 年 6 月启动期的
> 并行开发计划总览，所引 `LANDING_PLAN.md`、`.trae/rules/`、`docs/crypto-strategy-2026.md`
> 均已随工程演进移除/迁移。**plan0-plan22 主线已全部收口**（验收通过/判定关闭/被
> 后续 plan 超越，逐文件状态以各 plan 头部"状态"行为准——2026-09-06 已全量对账）。
> **当前活跃计划在 [`docs/plans/`](../docs/plans/)（plan23-plan48 及专项矩阵）**，
> 工程纪律以根 [`AGENTS.md`](../AGENTS.md) 为唯一事实源（原 23 条铁律已演进为
> AGENTS.md + docs/AUDIT-SOP.md 体系）。下文原文保留为启动期档案，依赖图/排期/
> 引用链接均已过期，勿按其施工。

> 本目录将 `LANDING_PLAN.md`（已移除）拆分为 10 个可独立执行的 Plan，支持多窗口并行开发。

---

## 新窗口开发者快速开始（必读）

> **如果你是在新对话窗口开始工作，请严格按以下顺序阅读，否则会丢失关键上下文。**

### 第 1 步：读项目宪法（自动加载）

[`.trae/rules/project_rules.md`](../.trae/rules/project_rules.md) — 23 条铁律（always_applied，通常自动加载）
[`.trae/rules/session-context.md`](../.trae/rules/session-context.md) — 会话存档（审核者角色定位 + 历史决策）

### 第 2 步：读本文件（Plan 全貌）

了解所有 Plan 的依赖关系、当前状态、启动顺序。

### 第 3 步：根据你的任务读对应文档

| 你的任务 | 必读文档（按顺序） |
|---------|------------------|
| **密码学相关**（Plan 14-19） | ① [crypto-strategy-2026.md](../docs/crypto-strategy-2026.md)（顶层战略）→ ② 对应 plan 文件 |
| **架构/存储相关**（Plan 4-8） | ① [Plan 0](plan0.md)（功能保全基线）→ ② 对应 plan 文件 |
| **插件化**（Plan 18） | ① [plan18.md](plan18.md) → ② [crypto-strategy-2026.md](../docs/crypto-strategy-2026.md) §4（密码学插件设计） |
| **测试/CI**（Plan 9） | ① [plan9.md](plan9.md) → ② [project_rules.md](../.trae/rules/project_rules.md) 铁律 16-18 |

### 第 4 步：启动前的硬性检查

- [ ] `git status` 确认当前分支干净
- [ ] 读目标 plan 的"状态"行（⬜ 未启动 / 🔄 进行中 / ✅ 已完成）
- [ ] 读目标 plan 的"依赖"行（前置 Plan 是否已完成）
- [ ] 如果涉及 `src/` 改造，先读 [Plan 0](plan0.md) 的功能保全四防线

### 密码学主线特别说明

密码学 Plan 14-19 是 2026-06-21 重写的，**必须先读** [crypto-strategy-2026.md](../docs/crypto-strategy-2026.md)：
- §1 执行摘要（1+1>3 价值主张）
- §3 openHiTLS vs Tongsuo 选型（Tongsuo 主底座 + openHiTLS 黄金参考）
- §3.4 与 Tongsuo 的差异化定位（信创答辩专用）
- §3.5 二进制大小澄清（openHiTLS 不是运行时依赖）
- §4 插件化架构设计（参照 Plan 18）

**面向用户的选型指南**（非开发者也适用）：[crypto-selection-guide.md](../docs/crypto-selection-guide.md)
- §1 为什么需要 SM2-SM9 四个算法（反向论证：不用会怎样）
- §2 决策树（什么场景用哪个算法）
- §4 Tongsuo vs 自研选型表（什么时候开启哪个）
- §6 信创答辩速查卡（6 个典型问题的标准答案）

---

## 依赖关系图

```
Plan 1 ──┬──→ Plan 4 ──→ Plan 5 ──→ Plan 6 ──→ Plan 8 ──→ Plan 9 ──→ Plan 10
         │                │                          ↑
Plan 2 ──┤                │                          │
         │                └──────────────────────────┤
Plan 3 ──┘                                           │
                                                     │
Plan 7 ──────────────────────────────────────────────┘

Plan 0（司法级 Tier 0，阻断一切）

─── 密码学战略主线（2026-06-21 重写，参照 crypto-strategy-2026.md）───

                    ┌──→ Plan 14（P0 安全红线 + 信创合规）── 插件：sec-xinchuang
                    │         │
Plan 0 ─────────────┤         └──→ Plan 15（Tongsuo + openHiTLS 分层）── 插件：sec-tongsuo
                    │                   │
                    │                   └──→ Plan 19（GM/T 0044.5-2025 合规升级）
                    │
                    ├──→ Plan 16（SM9 合规可用级，取消深度优化）
                    │
                    └──→ Plan 17（PQC 转型主线）── 插件：sec-pqc

Plan 11（对外发布）← Plan 0 + Plan 1 + Plan 4 + Plan 7 + Plan 14 + Plan 15
Plan 12（Edition 2024）← Plan 0 + Plan 1-10

─── 插件化架构演进（Plan 18）───

Plan 6（验收通过）─┐
                   ├─→ Plan 18 Phase 1（命名规范）──→ Phase 2-8（模块外迁）
Plan 14-17（完成）─┘                              └─→ Phase 9（新插件，可并行）

密码学插件遵循 Plan 18 命名规范：
  pks-plugin-sec-xinchuang（Plan 14）  name() = "security:pks.xinchuang"
  pks-plugin-sec-tongsuo  （Plan 15）  name() = "security:pks.tongsuo"
  pks-plugin-sec-pqc      （Plan 17）  name() = "security:pks.pqc"

Plan 18 Phase 2（GPU 外迁）前置条件：① Plan 6 验收 ② Plan 14-17 密码学主线完成
```

> **战略决策文档**：[crypto-strategy-2026.md](../docs/crypto-strategy-2026.md)（整合 2026 调研 + 1+1>3 分析 + 插件化设计 + PQC 路线图）

### Plan 14-19 战略定位（2026-06-21 重写）

| Plan | 名称 | 定位 | 插件化 | 优先级 |
|------|------|------|--------|--------|
| [plan14.md](plan14.md) | P0 安全红线（信创合规 + openHiTLS KAT） | SM4 bitsliced / SM2 RCB / hedged nonce / safegcd / dudect CI / ZeroizeOnDrop | `pks-plugin-sec-xinchuang` | **P0 阻断** |
| [plan15.md](plan15.md) | Tongsuo + openHiTLS 分层策略 | 替代 gmcrypto-core，PEM/PKCS#8/XTS/CCM/streaming + openHiTLS KAT 对照 | `pks-plugin-sec-tongsuo` | P1 |
| [plan16.md](plan16.md) | SM9 合规可用级 | **取消深度优化**（Montgomery/Cyclotomic/AVX-512），聚焦 H1/H2 合规 + openHiTLS 对照 | 核心（不插件化） | P1 |
| [plan17.md](plan17.md) | PQC 转型主线 | ML-KEM/ML-DSA/SM2MLKEM768/ID-ML-KEM 跟踪（替代原 fiat-crypto/GLV/SM9-ZK） | `pks-plugin-sec-pqc` | P2-P3 |
| [plan19.md](plan19.md) | GM/T 0044.5-2025 合规升级 | 3 个月窗口（2026-07-01 废止旧标准），紧急合规升级 | 核心（不插件化） | **P0 紧急** |

---

## Plan 列表

| Plan | 名称 | 目标 | 预计周期 | 依赖 |
|------|------|------|----------|------|
| [plan1.md](plan1.md) | 配置系统与错误处理 | `PksConfig` + 分层配置 + 分层错误 | 1 周 | 无 |
| [plan2.md](plan2.md) | P0 安全问题修复 | 国密时序/清零/AAD | 1 周 | 无 |
| [plan3.md](plan3.md) | P0 数据正确性修复 | buffer_compact/WAL 空更新/ZoneMap | 4-5 天 | 无 |
| [plan4.md](plan4.md) | 全局静态变量治理 | 27 个全局变量实例化 | 2 周 | Plan 1 |
| [plan5.md](plan5.md) | 架构正交化改造 | Pipeline + TableHandle + 控制面/数据面 | 2-3 周 | Plan 1, 3, 4 |
| [plan6.md](plan6.md) | 插件化架构落地 | trait + registry + 核心模块插件化 | 1.5-2 周 | Plan 1, 5 |
| [plan7.md](plan7.md) | 代码质量治理 | 文件拆分/clippy 零 warning | 1 周 | 无 |
| [plan8.md](plan8.md) | 100.md 专项修复 | GPU/列存/持久化/内存/SM9/DBSP | 3-4 周 | Plan 2, 3, 5, 6 |
| [plan9.md](plan9.md) | 测试与验证体系 | 独立测试/CI/全量回归 | 贯穿全程 | Plan 1, 4 |
| [plan10.md](plan10.md) | 文档与基础工具 | 诚实标记/CLI/备份/metrics | 1 周 | Plan 5, 6 |
| [plan14.md](plan14.md) | P0 安全红线（信创合规 + openHiTLS KAT） | SM4 bitsliced/SM2 RCB/hedged nonce/safegcd/dudect CI/ZeroizeOnDrop + `pks-plugin-sec-xinchuang` | 2 周 | Plan 0 |
| [plan15.md](plan15.md) | Tongsuo + openHiTLS 分层策略 | 替代 gmcrypto-core，Tongsuo 适配层 + openHiTLS KAT 对照 + `pks-plugin-sec-tongsuo` | 1-2 周 | Plan 14 |
| [plan16.md](plan16.md) | SM9 合规可用级 | **取消深度优化**，H1/H2 合规 + openHiTLS KAT 对照 + golden test 固化 | 2-3 周 | Plan 0, Plan 8 Phase 5 |
| [plan17.md](plan17.md) | PQC 转型主线 | ML-KEM/ML-DSA/SM2MLKEM768/ID-ML-KEM + `pks-plugin-sec-pqc`（默认关闭） | 长期跟踪 | Plan 14 |
| [plan18.md](plan18.md) | 插件化架构演进 | 命名规范 + 模块外迁为独立 crate（GPU/MCP/BM25/GraphRAG/HNSW/DiskANN） | 多阶段 | Plan 6 验收 + Plan 14-17 完成 |
| [plan19.md](plan19.md) | GM/T 0044.5-2025 合规升级 | 紧急：GM/T 0044.5-2016 于 2026-07-01 废止，3 个月窗口合规升级 | 紧急 | Plan 0, Plan 16 |

---

## 启动建议

### 第一波并行（Week 1-2）

可同时开 4 个窗口：

- **窗口 A**：Plan 1（配置系统）
- **窗口 B**：Plan 2（P0 安全）
- **窗口 C**：Plan 3（P0 数据）
- **窗口 D**：Plan 7（代码质量）

### 第二波并行（Week 3-4）

- **窗口 E**：Plan 4（全局静态变量，需 Plan 1 完成）
- 继续 Plan 2/3/7 收尾

### 第三波并行（Week 5-8）

- **窗口 F**：Plan 5（架构正交化）
- **窗口 G**：Plan 9（测试基础设施）

### 第四波并行（Week 9-12）

- **窗口 H**：Plan 6（插件化）
- **窗口 I**：Plan 8（100.md 修复）

### 收尾（Week 13-14）

- **窗口 J**：Plan 10（文档与工具）
- 最终回归：Plan 9

---

## 协作纪律

1. **每个 Plan 独立分支**：建议 `feature/plan1-config`、`feature/plan2-security` 等。
2. **每天同步一次**：各 Plan 负责人更新各自 plan 文件中的状态列。
3. **跨 Plan 冲突解决**：任何修改 `src/executor/mod.rs`、`src/engine.rs`、`src/config.rs` 等核心文件时，先通知相关 Plan 负责人。
4. **禁止直接修改 LANDING_PLAN.md**：状态更新在各自 plan 文件中进行，最后统一汇总。
5. **文件移动用 `git mv`**：拆分文件时保留 Git 历史。

---

## 总步骤数

10 个主线 Plan 合计 **154 个步骤**，与 [`LANDING_PLAN.md`](../LANDING_PLAN.md) 保持一致。
密码学战略主线 Plan 14-17 + Plan 19 合计 **27 个 Section**（P0 安全 7 + Tongsuo 分层 6 + SM9 合规 5 + PQC 转型 7 + GM/T 合规 4）。

> **战略决策文档**：[crypto-strategy-2026.md](../docs/crypto-strategy-2026.md) — 整合 2026 最新安全研究、信创合规路径、openHiTLS/Tongsuo 选型、PQC 路线图、插件化架构设计，是 Plan 14-19 的顶层决策依据。
