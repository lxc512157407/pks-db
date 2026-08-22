# 开源就绪清单（Open Source Readiness Checklist）

> 配套：[plan25.md](plans/plan25.md)。状态列标注对应批次；"✅"为已核验事实（2026-08-21）。
> 目标：达到"clone 即绿、包装专业、定位诚实"的公开基线。

## 1. 法律与治理

| 项 | 现状 | 目标 | 批次 |
|:---|:---|:---|:---|
| LICENSE | ✅ 已存在 | — | — |
| 行为准则 | ✅ CODE_OF_CONDUCT.md | — | — |
| 治理结构 | ✅ docs/GOVERNANCE.md | — | — |
| 商标 | ✅ TRADEMARK.md | — | — |
| 出口合规 | ✅ docs/compliance/export-compliance.md | — | — |
| 开源许可证审计 | ✅ cargo-deny job（quality.yml） | — | — |

## 2. 发布工程

| 项 | 现状 | 目标 | 批次 |
|:---|:---|:---|:---|
| 版本政策 | ✅ docs/releases/versioning.md；tag v0.9.2 已建立 | — | — |
| 发布签名 | ✅ docs/releases/signing.md | — | — |
| CHANGELOG | ✅ CHANGELOG.md | — | — |
| 发布前全树 WIP 清点 | ❌ 树上存在未提交 WIP（rmcp/dsqp/tpch 等）且断树事故有前科（9c4f107a） | 发布前逐文件对账 + 全提交 | P2 新增 |
| 源码包产物卫生 | ❌ `docs/数据库协议相关.zip`（51KB 已跟踪） | 移出或解压归档 | B1-5 |

## 3. 工程质量

| 项 | 现状 | 目标 | 批次 |
|:---|:---|:---|:---|
| clippy 阻断门禁 | ✅ ci.yml:69,72,463 + publish.yml:268（`-D warnings`） | 未提交代码补本机验证纪律 | B0-2 |
| 五债 grep 门禁 | ✅ AUDIT-SOP 5 条 | — | — |
| 月度性能基线 | ✅ benchmark.yml cron | — | — |
| 测试债（bughunt 92 文件零编译路径） | ❌ 3.6 万行死重：`tests/bughunt/` 51 个单元测试式 + `tests/audit_archive/` 87 个集成式 | 100% 恢复回归编译或进豁免清单 | B2-1 |
| 测试套件绿 | ❌ lib-test 69 pre-existing + 并发 22 pre-existing + `.disabled`×4 | CI 全绿 + `.disabled` 清零（豁免除外） | B2-3 / B1-3 |
| 错误消息多语言 | ❌ 510+ 处中文串、无错误码 | 错误码 + 英文源码 + zh_CN 目录（见 i18n-design.md） | B0-4 / B2-2 |
| 审计处置注释 | ✅ 保留（用户硬规则：每条发现的处置注释必须留在源码）+ 约定已文档化（AUDIT-SOP 铁律9） | 辩护措辞中性化 | B1-1 |
| 机密泄露 | ✅ 抽样扫描无硬编码密钥（仅 demo/test 字面量） | 发布前全量 gitleaks 风格复扫 | P2 |

## 4. 文档与定位

| 项 | 现状 | 目标 | 批次 |
|:---|:---|:---|:---|
| README 性能基线 | ✅ README:276-299（600K、中位 600ms、DuckDB 对比 + 数据来源诚实标注） | 数据带刷新日期 + 英文版 | B2-4 |
| 差异化叙事 | ✅ docs/market-positioning.md（2026-06-21 已诚实化重写） | 英文版摘要 | B2-4 |
| 架构文档 | ⚠️ docs/architecture.md 可信度有历史问题（见审计记忆），需发布前复核 | 与代码逐节对账 | P2 新增 |
| RFC 流程 | ✅ docs/rfcs/0001-rfc-process.md | — | — |
| 贡献指南 | ✅ CONTRIBUTING.md（中文）；❌ 缺测试命名规范 + 错误消息政策 | 补充两条规范 + 英文版 | P3 / B2-5 |
| 内部文档公开性 | ❌ `AGENTS.md`（内部纪律：禁 git reset、linker 路径、同事 WIP 提及）将随仓库公开 | 删内部段落或移出发布包 | B1-5 |
| 仓库观感 | ❌ tests/ 根目录含 FINAL_SUMMARY.md、test-willing.md（内部产物） | 归档至 docs/audit-reports/ | B1-2 |

## 5. 社区运维

| 项 | 现状 | 目标 | 批次 |
|:---|:---|:---|:---|
| 问题模板/PR 模板 | ⚠️ 未核验 | 补齐 issue/PR 模板 | P3 |
| 安全报告通道 | ✅ SECURITY.md | — | — |
| 性能数据更新节奏 | ✅ 月度 cron | README 同步展示 | B2-4 |

## 6. 验收总表（开源前必须全绿）

1. `cargo check --lib --tests --all-features` 0 errors，CI 全绿，clone 即跑通快速开始文档（QUICKSTART/INSTALL）。
2. 92 个 bughunt 文件 100% 有回归归属（恢复编译或豁免清单）。
3. 错误均带稳定错误码；zh_CN 默认显示；测试断言改码。
4. src 审计注释残留 = 0；无 zip/内部产物/`.disabled` 于错误位置；AGENTS.md 发布态处理完毕。
5. 发布前 WIP 全提交 + 全树对账（断树教训）。
6. README 英文版 + benchmark 数据刷新日期；引用 market-positioning 叙事。
