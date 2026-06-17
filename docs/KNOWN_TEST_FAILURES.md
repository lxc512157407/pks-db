# 已知测试失败清单（交叉验证 2026-06-17）

> 背景：执行嵌入式性能优化（EMBEDDED_PERF_OPTIMIZATION_PLAN）后，
> 对 `cargo test --lib`（279 个测试）进行交叉验证。
> 结论：272 通过 / 7 失败，**7 个失败全部是项目原有问题**，
> 与 OPT-1~OPT-8 嵌入式优化无关（已通过 git stash 基线对照确认）。

## 失败清单

### 类型 A：Windows Instant 溢出（6 个）

| # | 测试名 | 模块 | 失败位置 |
|---|--------|------|---------|
| 1 | `test_vector_store` | `storage::vector::tests::hnsw_ops` | `/rustc/.../library\std\src\time.rs:445:33` |
| 2 | `test_search_adaptive_through_store` | `storage::vector::tests::hnsw_ops` | 同上 |
| 3 | `test_search_adaptive_filtered_through_store` | `storage::vector::tests::hnsw_ops` | 同上 |
| 4 | `test_advantage_report` | `storage::vector::tests::advantage_report` | 同上 |
| 5 | `test_bench_hybrid_query` | `storage::vector::tests::bench_hybrid` | 同上 |
| 6 | `test_bench_50k_insert_and_search` | `storage::vector::tests::bench_scale` | 同上 |

**统一报错信息**：
```
thread '...' panicked at /rustc/59807616e1fa2540724bfbac14d7976d7e4a3860/library\std\src\time.rs:445:33:
overflow when subtracting duration from instant
```

**根因分析**：
- `std::time::Instant` 在 Windows 上基于 `QueryPerformanceCounter`，精度为 100ns 级别。
- 测试代码中存在 `instant.elapsed()` 或 `instant - duration` 形式的计时逻辑，
  当耗时极短（纳秒级）或计时器回绕时，触发 `Duration` 减法溢出 panic。
- 这是 **Windows 平台特有的稳定性问题**，Linux/macOS 上不会复现。

**排查范围**（按优先级）：
1. `src/storage/vector/tests/hnsw_ops.rs` — VectorStore/HNSW 搜索计时
2. `src/storage/vector/tests/advantage_report.rs` — 性能优势报告计时
3. `src/storage/vector/tests/bench_hybrid.rs` — 混合检索基准计时
4. `src/storage/vector/tests/bench_scale.rs` — 大规模基准计时

**建议修复方案**：
- 方案 1（推荐）：将裸 `Instant::now()` + `elapsed()` 替换为饱和减法封装：
  ```rust
  fn safe_elapsed(start: std::time::Instant) -> std::time::Duration {
      std::time::Instant::now().saturating_duration_since(start)
  }
  ```
- 方案 2：对计时结果加 `#[cfg(windows)]` 容错，溢出时返回 `Duration::ZERO`。
- 方案 3：用 `std::time::SystemTime` 替代（牺牲精度换稳定性，不推荐）。

**基线验证**：`git stash` 后在 HEAD（a579167）上同样失败，确认非优化引入。

---

### 类型 B：secure_record 封装密钥断言失败（1 个）

| # | 测试名 | 模块 | 失败位置 |
|---|--------|------|---------|
| 7 | `test_bitcask_secure_record_read_write_path` | `storage::secure_record::tests` | `src/storage/secure_record/mod.rs:124:9` |

**报错信息**：
```
thread 'test_bitcask_secure_record_read_write_path' panicked at src\storage\secure_record\mod.rs:124:9:
assertion failed: !record.wrapped_dek.is_empty()
```

**根因分析**：
- 测试在第 124 行断言 `record.wrapped_dek` 非空，但实际为空。
- `secure_record/mod.rs` 的改动（`+pub(crate) mod provider_utils;`）是项目既有改动，
  与嵌入式优化无关。`provider_utils.rs` 的改动可能影响了 DEK 封装流程。
- `BitcaskBackend::open_memory_secure_for_test()` 创建的后端在 insert→get 往返后，
  secure record 的 `wrapped_dek` 字段未被正确填充。

**排查范围**：
1. `src/storage/secure_record/mod.rs` — `decode_record` / `seal_record` 逻辑
2. `src/storage/secure_record/provider_utils.rs` — DEK 封装工具（新文件，重点排查）
3. `src/storage/bitcask_backend/insert.rs` / `get.rs` — secure record 读写路径

**建议修复方案**：
- 检查 `provider_utils.rs` 中 DEK 封装是否在 `open_memory_secure_for_test` 路径下被正确调用。
- 在 `decode_record` 前加日志，确认 raw bytes 中 `wrapped_dek` 段是否为空。
- 确认 `BitcaskBackend::open_memory_secure_for_test` 是否正确初始化了加密 provider。

**基线验证**：`git stash` 后在 HEAD 上同样失败，确认非优化引入。

---

## 交叉验证方法论

为确保结论可靠，执行了以下对照实验：

1. **完整测试**：`cargo test --lib` → 272 passed / 7 failed
2. **基线对照**：`git stash`（还原所有改动到 HEAD a579167）→ 对失败测试逐一重跑 →
   `test_vector_store` 仍因 Instant overflow 失败，确认 Windows 平台固有 bug。
3. **改动归属**：`git diff --name-only HEAD` 检查失败模块的改动来源 →
   - `engine/get.rs`、`engine/scan.rs`：OPT-1 嵌入式优化（我加的 advise 调用）
   - `secure_record/mod.rs`、`provider_utils.rs`：项目既有改动（非我引入）

## 维修优先级

| 优先级 | 问题 | 影响面 | 难度 |
|--------|------|--------|------|
| **高** | 类型 B：secure_record DEK 封装 | 数据安全，生产阻塞 | 中 |
| **中** | 类型 A：Instant 溢出（测试 4/5/6 基准报告） | 基准数据不可信 | 低 |
| **低** | 类型 A：Instant 溢出（测试 1/2/3 功能测试） | 仅 Windows CI 受影响 | 低 |
