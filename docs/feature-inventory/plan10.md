# Plan 10 功能点清单（门禁阶段）

## 原始文件基准

- 基准来源：`baseline/original/` 已找回原始源码。
- 关联原始文件：
  - `baseline/original/renamed/src/executor.rs`
  - `baseline/original/deleted/src/executor.rs.old`
  - `baseline/original/deleted/src/cache.rs`
  - `baseline/original/deleted/tests/bench_01_kv.rs`
- 当前关联文件：
  - `src/main.rs`
  - `src/executor/backup_ops.rs`
  - `src/executor/backup_helpers.rs`
  - `src/executor/backup_v3_sections.rs`
  - `src/cache/row_cache.rs`
  - `src/executor/mod.rs`
  - `src/executor/dispatch.rs`
- 声明：本清单基于原始文件与当前代码对照盘点，不作为 Plan 10 源码改造完成声明。

## 功能点盘点

| # | 功能点 | 类型 | 原始/现有依据 | 当前代码状态 | 测试覆盖 | 处置 |
|---|---|---|---|---|---|---|
| P10-CLI-01 | 最小 CLI 初始化数据库路径 | 新增 CLI 能力 | 当前 `src/main.rs` 仅支持 MCP/demo | ❌ 未实现 `pks-cli init` | ❌ 无 `cli_tests.rs` | Plan 0 通过后实现 |
| P10-CLI-02 | CLI 执行 DSQP JSON 文件 | 新增 CLI 能力 | `PksDb::open_path` + `PksDb::execute` 已存在 | ❌ 未实现 `pks-cli exec` | ❌ 无 | Plan 0 通过后实现 |
| P10-CLI-03 | CLI 输出数据库基础状态 | 新增 CLI 能力 | `PksDb::cache_stats` 可复用 | ❌ 未实现 `pks-cli stats` | ❌ 无 | Plan 0 通过后实现 |
| P10-BACKUP-01 | DSQP backup 二进制备份 | 已有能力 | `src/executor/backup_ops.rs` | ✅ 已实现 PKSB v3 + SM3 校验 | ⚠️ 需专项覆盖率 | 复用，避免重复造轮子 |
| P10-BACKUP-02 | DSQP restore 二进制恢复 | 已有能力 | `src/executor/backup_ops.rs` | ✅ 已实现校验后恢复 | ⚠️ 需专项覆盖率 | 复用，避免重复造轮子 |
| P10-BACKUP-03 | 独立 `src/storage/backup.rs` 快照 API | 新增/待裁定 | Plan 10 指定文件不存在 | ❌ 未实现 | ❌ 无 `backup_tests.rs` | 应优先封装现有 backup_ops，避免双实现 |
| P10-METRICS-01 | `PksMetrics` 结构体 | 新增能力 | 当前未发现 `src/metrics.rs` | ❌ 未实现 | ❌ 无 `metrics_tests.rs` | Plan 0 通过后实现 |
| P10-METRICS-02 | executor 查询延迟记录 | 新增能力 | 当前仅 vector search 局部记录 latency | ⚠️ 部分存在，不是统一 metrics | ❌ 无 | Plan 0 通过后实现 |
| P10-METRICS-03 | DSQP admin 暴露 metrics | 新增能力 | 当前 `admin` 仅 MCP 管理 backup/restore | ❌ `src/executor/admin.rs` 不存在 | ❌ 无 | Plan 0 通过后实现 |
| P10-DOC-01 | row_cache 备用模块标注 | 文档诚实化 | 原始 `cache.rs` 已说明备用原因 | ✅ 当前 `row_cache.rs` 已标注 `[Partial] / 备用模块` | ✅ 内嵌测试存在 | 保留 |
| P10-DOC-02 | benchmark 数字诚实标记 | 文档诚实化 | 原始 bench 文件存在 | ⚠️ 文档/报告需逐项核对 | ❌ 未完成 | Plan 0 通过后处理 |
| P10-DOC-03 | 论文成熟度标记 | 文档诚实化 | 多模块引用论文 | ⚠️ 项目仅部分文档已有标记 | ❌ 未完成 | Plan 0 通过后处理 |

## 覆盖率门禁状态

- Plan 10 新增目标文件历史版本：未发现，属于新增能力。
- Plan 10 关联既有能力：backup/restore、row_cache、main CLI demo/MCP。
- `cargo test --no-run`：✅ 通过。
- `cargo test --all-targets`：❌ 当前环境非零退出，Plan 0 防线 2 未通过。
- `cargo tarpaulin --lib`：❌ `cargo run failed`，未产出覆盖率报告。
- 当前门禁：❌ 未通过。不能进入 Plan 10 源码改造，不能声称核心模块覆盖率 ≥99%、新增代码覆盖率 ≥95%。

## 备份策略

- 本阶段未修改源码，未创建 `.back` / `.bak`。
- 已存在的 `.back` / `.bak` 不删除，仅在最终阶段提交候选清单。
