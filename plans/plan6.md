# Plan 6：插件化架构落地

> **目标**：把 PKS-DB 自身改造成插件化架构。DSQP、Bitcask、PAX、国密等核心模块都成为插件实现。
> **Tier**：Tier 1（当前必须做）
> **预计周期**：1.5-2 周

---

## 6.1 可并行关系

| 关系 | Plan |
|------|------|
| **可与本 Plan 并行执行** | Plan 9（测试）、Plan 10（文档/工具雏形） |
| **依赖本 Plan 完成后才能开始** | Plan 8 中需要插件扩展的修复 |
| **本 Plan 依赖的前置 Plan** | Plan 1（配置/错误）、Plan 5（正交化改造） |

---

## 6.2 步骤清单

### 6.2.1 目录与 trait 定义

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| P7.1 | 新建 `src/plugin/` 目录 | 新目录 | ⬜ | |
| P7.2 | 定义 `ProtocolPlugin` trait | `src/plugin/protocol.rs` | ⬜ | |
| P7.3 | 定义 `StorageEnginePlugin` trait | `src/plugin/storage.rs` | ⬜ | |
| P7.4 | 定义 `QueryOptimizerPlugin` trait | `src/plugin/optimizer.rs` | ⬜ | |
| P7.5 | 定义 `IndexPlugin` trait | `src/plugin/index.rs` | ⬜ | |
| P7.6 | 定义 `SecurityPlugin` trait | `src/plugin/security.rs` | ⬜ | |
| P7.7 | 定义 `ObservabilityPlugin` trait | `src/plugin/observability.rs` | ⬜ | |

### 6.2.2 注册机制

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| P7.8 | 实现 `PluginRegistry` | `src/plugin/registry.rs` | ⬜ | |
| P7.9 | 各层 registry 实现（Protocol/Storage/Optimizer/Index/Security/Observability） | `src/plugin/registry.rs` | ⬜ | |
| P7.10 | `PluginRegistry::with_defaults()` 注册核心插件 | `src/plugin/registry.rs` | ⬜ | |
| P7.22 | 插件版本冲突检测单元测试 | `src/plugin/registry.rs` | ⬜ | |

### 6.2.3 核心模块插件化改造

| 步骤 | 任务 | 文件 | 状态 | 完成日期 |
|------|------|------|------|----------|
| P7.11 | DSQP 协议实现 `DsqpProtocolPlugin` | `src/protocol/plugin.rs` | ⬜ | |
| P7.12 | Bitcask 实现 `BitcaskEnginePlugin` | `src/storage/bitcask/plugin.rs` | ⬜ | |
| P7.13 | PAX 实现 `PaxEnginePlugin` | `src/storage/pax_backend/plugin.rs` | ⬜ | |
| P7.14 | 国密实现 `SmCryptoPlugin` | `src/crypto/plugin.rs` | ⬜ | |
| P7.15 | `DsqpExecutor` 改为依赖 `PluginRegistry` | `src/executor/mod.rs` | ⬜ | |
| P7.16 | `PksConfig` 增加 `[plugins]` 配置段 | `src/config.rs` | ⬜ | |
| P7.17 | `PksDb::open_with_config` 初始化 registry | `src/engine.rs` | ⬜ | |

### 6.2.4 验证

| 步骤 | 任务 | 状态 | 完成日期 |
|------|------|------|----------|
| P7.18 | `cargo check --lib` 零错误 | ⬜ | |
| P7.19 | `cargo test --lib` 全通过 | ⬜ | |
| P7.20 | 编写插件注册/查询单元测试 | ⬜ | |
| P7.21 | 验证默认插件注册后行为不变 | ⬜ | |

---

## 6.3 验证命令

```bash
# 编译检查
cargo check --lib

# 插件注册测试
cargo test --lib plugin
cargo test --test plugin_registry_tests

# 全量回归
cargo test --lib
```

---

## 6.4 阻塞升级路径

| 阻塞条件 | 影响 |
|----------|------|
| `PluginRegistry` 未完成 | Plan 8 的任何新能力无法以插件形式接入 |
| 核心模块未插件化 | Plan 8 的 GPU/列存修复无法统一通过插件接口验证 |

---

## 6.5 输出物

- `src/plugin/` 完整目录
- `PluginRegistry` 实现
- DSQP/Bitcask/PAX/国密插件化
- 插件版本冲突检测

---

## 6.6 验收标准

### 通用铁律

所有代码必须符合 `.trae/rules/project_rules.md` 的 21 条铁律（含分组 A-G）。CI 通过即证明通用铁律达标，不在此重复。

**注释密度（铁律 21）和代码重复度（铁律 22）由 Plan 7 的 CI 脚本（`scripts/check-comment-density.sh` + `npx jscpd`）在全项目统一检测，Plan 6 不单独检查。**

### Plan 6 特有验收项

| 验收项 | 检查命令 | 通过标准 |
|--------|----------|---------|
| PluginRegistry 可加载/卸载 | `cargo test --test plugin_registry_tests` | 全通过 |
| 插件版本冲突检测 | `cargo test --test plugin_version_conflict_tests` | 冲突场景返回 PksError |
| 核心模块插件化改造 | `cargo check --lib` | 零错误 |
| 回归不退化 | `cargo test --lib` | 全通过（含 Plan 1/3/4/5 测试） |
| Clippy 零容忍 | `cargo clippy --all-targets -- -D warnings` | 零 warning |
| 文件长度（铁律 2） | `scripts/check-file-length.sh` | 核心逻辑 ≤400 行，数据结构 ≤600 行 |
| 插件 trait 有文档注释（铁律 21） | 读 `src/plugin/` | 每个 pub trait/struct 有 `///` |
