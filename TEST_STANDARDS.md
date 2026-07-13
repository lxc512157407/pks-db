# 项目测试组织标准

## 🏆 参考标准

本测试组织标准基于以下顶级开源Rust项目的最佳实践制定：
- [Rust标准库](https://github.com/rust-lang/rust) - Rust官方实现
- [Tokio异步框架](https://github.com/tokio-rs/tokio) - 异步运行时
- [Serde序列化库](https://github.com/serde-rs/serde) - 序列化框架

## 🎯 核心原则

### 1. 单元测试 vs 集成测试

**单元测试**：
- **位置**：`src/` 目录内
- **权限**：可访问私有接口 (`super::*`)
- **目的**：测试单个模块/函数的内部逻辑
- **运行速度**：快速（秒级）
- **责任**：测试私有方法和内部状态

**集成测试**：
- **位置**：`tests/` 目录
- **权限**：只能访问公共API (`use crate::*`)
- **目的**：测试多个模块协作的完整流程
- **运行速度**：较慢（分钟级）
- **责任**：测试公共API和模块间交互

### 2. 测试文件命名规范

**单元测试命名**：
- ✅ `{module}_tests.rs` - 模块单元测试
- ✅ `#[cfg(test)]` - 同文件内部测试
- ❌ ~~`round*_*_tests.rs`~~ - 避免按开发轮次命名
- ❌ ~~`bughunt*_*_tests.rs`~~ - 避免按bug狩猎命名

**集成测试命名**：
- ✅ `{feature}_integration.rs` - 功能集成测试
- ✅ `{scenario}_e2e.rs` - 端到端场景测试
- ✅ `{module}_boundary_tests.rs` - 边界条件测试（如需要）

### 3. 目录组织结构

```
pks-db/
├── src/
│   ├── storage/
│   │   ├── cache.rs
│   │   ├── cache_tests.rs          # 单元测试 ✅
│   │   ├── vector/
│   │   │   ├── hnsw.rs
│   │   │   ├── hnsw_tests.rs        # 单元测试 ✅
│   │   │   └── ...
│   │   └── ...
│   ├── executor/
│   │   ├── dispatch.rs
│   │   └── dispatch_tests.rs        # 单元测试 ✅
│   └── ...
├── tests/
│   ├── integration/                # 真正的集成测试
│   │   ├── storage_executor_integration.rs
│   │   ├── plugin_lifecycle_integration.rs
│   │   └── ...
│   ├── e2e/                       # 端到端测试
│   │   ├── full_query_flow.rs
│   │   └── transaction_flow.rs
│   └── benchmarks/                # 性能测试
│       └── performance_tests.rs
└── TEST_STANDARDS.md               # 本文档
```

## 📋 测试编写规范

### AAA三段式测试

所有测试应遵循AAA模式（Arrange-Act-Assert）：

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

### 测试命名规范

**测试函数命名**：
- ✅ `test_{module}_{feature}_{outcome}()` - 清晰描述测试内容
- ✅ `test_{功能}_{条件}_{预期}()` - 详细描述测试场景
- ❌ 避免过于简单的命名如 `test1()`, `test2()`

**示例**：
```rust
#[test]
fn test_cache_insert_when_duplicate_replaces_existing() {
    // 测试缓存插入重复键时替换现有值的场景
}

#[test]
fn test_vector_search_empty_returns_none() {
    // 测试向量搜索空索引返回None的场景
}
```

### 精确断言原则

**铁律16：精确断言**
- ✅ 使用具体的比较：`assert_eq!(result, expected_value)`
- ❌ 避免模糊断言：`assert!(result.is_some())`

**铁律17：断言独立性**
- ✅ 每个测试只验证一个行为
- ✅ 断言失败时应清楚指出问题所在
- ❌ 避免在一个测试中验证多个不相关的功能

### Import语句规范

**单元测试**：
```rust
// ✅ 正确：使用crate::
use crate::storage::cache::Cache;
use crate::storage::cache::tests::helpers;

// ❌ 错误：使用pks_db::
use pks_db::storage::cache::Cache;
```

**集成测试**：
```rust
// ✅ 正确：使用crate名
use pks_db::storage::StorageEngine;
use pks_db::executor::Executor;

// ❌ 错误：在集成测试中尝试访问私有接口
```

## 🚀 开发工作流

### 新功能开发

1. **编写代码时**：在源文件中使用`#[cfg(test)]`添加基础测试
2. **功能完成后**：创建`{module}_tests.rs`添加复杂测试场景
3. **跨模块测试**：在`tests/integration/`创建集成测试

### 修改现有代码

1. **运行相关测试**：`cargo test --package pks-db --lib {module}`
2. **验证影响范围**：确保所有测试通过
3. **新增测试**：为新逻辑添加测试用例

### 测试运行命令

```bash
# 运行所有单元测试
cargo test --package pks-db --lib

# 运行特定模块测试
cargo test --package pks-db --lib storage::cache

# 运行所有集成测试
cargo test --package pks-db --test integration

# 运行特定测试
cargo test --package pks-db --lib test_cache_insert

# 运行文档测试
cargo test --doc
```

## 📊 测试覆盖率目标

### 当前迁移成果

已成功迁移 **772个单元测试文件**到正确位置：
- storage: 588个
- crypto: 32个
- cache: 13个
- executor: 15个
- plugin: 8个
- engine: 10个
- protocol: 27个
- entity: 8个
- config: 10个
- cli: 9个
- monitoring: 1个
- mcp: 14个

### 覆盖率目标

**单元测试覆盖率**：
- 核心模块（storage, executor, plugin）：≥80%
- 重要模块（engine, protocol, crypto）：≥70%
- 辅助模块（config, cli, monitoring）：≥60%

**集成测试覆盖率**：
- 关键用户流程：100%
- 模块间交互：≥80%
- 边界条件：≥90%

## 🔄 持续改进

### 短期目标（1-2周）

- [ ] 完成剩余32个文件的import修复
- [ ] 清理tests/目录下的历史测试文件
- [ ] 更新CI/CD配置以适应新结构
- [ ] 团队培训和推广新标准

### 中期目标（1个月）

- [ ] 新代码默认使用`#[cfg(test)]`或`{module}_tests.rs`
- [ ] 重构集成测试到`tests/integration/`
- [ ] 建立测试覆盖率监控
- [ ] 创建测试模板和示例

### 长期目标（持续）

- [ ] 与顶级项目完全对齐
- [ ] 建立自动化测试质量检查
- [ ] 定期回顾和改进测试策略
- [ ] 保持与Rust社区最佳实践同步

## 📚 参考资源

- [Rust Book - Test Organization](https://doc.rust-lang.org/book/ch11-03-test-organization.html)
- [Rust标准库开发指南](https://github.com/rust-lang/std-dev-guide)
- [Tokio测试最佳实践](https://tokio.rs/#overview)

---

*文档版本: v1.0*  
*最后更新: 2024年7月13日*  
*维护者: 开发团队*