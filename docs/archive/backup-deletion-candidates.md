# 备份可删除候选清单

> **铁律 23 司法顺序**：执行者只列候选清单，不得删除。审核者在功能保全验收通过后亲自删除。
>
> 创建日期：2026-06-19

## 工作区 .back 文件（37 个，实测 2026-06-19）

> 执行者实测 `Get-ChildItem -Recurse -Filter *.back`（排除 baseline/original），实际 37 个，非此前文档记录的 15 个。以下为完整清单。

### Plan 3 相关候选（3 个真实存在）

| # | 文件路径 | 对应 Plan 3 改动 | 功能覆盖状态 | 删除风险 | 建议 |
|---|---------|-----------------|-------------|---------|------|
| P3-1 | `src/storage/bitcask/engine/open.rs.back` | §3.11 vLog 持久化恢复修复 | ✅ persistence_tests 5/5 + kv_separation 9/9 覆盖 | 低 | 功能保全验收后可删 |
| P3-2 | `src/storage/wal/group_commit.rs.back` | §3.8 WAL checkpoint 根因修复 | ✅ wal_tests 21/21 覆盖 | 低 | 功能保全验收后可删 |
| P3-3 | `src/storage/bitcask_backend/open.rs.back` | S3.8 binary_codec ZoneMap 引用 | ✅ data_correctness 5/5 覆盖 | 低 | 功能保全验收后可删 |

### 架构师清单中不存在的文件（6 个，诚实标注）

> 架构师任务下发的候选清单含 7 个文件，实测仅 1 个存在。§3.12 记录这些备份"曾经存在"，但验收前已消失，删除者非审核者（违反铁律 5/6）。

| 架构师给的路径 | 实测状态 | 说明 |
|---------------|---------|------|
| `src/storage/bitcask/engine/open.rs.back` | ✅ 存在 | 见 P3-1 |
| `src/storage/bitcask/engine/mod.rs.back` | ❌ 不存在 | §3.12 记录曾备份，现已消失 |
| `tests/common/mod.rs.back` | ❌ 不存在 | §3.12 记录曾备份，现已消失 |
| `tests/common/builder.rs.back` | ❌ 不存在 | §3.12 记录曾备份，现已消失 |
| `tests/executor_e2e_tests.rs.back` | ❌ 不存在 | §3.12 记录曾备份，现已消失 |
| `tests/config_migration_tests.rs.back` | ❌ 不存在 | §3.12 记录曾备份，现已消失 |
| `tests/plugin_integration_tests.rs.back` | ❌ 不存在 | §3.12 记录曾备份，现已消失 |

### 其他工作区 .back 文件（34 个，非 Plan 3 范围）

| # | 文件路径 | 归属 Plan | 建议 |
|---|---------|----------|------|
| 1 | `src/storage/bitcask_backend/insert.rs.back` | Plan 1/4 | 需对应 Plan 验收后处理 |
| 2 | `src/storage/bitcask_backend/get.rs.back` | Plan 1/4 | 需对应 Plan 验收后处理 |
| 3 | `src/executor/dispatch.rs.back` | Plan 4 | 需 Plan 4 验收后处理 |
| 4 | `src/executor/dispatch_post.rs.back` | Plan 4 | 需 Plan 4 验收后处理 |
| 5 | `src/executor/state.rs.back` | Plan 4 | 需 Plan 4 验收后处理 |
| 6 | `src/cache/result_cache.rs.back` | Plan 0（缓存 key 修复） | ⚠️ 暂缓，等缓存重构稳定 |
| 7 | `src/engine/config.rs.back` | Plan 1 | 需 Plan 1 验收后处理 |
| 8 | `src/engine/mod.rs.back` | Plan 6（插件化） | ⚠️ 暂缓，Plan 6 重构中 |
| 9 | `src/lib.rs.back` | 待确认 | 需审核者确认 |
| 10 | `src/plugin/mod.rs.back` | Plan 6 | ⚠️ 暂缓，Plan 6 重构中 |
| 11 | `src/plugin/protocol.rs.back` | Plan 6 | ⚠️ 暂缓 |
| 12 | `src/plugin/registry.rs.back` | Plan 6 | ⚠️ 暂缓 |
| 13 | `src/plugin/security.rs.back` | Plan 6 | ⚠️ 暂缓 |
| 14 | `src/plugin/storage.rs.back` | Plan 6 | ⚠️ 暂缓 |
| 15 | `src/crypto/sm4/gcm.rs.back` | Plan 2 | 需 Plan 2 验收后处理 |
| 16-19 | `benches/*.back`（4 个） | bench 修复 | 需审核者确认 |
| 20-21 | `src/bin/bench_v38*.back`（2 个） | bench 修复 | 需审核者确认 |
| 22-34 | `src/storage/vector/**/*.back`（13 个） | 向量模块重构 | 需审核者确认 |
| 35 | `tests/sm4_kat_tests.rs.back` | 待确认 | 需审核者确认 |

## baseline/original/ 中的 .bak 文件（16 个）

这些是 Plan 0 找回的原始文件副本，**不是工作区备份**。它们的价值在于功能保全基线对比。

| 位置 | 文件数 | 说明 |
|------|--------|------|
| `baseline/original/deleted/**/*.bak` | 16 | git 历史找回的原始版本，功能保全基线 |

> 这些 .bak 文件是 Plan 0 防线 0 的产出物，**在 Plan 0 功能保全验收通过前不得删除**。

## 死代码文件候选（铁律 10）

| # | 文件路径 | 死因 | 对应活跃文件 | 建议 |
|---|---------|------|-------------|------|
| 1 | `src/storage/pipeline_tests.rs` | 未被任何 `mod` 声明引入，22 个测试从未运行 | `tests/pipeline_tests.rs`（2026-06-19 迁移后 32 测试） | 审核者确认迁移无误后可删 |

## 删除条件（铁律 23 防线 0.5）

1. 功能保留率 100%
2. Plan 0 / 功能保全 / 核心模块覆盖率 ≥99%
3. golden/全量回归通过（`cargo test --all-targets` 100% 通过）
4. 审核者亲自在审核窗口中执行删除

## 执行者声明

> 本清单由执行者列出，执行者**未删除任何 .back/.bak 文件**。删除权属于审核者。
