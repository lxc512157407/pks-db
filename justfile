# PKS-DB 本地任务运行器（Plan 18 铁律 18 要求）
#
# 用法：
#   just              # 显示可用任务
#   just ci           # 完整本地预检（CI 等价）
#   just dudect       # 运行 dudect 时序泄露检测
#   just bench        # 运行 criterion 性能基准
#   just audit        # 运行 cargo-audit 漏洞扫描
#   just deny         # 运行 cargo-deny 许可证/禁用检查
#   just semver       # 运行 cargo-semver-checks API 兼容性检查
#   just security     # 完整安全扫描套件（audit + deny + dudect）

set windows-powershell

# 默认：列出所有任务
default:
    @just --list

# --- 代码质量检查 ---

# 格式化检查
fmt:
    cargo fmt --check

# Clippy 零容忍
clippy:
    cargo clippy --all-targets -- -D warnings

# 全量编译检查
check:
    cargo check --all-targets

# 全量测试
test:
    cargo test --all-targets

# 文件长度检查（铁律 2：核心≤400/数据结构≤600）
check-len:
    bash scripts/check-file-length.sh

# 测试比例检查（铁律 16：src/内嵌测试≤正式代码30%）
check-test-ratio:
    bash scripts/check-test-ratio.sh

# 注释密度检查（铁律 21）
check-comment-density:
    bash scripts/check-comment-density.sh

# 根目录整洁度检查（铁律 28：禁止杂散文件在根目录）
check-root:
    bash scripts/check-root-cleanliness.sh

# --- dudect 时序泄露检测（Plan 14 S14.5）---

# dudect 环境检查
dudect-check:
    bash scripts/run-dudect.sh --check

# 运行全部 dudect 时序 bench（release 模式，默认 10 万样本）
dudect:
    bash scripts/run-dudect.sh all

# 快速 dudect（1 万样本，CI 验证用）
dudect-fast:
    $env:DUDECT_SAMPLES=10000; bash scripts/run-dudect.sh all

# 单独运行 SM4 dudect
dudect-sm4:
    bash scripts/run-dudect.sh sm4

# 单独运行 SM2 点运算 dudect
dudect-sm2:
    bash scripts/run-dudect.sh sm2

# 单独运行 SM2 签名 dudect
dudect-sign:
    bash scripts/run-dudect.sh sign

# 单独运行 SM2 加解密/验签/密钥生成 dudect
dudect-ops:
    bash scripts/run-dudect.sh ops

# --- 本地 CI 预检（铁律 18：提交前必跑）---

# 完整本地预检（CI 等价命令组合）
ci: fmt clippy check test check-len check-test-ratio check-comment-density check-root
    @echo "=== CI 预检全部通过 ==="

# --- 性能基准测试（CI benchmark.yml 等价）---

# 运行全部 criterion 基准测试（manual-bench feature 门控）
bench:
    cargo bench --features manual-bench

# 运行单个 benchmark（传入 bench 名称）
bench-one BENCH:
    cargo bench --features manual-bench --bench {{BENCH}}

# --- 安全扫描（CI security-audit.yml 等价）---

# cargo-audit：RustSec 公告漏洞扫描
audit:
    cargo audit

# cargo-deny：许可证 / 禁用 crate / 重复版本 / 公告检查
deny:
    cargo deny check

# cargo-deny 单项检查
deny-advisories:
    cargo deny check advisories

deny-licenses:
    cargo deny check licenses

deny-bans:
    cargo deny check bans

# 完整安全扫描套件（audit + deny + dudect）
security: audit deny dudect
    @echo "=== 安全扫描全部通过 ==="

# --- API 稳定性检查（CI api-stability.yml 等价）---

# cargo-semver-checks：公开 API 破坏性变更检测
# --baseline-rev HEAD~1：与上一个 commit 对比（项目未发布到 crates.io）
# 发布到 crates.io 后可去掉 --baseline-rev，自动与 registry 版本对比
semver:
    cargo semver-checks --baseline-rev HEAD~1

# cargo-semver-checks：列出所有可用 lint 规则
semver-list:
    cargo semver-checks --list

# cargo doc 零 warning 检查（公开 API 文档覆盖）
doc-check:
    cargo doc --no-deps

# --- 发布前完整检查 ---

# 发布前完整预检（CI 全部 workflow 等价）
release-check: ci security semver doc-check
    @echo "=== 发布前检查全部通过 ==="
