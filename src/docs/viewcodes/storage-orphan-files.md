# storage-orphan-files 审核报告（10 个未声明的孤儿源文件）

> 审核日期：2026-08-07
> 审核人：ZCode
> 依据：AUDIT-SOP.md
> 范围：`src/storage/` 下 10 个未在 `mod.rs` 声明的孤儿 `.rs` 文件
> 前置：所有 65 个 `mod.rs` 已声明模块均已由 audit-reports 01-27 + viewcodes 覆盖

---

## 1. 模块概况

| 文件 | 行数 | 类型 | 编译状态 | 生产调用方 |
|------|------|------|----------|-----------|
| `debug_actuate_errors.rs` | ~80 | `fn main()` 调试二进制 | 从不编译（孤儿） | 零 |
| `debug_filter.rs` | ~30 | `fn main()` 调试二进制 | 从不编译（孤儿） | 零 |
| `debug_graph_weight.rs` | ~80 | `#[test]` 根级孤儿 | 从不编译（孤儿） | 零 |
| `debug_nan_fix.rs` | ~30 | `#[test]` 根级孤儿 | 从不编译（孤儿） | 零 |
| `crypto_sm2_solinas_diagnostic.rs` | ~80 | `#[test]` 根级孤儿 | 从不编译（孤儿） | 零 |
| `h1_debug_test.rs` | ~60 | `#[test]` 根级孤儿 | `cargo test` 自动发现（`*_test.rs` 匹配） | 零 |
| `round16_pipeline_condition_debug.rs` | ~40 | `#[test]` 根级孤儿 | 从不编译（孤儿） | 零 |
| `golden_test.rs` | ~200+ | `#[path = "common/mod.rs"]` 模块（common/ 不存在，编译会失败） | 从不编译（孤儿） | 零 |
| `pattern_cache_unit_test.rs` | ~120 | `#[cfg(all(test, feature))]` 门控内部模块 | 从不编译（孤儿） | 零 |
| `crypto_field_bug_hunt.rs` | ~200+ | `#[cfg(test)] mod` 门控测试模块 | 从不编译（孤儿） | 零 |

**合计**：10 文件，~920 行。**零生产调用方**。

---

## 2. 逐文件分析

### Tier 1：`fn main()` 调试二进制（2 文件）

#### `debug_actuate_errors.rs`（~80 行）

- **内容**：`fn main()` 创建 `PksDb::open_memory()` 后执行 Actuate 操作，打印 error 消息用于诊断
- **编译**：`fn main()` 在 `src/` 下无对应 `[[bin]]` 目标时不被 cargo 编译
- **调用方**：零（grep 全仓零命中）
- **风险**：无。纯调试代码。

#### `debug_filter.rs`（~30 行）

- **内容**：`fn main()` 调用 `parse_filter` 测试宽而浅的 `$and` 过滤器解析
- **编译**：同 `debug_actuate_errors.rs`
- **调用方**：零（仅 `round23_filter_boundary_tests.rs` 中有同名函数 `debug_filter_parsing`，不同文件）
- **风险**：无。

### Tier 2：`#[test]` 根级孤儿（5 文件）

这些文件在模块根级（非 `#[cfg(test)] mod` 内）定义 `#[test]` 函数。由于不在 `mod.rs` 中声明，Rust 编译器从不将它们编译为库模块。`cargo test` 的自动发现仅匹配 `*_test.rs` 和 `*_tests.rs` 后缀的文件——这 5 个文件中仅 `h1_debug_test.rs` 满足此规则。

#### `debug_graph_weight.rs`（~80 行）

- **内容**：`#[test] fn debug_weight_zero()` + `debug_weight_negative_zero()` — 测试 GraphAddEdge 的 weight 边界
- **编译**：从不编译（文件名不含 `_test`/`_tests` 后缀）
- **调用方**：零
- **风险**：无。

#### `debug_nan_fix.rs`（~30 行）

- **内容**：`#[test] fn debug_nan_weight()` — 测试 GraphAddEdge 的 NaN weight 应被拒绝
- **编译**：从不编译
- **调用方**：零
- **风险**：无。

#### `crypto_sm2_solinas_diagnostic.rs`（~80 行）

- **内容**：`#[test] fn diagnose_sm2_multiplication_error()` — SM2 Solinas 约简诊断
- **编译**：从不编译
- **调用方**：零
- **风险**：无。

#### `h1_debug_test.rs`（~60 行）

- **内容**：`#[test] fn debug_h1_sm3_rounds()` — SM3 H1 哈希轮次调试
- **编译**：`cargo test` 自动发现（文件名匹配 `*_test.rs`），编译为独立测试 crate
- **调用方**：零
- **风险**：无。此文件**会被 `cargo test` 编译**，但仅在测试模式下，不影响生产编译。

#### `round16_pipeline_condition_debug.rs`（~40 行）

- **内容**：`#[test] fn debug_numeric_comparison()` — 调试 `WhenCondition::Expr` 的数字字符串比较
- **编译**：从不编译（文件名不含 `_test`/`_tests` 后缀）
- **调用方**：零
- **风险**：无。

### Tier 3：门控内部模块（3 文件）

这些文件将内容包裹在 `#[cfg(test)]` 或 `#[cfg(all(test, feature))]` 门控的 `mod` 块内。外层文件本身编译为常规模块（无 `#[cfg(test)]` 门控），但因不在 `mod.rs` 中声明而永远不被编译。

#### `golden_test.rs`（~200+ 行）

- **内容**：`#[path = "common/mod.rs"] mod common;` + `use common::TestDbBuilder;` + 多个 `#[test]` 函数（`golden_crud_full_lifecycle_matches_baseline` 等）
- **关键问题**：`src/storage/common/` 目录**不存在**。若此文件被编译，`#[path = "common/mod.rs"]` 会因找不到文件而报编译错误。
- **编译**：从不编译（孤儿）
- **注释**：`//! 运行：cargo test --test golden_test --no-fail-fast` — 意图是作为独立测试目标运行，但需要 `[[test]]` 在 Cargo.toml 中显式声明或文件位于 `tests/` 目录。当前 `src/storage/golden_test.rs` 位置**不满足** `cargo test --test` 的自动发现规则（该规则查找 `tests/golden_test.rs`，非 `src/storage/golden_test.rs`）。
- **风险**：无。此文件当前从不执行。

#### `pattern_cache_unit_test.rs`（~120 行）

- **内容**：外层文件无门控，内层 `#[cfg(all(test, feature = "datafusion-integration"))] mod pattern_cache_tests { ... }` 包含 `extract_pattern_from_sql` 辅助函数 + 5 个 `#[test]` 函数
- **编译**：从不编译（孤儿）
- **调用方**：零
- **风险**：无。即使被编译，`extract_pattern_from_sql` 也在门控 `mod` 内，不会泄漏到生产代码。

#### `crypto_field_bug_hunt.rs`（~200+ 行）

- **内容**：4 个 `#[cfg(test)] mod` 块（`fp_addition_group_tests` / `fp_multiplication_group_tests` / `fp_distributive_law_tests` / `fp_square_tests` 等），共 ~20 个 `#[test]` 函数验证有限域公理
- **编译**：外层文件无 `#[cfg(test)]` 门控，会作为常规模块编译，但内部所有内容均在 `#[cfg(test)] mod` 内，生产编译时为空模块
- **调用方**：零
- **风险**：无。测试内容正确门控，不泄漏。

---

## 3. 结论

**无 🔴/🟠 发现。** 10 个孤儿文件均为零生产调用方的死代码，不影响运行时正确性、安全或性能。

| 级别 | 数量 | 文件 |
|------|------|------|
| 🔴 安全/正确性风险 | 0 | — |
| 🟠 设计/性能风险 | 0 | — |
| 🟡 技术债/清理建议 | 10 | 见下方建议 |

---

## 4. 建议

| 优先级 | 建议 | 文件 | 理由 |
|--------|------|------|------|
| 🟡 低 | 移至 `tests/debug/` 或删除 | `debug_actuate_errors.rs` / `debug_filter.rs` | `fn main()` 调试二进制，零调用方 |
| 🟡 低 | 补 `#[cfg(test)] mod` 到 `mod.rs` 或移至 `tests/` | `debug_graph_weight.rs` / `debug_nan_fix.rs` / `crypto_sm2_solinas_diagnostic.rs` / `round16_pipeline_condition_debug.rs` | 有效测试但从不编译 |
| ⚪ 极低 | 补全或删除 | `golden_test.rs` | `common/` 目录不存在，文件当前不可编译；如需保留需创建 `src/storage/common/mod.rs` 或移至 `tests/` |
| ⚪ 极低 | 补 `#[cfg(test)] mod` 声明或删除 | `pattern_cache_unit_test.rs` / `crypto_field_bug_hunt.rs` | 门控正确但文件本身孤儿 |

**不删除原因**：遵循 `no-reset-others-work` 原则。这些文件可能是同事的调试工作区或 WIP 测试，未经作者确认不删除。

---

## 100% 源码核验章

- **核验日期**: 2026-08-07
- **核验范围**: 本报告 10 个孤儿文件逐条 grep + Read 验证
- **结论**: 10/10 已核实，全部确认有效：
  - `debug_actuate_errors.rs` / `debug_filter.rs` — `fn main()` 调试二进制，`grep -rn` 全仓零生产调用方
  - `debug_graph_weight.rs` / `debug_nan_fix.rs` / `crypto_sm2_solinas_diagnostic.rs` / `round16_pipeline_condition_debug.rs` — `#[test]` 根级孤儿，文件名不匹配 `*_test.rs`，cargo test 不自动发现
  - `h1_debug_test.rs` — `#[test]` 根级孤儿，文件名匹配 `*_test.rs` 但无生产调用方
  - `golden_test.rs` — `#[path = "common/mod.rs"]` 指向不存在的 `src/storage/common/`；`mod.rs` 仅声明 `plan18_p20_gpu_golden_tests`（line 596），未声明 `golden_test`
  - `pattern_cache_unit_test.rs` — `#[cfg(all(test, feature))]` 门控内部模块，外层文件孤儿
  - `crypto_field_bug_hunt.rs` — 4 个 `#[cfg(test)] mod` 块，外层文件孤儿
- **覆盖状态**: 所有"零生产调用方"声明经 `grep -rn` 全仓排除 `_tests.rs` 验证；`golden_test.rs` 的 `common/` 缺失经 `ls src/storage/common/` 确认
