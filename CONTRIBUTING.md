# Contributing to PKS-DB

感谢你对 PKS-DB 的贡献兴趣！PKS-DB 是一款专为 AI Agent 设计的嵌入式数据库，直接执行 DSQP 声明式 JSON 协议，内置国密全栈加密、向量检索、全文检索与 Saga 事务。本文档帮助你快速参与开发。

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
git clone https://gitee.com/lxc.com/pks-db.git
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
