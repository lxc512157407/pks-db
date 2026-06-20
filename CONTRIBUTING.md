# Contributing to PKS-DB

感谢你对 PKS-DB 的贡献兴趣！

## 开发环境

1. 安装 [Rust](https://rustup.rs/)（版本由 `rust-toolchain.toml` 锁定）
2. Clone 仓库：`git clone https://github.com/pks-db/pks-db.git`
3. 编译检查：`cargo check --all-targets`
4. 运行测试：`cargo test --all-targets`

## 代码规范

本项目遵循 **23 条工程铁律**，完整定义见 [`.trae/rules/project_rules.md`](.trae/rules/project_rules.md)。以下为速查摘要，不在此重复全部条款。

### 核心规则速查

| 规则 | 说明 |
|------|------|
| 文件长度 | 核心逻辑文件 ≤ 400 行；纯数据结构/枚举文件 ≤ 600 行（铁律 2） |
| 函数长度 | ≤ 50 行 AND 圈复杂度 ≤ 10（铁律 3） |
| 错误处理 | 使用 `PksResult<T>`，禁止 `unwrap()`/`panic!()`（铁律 1） |
| 禁止重复造轮子 | 实现新功能前先搜索是否已有实现（铁律 1） |
| 写代码前查余量 | 文件 ≥ 320 行（400 的 80%）或函数 ≥ 40 行时先拆分再加逻辑（铁律 15） |
| DSQP 序列化分层 | 接口层 TOML / JSON；操作层 bincode 二进制（铁律 1） |
| 注释密度 | 算法/业务函数必须有"为什么"注释，4 层注释体系（铁律 21） |
| 代码重复度 | >3 处相似代码必须提取公共函数（铁律 22） |
| 错误链 | Display 用户友好 + Debug 完整链路 + 实现 `source()`（铁律 19） |
| 环境变量覆盖 | `PKS_*` 前缀可覆盖 TOML 配置（铁律 20） |
| 测试分离 | 集成测试放 `tests/`，私有单元测试可内嵌但 ≤ 30%（铁律 16） |
| 测试编写 | AAA 模板（Arrange-Act-Assert），行为描述命名（铁律 17） |
| CI 自动化 | 所有验收标准必须有对应的 CI 检查脚本（铁律 18） |
| 功能保全 | 重构前先建立基线 + golden test，功能保留率 100%（铁律 23） |

### 铁律分组

| 组 | 铁律编号 | 主题 |
|----|----------|------|
| A 编码 | 2, 3, 21, 22 | 文件/函数长度、注释密度、代码重复度 |
| B 预防 | 15 | 写代码前查余量 |
| C 流程 | 5, 6, 7, 24 | 备份、拆分验证、持久化验证、全量编译 |
| D 修复 | 8, 9, 10, 12, 13, 23 | 全局修复、真正修复、功能保全 |
| E 审查 | 11, 18 | 代码审查双维度、CI 自动化 |
| F 测试 | 16, 17 | 测试分离、测试编写规范 |
| G 工程 | 1, 14, 19, 20 | 二进制优先、智能适配器、错误链、环境变量 |

## 提交规范

使用 [Conventional Commits](https://www.conventionalcommits.org/) 格式：

```
feat: 新增向量搜索支持 IVF-PQ 引擎
fix: 修复 SM2 签名重试逻辑
refactor: 拆分 executor/mod.rs 到子模块
test: 补充 tokenizer 模块测试
docs: 更新 CONTRIBUTING.md
```

## PR 流程

1. Fork 仓库
2. 创建分支：`git checkout -b feat/your-feature`
3. 提交代码：`git commit -m "feat: your feature"`
4. 推送分支：`git push origin feat/your-feature`
5. 创建 Pull Request
6. PR 自检清单：
   - `cargo fmt --check` 通过
   - `cargo clippy --all-targets -- -D warnings` 零 warning
   - `cargo test --all-targets` 全量通过
   - `bash scripts/check-file-length.sh` 通过
   - `bash scripts/check-test-ratio.sh` 通过

## 测试要求

- 新增功能必须附带测试（遵循铁律 16/17 规范）
- 修复 Bug 必须附带回归测试
- 密码学代码必须有 KAT（Known Answer Test）
- 运行 `cargo test --all-targets` 确保全部通过
- 运行 `cargo clippy --all-targets -- -D warnings` 确保零 warning

## CI 基础设施

CI 流水线定义在 `.github/workflows/ci.yml`，包含以下检查步骤：

1. `cargo fmt --check` — 格式化检查
2. `cargo clippy --all-targets -- -D warnings` — Clippy 零容忍
3. `cargo check --all-targets` — 全量编译
4. `cargo test --all-targets` — 全量测试
5. `bash scripts/check-file-length.sh` — 铁律 2 文件长度检查
6. `bash scripts/check-test-ratio.sh` — 铁律 16 测试比例检查
7. `bash scripts/check-comment-density.sh` — 铁律 21 注释密度检查

本地预检命令：
```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
bash scripts/check-file-length.sh
bash scripts/check-test-ratio.sh
bash scripts/check-comment-density.sh
```
