# Plan 5：架构正交化改造

> **目标**：从"大管家模式"切换到"微内核 + 管道 + 调控器"正交体系，顺手预留 Tier 2/3 占位接口。
> **Tier**：Tier 1（当前必须做）
> **预计周期**：2-3 周

---

## 5.1 可并行关系

| 关系 | Plan |
|------|------|
| **可与本 Plan 并行执行** | Plan 7（代码质量）、Plan 9（测试基础设施） |
| **依赖本 Plan 完成后才能开始** | Plan 6（插件化） |
| **本 Plan 依赖的前置 Plan** | Plan 1（配置/错误）、Plan 3（P0 数据正确性）、Plan 4（全局静态变量） |

---

## 5.2 步骤清单

### 5.2.1 Pipeline 抽象

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| S5.1 | 定义 `StorageCore` trait（裸读写接口） | `src/storage/core.rs` | ⬜ | |
| S5.2 | 定义 `PipeStage` trait | `src/storage/pipeline.rs` | ⬜ | |
| S5.3 | 实现 `WalLayer<S: StorageCore>` | `src/storage/pipeline/wal.rs` | ⬜ | |
| S5.4 | 实现 `CryptoLayer<S: StorageCore>` | `src/storage/pipeline/crypto.rs` | ⬜ | |
| S5.5 | 实现 `CompressionLayer<S: StorageCore>` | `src/storage/pipeline/compress.rs` | ⬜ | |
| S5.6 | 实现 `PipelineBuilder`（动态组装） | `src/storage/pipeline/builder.rs` | ⬜ | |
| S5.7 | 将 Bitcask 改造为 `BitcaskCore: StorageCore` | `src/storage/bitcask/core.rs` | ⬜ | |
| S5.8 | 将 PAX 改造为 `PaxCore: StorageCore` | `src/storage/pax_backend/core.rs` | ⬜ | |
| S5.9 | 验证 Pipeline 组装后行为等价 | `tests/` | ⬜ | |

### 5.2.2 TableHandle 组合

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| S5.10 | 定义 `TableHandle` 结构体 | `src/storage/table/handle.rs` | ⬜ | |
| S5.11 | `TableHandle` 持有 `Arc<dyn StorageEngine>` | `src/storage/table/handle.rs` | ⬜ | |
| S5.12 | `TableHandle` 持有 `Vec<Arc<dyn IndexPlugin>>` | `src/storage/table/handle.rs` | ⬜ | |
| S5.13 | `TableHandle` 持有 `Arc<dyn StatsCollector>` | `src/storage/table/handle.rs` | ⬜ | |
| S5.14 | `create_table` 根据 DSQP 选项动态选择引擎 | `src/executor/admin.rs` | ⬜ | |
| S5.15 | 移除旧 `TableState` 上帝对象 | `src/executor/mod.rs` | ⬜ | |
| S5.16 | 编写 `TableHandle` 组合测试 | `tests/` | ⬜ | |

### 5.2.3 控制面/数据面分离

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| S5.17 | 在 `DsqpExecutor` 层定义 `UnifiedLearner` | `src/executor/learner.rs` | ⬜ | |
| S5.18 | 各 `TableHandle` 通过 MPSC 上报 stats | `src/storage/table/stats.rs` | ⬜ | |
| S5.19 | `UnifiedLearner` 消费 stats 并生成新配置 | `src/executor/learner.rs` | ⬜ | |
| S5.20 | 新配置通过 `ArcSwap<PksConfig>` 原子切换 | `src/config.rs` | ⬜ | |
| S5.21 | 引入 `TransactionContext` 解决 Saga 隔离性 | `src/storage/saga/context.rs` | ⬜ | |
| S5.22 | Saga 执行基于 `TransactionContext` 读写 | `src/storage/saga/executor.rs` | ⬜ | |

### 5.2.4 校验与分层

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| S5.27 | `PksDbBuilder` 启动期校验所有必需组件 | `src/engine.rs` | ⬜ | |
| S5.28 | 架构正交化回归测试 | `tests/` | ⬜ | |

### 5.2.5 顺手预留 Tier 2/3 占位接口

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| S5.29 | `Snapshot` 增加 `lsn: Option<u64>` | `src/storage/snapshot.rs` | ⬜ | |
| S5.30 | `PipeStage` 增加 `backward()` 默认实现 | `src/storage/pipeline.rs` | ⬜ | |
| S5.31 | 定义 `SecurityPolicyPlugin` trait（空实现） | `src/plugin/security_policy.rs` | ⬜ | |
| S5.32 | 定义 `QueryIntent` 结构体 | `src/executor/intent.rs` | ⬜ | |
| S5.33 | `DsqpRequest` 增加 `budget` 字段 | `src/protocol/mod.rs` | ⬜ | |

---

## 5.3 验证命令

```bash
# Pipeline 回归测试
cargo test --lib pipeline
cargo test --test pipeline_tests

# TableHandle 组合测试
cargo test --lib table_handle
cargo test --test table_composition_tests

# 全量回归
cargo test --lib
```

---

## 5.4 阻塞升级路径

| 阻塞条件 | 影响 |
|----------|------|
| `StorageCore` / `PipeStage` 未定义 | Plan 6 无法把 Bitcask/PAX 改成插件 |
| `TableHandle` 未完成 | Plan 6 的 `StorageEnginePlugin` 无挂载点 |
| `UnifiedLearner` 未定义 | Plan 8 的自学习相关修复无处安放 |

---

## 5.5 输出物

- `src/storage/core.rs`
- `src/storage/pipeline/` 完整目录
- `src/storage/table/handle.rs`
- `src/executor/learner.rs`
- `src/storage/saga/context.rs`
- `src/plugin/security_policy.rs`（空）
- `src/executor/intent.rs`（空结构体）
- 正交化回归测试通过

---

## 5.6 验收标准

### 通用铁律

所有代码必须符合 `.trae/rules/project_rules.md` 的 21 条铁律（含分组 A-G）。CI 通过即证明通用铁律达标，不在此重复。

**注释密度（铁律 21）和代码重复度（铁律 22）由 Plan 7 的 CI 脚本（`scripts/check-comment-density.sh` + `npx jscpd`）在全项目统一检测，Plan 5 不单独检查。**

### Plan 5 特有验收项

| 验收项 | 检查命令 | 通过标准 |
|--------|----------|---------|
| Pipeline trait 无全局状态 | `grep -rn "static " src/storage/pipeline/` | 0 处有状态 static（原子计数器/常量除外） |
| TableHandle 可组合 | `cargo test --test table_composition_tests` | 全通过 |
| 核心存储模块无 static 依赖 | `cargo check --lib` | 零错误 |
| UnifiedLearner 挂载点存在 | 读 `src/executor/learner.rs` | trait 定义 + 至少 1 个实现 |
| 回归不退化 | `cargo test --lib` | 全通过（含 Plan 1/3/4 测试） |
| Clippy 零容忍 | `cargo clippy --all-targets -- -D warnings` | 零 warning |
| 文件长度（铁律 2） | `scripts/check-file-length.sh` | 核心逻辑 ≤400 行，数据结构 ≤600 行 |
