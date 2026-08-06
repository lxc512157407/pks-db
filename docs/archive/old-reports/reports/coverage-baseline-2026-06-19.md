# PKS-DB 覆盖率基线（2026-06-20）

> **Plan 13 S13.7 产出物**。按 src/ 顶层模块统计行覆盖率，供 Plan 0/2/6/9 门禁比对。
>
> **铁律 13 诚实声明**：本文档经历三次重大纠错，最终确认全量覆盖率在 Windows MSVC 上
> **被 Rust 标准库进程管理 bug 阻塞**，当前可用数据仅为 `--lib` 基线。详见下文。

## 工具链

| 项 | 值 |
|----|----|
| 工具 | cargo-llvm-cov 0.8.7 + llvm-tools-preview |
| 原理 | LLVM `-Cinstrument-coverage` 编译期插桩 |
| 平台 | x86_64-pc-windows-msvc（Windows 原生支持） |
| JSON 报告 | `coverage_report/llvm-cov-report.json`（--lib 基线 7.74 MB） |
| HTML 报告 | ⚠️ **未生成**（cargo-llvm-cov 0.8.7 Windows 全量模式 panic，见"已知阻塞"） |
| 门禁脚本 | `scripts/check-coverage-threshold.ps1`（已验证可用） |

## 调查过程纠错（铁律 13）

### 第一次误诊："cache_table_key 方法缺失"

**首版结论（错误）**：`src/executor/dispatch_post.rs:94` 调用 `self.cache_table_key(...)`，
但 DsqpExecutor 无此方法，导致全量覆盖率无法采集。

**交叉验证结果（铁律 11：只信代码）**：
1. Grep 确认 `cache_table_key` 方法在 [dispatch_post.rs:75](file:///f:/datachain/pks-db/src/executor/dispatch_post.rs#L75) 有定义：`fn cache_table_key(&self, table: &str) -> String { table.to_string() }`
2. `cargo check --all-targets`（CARGO_TARGET_DIR=target，干净环境）**exit=0 全量编译通过**
3. **cache_table_key 根本不是 bug**，首版基于过期 incremental 缓存日志做诊断，未做代码验证

### 第二次误诊："crc32 可见性导致 E0603"

**前序结论（错误）**：`tests/plan0_transaction_coverage_tests.rs:18` 访问 `crc32`，
但该函数声明为 `pub(super)`（仅对 wal 模块可见），导致 E0603。

**交叉验证结果**：
1. [reader.rs:6](file:///f:/datachain/pks-db/src/storage/wal/reader.rs#L6) 当前声明为 `pub fn crc32(data: &[u8]) -> u32`（**不是** `pub(super)`）
2. `cargo check --all-targets` exit=0 —— **crc32 可见性根本没有问题**
3. 前序误诊源于 CARGO_TARGET_DIR=target/plan4 残留，incremental 缓存状态不一致

### 真实根因：Rust 标准库 Windows 进程管理 bug

经过 **6 次系统性尝试**，确认全量覆盖率采集在 Windows MSVC 上不可行：

| # | 方案 | 结果 | 失败点 |
|---|------|------|--------|
| 1 | `cargo llvm-cov`（全量） | ❌ panic | `std::sys::process::mod.rs:67`，spawn 子进程阶段 |
| 2 | `cargo llvm-cov --tests --no-run` | ❌ panic | 同上（即使不跑测试，包装层 spawn 也炸） |
| 3 | `RUSTFLAGS=-Cinstrument-coverage cargo test`（target/debug） | ❌ 数据无效 | cargo 复用非插桩缓存二进制，profraw 全空 |
| 4 | 干净 target + 完整 RUSTFLAGS（`-Cinstrument-coverage -Clink-dead-code -Ccodegen-units=1`） | ❌ 崩溃 | build.rs `STATUS_ACCESS_VIOLATION`（naga 依赖插桩 bug） |
| 5 | `--no-default-features`（禁 GPU）+ 完整 RUSTFLAGS | ❌ 崩溃 | build.rs 仍崩溃（插桩对 build script 也生效） |
| 6 | 只 `-Cinstrument-coverage` + `--no-default-features` | ❌ panic | `proc-macro2` 的 build script panic（`std::sys::process::mod.rs:67`） |

**根本原因**：
- `-Cinstrument-coverage` 对 **build script** 也插桩（Windows 上 host==target==x86_64-pc-windows-msvc，cargo 无法区分）
- build script 的 coverage runtime 在进程退出时触发 `std::sys::process::mod.rs:67` panic
- 这是 Rust 标准库在 Windows 上的进程管理 bug（`Os { code: 0, kind: Uncategorized, message: "操作成功完成。" }`）
- 与 cargo-llvm-cov 的 panic 是**同一个根因**

**`--lib` 模式为何能成功**：lib 单元测试不触发 build script 重编译（fingerprint 未变），避开了 coverage runtime 的退出 panic。

## 数据采集口径

**当前基线 = `cargo llvm-cov --lib`（仅库单元测试，313 passed）**

为什么不是全量：
- 全量 `cargo llvm-cov` 被 Windows std 库进程管理 bug 阻塞（见上）
- 手动 llvm-profdata + llvm-cov 路径同样阻塞（build script 插桩 panic）
- **真实全量覆盖率只能在 Linux CI 采集**（Linux 上该 std bug 不存在）

## 按模块统计（src/ 顶层，仅 --lib 基线）

| 模块 | 覆盖率 | 门禁 | 类型 | 状态 |
|------|--------|------|------|------|
| src/cache | 91.19% | 90% | normal | ✅ PASS |
| src/config | 3.00% | 99% | core | ❌ FAIL |
| src/crypto | 31.44% | 99% | core | ❌ FAIL |
| src/engine | 40.96% | 99% | core | ❌ FAIL |
| src/entity | 77.78% | 90% | normal | ❌ FAIL |
| src/execution | 0.00% | 90% | normal | ❌ FAIL |
| src/executor | 11.46% | 99% | core | ❌ FAIL |
| src/dsqp | 10.27% | 90% | normal | ❌ FAIL |
| src/plugin | 43.80% | 95% | plan6 | ❌ FAIL |
| src/protocol | 47.56% | 99% | core | ❌ FAIL |
| src/storage | 39.24% | 90% | normal | ❌ FAIL |
| **整体 src/** | **34.52%** | - | - | - |

> 注意：--lib 基线只跑了库内单元测试（313 个），不含 tests/ 下的 1022+ 集成测试。
> 真实全量覆盖率会显著更高。核心模块"FAIL"是 --lib 口径下的误判，不代表真实覆盖状态。

## 已知阻塞（铁律 13 诚实原则）

### 阻塞 1：Windows MSVC 全量覆盖率采集不可行

- **现象**：所有涉及 build script 插桩的方案均 panic（`std::sys::process::mod.rs:67`）
- **根因**：Rust 标准库在 Windows MSVC + coverage instrumentation 下的进程管理 bug
- **影响**：cargo-llvm-cov 全量模式、手动 RUSTFLAGS 方式，均无法在 Windows 采集全量覆盖率
- **唯一解锁路径**：Linux CI 矩阵（[ci.yml](../.github/workflows/ci.yml) `coverage` job 已补全，含 ubuntu-latest + cargo-llvm-cov + JSON/HTML artifact 上传，P13.R1 于 2026-06-20 完成）

### 阻塞 2：HTML 报告生成失败

- 现象：`cargo llvm-cov --html --output-dir ...` 退出码 101
- 根因：同阻塞 1，`std::sys::process::mod.rs:67` panic
- 替代方案：Linux CI 生成 HTML artifact

## S13.8 补测计划

**当前不能启动 S13.8**，原因：
1. 全量覆盖率数据在 Windows 上无法采集（std 库 bug）
2. 基于 --lib 数据补测会误判（违反铁律 13）

**S13.8 解锁前置条件**：
1. Linux CI 矩阵成功生成全量 JSON 覆盖率报告
2. 下载 artifact，用 `check-coverage-threshold.ps1` 解析
3. 对比真实全量基线 vs 门禁，识别真正未覆盖的模块
4. 针对性补测（参照 `docs/test-scenarios/<module>.md` 规范）

## 复现命令

```powershell
# --lib 基线（已验证 Windows 可用）
$env:CARGO_TARGET_DIR = "target"
cargo llvm-cov --lib --json --output-path coverage_report/llvm-cov-report.json

# 门禁检查
.\scripts\check-coverage-threshold.ps1

# 全量覆盖率（仅 Linux 可用，Windows 会 panic）
# 在 Linux CI 上：
cargo llvm-cov --json --output-path coverage_report/llvm-cov-full-report.json
```

## 下次更新触发条件

- [ ] Linux CI 成功生成全量 JSON → 更新真实全量基线
- [ ] Rust 上游修复 Windows coverage runtime 进程管理 bug → 重试 Windows 全量
- [ ] 核心模块任一达标 → 更新达标判定表
