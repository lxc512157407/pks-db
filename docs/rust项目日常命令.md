# Rust 项目日常命令速查

> 基于 PKS-DB 项目工具链（[justfile](justfile)、[clippy.toml](clippy.toml)、[deny.toml](deny.toml)）整理。
> 对标顶级开源项目（TiKV / sled / datafusion / ring / RustCrypto）的质量标准。

---

## 一、代码规范（基础四件套）

```bash
cargo fmt --check                          # 格式检查（不改动文件）
cargo fmt                                  # 自动格式化
cargo clippy --all-targets -- -D warnings  # Clippy 零容忍（铁律 18 强制）
cargo check --all-targets                  # 全量编译检查（src + tests + bins）
```

> [clippy.toml](clippy.toml) 已配置 `cognitive-complexity-threshold = 10`（铁律 3：圈复杂度 ≤10）。

---

## 二、测试验证

```bash
cargo test --all-targets                   # 全量测试（铁律 24 唯一合格标准）
cargo test --lib                           # 仅 src/ 单元测试
cargo test --test <name>                   # 跑单个集成测试套件
cargo test --features manual-bench         # 含 benchmark 编译
cargo bench --features manual-bench        # 性能基准（criterion）
cargo bench --features manual-bench --bench <name>  # 跑单个 benchmark
```

---

## 三、依赖与安全审计

```bash
cargo audit                                # RustSec 公告漏洞扫描
cargo deny check                           # 许可证 + 禁用 crate + 重复版本 + 公告
cargo deny check advisories                # 仅漏洞公告
cargo deny check licenses                  # 仅许可证
cargo deny check bans                      # 仅重复依赖 / 禁用 crate
cargo outdated                             # 检查过时依赖
cargo tree --duplicates                    # 查看重复依赖
cargo udeps                                # 检测未使用依赖
```

> [deny.toml](deny.toml) 已配置 `multiple-versions = "warn"` 和许可证白名单（MIT/Apache-2.0/BSD/ISC/Zlib/MPL-2.0 等）。

---

## 四、API 稳定性与文档

```bash
cargo semver-checks --baseline-rev HEAD~1  # API 破坏性变更检测（未发布到 crates.io 时用）
cargo semver-checks                        # 发布后自动对比 registry 版本
cargo semver-checks --list                 # 列出所有可用 lint 规则
cargo doc --no-deps                        # 文档零 warning 检查（公开 API 文档覆盖）
cargo public-api                           # 公开 API 覆盖率（配合铁律 21）
```

---

## 五、代码深度分析

```bash
cargo clippy --all-targets --all-features -- -D warnings  # 全 feature clippy
cargo llvm-cov --all-targets                 # 覆盖率（Plan 13 工具链）
cargo llvm-cov --all-targets --html          # HTML 覆盖率报告
cargo mutants                                # 变异测试（铁律 29 阶段 3，protocol/ 模块强制）
cargo fuzz run <target>                      # 模糊测试（铁律 29 阶段 4，protocol/ 模块强制）
```

---

## 六、项目自定义脚本（[scripts/](scripts)）

| 命令 | 铁律 | 用途 |
|------|------|------|
| `bash scripts/check-file-length.sh` | 铁律 2 | 核心文件 ≤400 行 / 数据结构 ≤600 行 |
| `bash scripts/check-test-ratio.sh` | 铁律 16 | src/ 内嵌测试 ≤ 正式代码 30% |
| `bash scripts/check-comment-density.sh` | 铁律 21 | 注释密度检测 |
| `bash scripts/check-duplication.sh` | 铁律 22 | 代码重复度检测（>3 处相似需提取） |
| `bash scripts/run-dudect.sh all` | Plan 14 S14.5 | 时序泄露检测（常量时间验证） |
| `bash scripts/run-dudect.sh sm4` | - | 单独 SM4 dudect |
| `bash scripts/run-dudect.sh sm2` | - | 单独 SM2 点运算 dudect |

---

## 七、一键命令（[justfile](justfile)）

> **最常用**——在 `pks-db` 目录下用 `just` 执行。

| 命令 | 等价内容 | 使用场景 |
|------|---------|---------|
| `just ci` | fmt + clippy + check + test + 三个脚本检查 | **提交前必跑**（CI 等价） |
| `just security` | audit + deny + dudect | 安全敏感改动（crypto/） |
| `just release-check` | ci + security + semver + doc-check | **发布前全量门禁** |
| `just fmt` | `cargo fmt --check` | 仅格式检查 |
| `just clippy` | `cargo clippy --all-targets -- -D warnings` | 仅 clippy |
| `just check` | `cargo check --all-targets` | 仅编译检查 |
| `just test` | `cargo test --all-targets` | 仅全量测试 |
| `just bench` | `cargo bench --features manual-bench` | 性能基准 |
| `just audit` | `cargo audit` | 漏洞扫描 |
| `just deny` | `cargo deny check` | 许可证 / 禁用检查 |
| `just semver` | `cargo semver-checks --baseline-rev HEAD~1` | API 兼容性 |
| `just doc-check` | `cargo doc --no-deps` | 文档检查 |

---

## 八、工具安装（一次性）

```bash
# 基础工具（rustup 自带 rustfmt / clippy）
rustup component add rustfmt clippy

# 安全与依赖
cargo install cargo-audit cargo-deny cargo-outdated cargo-udeps

# API 与文档
cargo install cargo-semver-checks cargo-public-api

# 覆盖率与测试深度
cargo install cargo-llvm-cov cargo-mutants cargo-fuzz

# just 任务运行器
cargo install just
```

---

## 九、推荐日常流程

### 9.1 日常开发循环

```bash
# 改代码后
cargo fmt && cargo clippy --all-targets -- -D warnings

# 提交前
just ci              # 本地预检，等价 CI 全流程
```

### 9.2 安全敏感改动（crypto / storage / plugin）

```bash
just security        # audit + deny + dudect 全套
```

### 9.3 发版前

```bash
just release-check   # ci + security + semver + doc-check 全量门禁
```

### 9.4 PR 自检清单

- [ ] `cargo fmt --check` 通过
- [ ] `cargo clippy --all-targets -- -D warnings` 零 warning
- [ ] `cargo test --all-targets` 全绿
- [ ] 文件长度 / 测试比例 / 注释密度 / 重复度脚本通过
- [ ] 涉及 crypto 的改动有 KAT 测试对照国标向量
- [ ] 涉及 public API 改动跑过 `cargo semver-checks`

---

## 十、铁律与命令对照速查

| 铁律 | 命令 / 脚本 |
|------|------------|
| 铁律 2（文件长度） | `bash scripts/check-file-length.sh` |
| 铁律 3（圈复杂度 ≤10） | `cargo clippy`（clippy.toml 配置） |
| 铁律 16（测试分离） | `bash scripts/check-test-ratio.sh` |
| 铁律 18（CI 自动化） | `just ci` |
| 铁律 21（注释密度） | `bash scripts/check-comment-density.sh` |
| 铁律 22（重复度） | `bash scripts/check-duplication.sh` / `npx jscpd` |
| 铁律 24（全量编译验证） | `cargo test --all-targets` |
| 铁律 25（插件命名） | CI grep 正则校验 |
| 铁律 28（根目录规范） | CI find 白名单校验 |
| 铁律 29（测试闭环） | `cargo mutants` + `cargo fuzz`（protocol/ 强制） |
