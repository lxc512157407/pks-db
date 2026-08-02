# Plan 10：文档成熟度与基础工具雏形

> **目标**：完成 Tier 1 级别的文档诚实化、最小 CLI 雏形、二进制快照备份格式、基础监控埋点。
> **Tier**：Tier 1 收尾 + Tier 2 预留
> **预计周期**：1 周

---

## 10.1 可并行关系

| 关系 | Plan |
|------|------|
| **可与本 Plan 并行执行** | Plan 7（代码质量）、Plan 8（100.md 修复）、Plan 9（测试） |
| **依赖本 Plan 完成后才能开始** | 无（本 Plan 为 Tier 1 收尾） |
| **本 Plan 依赖的前置 Plan** | Plan 5（Pipeline）、Plan 6（插件化） |

---

## 10.2 步骤清单

### 10.2.1 文档诚实化

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| D1 | 所有引用论文模块加 `[Full]/[Partial]/[Stub]` 标记 | 各模块 | ✅ | 2026-06-21 |
| D2 | Benchmark 数字加"单次运行快照"或"未本地验证"标记 | `tests/` 报告 | ✅ | 2026-06-21 |
| D3 | 备用模块标注 | `src/cache/row_cache.rs` 等 | ✅ | 2026-06-21 |
| D4 | 更新状态文档中各模块成熟度（已并入 `docs/roadmap.md`） | `docs/roadmap.md` | ✅ | 2026-08-02 | 原 PROJECT_STATUS.md 内容合并至 roadmap.md |
| D5 | 更新 `roadmap.md` 完成状态 | `docs/roadmap.md` | ✅ | 2026-06-21 |

### 10.2.2 最小 CLI 雏形

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| C1 | 新建 `src/cli/main.rs` | `src/cli/main.rs` | ✅ | 2026-06-21 |
| C2 | 实现 `pks-cli init <path>` | `src/cli/mod.rs` | ✅ | 2026-06-21 |
| C3 | 实现 `pks-cli exec <path> <dsqp.json>` | `src/cli/mod.rs` | ✅ | 2026-06-21 |
| C4 | 实现 `pks-cli stats <path>` | `src/cli/mod.rs` | ✅ | 2026-06-21 |
| C5 | CLI 基础测试 | `tests/cli_tests.rs`（10/10 通过） | ✅ | 2026-06-21 |

### 10.2.3 二进制快照备份格式

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| B1 | 定义 `BackupSnapshot` 结构体 | `src/executor/backup_ops.rs` | ✅ | 2026-06-21 |
| B2 | 实现 `backup(db_path, output)` | `src/executor/backup_ops.rs` | ✅ | 2026-06-21 |
| B3 | 实现 `restore(from, db_path)` | `src/executor/backup_ops.rs` + `backup_helpers.rs`（**关键 bug 修复**：`deserialize_row` → `deserialize_row_with_graph`，恢复 V2 格式字段名） | ✅ | 2026-06-21 |
| B4 | 备份/恢复测试 | `tests/backup_tests.rs`（4/4 通过，含字段值精确断言） | ✅ | 2026-06-21 |

### 10.2.4 基础监控埋点

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| M1 | 定义 `PksMetrics` 结构体 | `src/metrics.rs`（AtomicU64 无锁计数器） | ✅ | 2026-06-21 |
| M2 | 在 `DsqpExecutor` 层记录查询延迟 | `src/executor/dispatch.rs`（execute + execute_dispatch 拆分） | ✅ | 2026-06-21 |
| M3 | 通过 DSQP `admin` 操作暴露 metrics | `src/executor/admin.rs`（execute_metrics 返回快照） | ✅ | 2026-06-21 |
| M4 | metrics 单元测试 | `tests/metrics_tests.rs`（6/6 通过） | ✅ | 2026

---

## 10.3 验证命令

```bash
# CLI 编译
cargo build --bin pks-cli

# CLI 测试
cargo test --test cli_tests
cargo test --test backup_tests
cargo test --test metrics_tests

# 全量回归
cargo test
```

### 10.3.1 审核者验证结果（2026-06-22 源码实测 + 全量回归）

> **状态**：✅ **Plan 10 范围内专项完成 + 全量回归已独立验证**

| 验收项 | 2026-06-22 实测结果 | 状态 |
|--------|------------------|------|
| 专项测试 cli_tests | **10/10 PASS** | ✅ |
| 专项测试 backup_tests | **4/4 PASS**（含字段值精确断言） | ✅ |
| 专项测试 metrics_tests | **6/6 PASS** | ✅ |
| "20/20 专项测试通过"声明 | 实际由 cli 10 + backup 4 + metrics 6 = 20 承载，**无 `plan10_*` 命名专项文件** | ✅ 等价 |
| D1-D5 文档诚实化 | 源码抽查通过 | ✅ |
| C1-C5 CLI | 源码 + 测试通过 | ✅ |
| B1-B4 备份 | 源码 + 测试通过 | ✅ |
| M1-M4 metrics | 源码 + 测试通过 | ✅ |
| 全量回归 `cargo test --all-targets` | **lib 193/0/5 ignored** + 集成测试 0 失败（详见 [KNOWN_TEST_FAILURES.md](../docs/KNOWN_TEST_FAILURES.md)） | ✅ 真实 |

**结论**：Plan 10 范围内（D/C/B/M 共 17 项）**功能层验收通过**。全量回归已清零（原 19 个 pre-existing 失败 + 5 个 GPU 问题已全部修复）。原 Plan 9 T17 虚假的"1737/0 通过"声明已被真实数据取代。

---

## 10.4 明确不做（Tier 2/3）

| 不做 | 原因 |
|------|------|
| Prometheus exporter | Tier 2 |
| 分布式备份/异地复制 | Tier 3 |
| SQL → DSQP 适配器 | Tier 3 |
| 企业级 RBAC 权限管理 | Tier 2 |
| Web UI 管理界面 | Tier 3 |

---

## 10.5 输出物

- 论文诚实标记完成
- `pks-cli` 最小可执行
- 二进制快照备份/恢复
- 基础 metrics 埋点
- Tier 1 完结文档

---

## 10.6 审核日志（按审核轮次追加，每次审核新增一条）

> **说明**：本章节用于记录每次回归验收的审核状态和验证理由。每次审核新增一条记录，不覆盖历史。

---

### 10.6.1 第 1 轮审核（2026-06-26，AI Agent，文档成熟度与基础工具雏形）

| 项 | 内容 |
|----|------|
| **审核轮次** | 第 1 轮 |
| **审核日期** | 2026-06-26 |
| **审核者** | AI Agent |
| **审核方法论** | 铁律 11（只信源码不信文档）+ 铁律 24（全量编译实跑） |
| **审核范围** | 文档成熟度与基础工具雏形（CLI、二进制快照备份、监控埋点） |

#### 逐项验证记录

| 验证项 | 结果 | 说明 |
|--------|------|------|
| `cargo build --bin pks-cli` | ✅ | 构建通过 |
| `cargo test --test cli_tests` | ✅ | 10/10 PASS |
| `cargo test --test backup_tests` | ✅ | 4/4 PASS |
| `cargo test --test metrics_tests` | ✅ | 6/6 PASS |
| `cargo test --all-targets` | ✅ | lib 193/0/5 ignored |

#### 本轮审核结论

**✅ 本轮验收通过** 全部验收项通过。CLI 10/10、备份 4/4、监控 6/6 测试全绿。Tier 2/3 项（Prometheus、分布式备份等）明确不做。

> **后续回归验收说明**：下次回归审核时，直接在本章节下方新增 `### 10.6.2 第 2 轮审核` 条目，不覆盖本次记录。

---
