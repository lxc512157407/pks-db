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


## 28 条工程铁律

PKS-DB 遵循 **28 条工程铁律**，完整定义见 [`.trae/rules/project_rules.md`](.trae/rules/project_rules.md)。以下为分组速查摘要，不在此重复全部条款。

### 核心规则速查

| 规则 | 说明 |
|---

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
|---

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
|
| 文件长度 | 核心逻辑文件 ≤ 400 行；纯数据结构/枚举文件 ≤ 600 行（铁律 2） |
| 函数长度 | ≤ 50 行 **AND** 圈复杂度 ≤ 10（铁律 3） |
| 错误处理 | 使用 `PksResult<T>`，禁止 `unwrap()` / `panic!()`（铁律 1） |
| 禁止重复造轮子 | 实现新功能前先搜索是否已有实现（铁律 1） |
| 写代码前查余量 | 文件 ≥ 320 行（400 的 80%）或函数 ≥ 40 行时先拆分再加逻辑（铁律 15） |
| 代码重复度 | >3 处相似代码必须提取公共函数（铁律 22） |
| 注释密度 | 算法/业务函数必须有"为什么"注释，4 层注释体系（铁律 21） |
| 错误链 | Display 用户友好 + Debug 完整链路 + 实现 `source()`（铁律 19） |
| 环境变量覆盖 | `PKS_*` 前缀可覆盖 TOML 配置（铁律 20） |
| 插件命名 | `Plugin::name()` 必须为 `<category>:<vendor>.<name>` 格式（铁律 25） |
| 测试分离 | 集成测试放 `tests/`，私有单元测试可内嵌但 ≤ 30%（铁律 16） |
| 测试编写 | AAA 模板（Arrange-Act-Assert），行为描述命名（铁律 17） |
| CI 自动化 | 所有验收标准必须有对应的 CI 检查脚本（铁律 18） |
| 功能保全 | 重构前先建立基线 + golden test，功能保留率 100%（铁律 23） |

### 铁律分组

| 组 | 铁律编号 | 主题 |
|---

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
-|---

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
-|---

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
|
| A 编码 | 2, 3, 21, 22 | 文件/函数长度、注释密度、代码重复度 |
| B 预防 | 15 | 写代码前查余量 |
| C 流程 | 5, 6, 7, 24 | 备份、拆分验证、持久化验证、全量编译 |
| D 修复 | 8, 9, 10, 12, 13, 23 | 全局修复、真正修复、死代码调查、假修复红线、审计诚实、功能保全 |
| E 审查 | 11, 18 | 代码审查双维度、CI 自动化 |
| F 测试 | 16, 17 | 测试分离、测试编写规范 |
| G 工程 | 1, 14, 19, 20, 25, 26, 28 | 二进制优先、智能适配器、错误链、环境变量、插件命名、IDE 写入验证、根目录整洁 |
| H 测试 | 29 | 测试闭环完整性（覆盖率→加固→变异→模糊） |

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


## 代码风格要求

### 文件与函数长度

| 类型 | 限制 | 自动化检查 |
|---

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
|---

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
|---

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
--|
| 核心逻辑文件 | ≤ 400 行 | `bash scripts/check-file-length.sh` |
| 纯数据结构/枚举文件 | ≤ 600 行 | 同上 |
| 函数行数 | ≤ 50 行 | `pwsh scripts/check-function-complexity.ps1` |
| 函数圈复杂度 | ≤ 10 | `clippy.toml`（`cognitive-complexity-threshold = 10`） |

### 写代码前先查余量（铁律 15）

新增功能前必须检查目标文件行数：

- 核心逻辑文件 ≥ 320 行（400 的 80%）→ 先拆分再加代码
- 纯数据结构文件 ≥ 480 行（600 的 80%）→ 先拆分再加代码
- 函数 ≥ 40 行（50 的 80%）→ 先提取子函数再加逻辑

### 格式化与 Lint

```bash
cargo fmt                          # 自动格式化
cargo fmt --check                  # 检查格式（CI 阻断）
cargo clippy --all-targets -- -D warnings   # Clippy 零容忍（CI 阻断）
```

`clippy.toml` 配置了 `cognitive-complexity-threshold = 10`（铁律 3）。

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


## 测试要求

### 测试分离（铁律 16）

| 测试类型 | 位置 | 条件 |
|---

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
|---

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
|---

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
|
| 集成测试 | `tests/<module>_tests.rs` | 必须放此处 |
| 私有单元测试 | `src/` 内嵌 `#[cfg(test)]` | 仅测私有函数、不依赖外部资源、≤ 正式代码行数 30% |
| Benchmark | `benches/` | 标准位置 |
| 密码学 KAT | `tests/<algo>_kat_tests.rs` | 独立文件，对照国标向量 |

### 测试编写规范（铁律 17）

- **AAA 模板**：每个测试分为 Arrange（构造）、Act（执行）、Assert（断言）三段，用空行分隔
- **行为描述命名**：用 `<被测对象>_<预期行为>[_<条件>]`，禁止 `test_xxx` 前缀
- **精确断言**：使用 `assert_eq!` 或带消息的 `assert!`，禁止 `assert!(true)`
- **独立性**：每个测试独立构造 fixture，禁止测试间共享可变状态
- **无工作目录依赖**：用 `env!("CARGO_MANIFEST_DIR")` 或 `tempfile::tempdir()`

示例：

```rust
/// 验证配置保留合法零值（bm25.b = 0.0 不被丢弃）
#[test]
fn config_preserves_zero_bm25_b() {
    // Arrange
    let tmp = tempfile::tempdir().expect("创建临时目录失败");
    let path = tmp.path().join("test.toml");
    std::fs::write(&path, "[bm25]\nk1 = 2.0\nb = 0.0\n").expect("写入失败");

    // Act
    let cfg = PksConfig::load(&path).expect("加载失败");

    // Assert
    assert!(
        (cfg.bm25.b - 0.0).abs() < f32::EPSILON,
        "bm25.b 应保留零值，实际为 {}",
        cfg.bm25.b
    );
}
```

### 密码学测试要求

- 每个密码学算法必须有 KAT（Known Answer Test）
- 至少 2 组国标测试向量
- 修复 Bug 必须附带回归测试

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


## CI 门禁

PKS-DB CI 流水线由 **4 个 workflow** 组成，覆盖跨平台编译、性能回归、API 稳定性和安全审计。

### Workflow 总览

| Workflow | 文件 | 触发 | 说明 |
|---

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
-|---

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
|---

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
|---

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
|
| **CI** | [`ci.yml`](.github/workflows/ci.yml) | push/PR | 跨平台矩阵（Linux/Windows/macOS）：fmt + clippy + test + 质量脚本 |
| **Benchmark** | [`benchmark.yml`](.github/workflows/benchmark.yml) | push main | criterion 性能基准回归检测（>20% 下降即 failure） |
| **API Stability** | [`api-stability.yml`](.github/workflows/api-stability.yml) | push/PR | cargo-semver-checks API 兼容性 + 公开 API 文档覆盖 |
| **Security Audit** | [`security-audit.yml`](.github/workflows/security-audit.yml) | push/PR + 每周定时 | cargo-audit 漏洞 + cargo-deny 许可证 + unsafe 审计 |

### CI 门禁（必须通过）

跨平台矩阵在 Linux / Windows / macOS 三平台运行。macOS 禁用 GPU feature（`--no-default-features`，无 Vulkan）。

| 门禁 | 命令 | 说明 |
|---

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
|---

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
|---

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
|
| 格式化 | `cargo fmt --check` | 格式必须符合 rustfmt 标准 |
| Clippy | `cargo clippy --all-targets -- -D warnings` | 零 warning 零容忍 |
| 编译 | `cargo check --all-targets` | 全量编译通过 |
| 测试 | `cargo test --all-targets` | 全量测试通过 |
| 文件长度 | `bash scripts/check-file-length.sh` | 铁律 2 自动检查 |
| 测试比例 | `bash scripts/check-test-ratio.sh` | 铁律 16 自动检查 |
| 注释密度 | `bash scripts/check-comment-density.sh` | 铁律 21 自动检查 |
| 插件命名 | `bash scripts/check-plugin-naming.sh` | 铁律 25 自动检查 |

### API 稳定性门禁

| 门禁 | 工具 | 说明 |
|---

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
|---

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
|---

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
|
| SemVer 兼容 | `cargo-semver-checks` | 检测公开 API 破坏性变更（参数/返回值/trait/类型） |
| 文档覆盖 | `cargo doc --no-deps` | 所有 `pub` 项必须有 `///` 文档注释（零 warning） |

详见 [API 稳定性策略](docs/stability.md)。

### 安全审计门禁

| 门禁 | 工具 | 说明 |
|---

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
|---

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
|---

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
|
| 依赖漏洞 | `cargo audit` | RustSec 公告数据库扫描（305+ 依赖） |
| 许可证合规 | `cargo deny check licenses` | 检查 `deny.toml` 白名单 |
| 禁用 crate | `cargo deny check bans` | 重复版本/禁用 crate 检测 |
| unsafe 审计 | grep 统计 | unsafe 关键字分布追踪 |

### 本地预检

提交前在本地跑通，避免 CI 反复失败：

```bash
# 推荐方式（justfile）
just ci               # CI 等价预检
just security         # 安全扫描套件
just semver           # SemVer 兼容性检查
just release-check    # 发布前完整检查（ci + security + semver + doc）

# 或手动逐项
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
cargo audit
cargo deny check
```

常见 CI 工具链问题排查见 [FAQ Q27-Q32](FAQ.md#ci-与工具链)。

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
