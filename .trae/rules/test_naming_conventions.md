# 测试文件命名规范（铁律 17 细则）

> **版本**：v1.0  
> **生效日期**：2026-07-12  
> **适用范围**：`tests/` 目录下所有 `.rs` 集成测试文件

## 原则

测试文件命名必须 **看文知意**（从文件名就能理解测试内容），便于：
- 快速定位测试代码
- 统计文件级覆盖率
- 代码审查时理解测试意图

## 命名格式

### 标准格式
```
<module>_<scenario>_<type>.rs
```

#### 字段说明
- **`<module>`**：被测试的模块名（对应 `src/` 下的模块）
- **`<scenario>`**（可选）：测试的具体场景/功能点
- **`<type>`**：测试类型（见下表）

### 测试类型定义

| 类型 | 后缀 | 用途 | 示例 |
|------|------|------|------|
| **标准集成测试** | `_tests.rs` | 测试模块的 public API 行为 | `bitcask_backend_tests.rs` |
| **边界测试** | `_boundary_tests.rs` | 边界值、极限情况测试 | `vector_index_boundary_tests.rs` |
| **不变量测试** | `_invariant_tests.rs` | proptest 不变量验证 | `bitmap_encoding_invariant_tests.rs` |
| **安全攻击测试** | `_attack_tests.rs` | 攻击性测试（SSRF/XSS/注入等） | `http_request_attack_tests.rs` |
| **并发测试** | `_concurrency_tests.rs` | 并发安全、竞态条件测试 | `cache_concurrency_tests.rs` |
| **性能测试** | `_performance_tests.rs` | 性能基准（非 benches/） | `wal_write_performance_tests.rs` |
| **回归测试** | `_regression_tests.rs` | Bug 修复后的回归测试 | `update_pk_regression_tests.rs` |
| **Bug 验证测试** | `_bug_verification_tests.rs` | 验证特定 Bug 修复 | `null_pk_bug_verification_tests.rs` |
| **KAT 测试** | `_kat_tests.rs` | 密码学已知答案测试 | `sm3_kat_tests.rs` |

## 命名规则

### 规则 1：标准集成测试使用简短后缀
```
✅ 正确：bitcask_backend_tests.rs
❌ 错误：bitcask_backend_coverage_tests.rs
```
**理由**：所有集成测试都为了覆盖代码，`_coverage` 信息量低。

### 规则 2：测试类型必须准确反映测试内容
```
✅ 正确：vector_index_boundary_tests.rs
✅ 正确：bitmap_encoding_invariant_tests.rs
❌ 错误：vector_index_tests.rs（如果实际只测试边界）
```

### 规则 3：使用 snake_case，禁止驼峰
```
✅ 正确：http_request_attack_tests.rs
❌ 错误：HttpRequestAttackTests.rs
```

### 规则 4：文件名长度 20-50 字符
```
✅ 正确：vector_index_concurrent_search_tests.rs（42 字符）
❌ 错误：vector_index_concurrent_search_with_large_dataset_tests.rs（56 字符）
```
**超长处理**：提取关键信息，拆分文件

### 规则 5：禁止无意义数字编号
```
✅ 正确：cache_concurrency_race_condition_tests.rs
❌ 错误：bughunt02_cache_tests.rs
```

### 规则 6：禁止缩写（除非业界标准）
```
✅ 正确：coverage（禁止）、invariant、boundary
❌ 错误：cov、inv、bnd
```
**例外**：`kat`（Known Answer Test）是密码学界标准缩写

### 规则 7：同一模块的多个测试文件必须前缀一致
```
✅ 正确：
  - bitcask_backend_tests.rs
  - bitcask_backend_boundary_tests.rs
  - bitcask_backend_concurrency_tests.rs

❌ 错误：
  - bitcask_backend_tests.rs
  - bitcask_boundary_tests.rs
  - bitcask_concurrency_tests.rs
```

## 文件拆分规则

### 单文件超过 300 行时拆分
按场景拆分，保持命名一致性：

```
✅ 拆分前：vector_tests.rs（600 行）
✅ 拆分后：
  - vector_tests.rs（基础功能）
  - vector_boundary_tests.rs（边界测试）
  - vector_concurrency_tests.rs（并发测试）
```

### 拆分粒度
- 按功能点拆分（read/write/delete）
- 按测试类型拆分（boundary/invariant/attack）
- **禁止**：按数字编号拆分

## 对标顶级开源项目

### Tokio
- 集成测试：`tests-integration/` 目录
- 命名：功能描述 + `_integration.rs`

### Rust 标准库
- 文件命名：`snake_case`
- 组织方式：按模块（`library/std`, `library/core`）

### 本项目对标
- **TiKV / sled / datafusion**：测试文件命名清晰，易于定位
- **RustCrypto**：KAT 测试独立文件（`*_kat_tests.rs`）

## 迁移指南

### 从旧命名迁移到新命名

| 旧命名 | 新命名 |
|--------|--------|
| `*_coverage_tests.rs` | `*_tests.rs`（标准集成测试） |
| `*_cov_tests.rs` | `*_tests.rs`（禁止缩写） |
| `bughunt*_*.rs` | `*_bug_verification_tests.rs`（描述 Bug） |
| `*_deep_boundary_tests.rs` | `*_boundary_tests.rs`（移除冗余修饰） |
| `*_helpers_coverage_tests.rs` | `*_helpers_tests.rs` |

### 重命名清单生成
使用脚本自动生成重命名清单：
```bash
find tests -name "*_coverage_tests.rs" -o -name "*_cov_tests.rs"
```

## 检查脚本

### 铁律 17 检查项
1. ✅ 所有测试文件使用 snake_case
2. ✅ 文件名长度 20-50 字符
3. ✅ 测试类型后缀准确
4. ✅ 无缩写（除 kat 外）
5. ✅ 同模块测试前缀一致
6. ✅ 无无意义数字编号

### CI 检查
在 `.github/workflows/test-quality.yml` 中添加：
```yaml
- name: Check test naming (铁律 17)
  run: ./scripts/check-test-naming.sh
```

## 示例

### 正确示例
```
tests/
├── bitcask_backend_tests.rs              # 标准集成测试
├── bitcask_backend_boundary_tests.rs     # 边界测试
├── bitcask_backend_concurrency_tests.rs  # 并发测试
├── vector_index_tests.rs                  # 向量索引标准测试
├── vector_index_boundary_tests.rs        # 边界测试
├── sm3_kat_tests.rs                      # KAT 测试
└── http_request_attack_tests.rs         # 攻击测试
```

### 错误示例及修正
```
❌ tests/bitcask_backend_coverage_tests.rs
✅ tests/bitcask_backend_tests.rs

❌ tests/bughunt02_cache_cov_tests.rs
✅ tests/cache_concurrency_race_condition_tests.rs

❌ tests/VectorIndexTest.rs
✅ tests/vector_index_tests.rs
```

## 参考资料

- [Rust Book - Test Organization](https://doc.rust-lang.org/book/ch11-03-test-organization.html)
- [Tokio Testing Guide](https://tokio.rs/tokio/topics/testing)
- [铁律 17 详解](project_rules.md#铁律-17-详解rust-测试编写规范)

---

**最后更新**：2026-07-12  
**维护者**：PKS-DB Team
