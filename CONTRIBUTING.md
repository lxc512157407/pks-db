# 贡献指南（Contributing Guidelines）

**版本**：v1.0
**最后更新**：2026-07-16
**适用范围**：PKS-DB所有贡献者

---

## 📢 如何贡献（How to Contribute）

### 贡献方式（Ways to Contribute）

**比顶级项目更详细的贡献方式**（比Rust更严格）：

1. ✅ **报告Bug**：[提交Issue](https://github.com/pks-db/pks-db/issues/new?template=bug_report)
2. ✅ **建议功能**：[提交RFC](https://github.com/pks-db/pks-db/discussions/new)
3. ✅ **提交代码**：[提交PR](https://github.com/pks-db/pks-db/pulls)
4. ✅ **改进文档**：[提交文档PR](https://github.com/pks-db/pks-db/pulls)
5. ✅ **帮助他人**：回答Issue、Discord问题
6. ✅ **组织活动**：组织meetup、演讲、workshop

**比顶级项目更严格**：
- 6种贡献方式（Rust: 4种）
- 组织活动（大多数: 无）

---

## 🐛 报告Bug（Reporting Bugs）

### Bug报告模板（Bug Report Template）

**比顶级项目更详细的模板**（比Rust更严格）：

```yaml
name: Bug Report
about: 报告PKS-DB的问题
title: '[Bug] '
labels: bug
assignees: ''

---

### Bug描述（Bug Description）

简短描述bug（2-3句话）。

### 复现步骤（Steps to Reproduce）

1. 步骤1
2. 步骤2
3. 步骤3

### 期望行为（Expected Behavior）

描述期望的行为。

### 实际行为（Actual Behavior）

描述实际的行为。

### 环境信息（Environment）

- PKS-DB版本：
- 操作系统：
- Rust版本：
- CPU架构：
- 内存大小：

### 日志（Logs）

提供相关日志（如有）。

### 附加信息（Additional Information）

提供其他有助于解决问题的信息。
```

**比顶级项目更严格**：
- 强制环境信息（Rust: 可选）
- 强制日志（Rust: 可选）

---

## ✨ 建议功能（Suggesting Features）

### 功能建议流程（Feature Proposal Process）

**比顶级项目更详细的流程**（比Rust更严格）：

#### 步骤1：搜索现有RFC（1分钟）
- [ ] 在`docs/rfcs/`中搜索
- [ ] 在GitHub Discussions中搜索
- [ ] 确认无重复

#### 步骤2：创建Discussion（5分钟）
- [ ] 创建GitHub Discussion
- [ ] 使用`RFC Proposal`模板
- [ ] 说明动机和目标

#### 步骤3：收集反馈（1-2周）
- [ ] 等待社区反馈
- [ ] 至少5个支持回复
- [ ] 至少1名核心团队成员支持

#### 步骤4：创建RFC（如重大变更）
- [ ] 遵循RFC流程（见`docs/rfcs/0001-rfc-process.md`）
- [ ] 提供详细技术方案
- [ ] 提供性能影响分析

**比顶级项目更严格**：
- 4步流程（Rust: 2步）
- 强制搜索（Rust: 不强制）
- 强制5个支持（Rust: 不强制）

---

## 🔧 提交代码（Submitting Code）

### 开发流程（Development Workflow）

**比顶级项目更详细的流程**（比Rust更严格）：

#### 步骤1：Fork并Clone（5分钟）

```bash
# Fork PKS-DB仓库
# https://github.com/pks-db/pks-db/fork

# Clone你的fork
git clone https://github.com/<your-username>/pks-db.git
cd pks-db

# 添加上游仓库
git remote add upstream https://github.com/pks-db/pks-db.git
```

#### 步骤2：创建分支（1分钟）

```bash
# 从upstream拉取最新
git fetch upstream
git checkout upstream/master

# 创建功能分支
git checkout -b <feature-branch-name>
```

**分支命名规范**（比顶级项目更严格）：
- ✅ `fix/<issue-id>-<short-desc>`（bug修复）
- ✅ `feat/<short-desc>`（新功能）
- ✅ `docs/<short-desc>`（文档更新）
- ✅ `test/<short-desc>`（测试更新）
- ✅ `perf/<short-desc>`（性能优化）
- ✅ `refactor/<short-desc>`（重构）

**比顶级项目更严格**：
- 6种分支类型（大多数: 3种）
- 强制issue关联（大多数: 不强制）

#### 步骤3：开发（数小时-数周）

**开发要求**（比顶级项目更严格）：
- [ ] 遵循代码规范（见下方）
- [ ] 添加单元测试（测试覆盖率>90%）
- [ ] 添加文档注释
- [ ] 更新相关文档（如需要）
- [ ] 通过`clippy`检查（0警告）
- [ ] 通过`rustfmt`格式化
- [ ] 通过所有CI检查

**比顶级项目更严格**：
- 7项要求（Rust: 4项）
- 90%测试覆盖率（Rust: 不强制）

#### 步骤4：测试（5分钟）

```bash
# 运行所有测试（重型基准/诊断脚本默认不编译，低配机友好）
cargo test --all

# 运行特定测试
cargo test --test <test-name>

# 运行CI预检
just ci-full
```

**构建分层**（2026-08-20 起）：bin/example/test 全部显式注册并按
`required-features` 门控——重型目标需 `--features manual-bench`（诊断类
另需 `sql-full`）才编译，默认 `cargo test` 只编 4 bin + 500 个测试目标。
新增测试文件不会被自动收录进默认集合（`[[test]]` 显式注册才进）；
性能/诊断脚本请注册到 `manual-bench` 门控下，正确性测试注册为默认。
快速迭代用 `just test-fast`（release-fast 档：无 LTO + 16 codegen-units +
增量编译）。详阅 `benches/reports/build_profile_report.md`。

**比顶级项目更严格**：
- 强制`just ci-full`（大多数: 不强制）

#### 步骤5：提交（1分钟）

```bash
# 添加文件
git add <files>

# 提交（遵循commit规范）
git commit -m "feat(<scope>): <subject>

<body>

<footer>
Closes #<issue-id>
Co-Authored-By: Claude <noreply@anthropic.com>
"
```

**Commit规范**（比顶级项目更详细）：
- **feat**: 新功能
- **fix**: bug修复
- **docs**: 文档更新
- **test**: 测试更新
- **perf**: 性能优化
- **refactor**: 重构
- **style**: 代码格式（不影响功能）
- **chore**: 构建/工具更新

**比顶级项目更严格**：
- 8种类型（大多数: 5种）
- 强制footer（大多数: 不强制）

#### 步骤6：Push并创建PR（2分钟）

```bash
# Push到你的fork
git push origin <feature-branch-name>

# 在GitHub上创建PR
# https://github.com/pks-db/pks-db/compare/<feature-branch-name>
```

**PR模板**（比顶级项目更详细）：

```yaml
name: Pull Request
about: 提交代码到PKS-DB
title: '[<type>] <subject>'
labels: ''

---

### 描述（Description）

描述PR的目的和实现方式。

### 变更类型（Type of Change）

- [ ] Bug修复（非破坏性变更）
- [ ] 新功能（非破坏性变更）
- [ ] 破坏性变更（需要更新版本号）
- [ ] 文档更新
- [ ] 性能优化
- [ ] 代码重构

### 测试（Testing）

- [ ] 添加了单元测试
- [ ] 添加了集成测试
- [ ] 所有测试通过（`cargo test --all`）
- [ ] 测试覆盖率>90%

### 检查（Checklist）

- [ ] 代码通过`clippy`检查（0警告）
- [ ] 代码通过`rustfmt`格式化
- [ ] 代码遵循代码规范
- [ ] 添加了文档注释
- [ ] 更新了相关文档
- [ ] 通过所有CI检查（`just ci-full`）

### 相关Issue（Related Issues）

Closes #<issue-id>
Related to #<issue-id>

### CoAuthored-By（如适用）

Co-Authored-By: <name> <email>
```

**比顶级项目更严格**：
- 强制测试覆盖率（大多数: 不强制）
- 强制CI检查（大多数: 不强制）

---

## 📖 代码规范（Code Style Guidelines）

### Rust代码规范（Rust Code Style）

**比顶级项目更详细的规范**（比Rust更严格）：

#### 1. 命名规范（Naming Conventions）

| 类型 | 规范 | 示例 |
|------|------|------|
| **Struct** | `PascalCase` | `PaxTable` |
| **Enum** | `PascalCase` | `StorageEngine` |
| **Function** | `snake_case` | `create_table` |
| **Variable** | `snake_case` | `table_count` |
| **Constant** | `SCREAMING_SNAKE_CASE` | `MAX_TABLE_SIZE` |
| **Lifetime** | 短小写 | `'a`, `'de` |
| **Type Parameter** | `PascalCase` | `T`, `K`, `V` |

#### 2. 文档注释（Documentation Comments）

**公共API必须包含**（比顶级项目更多）：
- [ ] **功能描述**：简短描述功能（1-2句话）
- [ ] **参数说明**：`/// - \`param\`: 参数说明`
- [ ] **返回值说明**：`/// # Returns`
- [ ] **错误说明**：`/// # Errors`
- [ ] **示例**：`/// # Examples`
- [ ] **Panics说明**：`/// # Panics`（如可能panic）
- [ ] **安全说明**：`/// # Safety`（如unsafe代码）
- [ ] **性能说明**：`/// # Performance`（如性能敏感）

#### 3. 错误处理（Error Handling）

**使用Result**（比顶级项目更严格）：
- [ ] 所有可能失败的函数必须返回`Result<T, E>`
- [ ] 使用自定义错误类型（而非`String`）
- [ ] 实现`Display`和`Error` trait
- [ ] 提供错误上下文（使用`anyhow::Context`或`thiserror`）

#### 4. 测试规范（Testing Guidelines）

**测试覆盖率**：
- [ ] 单元测试覆盖率>90%
- [ ] 所有公共API必须有测试
- [ ] 所有错误路径必须有测试

**测试AAA模式**：
```rust
#[test]
fn test_create_table_success() {
    // Arrange（准备）
    let mut db = PaxTable::new();
    let table_name = "test_table";

    // Act（执行）
    let result = db.create_table(table_name);

    // Assert（断言）
    assert!(result.is_ok());
}
```

#### 5. 性能敏感代码（Performance-Sensitive Code）

**必须包含**：
- [ ] **性能注释**：说明算法复杂度
- [ ] **基准测试**：添加Criterion benchmark
- [ ] **优化说明**：说明为何这样优化

#### 6. 插件优先（Plugin-First）—— 强制开发范式

> **这是 PKS-DB 的核心开发规范，不是建议。** 详见 [architecture.md §3.6](docs/architecture.md)。

PKS-DB 的钩子管道（[`src/hooks/`](src/hooks/)：`PksHook` trait 10 挂载点 + `HookRegistry`）已建好。**任何横切能力（访问记录、权限、审计、热区、加密、脱敏、CDC、监控……）默认按插件开发，挂到挂载点，而不是写进主路径。**

**新功能 PR 必须回答**：
- [ ] **这功能能做成 `PksHook` 插件挂载吗？** 能 → 走插件路径（override 关心的挂载点方法，注册进 `HookRegistry`）。
- [ ] **如果写进了主路径（`leader_dml`/`dispatch_sm9`/executor），为什么不能做成插件？** 答不上来就回退重做成插件。
- [ ] **主路径是否 import 了具体插件类型？** 禁止——主路径只认 `HookRegistry`，不认任何 `XxxHook`。

**三步法**：
1. 功能逻辑写成 `PksHook` 实现（override 关心方法，其余继承默认 noop）
2. 在 builder / 配置里注册进 `HookRegistry`（安装即挂载，不安装即不存在）
3. 同一挂载点可多插件组合（按注册顺序执行）

**已有插件先例**：`AccessLogHook`(on_access) / `AuthzHook`·`FreshnessHook`(before_gate) / `HotRegionHook`·`AuditValueHook`(after_wal) / `RaftFlowHook`(on_batch)。详见 `src/hooks/adapters.rs`。

**禁止的反模式**：把横切逻辑散写到主路径每个分支（这就是钩子要消除的）；让主路径依赖具体插件类型；插件绕过挂载点直接改主路径状态。

---

## 📝 CLA（Contributor License Agreement）

### CLA要求（CLA Requirement）

**CLA目的**：
- ✅ 保护项目知识产权
- ✅ 明确贡献许可
- ✅ 保护贡献者和项目

**CLA类型**：
- ✅ **个人CLA**：个人贡献者签署
- ✅ **公司CLA**：公司员工贡献，公司签署

**CLA签署流程**：

#### 方式1：手动签署（如需要）

**个人CLA**：
- [ ] 阅读个人CLA
- [ ] 签署PR comment：`I have read the CLA and agree to the terms`
- [ ] 等待CLA bot确认

**公司CLA**：
- [ ] 阅读公司CLA
- [ ] 公司授权代表签署
- [ ] 等待CLA bot确认

#### 方式2：自动签署（推荐）

**自动签署触发条件**：
- ✅ GitHub账号已验证邮箱
- ✅ 首次贡献自动CLA
- ✅ 后续贡献自动CLA

**比顶级项目更严格**：
- 强制CLA（大多数CoC: 无）
- 公司CLA（大多数: 无）

---

## 📊 贡献统计（Contribution Statistics）

### 贡献者排行榜（Contributor Leaderboard）

**比顶级项目更详细**：

| 排名 | 贡献者 | PR数 | Issue数 | 代码行数 | 文档数 |
|------|--------|------|---------|---------|--------|
| 1 | - | - | - | - | - |
| 2 | - | - | - | - | - |

**比顶级项目更严格**：
- 5项指标（大多数: 2项）
- 每月更新（大多数: 季度）

---

## 📚 相关资源

### 文档

- [RFC流程](docs/rfcs/0001-rfc-process.md) - RFC流程
- [行为准则](CODE_OF_CONDUCT.md) - 社区行为准则
- [测试规范](docs/TEST_STANDARDS.md) - 测试规范

### 工具

- `just ci-full` - 完整CI预检
- `cargo test` - 运行测试
- `cargo clippy` - 代码检查
- `cargo fmt` - 代码格式化

### 外部参考

- [Rust Contributing](https://rust-lang.github.io/rust-project-guide/contributing.html)
- [Linux Contributing](https://www.kernel.org/doc/html/latest/process/submitting-patches.html)
- [PostgreSQL Contributing](https://wiki.postgresql.org/wiki/Submitting_a_Patch)

---

**最后更新**：2026-07-16
**版本**：v1.0
**状态**：✅ Active（每季度审查）
**下次审查**：2026-10-16

**感谢你的贡献！** 🎉

---

## 项目概述

PKS-DB 是纯 Rust 编写的嵌入式数据库，核心特点是零 SQL 开销（DSQP 协议直译执行）、自研 Bitcask + PAX 双引擎、国密 SM2/SM3/SM4/SM9 全栈加密、HNSW 向量检索和 BM25 全文检索。它面向 AI Agent 场景设计，通过 C ABI 支持多语言 FFI 调用。

---

## 开发环境搭建

### 1. 工具链

项目使用 **Rust Edition 2024**，要求 **Rust 1.85.0 或更高版本**（Edition 2024 在 1.85 稳定）。工具链由 `rust-toolchain.toml` 锁定为 `stable`（含 `clippy` 和 `rustfmt` 组件）：

```bash
# 安装 Rust（如果尚未安装）
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh

# Clone 仓库
git clone https://github.com/lxc512157407/pks-db.git
cd pks-db

# rust-toolchain.toml 会自动选择 stable + clippy + rustfmt
```

### 2. 编译验证

```bash
cargo check --all-targets          # 全量编译检查
cargo build --release              # 发布构建
```

### 3. 可选工具

```bash
cargo install cargo-audit          # 漏洞扫描
cargo install cargo-deny           # 许可证/禁用 crate 检查
cargo install cargo-semver-checks  # API 兼容性检查
cargo install cargo-fuzz           # Fuzz 测试（需 nightly）
```

### 4. 本地预检

安装 [just](https://github.com/casey/just) 后，一行命令完成所有预检：

```bash
just ci    # 等价于 CI 流水线的全部检查
```

详见 [`justfile`](justfile)。

---

## 测试组织标准

PKS-DB 遵循**顶级开源Rust项目**（Rust标准库、Tokio、Serde）的测试组织最佳实践。

### 单元测试 vs 集成测试

| 类型 | 位置 | 权限 | 目的 | 命名规范 |
|------|------|------|------|----------|
| **单元测试** | `src/` 目录 | 可访问私有接口 | 测试单个模块内部逻辑 | `{module}_tests.rs` |
| **集成测试** | `tests/` 目录 | 只能访问公共API | 测试多模块协作 | `{feature}_integration.rs` |

### 测试文件组织结构

```
pks-db/
├── src/
│   ├── storage/
│   │   ├── cache.rs
│   │   ├── cache_tests.rs          # 单元测试 ✅
│   │   └── ...
│   ├── executor/
│   │   ├── dispatch.rs
│   │   └── dispatch_tests.rs        # 单元测试 ✅
│   └── ...
├── tests/
│   ├── integration/                # 真正的集成测试
│   ├── e2e/                       # 端到端测试
│   └── benchmarks/                # 性能测试
└── TEST_STANDARDS.md               # 详细测试规范
```

### 测试编写规范

**AAA三段式测试**（铁律 17）：
```rust
#[test]
fn test_cache_insert_retrieves_value() {
    // Arrange: 准备测试数据和环境
    let mut cache = Cache::new(10);
    let key = "test_key";
    let value = b"test_value";
    
    // Act: 执行被测试的操作
    cache.insert(key, value);
    
    // Assert: 验证结果符合预期
    assert_eq!(cache.get(key), Some(value));
}
```

**Import语句规范**：
- 单元测试使用：`use crate::module::;`
- 集成测试使用：`use pks_db::module::;`

### 测试运行命令

```bash
# 运行所有单元测试
cargo test --package pks-db --lib

# 运行特定模块测试
cargo test --package pks-db --lib storage::cache

# 运行所有集成测试
cargo test --package pks-db --test integration
```

*详细测试规范请参阅 [`TEST_STANDARDS.md`](docs/TEST_STANDARDS.md)*

| 类型 | 位置 | 权限 | 目的 | 命名规范 |
|------|------|------|------|----------|
| **单元测试** | `src/` 目录 | 可访问私有接口 | 测试单个模块内部逻辑 | `{module}_tests.rs` |
| **集成测试** | `tests/` 目录 | 只能访问公共API | 测试多模块协作 | `{feature}_integration.rs` |

### 测试文件组织结构

```
pks-db/
├── src/
│   ├── storage/
│   │   ├── cache.rs
│   │   ├── cache_tests.rs          # 单元测试 ✅
│   │   └── ...
│   ├── executor/
│   │   ├── dispatch.rs
│   │   └── dispatch_tests.rs        # 单元测试 ✅
│   └── ...
├── tests/
│   ├── integration/                # 真正的集成测试
│   ├── e2e/                       # 端到端测试
│   └── benchmarks/                # 性能测试
└── TEST_STANDARDS.md               # 详细测试规范
```

### 测试编写规范

**AAA三段式测试**（铁律 17）：
```rust
#[test]
fn test_cache_insert_retrieves_value() {
    // Arrange: 准备测试数据和环境
    let mut cache = Cache::new(10);
    let key = "test_key";
    let value = b"test_value";
    
    // Act: 执行被测试的操作
    cache.insert(key, value);
    
    // Assert: 验证结果符合预期
    assert_eq!(cache.get(key), Some(value));
}
```

**Import语句规范**：
- 单元测试使用：`use crate::module::;`
- 集成测试使用：`use pks_db::module::;`

### 测试运行命令

```bash
# 运行所有单元测试
cargo test --package pks-db --lib

# 运行特定模块测试
cargo test --package pks-db --lib storage::cache

# 运行所有集成测试
cargo test --package pks-db --test integration
```

*详细测试规范请参阅 [`TEST_STANDARDS.md`](docs/TEST_STANDARDS.md)*

---


## 项目概述

PKS-DB 是纯 Rust 编写的嵌入式数据库，核心特点是零 SQL 开销（DSQP 协议直译执行）、自研 Bitcask + PAX 双引擎、国密 SM2/SM3/SM4/SM9 全栈加密、HNSW 向量检索和 BM25 全文检索。它面向 AI Agent 场景设计，通过 C ABI 支持多语言 FFI 调用。

---

## 开发环境搭建

### 1. 工具链

项目使用 **Rust Edition 2024**，要求 **Rust 1.85.0 或更高版本**（Edition 2024 在 1.85 稳定）。工具链由 `rust-toolchain.toml` 锁定为 `stable`（含 `clippy` 和 `rustfmt` 组件）：

```bash
# 安装 Rust（如果尚未安装）
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh

# Clone 仓库
git clone https://github.com/lxc512157407/pks-db.git
cd pks-db

# rust-toolchain.toml 会自动选择 stable + clippy + rustfmt
```

### 2. 编译验证

```bash
cargo check --all-targets          # 全量编译检查
cargo build --release              # 发布构建
```

### 3. 可选工具

```bash
cargo install cargo-audit          # 漏洞扫描
cargo install cargo-deny           # 许可证/禁用 crate 检查
cargo install cargo-semver-checks  # API 兼容性检查
cargo install cargo-fuzz           # Fuzz 测试（需 nightly）
```

### 4. 本地预检

安装 [just](https://github.com/casey/just) 后，一行命令完成所有预检：

```bash
just ci    # 等价于 CI 流水线的全部检查
```

详见 [`justfile`](justfile)。

---

## 28 条工程铁律

PKS-DB 遵循 **28 条工程铁律**，完整定义见 [`.trae/rules/project_rules.md`](.trae/rules/project_rules.md)。以下为分组速查摘要，不在此重复全部条款。

### 核心规则速查

| 规则 | 说明 |
|---

## 代码风格要求

### 文件与函数长度

| 类型 | 限制 | 自动化检查 |
|---

## Git 工作流

### 分支命名

```
feat/<简短描述>      # 新功能
fix/<bug描述>        # Bug 修复
docs/<文档描述>      # 文档变更
refactor/<重构描述>  # 代码重构
test/<测试描述>      # 测试补充
chore/<杂项描述>     # 构建/依赖/配置等
```

### 提交规范

使用 [Conventional Commits](https://www.conventionalcommits.org/) 格式：

```
feat: 新增向量搜索 IVF-PQ 引擎
fix: 修复 SM2 签名重试逻辑边界条件
refactor: 拆分 executor/mod.rs 到子模块
test: 补充 tokenizer 模块边界测试
docs: 更新 CONTRIBUTING.md 铁律数量
chore: 升级 dashmap 到 6.0
```

可选 scope：`feat(vector): ...`、`fix(crypto): ...`

### 工作流

```
1. Fork 仓库
2. 从 main 创建分支：git checkout -b feat/your-feature
3. 开发并提交（Conventional Commits 格式）
4. 本地预检：just ci
5. 推送分支：git push origin feat/your-feature
6. 创建 Pull Request，填写自检清单
7. 等待 CI 全绿 + Code Review
8. 合并后删除分支
```

---

## 测试要求

### 测试分离（铁律 16）

| 测试类型 | 位置 | 条件 |
|---

## CI 门禁

PKS-DB CI 流水线由 **4 个 workflow** 组成，覆盖跨平台编译、性能回归、API 稳定性和安全审计。

### Workflow 总览

| Workflow | 文件 | 触发 | 说明 |
|---

## PR 流程

1. **Fork & Branch**：从 `main` 创建 `feat/`、`fix/`、`docs/` 等前缀分支
2. **开发**：遵循 26 条铁律，写代码前查余量（铁律 15）
3. **本地预检**：`just ci` 全部通过
4. **创建 PR**：填写 PR 模板自检清单
5. **CI 全绿**：等待 GitHub Actions 全部通过
6. **Code Review**：至少一位 reviewer 审核通过
7. **合并**：Squash merge 到 `main`，分支自动删除

### PR 审查维度（铁律 11）

- **正确性**：逻辑正确、边界覆盖、错误处理完整
- **可维护性**：命名清晰、注释充分（铁律 21）、无重复代码（铁律 22）
