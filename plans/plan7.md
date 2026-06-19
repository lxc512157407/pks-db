# Plan 7：代码质量治理

> **目标**：文件/函数长度合规、`.bak` 文件清理、clippy 零 warning、统一重试逻辑、CI 基础设施。
> **Tier**：Tier 1（当前必须做）
> **预计周期**：1 周

---

## 7.1 可并行关系

| 关系 | Plan |
|------|------|
| **可与本 Plan 并行执行** | Plan 1（配置）、Plan 2（安全）、Plan 3（数据）、Plan 4（全局变量） |
| **依赖本 Plan 宥成后才能开始** | Plan 9 最终验收（需要 clippy 零 warning、CI 全绿） |
| **本 Plan 依赖的前置 Plan** | 无 |

---

## 7.2 步骤清单

### 已完成（S7.1-S7.8 初轮）

| 步骤 | 任务 | 文件 | 状态 | 说明 |
|------|------|------|------|------|
| S7.1 | `executor/mod.rs` 拆分（当前 600+ 行 → ≤300 行） | `src/executor/mod.rs` | ✅ | 已拆分出 dispatch/state/select 等 50+ 子模块 |
| S7.2 | 拆出 `executor/dispatch.rs`（请求分发） | `src/executor/dispatch.rs` | ✅ | 已存在 |
| S7.3 | 拆出 `executor/state.rs`（状态管理） | `src/executor/state.rs` | ✅ | 已存在 |
| S7.4 | `vector/store/core.rs` 拆分（当前 400+ 行 → ≤300 行） | `src/storage/vector/store/core.rs` | ✅ | 已拆分出 lifecycle/features/search 等 |
| S7.5 | 拆出 `store/lifecycle.rs`（生命周期管理） | `src/storage/vector/store/lifecycle.rs` | ✅ | 已存在 |
| S7.6 | 提取 `crypto/retry.rs`（统一重试逻辑） | `src/crypto/retry.rs` | ✅ | 已存在 |
| S7.7 | 所有拆分后 `cargo test --lib` 验证 | — | ❌ | **未完成 — `cargo check --lib` 当前失败** |
| S7.8 | `cargo clippy --all-targets` 零 warning | — | ❌ | **未完成 — 编译都不通过** |

### 新增返修任务（S7.9-S7.18）

以下为顶级开源标准审核后发现的缺陷，必须修复。

| 步骤 | 任务 | 文件 | 状态 | 说明 |
|------|------|------|------|------|
| S7.9 | **修复编译失败**：`camal_ops.rs` 引用不存在的 `gc_sealed_threshold` 字段 | `src/executor/dedup_graph_altindex_camal/camal_ops.rs:166,250` | ⬜ | **阻塞项**，见返修说明 P1 |
| S7.10 | 全项目文件长度审计：所有 `.rs` 文件 ≤ 300 行 | 全项目 | ⬜ | 见返修说明 P2 |
| S7.11 | 超长函数审计：所有函数 ≤ 30 行 | 全项目 | ⬜ | 见返修说明 P3 |
| S7.12 | `cargo clippy --all-targets` 达到零 warning/error | 全项目 | ⬜ | 见返修说明 P4 |
| S7.13 | 测试文件与源码 API 一致性审计：修复所有编译失败的测试 | `tests/*.rs` | ⬜ | 见返修说明 P5 |
| S7.14 | `cargo fmt --check` 全项目格式化 | 全项目 | ⬜ | 见返修说明 P6 |
| S7.15 | `.bak`/`.back`/临时文件清理验证 | 全项目 | ⬜ | 当前 `.bak` = 0，需持续保持 |
| S7.16 | 添加 GitHub Actions CI 配置 | `.github/workflows/ci.yml` | ⬜ | 见返修说明 P7 |
| S7.17 | 添加 `CONTRIBUTING.md` 贡献指南 | `CONTRIBUTING.md` | ⬜ | 见返修说明 P8 |
| S7.18 | 添加 `rust-toolchain.toml` 固定工具链版本 | `rust-toolchain.toml` | ⬜ | 见返修说明 P9 |
| **S7.19** | **CI 脚本自测覆盖**：`scripts/` 下所有检查脚本必须有对应的测试，防止 Rust 版本升级后脚本失效 | `tests/ci_scripts_tests.rs` | ⬜ | 见返修说明 P10（新增） |

---

## 7.3 验证命令

```bash
# 编译检查（当前失败，S7.9 必须先修复）
cargo check --lib
cargo check --all-targets

# 全量测试
cargo test --lib
cargo test

# Clippy（当前失败，S7.12 必须修复）
cargo clippy --all-targets -- -D warnings

# 格式化检查
cargo fmt --check

# 文件长度审计（PowerShell）
Get-ChildItem -Path src -Filter *.rs -Recurse | ForEach-Object { $c = (Get-Content $_.FullName).Count; if ($c -gt 300) { Write-Host "$($_.FullName): $c lines" } }
```

---

## 7.4 文件移动规范

> 拆分文件时必须使用 `git mv`，禁止删除原文件再新建。

```bash
# 正确
git mv src/executor/mod.rs src/executor/legacy.rs
# 然后逐步从 legacy.rs 提取逻辑到 dispatch.rs / state.rs
# 最后删除 legacy.rs（仅当确认无遗漏后）

# 错误（丢失历史）
del src/executor/mod.rs
# 新建 src/executor/mod.rs
```

---

## 7.5 输出物

- 所有文件 ≤300 行、函数 ≤30 行
- `src/executor/dispatch.rs`、`src/executor/state.rs` — 已存在
- `src/crypto/retry.rs` — 已存在
- `cargo clippy --all-targets -- -D warnings` 零 warning
- `.github/workflows/ci.yml` — CI 配置
- `CONTRIBUTING.md` — 贡献指南
- `rust-toolchain.toml` — 工具链锁定

---

## 7.6 验收标准

### 通用铁律

所有代码必须符合 `.trae/rules/project_rules.md` 的 21 条铁律（含分组 A-G）。CI 通过即证明通用铁律达标，不在此重复。

以下仅列出 **Plan 7 特有**的代码质量治理/CI 基础设施验收项。

### 7.6.1 全局测试 API 一致性（Plan 7 独有）

**当前多个测试文件引用了不存在的 API，导致 `cargo test --all-targets` 失败。**

| 验收项 | 检查方式 | 通过标准 | 当前状态 |
|---|---|---|---|
| 测试可编译 | `cargo test --no-run` | 通过 | ❌ |
| 无引用不存在模块的测试 | 逐文件检查 | 如 `tests/cache_tests.rs` 引用 `pks_db::storage::cache` — 需修复或删除 | ❌ |
| 无引用已改名 API 的测试 | 逐文件检查 | 如 `FilterCondition` 变体改名后测试未同步 | ❌ |

**处理原则**：
- API 已删除且测试无替代 → 删除测试文件
- API 已改名 → 更新测试引用
- API 尚未实现 → 标记 `#[ignore]` + TODO 注释

### 7.6.2 CI 基础设施落地（Plan 7 独有）

| 验收项 | 文件 | 通过标准 |
|---|---|---|
| CI 配置文件存在 | `.github/workflows/ci.yml` | 文件存在且语法正确 |
| CI 触发条件 | 读 ci.yml | push to main + pull_request |
| CI 使用 rust-cache | 读 ci.yml | `Swatinem/rust-cache@v2` |
| CI 步骤顺序 | 读 ci.yml | fmt → clippy → check → test |
| 辅助脚本存在 | `scripts/check-file-length.sh` | 铁律 2 检查脚本 |
| 辅助脚本存在 | `scripts/check-test-ratio.sh` | 铁律 16 检查脚本 |
| **辅助脚本存在** | `scripts/check-comment-density.sh` | 铁律 21 检查脚本 |
| **CI 脚本可执行** | `bash scripts/check-file-length.sh` | 退出码 0（项目当前合规）或非 0（有违规文件，列出清单） |
| **CI 脚本自测覆盖** | `tests/ci_scripts_tests.rs` | 每个脚本至少 3 个测试：正常路径、违规检测、边界条件（空文件/超大文件） |
| **CI 脚本不依赖 Rust 版本** | 读脚本源码 | 脚本仅用 `wc -l`/`grep`/`awk` 等通用工具，不依赖 `cargo metadata` 输出格式 |

### 7.6.3 社区入口文档（Plan 7 独有）

| 验收项 | 文件 | 通过标准 |
|---|---|---|
| CONTRIBUTING.md 存在 | `CONTRIBUTING.md` | 文件存在 |
| 包含 21 条铁律引用 | 读 CONTRIBUTING.md | 引用 `project_rules.md`，不重复列举 |
| 包含 commit message 格式 | 读 CONTRIBUTING.md | `feat:` / `fix:` / `refactor:` / `test:` / `docs:` 前缀 |
| 包含 PR 流程 | 读 CONTRIBUTING.md | fork → branch → commit → push → PR |
| 包含 DSQP 序列化分层说明 | 读 CONTRIBUTING.md | 接口层 TOML / 操作层 bincode |
| rust-toolchain.toml 存在 | `rust-toolchain.toml` | 固定 stable + clippy + rustfmt |

**rust-toolchain.toml 模板**：

```toml
[toolchain]
channel = "stable"
components = ["clippy", "rustfmt"]
```

### 7.6.4 临时文件清理（Plan 7 独有）

| 验收项 | 检查方式 | 通过标准 | 当前状态 |
|---|---|---|---|
| 无 `.back` 文件 | 全项目搜索 | 0 个 | 需验证 |
| 无 `*.tmp` 文件 | 全项目搜索 | 0 个 | 需验证 |
| 无 `debug_*` 文件 | 全项目搜索 | 0 个 | 需验证 |
| `.gitignore` 包含 target/ | 读 .gitignore | 已忽略构建产物 | 需验证 |

### 7.6.5 具体阻塞修复（Plan 7 独有）

| 验收项 | 文件 | 通过标准 | 当前状态 |
|---|---|---|---|
| 编译阻塞修复 | `src/executor/dedup_graph_altindex_camal/camal_ops.rs` | `gc_sealed_threshold` → `gc_threshold_regions` | ❌ **P0 阻塞** |
| crypto/retry.rs 统一模块 | `src/crypto/retry.rs` | 所有重试逻辑统一使用该模块 | ✅ 已存在 |

### 7.6.6 文件移动规范（Plan 7 独有）

| 验收项 | 检查方式 | 通过标准 |
|---|---|---|
| 拆分文件用 `git mv` | 代码审查 | 保留 git 历史，禁止"删除+新建" |

---

## 7.7 返修任务详细说明

### P1 — 编译失败（最高优先级，阻塞一切）

**位置**：`src/executor/dedup_graph_altindex_camal/camal_ops.rs:166, 250`

**错误**：
```
error[E0609]: no field `gc_sealed_threshold` on type `&subconfigs::BitcaskConfig`
   --> src\executor\dedup_graph_altindex_camal\camal_ops.rs:166:35
    |
166 |             gc_threshold = params.gc_sealed_threshold,
```

**根因**：`BitcaskConfig` 的字段名是 `gc_threshold_regions`，但 `camal_ops.rs` 仍引用旧字段名 `gc_sealed_threshold`（来自已合并的 `BitcaskParams`）。

**修复方案**：

```rust
// camal_ops.rs:166 — 修改前
gc_threshold = params.gc_sealed_threshold,
// 修改后
gc_threshold = params.gc_threshold_regions,

// camal_ops.rs:250 — 修改前
json!(summary.best_params.gc_sealed_threshold),
// 修改后
json!(summary.best_params.gc_threshold_regions),
```

**验证**：修复后执行 `cargo check --lib` 必须通过。

---

### P2 — 全项目文件长度审计

**检查脚本**（PowerShell）：

```powershell
Get-ChildItem -Path src -Filter *.rs -Recurse | ForEach-Object {
    $lines = (Get-Content $_.FullName).Count
    if ($lines -gt 300) {
        Write-Host ("{0}: {1} lines" -f $_.FullName, $lines)
    }
}
```

**处理原则**：
- 超标文件按 7.6.2 的原则拆分
- 拆分时用 `git mv` 保留历史
- 拆分后必须通过 `cargo check --lib`

---

### P3 — 函数长度审计

使用 clippy 的 `too_many_lines` lint：

```bash
cargo clippy --lib -- -W clippy::too_many_lines
```

所有超过 30 行的函数必须重构或添加 `#[allow]` + 理由注释。

---

### P4 — Clippy 零 warning

**当前状态**：编译失败导致无法运行 clippy。P1 修复后才能进行。

**目标命令**：

```bash
cargo clippy --all-targets -- -D warnings
```

**常见修复**：
- `derivable_impls` → 改用 `#[derive(Default)]`
- `approx_constant` → 避免在代码中使用接近数学常数的字面量
- `out_of_bounds_indexing` → 检查数组切片范围
- `unwrap_used` → 改用 `?` 或 `ok_or_else`
- `too_many_lines` → 拆分函数

---

### P5 — 测试文件 API 一致性

**当前已知问题测试文件**（需逐一修复）：

| 测试文件 | 问题 | 处理方式 |
|---|---|---|
| `tests/cache_tests.rs` | 引用不存在的 `pks_db::storage::cache` | 更新引用或删除 |
| `tests/tiered_store_tests.rs` | API 与 `TieredStore` 不匹配 | 更新或删除 |
| `tests/filter_optimizer_tests.rs` | `FilterCondition` 变体已改名 | 更新变体名 |
| `tests/graph_rag_tests.rs` | 引用不存在的模块 | 更新或删除 |
| `tests/auto_embed_tests.rs` | API 不匹配 | 更新或删除 |

**验收标准**：`cargo test --no-run` 必须通过（所有测试可编译）。

---

### P6 — 代码格式化

```bash
cargo fmt          # 自动格式化
cargo fmt --check  # 验证无 diff
```

---

### P7 — CI 配置

见 7.6.7 节的模板。CI 是开源项目的"门禁"，没有 CI 的项目不会被严肃贡献者信任。

---

### P8 — CONTRIBUTING.md

**必须包含**：
1. 项目 17 条铁律（文件 ≤300、函数 ≤30、PksResult、禁止重复造轮子、写代码前查余量、测试分离、测试编写规范等）
2. DSQP 序列化分层原则（接口层 TOML，操作层 bincode）
3. Commit message 格式（如 `feat:`, `fix:`, `refactor:`, `test:`, `docs:`）
4. PR 流程（fork → branch → commit → push → PR）
5. 测试要求（新增功能必须附带测试，遵循铁律 16/17 规范）

---

### P9 — rust-toolchain.toml

固定工具链版本，确保所有开发者和 CI 使用相同版本的 Rust。

### P10 — CI 脚本自测覆盖（新增）

**问题**：`scripts/` 下的检查脚本（`check-file-length.sh`、`check-test-ratio.sh`、`check-comment-density.sh`）是 CI 的核心组件，但它们本身没有测试覆盖。如果 Rust 版本升级导致 `cargo` 输出格式变化，或 `wc`/`grep` 的行为在不同平台有差异，脚本会静默失效，CI 形同虚设。

**解决方案**：为每个 CI 脚本编写测试，放入 `tests/ci_scripts_tests.rs`。

**测试要求**（每个脚本至少 3 个测试，遵循铁律 17 AAA 模板）：

```rust
// tests/ci_scripts_tests.rs

/// 验证 check-file-length.sh 对合规文件返回退出码 0
#[test]
fn check_file_length_passes_compliant_file() {
    // Arrange: 创建一个 50 行的临时 .rs 文件
    // Act: 运行 bash scripts/check-file-length.sh <tmp_dir>
    // Assert: 退出码 == 0
}

/// 验证 check-file-length.sh 对超长文件返回非 0 退出码
#[test]
fn check_file_length_fails_on_oversized_file() {
    // Arrange: 创建一个 500 行的临时 .rs 文件
    // Act: 运行脚本
    // Assert: 退出码 != 0，stderr 包含文件名
}

/// 验证 check-file-length.sh 对空目录返回退出码 0
#[test]
fn check_file_length_handles_empty_directory() {
    // Arrange: 空临时目录
    // Act: 运行脚本
    // Assert: 退出码 == 0
}
```

**覆盖的脚本清单**：

| 脚本 | 测试数 | 覆盖场景 |
|------|--------|---------|
| `check-file-length.sh` | 3 | 合规文件 / 超长文件 / 空目录 |
| `check-test-ratio.sh` | 3 | 合规比例 / 超标比例 / 无测试文件 |
| `check-comment-density.sh` | 3 | 高密度 / 低密度 / 纯数据结构文件 |

**关键设计原则**：
- 脚本本身只用 `wc -l`、`grep`、`awk` 等 POSIX 通用工具，**禁止依赖 `cargo metadata` 输出格式**（版本敏感）
- 测试使用 `tempfile::tempdir()` 创建临时目录，不依赖工作目录（铁律 17）
- 脚本必须有 `set -euo pipefail`（bash 严格模式）

---

## 7.8 返修优先级排序

| 优先级 | 任务 | 理由 |
|---|---|---|
| **P0（阻塞）** | S7.9 修复编译失败 | 不编译一切免谈 |
| **P1（紧接）** | S7.12 Clippy 零 warning | 编译通过后立即处理 |
| **P1** | S7.13 测试 API 一致性 | 让 `cargo test --no-run` 通过 |
| **P2** | S7.10 文件长度审计 | 代码质量基础 |
| **P2** | S7.11 函数长度审计 | 同上 |
| **P2** | S7.14 格式化 | 快速完成 |
| **P3** | S7.16 CI 配置 | 开源基础设施 |
| **P3** | S7.17 CONTRIBUTING.md | 社区入口 |
| **P3** | S7.18 rust-toolchain.toml | 环境一致性 |
| **P3** | S7.19 CI 脚本自测覆盖 | 确保 CI 本身不失效 |

---

## 7.9 遗留说明

- S7.1-S7.6 的文件拆分工作已完成（executor 拆出 50+ 子模块，vector/store 拆出 lifecycle 等）
- S7.6 `crypto/retry.rs` 已存在，但需验证是否所有重试逻辑都统一使用了它
- 当前 `cargo check --lib` 失败是 Plan 1（S1.23 统一 BitcaskConfig）和 Plan 7 的交叉问题
- CI 配置和 CONTRIBUTING.md 是开源冲刺 60 分的必备项
