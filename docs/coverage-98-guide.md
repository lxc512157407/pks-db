# 📈 98%代码覆盖率提升指南

## 🎯 目标

本项目要求 **98%代码覆盖率**，这是企业级严格标准，远超顶级开源项目要求（大部分项目没有硬性覆盖率门槛）。

## 📊 当前覆盖率状态

### 查看覆盖率报告

```bash
# 本地生成覆盖率报告
cargo llvm-cov --html --output-dir coverage_report

# 在浏览器中查看
open coverage_report/index.html  # macOS
xdg-open coverage_report/index.html  # Linux
start coverage_report/index.html  # Windows
```

### CI中的覆盖率检测

- **收集阶段**：`coverage` job自动收集覆盖率数据
- **门槛检查**：自动检测覆盖率是否≥98%（**阻断CI**）
- **回归检测**：检测覆盖率是否下降>1%

## 🔧 提升覆盖率的工具

### 1. cargo-llvm-cov（主力工具）

```bash
# 安装
cargo install cargo-llvm-cov

# 生成HTML报告（推荐）
cargo llvm-cov --html --output-dir coverage_report

# 生成JSON报告（CI使用）
cargo llvm-cov --json --output-path coverage.json

# 只查看特定模块的覆盖率
cargo llvm-cov --package pks-db --lib

# 排除测试文件（避免污染分母）
cargo llvm-cov --ignore-filename-regex '(_tests|_test)\.rs$'
```

### 2. tarpaulin（备选工具）

```bash
# 安装
cargo install cargo-tarpaulin

# 运行
cargo tarpaulin --out Html --output-dir coverage_report
```

## 📋 提升覆盖率的策略

### 阶段1：识别未覆盖代码（优先级最高）

```bash
# 1. 查看覆盖率报告，找出红色区域（未覆盖行）
# 在HTML报告中点击未覆盖的行，查看详细原因

# 2. 识别最容易提升的部分（low-hanging fruit）
# - 公共API函数
# - 错误处理路径
# - 边界条件检查

# 3. 排除真正的测试代码
# 使用 #[cfg(test)] 标记测试辅助函数
# 使用 *_tests.rs 命名约定（已被CI排除）
```

### 阶段2：补充单元测试

```rust
// ❌ 未覆盖的错误处理路径
pub fn process_config(path: &str) -> Result<Config, Error> {
    let content = fs::read_to_string(path)?;  // 这行可能未覆盖
    // ...
}

// ✅ 添加测试覆盖错误路径
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_process_config_file_not_found() {
        let result = process_config("/non/existent/path");
        assert!(matches!(result, Err(Error::Io(_))));
    }

    #[test]
    fn test_process_config_invalid_toml() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        writeln!(file, "invalid toml {{{{").unwrap();
        let result = process_config(file.path().to_str().unwrap());
        assert!(matches!(result, Err(Error::Parse(_))));
    }
}
```

### 阶段3：覆盖边界条件

```rust
// ❌ 未覆盖的边界条件
pub fn validate_size(size: usize) -> Result<(), Error> {
    if size == 0 {
        return Err(Error::InvalidSize("size cannot be zero".into()));
    }
    if size > MAX_SIZE {
        return Err(Error::InvalidSize("size exceeds maximum".into()));
    }
    Ok(())
}

// ✅ 添加边界条件测试
#[cfg(test)]
mod tests {
    #[test]
    fn test_validate_size_zero() {
        assert!(matches!(validate_size(0), Err(Error::InvalidSize(_))));
    }

    #[test]
    fn test_validate_size_maximum() {
        assert!(validate_size(MAX_SIZE).is_ok());
        assert!(matches!(validate_size(MAX_SIZE + 1), Err(Error::InvalidSize(_))));
    }
}
```

### 阶段4：覆盖并发路径（使用loom）

```rust
// 对于并发代码，使用loom进行模型检查
#[cfg(loom)]
mod loom_tests {
    use loom::sync::Arc;
    use loom::thread;

    #[test]
    fn test_concurrent_access() {
        // loom会枚举所有可能的线程调度
        // 检测数据竞争和内存序错误
    }
}
```

### 阶段5：覆盖密码学边界条件

```rust
// 密码学代码需要特别注意：
// 1. 密钥长度验证
// 2. 输入长度检查
// 3. 错误路径处理

#[cfg(test)]
mod crypto_tests {
    use proptest::prelude::*;

    // 属性测试：自动生成大量测试用例
    proptest! {
        #[test]
        fn test_sm2_key_generation(seed in any::<u64>()) {
            // 测试密钥生成的确定性
        }

        #[test]
        fn test_sm4_roundtrip(data in prop::collection::vec(any::<u8>(), 1..1000)) {
            // 测试加密解密的往返一致性
        }
    }
}
```

## 🚨 排除合理的未覆盖代码

某些代码无法或不应该被测试覆盖，应该正确排除：

### 1. 测试辅助函数

```rust
// ✅ 使用 #[cfg(test)] 标记，自动排除
#[cfg(test)]
fn setup_test_data() -> TestData {
    // ...
}
```

### 2. 文件命名约定

项目CI已自动排除以下命名模式的文件：
- `*_tests.rs`
- `*_test.rs`
- `tests_*.rs`
- `cov_r*.rs`
- `round*.rs`
- `bughunt*.rs`
- `diagnostic_*.rs`
- `bug_hunt_*.rs`

### 3. 平台特定代码

```rust
// ✅ 使用条件编译排除
#[cfg(unix)]
fn unix_specific_code() {
    // ...
}

#[cfg(windows)]
fn windows_specific_code() {
    // ...
}

#[cfg(target_arch = "x86_64")]
fn x86_64_optimized() {
    // ...
}
```

### 4. 调试/开发代码

```rust
// ✅ 使用条件编译
#[cfg(debug_assertions)]
fn debug_only_function() {
    // ...
}

#[cfg(feature = "dev-tools")]
fn dev_tool_function() {
    // ...
}
```

## 📊 分模块覆盖率检查

```bash
# 检查特定模块的覆盖率
cargo llvm-cov --package pks-db --lib --modules

# 针对性地提升低覆盖率模块：
# 1. crypto/ - 密码学模块必须100%覆盖
# 2. engine/ - 核心引擎必须100%覆盖
# 3. cache/ - 缓存模块必须≥95%覆盖
# 4. entity/ - 实体模块必须≥95%覆盖
```

## 🎓 覆盖率测试最佳实践

### 1. 测试命名规范

```rust
// ✅ 清晰的测试命名
fn test_validate_config_success_with_valid_input() { }

// ❌ 不清晰的测试命名
fn test_it_works() { }
```

### 2. 测试独立性

```rust
// ✅ 每个测试独立
#[test]
fn test_scenario_1() {
    let mut state = State::new();
    // ...
}

#[test]
fn test_scenario_2() {
    let mut state = State::new();  // 独立初始化
    // ...
}

// ❌ 测试依赖关系
static mut SHARED_STATE: State = State::new();
```

### 3. 边界条件优先

```rust
// ✅ 优先测试边界条件
#[test]
fn test_boundary_zero() { }
#[test]
fn test_boundary_max() { }
#[test]
fn test_boundary_overflow() { }

// ✅ 然后测试正常路径
#[test]
fn test_normal_operation() { }
```

### 4. 错误路径完整

```rust
// ✅ 测试所有错误变体
#[test]
fn test_error_io_not_found() { }
#[test]
fn test_error_io_permission_denied() { }
#[test]
fn test_error_parse_invalid_format() { }
#[test]
fn test_error_validation_constraint_violation() { }
```

## 🔬 高级测试技术

### 1. 属性测试（Property-based Testing）

```rust
use proptest::prelude::*;

proptest! {
    #[test]
    fn test_roundtrip_property(data in any::<Vec<u8>>()) {
        let encoded = encode(&data);
        let decoded = decode(&encoded)?;
        prop_assert_eq!(data, decoded);
    }
}
```

### 2. 模型测试（Model-based Testing）

```rust
// 对于复杂状态机，使用模型测试
#[test]
fn test_bitcask_state_machine() {
    // 模拟所有可能的操作序列
    // 验证状态转换的正确性
}
```

### 3. 融合测试（Fuzzing）

```rust
// 对于密码学解析器，使用模糊测试
#[test]
fn test_sm2_parsing_fuzz() {
    // 使用libFuzzer等工具生成大量输入
}
```

## 📈 覆盖率提升路线图

### 阶段1：快速提升（目标95%）
- [ ] 补充公共API的单元测试
- [ ] 覆盖错误处理路径
- [ ] 添加边界条件测试
- **预计时间**：1-2周
- **预期提升**：+10-15%

### 阶段2：精细化提升（目标97%）
- [ ] 覆盖并发路径（loom测试）
- [ ] 补充平台特定代码测试
- [ ] 清理真正的测试代码并正确排除
- **预计时间**：2-3周
- **预期提升**：+2-3%

### 阶段3：极限提升（目标98%）
- [ ] 密码学模块的属性测试
- [ ] 极端边界条件（OOM、大量数据）
- [ ] 错误恢复路径测试
- **预计时间**：3-4周
- **预期提升**：+1%

## 🛠️ 覆盖率工具链

### 本地开发

```bash
# 实时查看覆盖率（开发时）
cargo llvm-cov --open

# 只运行修改模块的测试
cargo llvm-cov --no-deps --package pks-db

# 查看覆盖率变化
cargo llvm-cov --compare-scripts/.coverage-baseline
```

### CI集成

```yaml
# 自动检测98%门槛
- name: Check coverage regression + minimum threshold (98%门槛)
  run: |
    python3 scripts/check-coverage-regression.py coverage_report/llvm-cov-full-report.json --minimum 98.0 --threshold 1.0
```

## 🎯 成功标准

- ✅ **总体覆盖率≥98%**（绝对门槛）
- ✅ **密码学模块100%**（安全关键）
- ✅ **核心引擎≥99%**（正确性关键）
- ✅ **覆盖率不下降>1%**（回归检测）

## 📚 参考资源

- [cargo-llvm-cov文档](https://github.com/taiki-e/cargo-llvm-cov)
- [Tarpaulin文档](https://github.com/xd009642/tarpaulin)
- [The Rust Testing Guide](https://doc.rust-lang.org/book/ch11-00-testing.html)
- [Rust Project Primer - Test Coverage](https://rustprojectprimer.com/measure/coverage.html)

---

**最后更新**：2026-07-16
**维护者**：PKS-DB Team
**门槛依据**：企业级数据库项目标准（MySQL/PostgreSQL内部标准）
