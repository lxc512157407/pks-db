# Gitee/GitHub 代码审查集成指南

本指南介绍如何将 PKS-DB 的自动化代码质量检查集成到 Gitee/GitHub 的 Pull Request 审查流程中，实现"提交即审查"的自动化质量门禁。

## 目录

1. [集成概览](#集成概览)
2. [GitHub Actions 集成](#github-actions-集成)
3. [Gitee Go 集成](#gitee-go-集成)
4. [代码审查评论机器人](#代码审查评论机器人)
5. [审查检查清单模板](#审查检查清单模板)
6. [最佳实践](#最佳实践)

---

## 集成概览

### 已实现的自动化检查（CI.yml 中）

| 检查项 | 工具 | 说明 |
|--------|------|------|
| ✅ 代码格式化 | `cargo fmt --check` | 确保风格统一 |
| ✅ Clippy 零警告 | `cargo clippy` | 常见反模式检测 |
| ✅ 文件长度 | `check-file-length.sh` | 铁律 2：≤400 行 |
| ✅ 测试比例 | `check-test-ratio.sh` | 铁律 16：测试覆盖率 |
| ✅ 注释密度 | `check-comment-density.sh` | 铁律 21：文档完整性 |
| ✅ 插件命名 | `check-plugin-naming.sh` | 铁律 25：命名规范 |
| ✅ 代码质量反模式 | `code_quality_check.ps1` | 硬编码/路径重复/不对称/探针污染 |
| ✅ 函数复杂度 | `check-function-complexity.ps1` | 铁律 3：≤50 行 |
| ✅ 时序泄露检测 | dudect | 密码学常量时间检测 |
| ✅ 代码覆盖率 | cargo-llvm-cov | 覆盖率门禁 |

### 集成架构

```
开发者提交 PR → Gitee/GitHub CI 触发 → 运行所有质量检查 → 自动评论审查结果
                            ↓
                    ✅ 全部通过 → 可合并标记
                    ❌ 检查失败 → 具体错误行号 → 开发者修复
```

---

## GitHub Actions 集成

### 1. 增强现有 CI.yml（已实现基础版）

当前 `.github/workflows/ci.yml` 已包含基础检查，建议增强为 PR 评论模式：

```yaml
name: CI Code Review

on:
  pull_request:
    branches: [ master, main ]
  push:
    branches: [ master, main ]

env:
  CARGO_TERM_COLOR: always

jobs:
  code-review:
    runs-on: ubuntu-latest
    name: Automated Code Review
    outputs:
      review_comment: ${{ steps.review.outputs.comment }}
      has_issues: ${{ steps.review.outputs.has_issues }}

    steps:
      - uses: actions/checkout@v4

      - uses: dtolnay/rust-toolchain@stable
        with:
          components: clippy, rustfmt, llvm-tools-preview

      - uses: Swatinem/rust-cache@v2

      # =====================================================================
      # 基础质量检查
      # =====================================================================
      - name: Check formatting
        id: fmt
        run: cargo fmt --check
        continue-on-error: true

      - name: Clippy check
        id: clippy
        run: cargo clippy --all-targets -- -D warnings
        continue-on-error: true

      - name: Check file lengths (Iron Rule 2)
        id: file-length
        run: bash scripts/check-file-length.sh
        continue-on-error: true

      - name: Check test ratio (Iron Rule 16)
        id: test-ratio
        run: bash scripts/check-test-ratio.sh
        continue-on-error: true

      - name: Check comment density (Iron Rule 21)
        id: comment-density
        run: bash scripts/check-comment-density.sh
        continue-on-error: true

      # =====================================================================
      # 新增：代码质量反模式检查（需要 pwsh）
      # =====================================================================
      - name: Setup PowerShell
        uses: actions/setup-powershell@v1
        with:
          version: latest

      - name: Code quality anti-pattern check
        id: code-quality
        run: pwsh scripts/code_quality_check.ps1 -Check all -TargetDir src
        continue-on-error: true

      - name: Function complexity check (Iron Rule 3)
        id: complexity
        run: pwsh scripts/check-function-complexity.ps1 -TargetDir src -MaxLines 50
        continue-on-error: true

      # =====================================================================
      # 编译 & 测试（基础正确性）
      # =====================================================================
      - name: Compile check
        id: compile
        run: cargo check --all-targets
        continue-on-error: true

      - name: Test
        id: test
        run: cargo test --lib --tests --no-fail-fast 2>&1 | tail -100
        continue-on-error: true

      # =====================================================================
      # 生成审查评论
      # =====================================================================
      - name: Generate review comment
        id: review
        run: |
          COMMENT=$(cat << 'EOF'
          ## 🤖 自动化代码审查报告

          ### ✅ 基础质量检查
          | 检查项 | 结果 |
          |--------|------|
          | 代码格式化 | ${{ steps.fmt.outcome == 'success' && '✅ 通过' || '❌ 失败' }} |
          | Clippy 零警告 | ${{ steps.clippy.outcome == 'success' && '✅ 通过' || '❌ 失败' }} |
          | 文件长度 (≤400 行) | ${{ steps.file-length.outcome == 'success' && '✅ 通过' || '❌ 失败' }} |
          | 测试比例 | ${{ steps.test-ratio.outcome == 'success' && '✅ 通过' || '⚠️ 警告' }} |
          | 注释密度 | ${{ steps.comment-density.outcome == 'success' && '✅ 通过' || '⚠️ 警告' }} |

          ### 🔍 代码质量反模式检测
          | 检查项 | 结果 |
          |--------|------|
          | 硬编码检测 | ${{ steps.code-quality.outcome == 'success' && '✅ 通过' || '⚠️ 发现硬编码' }} |
          | 路径处理重复 | ${{ steps.code-quality.outcome == 'success' && '✅ 通过' || '⚠️ 需提取公共函数' }} |
          | 持久化对称 | ${{ steps.code-quality.outcome == 'success' && '✅ 通过' || '⚠️ 检查 load/save 逻辑' }} |
          | 探针 Key 污染 | ${{ steps.code-quality.outcome == 'success' && '✅ 通过' || '⚠️ 发现探针 Key' }} |
          | 函数复杂度 (≤50行) | ${{ steps.complexity.outcome == 'success' && '✅ 通过' || '⚠️ 需拆分函数' }} |

          ### 🔨 编译测试
          | 检查项 | 结果 |
          |--------|------|
          | 编译检查 | ${{ steps.compile.outcome == 'success' && '✅ 通过' || '❌ 编译失败' }} |
          | 单元测试 | ${{ steps.test.outcome == 'success' && '✅ 通过' || '❌ 测试失败' }} |

          ---

          **提示**：点击 CI 日志查看具体的失败位置和行号。

          ---
          *本评论由自动化脚本生成，不替代人工代码审查*
          EOF
          )
          echo "comment<<EOF" >> $GITHUB_OUTPUT
          echo "$COMMENT" >> $GITHUB_OUTPUT
          echo "EOF" >> $GITHUB_OUTPUT

          # 判断是否有问题
          if [[ "${{ steps.fmt.outcome }}" != "success" ||
                "${{ steps.clippy.outcome }}" != "success" ||
                "${{ steps.compile.outcome }}" != "success" ||
                "${{ steps.test.outcome }}" != "success" ]]; then
            echo "has_issues=true" >> $GITHUB_OUTPUT
          else
            echo "has_issues=false" >> $GITHUB_OUTPUT
          fi

      # =====================================================================
      # 添加评论到 PR
      # =====================================================================
      - name: Find previous comment
        uses: peter-evans/find-comment@v2
        id: find-comment
        with:
          issue-number: ${{ github.event.pull_request.number }}
          comment-author: 'github-actions[bot]'
          body-includes: '自动化代码审查报告'

      - name: Create or update review comment
        uses: peter-evans/create-or-update-comment@v3
        with:
          comment-id: ${{ steps.find-comment.outputs.comment-id }}
          issue-number: ${{ github.event.pull_request.number }}
          body: ${{ steps.review.outputs.comment }}
          edit-mode: replace

      # =====================================================================
      # 标记 PR 状态
      # =====================================================================
      - name: Label PR - Ready
        if: steps.review.outputs.has_issues == 'false'
        uses: actions-ecosystem/action-add-labels@v1
        with:
          labels: '✅ 审查通过'

      - name: Label PR - Needs Fix
        if: steps.review.outputs.has_issues == 'true'
        uses: actions-ecosystem/action-add-labels@v1
        with:
          labels: '🚧 需要修复'

  # =====================================================================
  # 覆盖率报告（单独 Job）
  # =====================================================================
  coverage-report:
    runs-on: ubuntu-latest
    needs: code-review

    steps:
      - uses: actions/checkout@v4

      - uses: dtolnay/rust-toolchain@stable
        with:
          components: llvm-tools-preview

      - uses: taiki-e/install-action@v2
        with:
          tool: cargo-llvm-cov

      - name: Generate coverage report
        run: |
          cargo llvm-cov --lcov --output-path coverage.lcov

      - name: Coverage Report
        uses: romeovs/lcov-reporter-action@v0.3.1
        with:
          lcov-file: coverage.lcov
          github-token: ${{ secrets.GITHUB_TOKEN }}
```

### 2. Required Status Checks（仓库设置）

在 GitHub 仓库设置中启用：

1. 进入 **Settings → Branches → Branch protection rule**
2. 选择你的主分支（master/main）
3. 勾选 **Require status checks to pass before merging**
4. 添加需要通过的检查：
   - `code-review / Clippy check`
   - `code-review / Compile check`
   - `code-review / Test`
   - `code-review / Function complexity check`
5. 勾选 **Require branches to be up to date before merging**

---

## Gitee Go 集成

### Gitee Go 流水线配置（`.gitee/workflows/code-review.yml`）

```yaml
name: 自动化代码审查

trigger:
  push:
    branches:
      - master
      - develop
  pull_request:
    branches:
      - master
      - develop

stages:
  - stage: 代码质量审查
    name: Code Quality Review
    jobs:
      - job:
        name: Rust Code Review
        steps:
          - checkout: self
            fetch-depth: 0

          - task: UseRustToolchain@1
            inputs:
              channel: stable
              components: clippy, rustfmt, llvm-tools-preview

          - task: Cache@2
            inputs:
              key: cargo | "${{ hashFiles('**/Cargo.lock') }}"
              path: target
              restore-keys: cargo

          # =================================================================
          # 基础质量检查
          # =================================================================
          - script: cargo fmt --check
            displayName: "检查代码格式化"
            continueOnError: true

          - script: cargo clippy --all-targets -- -D warnings
            displayName: "Clippy 零警告检查"
            continueOnError: true

          - script: bash scripts/check-file-length.sh
            displayName: "检查文件长度 (铁律 2)"
            continueOnError: true

          - script: bash scripts/check-test-ratio.sh
            displayName: "检查测试比例 (铁律 16)"
            continueOnError: true

          # =================================================================
          # 代码质量反模式
          # =================================================================
          - script: |
              sudo apt-get update && sudo apt-get install -y pwsh
              pwsh scripts/code_quality_check.ps1 -Check all -TargetDir src
            displayName: "代码质量反模式检测"
            continueOnError: true

          - script: |
              pwsh scripts/check-function-complexity.ps1 -TargetDir src -MaxLines 50
            displayName: "函数复杂度检查 (铁律 3)"
            continueOnError: true

          # =================================================================
          # 编译测试
          # =================================================================
          - script: cargo check --all-targets
            displayName: "编译检查"
            continueOnError: true

          - script: cargo test --lib --tests
            displayName: "单元测试"
            continueOnError: true

          # =================================================================
          # 生成审查评论
          # =================================================================
          - task: AddPRComment@1
            inputs:
              content: |
                ## 🤖 Gitee Go 自动化代码审查报告

                | 检查项 | 结果 | 说明 |
                |--------|------|------|
                | 代码格式化 | {{step.cargo-fmt.outcome}} | |
                | Clippy 零警告 | {{step.cargo-clippy.outcome}} | |
                | 文件长度检查 | {{step.file-length.outcome}} | ≤ 400 行 |
                | 测试比例 | {{step.test-ratio.outcome}} | 满足铁律 16 |
                | 注释密度 | {{step.comment-density.outcome}} | |
                | 代码反模式检测 | {{step.code-quality.outcome}} | |
                | 函数复杂度 | {{step.complexity.outcome}} | ≤ 50 行 |
                | 编译检查 | {{step.compile.outcome}} | |
                | 单元测试 | {{step.test.outcome}} | |

                ---
                *本评论由 Gitee Go 自动化脚本生成*
```

---

## 代码审查评论机器人

### 高级：基于 diff 的精确行级评论

如果你需要更精确的"哪一行有问题"的评论（比如 clippy 警告的具体行号），可以使用专门的评论机器人：

```yaml
# .github/workflows/clippy-review.yml
name: Clippy Line Review

on:
  pull_request:

jobs:
  review:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4

      - uses: dtolnay/rust-toolchain@stable
        with:
          components: clippy

      - name: Run clippy with JSON output
        run: cargo clippy --message-format=json > clippy-output.json
        continue-on-error: true

      - name: Parse clippy output and comment
        uses: actions/github-script@v6
        with:
          script: |
            const fs = require('fs');
            const lines = fs.readFileSync('clippy-output.json', 'utf8').split('\n');

            for (const line of lines) {
              if (!line.trim()) continue;
              try {
                const msg = JSON.parse(line);
                if (msg.reason === 'compiler-message' &&
                    msg.message.level === 'warning') {

                  const path = msg.target.src_path.replace('pks_db/', 'src/');
                  const lineNumber = msg.message.spans[0]?.line_start;

                  await github.rest.pulls.createReviewComment({
                    owner: context.repo.owner,
                    repo: context.repo.repo,
                    pull_number: context.issue.number,
                    body: `⚠️ **Clippy 警告**\n\n${msg.message.rendered}`,
                    path: path,
                    line: lineNumber,
                    commit_id: context.payload.pull_request.head.sha
                  });
                }
              } catch (e) {
                // Skip parse errors
              }
            }
```

---

## 审查检查清单模板

### PKS-DB Pull Request 审查清单

在合并任何 PR 前，请确认：

#### 🔒 安全相关（必须检查）
- [ ] 无硬编码密钥、Token、密码
- [ ] 无密码学原语时序泄露风险（dudect CI 通过）
- [ ] 敏感数据在 Drop 时被正确清零（ZeroizeOnDrop）
- [ ] 环境变量使用前有校验

#### 📐 代码质量相关（必须检查）
- [ ] `cargo fmt --check` 无警告
- [ ] `cargo clippy --all-targets -- -D warnings` 无警告
- [ ] 新文件 ≤ 400 行，新函数 ≤ 50 行（铁律 2/3）
- [ ] 新功能有相应单元测试（文件命名：`xxx_tests.rs`）
- [ ] 关键公有函数有文档注释
- [ ] 无重复代码（违反铁律 22）
- [ ] 无 `unwrap()`/`panic!()`（违反铁律 1）

#### 🏗️ 架构相关（需要检查）
- [ ] 无新增全局 static 可变状态（如必须，用 Arc Mutex 注释原因）
- [ ] 插件遵循命名规范 `category:pks.name`（铁律 25）
- [ ] 实体变更同步更新 entity_graph 持久化

#### 🧪 测试相关（必须通过）
- [ ] `cargo test --lib --tests` 全部通过
- [ ] 新增功能有对应的回归测试
- [ ] 边界条件已测试（空值、最大值、异常输入）

#### 📝 文档相关
- [ ] README / 架构文档已更新（如修改了核心逻辑）
- [ ] CHANGELOG.md 已添加条目（如对用户可见变更）

---

## 最佳实践

### 1. 渐进式门禁

**第 1 阶段（监控模式）**：全部检查 `continue-on-error: true`，只评论不阻断。收集 2-4 周数据，了解问题分布。

**第 2 阶段（警告模式）**：仅阻断 clippy/编译/测试失败，其他检查只评论不阻断。

**第 3 阶段（严格模式）**：全部检查失败即阻断 PR 合并。

### 2. 审查时间优化

- **提交时自动触发**：每次 push 自动运行基础检查（fmt/clippy/compile），1 分钟内出结果
- **每晚全量检查**：每天晚上跑全量测试、覆盖率、dudect、性能基准
- **合并前最终检查**：准备合并前自动跑完整测试套件

### 3. 与人工审查配合

- **自动化检查处理**：所有静态可检测问题交给 CI（格式、lint、编译、测试、行号警告）
- **人工审查聚焦**：架构设计、业务逻辑、安全思维、命名语义、可维护性
- **自动化不替代人工**：自动化发现"是什么"，人工判断"为什么这么做"

### 4. 常见问题处理

| 问题 | 处理方式 |
|------|---------|
| 旧代码不符合新规范 | 允许 grandfathered，但修改旧文件时必须顺带修复 |
| Clippy 警告不合理 | 加 `#[allow(clippy::xxx)]` + 注释说明理由 |
| 函数无法拆分到 ≤50 行 | 加 `// LINT: 复杂算法无法拆分` + Reviewer 人工确认 |
| CI 速度太慢 | 启用 Swatinem/rust-cache，合理并行 Jobs |

---

## 参考资源

- [GitHub Actions 文档](https://docs.github.com/actions)
- [Gitee Go 文档](https://gitee.com/help/categories/84)
- [Clippy Lints 列表](https://rust-lang.github.io/rust-clippy/master/index.html)
- [PKS-DB 工程铁律](./IRON-RULES.md)
- [PKS-DB 测试规范](../tests/README.md)

---

*最后更新：2026-06-25*
