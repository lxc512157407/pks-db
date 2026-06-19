# Plan 9：测试与验证体系

> **目标**：建立独立、可并行、可重复的测试基础设施，确保每个 Plan 的修改不会污染其他 Plan。
> **Tier**：Tier 1（贯穿始终）
> **预计周期**：贯穿整个重构周期，关键节点集中在最后 1 周

---

## 9.1 可并行关系

| 关系 | Plan |
|------|------|
| **可与本 Plan 并行执行** | 所有 Plan |
| **依赖本 Plan 完成后才能开始** | Plan 10 最终验收发布 |
| **本 Plan 依赖的前置 Plan** | Plan 1（配置）、Plan 4（多实例） |

---

## 9.2 步骤清单

### 9.2.1 测试基础设施

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| T1 | 每个测试独立创建 `PksDb` 临时实例 | `tests/common/mod.rs` | ⬜ | |
| T2 | 提取 `TestDbBuilder` 统一测试辅助 | `tests/common/builder.rs` | ⬜ | |
| T3 | 消除测试间全局状态共享 | 各测试文件 | ⬜ | |
| T4 | 并行运行测试：`cargo test -- --test-threads=8` | — | ⬜ | |
| T5 | CI 脚本：编译/测试/Clippy 一键执行 | `.github/workflows/ci.yml` | ⬜ | |

### 9.2.2 单元测试补全

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| T6 | 配置系统测试 | `tests/config_tests.rs` | ⬜ | |
| T7 | 多实例隔离测试 | `tests/multi_instance_tests.rs` | ⬜ | |
| T8 | Pipeline 层测试 | `tests/pipeline_tests.rs` | ⬜ | |
| T9 | TableHandle 组合测试 | `tests/table_composition_tests.rs` | ⬜ | |
| T10 | 插件注册测试 | `tests/plugin_registry_tests.rs` | ⬜ | |
| T11 | 国密安全测试 | `tests/crypto_tests.rs` | ⬜ | |
| T12 | 数据正确性测试 | `tests/data_correctness_tests.rs` | ⬜ | |

### 9.2.3 集成与回归

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| T13 | 端到端 DSQP 执行测试 | `tests/executor_e2e_tests.rs` | ⬜ | |
| T14 | Bitcask + PAX + Vector 混合测试 | `tests/hybrid_engine_tests.rs` | ⬜ | |
| T15 | 崩溃恢复测试 | `tests/crash_recovery_tests.rs` | ⬜ | |
| T16 | 配置迁移 A→B 测试 | `tests/config_migration_tests.rs` | ⬜ | |
| T17 | 全量回归：`cargo test` 全通过 | — | ⬜ | |
| T18 | `cargo clippy --all-targets` 零 warning | — | ⬜ | |
| T19 | `cargo bench --bench pax_benchmark` 基准通过 | — | ⬜ | |

---

## 9.3 验证命令

```bash
# 编译检查
cargo check --lib
cargo check --all-targets

# 并行测试
cargo test -- --test-threads=8

# Clippy
cargo clippy --all-targets

# Benchmark
cargo bench --bench pax_benchmark
```

---

## 9.4 通过标准

| 检查项 | 标准 |
|--------|------|
| 编译 | `cargo check --all-targets` 零错误 |
| 单元测试 | `cargo test --lib` 全通过 |
| 集成测试 | `cargo test` 全通过 |
| 代码质量 | `cargo clippy --all-targets` 零 warning |
| 性能 | `cargo bench` 不慢于当前基线 10% |

---

## 9.5 输出物

- `tests/common/` 测试基础设施
- 各模块独立测试文件
- CI 工作流
- 全量测试通过报告
