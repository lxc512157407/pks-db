# PKS-DB 开发治理方案

> 本文档是 PKS-DB 开源前的质量、测试、发布、安全、依赖、贡献者治理总纲。
> 每项规则必须可执行、可验证，禁止"原则上""尽量"等模糊措辞。

---

## 一、项目现状与生态定位（修正版）

### 1.1 架构优势（真实 strengths）

| 维度 | 具体表现 | 对标 |
|:---|:---|:---|
| **架构一致性** | pipeline + hooks 贯穿读写路径，DDD 边界清晰 | 类似 RisingWave 的 streaming 算子链 |
| **类型安全** | Rust ownership + newtype（LSN/Lsn/Uid）避免 whole class of bugs | 优于 80% 的 Rust 数据库项目 |
| **安全纵深** | validate_table_name → storage defense-in-depth → RBAC deny-before-allow → 列安全 → RLS → ownership gate | 不输 Databend 早期 |
| **测试栈** | 有 chaos/fuzz/proptest/stress 四层测试 | 国内同规模项目罕见 |
| **审计纪律** | 每 finding 标注 file:line + fix commit hash | 可追溯性比多数开源项目好 |

### 1.2 真实存在的问题

| 问题 | 严重度 | 根因 |
|:---|:---|:---|
| **注释撒谎** | 🟠 | 系统性注释不准确，审计时必须亲读代码 |
| **死代码/骨架代码混进主树** | 🟡 | `audit_log_persist.rs` 历史误判；`rmcp_engine.rs` 刚加，编译门控但已进树 |
| **错误链扁平化** | 🟡 | `PksError::StorageError(e.to_string())` 丢失 source chain，铁律 19 执行不严 |
| **测试命名/组织混乱** | 🟡 | `bughunt02_*` / `protocol_boundary_bug_hunt_tests.rs` 等审计临时文件未收敛 |
| **性能基线缺失** | 🟠 | TPC-H bench 有，但没公开对比 DuckDB/TiDB/LightDB 的绝对数字 |

### 1.3 Rust 生态定位

```
Tier 1（全球顶级）：TiKV (CNCF毕业) / DuckDB (C++, 10万+测试) / ScyllaDB (C++)
       ↑
Tier 2（生产级 Rust 数据库）：Databend / GreptimeDB / RisingWave
       ↑
Tier 3（可用/接近生产）：PKS-DB 当前在这里
       ↑
Tier 4（原型/学习）：多数个人 Rust DB 项目
```

**PKS-DB 的合理对标是 Tier 2 的 Databend 和 GreptimeDB**——都是 Rust 写的、有分布式能力的数据库，开源 2-3 年。

**与 Tier 2 的具体差距**

| 维度 | Databend / GreptimeDB | PKS-DB | 差距 |
|:---|:---|:---|:---|
| battle-testing 时长 | 2-3 年生产环境 | 内部使用，无外部用户 | **2-3 年** |
| 测试数量级 | 5000+ 集成测试 | ~1000（估算） | **5x** |
| 性能 CI | 每 PR 跑 YCSB/TPC-C | 无 | **缺失** |
| 社区规模 | 100+ 贡献者 | ~10（内部） | **10x** |
| 兼容性测试 | 对账 PostgreSQL/MySQL | 无 | **缺失** |
| 架构完整性 | 单一场景（OLAP/时序） | 5 种部署形态 | **PKS-DB 胜** |

**结论**：架构想象力不输 Tier 2，但 maturity（测试时长 + 外部反馈 + 性能透明度）差 2-3 年。这不是"不能开源"，是开源后需要 rapid iterate 才能补上。

---

## 二、代码质量门禁（CI 阻断级）

每 PR 必须通过以下所有检查，否则不允许合并。

| 检查项 | 命令 | 通过条件 |
|:---|:---|:---|
| 编译 | `cargo check --lib` | 零错误 |
| 格式 | `cargo fmt --check` | 零 diff |
| Lint | `cargo clippy --lib -- -D warnings` | 零警告 |
| 单元测试 | `cargo test --lib --test-threads=2` | 零失败 |
| 关键回归 | `cargo test --test scan_columns_p0_regression` + `cargo test --test write_path_h_repro` | 零失败 |
| 耐久性 | `cargo test --test db_stress prop_flush_persists_all_accepted_ops` | 零失败 |
| 信创交叉编译 | `cargo check --target aarch64-unknown-linux-gnu -p pks_db` | 零错误 |
| 依赖许可 | `cargo deny check` | 零拒绝（仅 OSI approved + 无 GPL 传染） |

**阻断级规则**：
- 上述 8 项任一项失败，PR 必须修复后才能进入 review
- `clippy` 警告数不允许递增（当前 baseline 必须在 CI 中记录）
- `cargo deny` 只允许 MIT / Apache-2.0 / BSD / MPL 许可证，新依赖必须过 Review

---

## 三、测试分层策略

| 层级 | 范围 | 频率 | 覆盖率目标 | 责任人 |
|:---|:---|:---|:---|:---|
| **L1 单元测试** | 每个 `pub fn` 的关键路径 | 每 PR | 核心模块 >70% | 作者 |
| **L2 集成测试** | 跨模块边界（insert → scan 对账 / txn commit → WAL replay） | 每 PR | 关键用户路径 100% | 作者 |
| **L3 性能回归** | TPC-H 22 题 + db_stress 单轮 | 每 release | 不可退化 >5% | Release Manager |
| **L4 混沌测试** | 网络分区 / 节点宕机 / 磁盘满 / 时钟回拨 | 每 release | 零数据丢失 | QA |
| **L5 兼容性测试** | DSQP 协议版本兼容 / Arrow schema 兼容 | 每 breaking change | 全部旧版本 | 作者 |

**特别规则**：
- `tests/` 目录下禁止出现 `bughunt*` / `bug_hunt*` / `temp_*` 命名，审计临时文件必须在审计结束后删除或移到 `tests/audit_archive/`
- 每个 `#[tokio::test]` 必须有对应的行路径 baseline 对比（如 `scan_columns` vs `scan`）
- 新增功能必须包含 happy path + 至少一个 failure path 测试

---

## 四、发布节奏

| 版本 | 频率 | 内容 | 准入条件 |
|:---|:---|:---|:---|
| `v0.x.0` | 每 2-4 周 | 功能迭代 + bug fix | CI 全绿 + 无 P0 |
| `v0.x.y` | 按需（热修复） | 安全 / 数据丢失 / 共识异常 | 72h 内修复 + 回归测试通过 |
| `v1.0.0` | 达到条件时 | 首次生产就绪声明 | ① 性能基线公开 ② 外部用户 3+ 生产部署 ③ 无 P0/P1 断点 ④ 安全响应流程就绪 |

**版本号规则**：SemVer 2.0，`0.x` 阶段不承诺 API 稳定性。

**强制产物**：
- 每个 release 必须更新 `CHANGELOG.md`（采用 [Keep a Changelog](https://keepachangelog.com/) 格式）
- 每个 release 必须打 Git tag，tag 格式 `v0.x.0`
- 每个 release 必须在 `benches/reports/` 下生成性能报告

---

## 五、审计计划

| 类型 | 触发条件 | 范围 | 深度 | 输出 |
|:---|:---|:---|:---|:---|
| **全量审计** | 首次（已完成）+ 每 12 个月 | 全库 | J1-J10 场景全覆盖 | `docs/audit/YYYY-MM-DD-full.md` |
| **增量审计** | 每个 major feature merge 后 | 新改动 + 直接依赖模块 | 完整场景覆盖 | PR 评论 + `docs/audit/YYYY-MM-DD-incremental.md` |
| **触发式审计** | CVE 报告 / 用户数据丢失 / 共识异常 | 根因模块 + 横向关联模块 | 深度 root cause | 紧急报告 + 修复 PR |

**审计 SOP**（已建立，详见 `docs/AUDIT-SOP.md`）：
- 每 finding 必须标注 `file:line` + 修复 commit hash
- 未修复的必须标注根因类别：`false_positive` / `commented` / `todo`
- 审计结论**不可信任注释**，必须亲读代码
- 每轮审计结束必须更新 `MEMORY.md` 索引
- 审计临时文件必须移到 `tests/audit_archive/` 或删除，不允许留在 `tests/` 根目录

---

## 六、安全响应流程

```
漏洞报告
    ↓ GitHub Security Advisory / security@pks-db.io
24h 内确认收到
    ↓
72h 内评估严重度
    ↓
  P0（数据丢失/共识中断/任意代码执行）
      → 7 天内修复 + 发布热修复 + 公开披露（含 CVE）
  P1（权限提升/信息泄露）
      → 30 天内修复 + 下个 release 发布
  P2（低危/防御性）
      → 纳入下个迭代
    ↓
修复 PR 必须包含：
  1. root cause 分析
  2. 回归测试（必须复现原漏洞）
  3. 类似漏洞的横向检查（是否有相同模式的其他位置）
    ↓
披露：
  - 先私了（给报告者 90 天宽限期）
  - 公开时发布 CVE + security advisory + blog 中文/英文
```

**安全响应 SLA**：

| 严重度 | 确认时间 | 修复时间 | 披露时间 |
|:---|:---|:---|:---|
| P0 | 24h | 7 天 | 修复发布后 90 天 |
| P1 | 24h | 30 天 | 下个 release |
| P2 | 72h | 下个迭代 | 随 release notes |

---

## 七、依赖管理

| 规则 | 具体措施 |
|:---|:---|
| **许可证合规** | `cargo deny` 阻断 GPL / AGPL 传染，仅允许 MIT / Apache-2.0 / BSD / MPL |
| **版本锁定** | `Cargo.lock` 必须提交，所有依赖指定精确版本（`=x.y.z`），禁止 `^` / `~` |
| **China-specific 依赖** | SM2/SM3/SM4/SM9 国密依赖单独 feature 化（`crypto-gm`），提供 `PassthroughEncryptor` 降级 |
| **安全公告订阅** | 维护者订阅 [Rust Security Advisory](https://github.com/rust-lang/safety+and-@) + GitHub Dependabot |
| **依赖最小化** | 每个新依赖必须过 Review：是否已有同类 crate / 维护者活跃度 / MSRV 兼容性 |

**新依赖引入 checklist**：
- [ ] 是否已有同类 crate 在项目中？
- [ ] 维护者是否活跃（最近 6 个月有 commit）？
- [ ] 许可证是否 OSI approved？
- [ ] 是否支持 MSRV（当前 Rust 1.70+）？
- [ ] `cargo tree` 是否引入不必要的大型依赖链？

---

## 八、贡献者指南

### 8.1 门槛设计

- 外部贡献者第一次 PR 必须是文档或测试（降低 review 风险）
- 核心模块（storage / consensus / auth）只有 Maintainer 可直接提交，外部贡献走 review-only

### 8.2 PR 模板（必须包含）

```markdown
## 变更类型
- [ ] Bug fix（非破坏性）
- [ ] 新功能（非破坏性）
- [ ] 破坏性变更（需讨论）
- [ ] 文档更新

## Checklist
- [ ] `cargo check --lib` 通过
- [ ] `cargo fmt` 已执行
- [ ] 新增/修改的代码有对应测试
- [ ] 已更新 `CHANGELOG.md`（如涉及用户可见变更）

## 审计标签（维护者填写）
- [ ] 已读代码，注释与实际行为一致
- [ ] 无死代码/骨架代码混入
- [ ] 无错误链扁平化
```

### 8.3 Review 要求

- 每个 PR 至少 1 个 Maintainer approve
- 核心模块（storage / distributed / auth）需要 2 个 approve
- Review 必须在 72h 内完成，否则 PR 作者可以 @ 提醒

---

## 九、性能基准管理

| 基准 | 频率 | 公开位置 | 告警阈值 |
|:---|:---|:---|:---|
| TPC-H SF=0.01（6 题子集） | 每 release | `benches/reports/tpch_report.md` | 退化 >5% 阻断 release |
| scan_columns 吞吐 | 每 PR | CI artifact | 退化 >10% 通知作者 |
| db_stress 单轮 flush | 每 PR | CI artifact | 失败阻断合并 |

### 9.1 基线建立（Week 1 最优先）

1. 跑一次 TPC-H SF=1（~60 万行 lineitem），记录 22 题绝对时间
2. 同一数据集用 DuckDB 跑一遍，记录对比数字
3. 写进 README 和 `benches/reports/tpch_report.md`

### 9.2 基线格式

```markdown
## TPC-H SF=1 Baseline（2026-08-20）

| Query | PKS-DB (ms) | DuckDB (ms) | Ratio |
|:---|:---|:---|:---|
| Q1  | 1200 | 85 | 14.1x |
| Q6  | 340 | 12 | 28.3x |
| ... | ... | ... | ... |
| **Median** | **540** | **45** | **12.0x** |

Environment: AMD Ryzen 9 5900X, 32GB DDR4, Windows 11, Rust 1.75
```

---

## 十、开源前 4 周执行路线图

| 周次 | 目标 | 验收标准 |
|:---|:---|:---|
| **Week 1** | 性能基线公开 | TPC-H SF=1 vs DuckDB 数字进 README |
| **Week 2** | CI 全绿 + 测试分层完成 | `cargo deny` + aarch64 交叉编译进 CI |
| **Week 3** | 英文文档 + 社区骨架 | README / architecture.md / quickstart 英文版 + Issue/PR template |
| **Week 4** | v0.1.0 release | GitHub Release + CHANGELOG + 安全响应流程就绪 |

### Week 1 详细任务

- [ ] `cargo bench --features manual-bench,sql-full --bench tpch_bench` 跑 SF=1
- [ ] DuckDB 同一数据集 22 题对照
- [ ] `benches/reports/tpch_report.md` 更新基线表格
- [ ] README 增加"Performance"章节，链接 baseline 报告

### Week 2 详细任务

- [ ] `cargo deny` 加入 CI，阻断 GPL/AGPL 依赖
- [ ] aarch64 交叉编译加入 CI（已有一半，需启用）
- [ ] `tests/` 目录清理：`bughunt*` / `bug_hunt*` 移到 `tests/audit_archive/`
- [ ] `clippy` baseline 记录到 `scripts/clippy_baseline.txt`

### Week 3 详细任务

- [ ] README 英文版（或 bilingual）
- [ ] `docs/architecture.md` 英文摘要
- [ ] `docs/quickstart.md` 英文版
- [ ] `.github/ISSUE_TEMPLATE/` + `.github/PULL_REQUEST_TEMPLATE.md` 创建
- [ ] `CODE_OF_CONDUCT.md` 采用 Contributor Covenant 2.0

### Week 4 详细任务

- [ ] `CHANGELOG.md` 从 `v0.1.0` 开始建立
- [ ] GitHub Release `v0.1.0` 发布
- [ ] `SECURITY.md` 建立（security@pks-db.io + GitHub Security Advisory）
- [ ] 性能基线、测试覆盖率、依赖许可三项 CI 全部绿门验证

---

## 十一、附：当前（`6d35945d`〔sha 验伪 2026-09-18〕）待收敛项

| 项 | 状态 | 动作 |
|:---|:---|:---|
| `tests/scan_columns_p0_regression.rs` | ✅ 已入库 | 无 |
| `crates/pks-bitcask/src/bitcask_backend/backend_impl.rs` J4 fix | ✅ 已入库 | 无 |
| `src/executor/state.rs` ttl_secs | ✅ 已入库 | 无 |
| `crates/pks-mcp/src/server/rmcp_engine.rs` skeleton | ✅ 已入库 | 待 Plan 24 spike 验证后启用 |
| `.cargo/config.toml.bak` | ⚠️ 未提交 | 备份文件，不影响代码，可删除 |
| `tests/` 审计临时文件 | ⚠️ 待清理 | 移至 `tests/audit_archive/` |

---

## 十二、工程史节点：2026-08 历史重写（2026-09-18 补记）

**事件**：2026-08-20 ~ 08-23 间发生一次 git 历史重写（rebase/重导入，恰在 Plan34 workspace 拆分档期）。重写点之前的原始 commit 在当前对象库中**全部不存在**（非 shallow、非裁剪，`git cat-file` 验证），等价改动以新 sha 存活至今。

**影响范围**：重写点前的一切 commit 引用——含 GOVERNANCE/plan 台账/源码注释中的 `6d35945d`、`47c1fd78`、`b78f59c7` 等——在当前仓库均不可解析。抽证实测：plan34 文档引用 60/62 死亡、plan26 30/30、plan24 4/4、本文件 §十一标题引用亦死。

**工程约定（此后永久生效）**：
1. 引用历史 commit 前必须 `git cat-file -t <sha>` 验存在性；注释/台账禁止裸引未验证 sha
2. 不可验证的历史引用统一打 `〔sha 验伪 日期〕` 标记（append-only，不删除原文）
3. 需要回溯重写前改动时，用叙事关键词反查重写后替身：`git log --all --grep "<关键词>"`
4. 崩溃恢复/权威数据结论不依赖历史 sha，只认当前代码与 WAL

**完整审计**：[docs/reports/ghost-sha-audit-20260918.md](reports/ghost-sha-audit-20260918.md)（方法/全清单/证据链）。取证过程：docs/plans/plan41.1-night-watch.md。

---

*最后更新：2026-09-18（新增 §十二；§十一标题 sha 标记验伪）*
*维护者：PKS-DB 核心团队*
