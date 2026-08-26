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

# 快速测试（release-fast 档：无 LTO、16 codegen-units、增量编译，编译远快于 release）
test-fast *ARGS:
    cargo test --profile release-fast {{ARGS}}

# 600K 行三层扫描诊断（tiered 修复对账工具，输出三方对账+分层计时）
diag:
    cargo test --profile release-fast --features manual-bench,sql-full --test scan_timing_diagnosis -- --nocapture

# 全 feature 全 target 编译检查（check 版，避免链接期内存峰值；验证门控完整性）
check-all:
    cargo check --all-targets --all-features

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
    @echo "=== CI 预检基础检查通过 ==="

# --- 安全/并发/持久化/密码学检查（铁律30-34）---

# 铁律30：信息泄露防护检查
check-info-leak:
    bash scripts/check-security-info-leak.sh

# 铁律31：并发安全检查
check-concurrency:
    bash scripts/check-concurrency-safety.sh

# 铁律32：持久化完整性检查
check-persistence:
    bash scripts/check-persistence-integrity.sh

# 铁律33：密码学安全检查
check-crypto:
    bash scripts/check-cryptography-safety.sh

# 铁律34：性能基准检查
check-perf:
    bash scripts/check-performance-benchmarks.sh

# 完整本地预检（包含所有铁律30-38检查）
ci-full: ci check-info-leak check-concurrency check-persistence check-crypto check-perf check-supply-chain check-secrets check-license check-backup
    @echo "=== CI 预检全部通过（含铁律30-38）==="

# 铁律35：供应链安全检查
check-supply-chain:
    bash scripts/check-supply-chain.sh

# 铁律36：密钥泄露检查
check-secrets:
    bash scripts/check-secrets.sh

# 铁律37：许可证合规检查
check-license:
    bash scripts/check-license-compliance.sh

# 铁律38：备份验证检查
check-backup:
    bash scripts/verify-backup.sh

# 完整安全扫描（铁律30/33/35/36）
security-full: check-info-leak check-crypto check-supply-chain check-secrets
    @echo "=== 安全扫描全部通过（含供应链和密钥泄露）==="

# 完整合规扫描（铁律37）
compliance-full: check-license
    @echo "=== 合规扫描全部通过（含许可证、出口、商用密码）==="

# 完整业务连续性扫描（铁律38）
continuity-full: check-backup
    @echo "=== 业务连续性扫描全部通过（含备份、恢复、健康检查）==="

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

# cargo doc 零 warning 检查（公开 API 文档覆盖）+ 陈旧路径门
# （plan34 §7 S6 承诺补落地：拆分后旧路径不得回归实体文件——shim 化的
# 转发层一旦被塞回实现，全库 crate::x::y 路径会静默绑回根包巨石）
doc-check:
    cargo doc --no-deps
    python scripts/check_stale_paths.py

# --- 发布前完整检查 ---

# 发布前完整预检（CI 全部 workflow 等价）
release-check: ci security semver doc-check
    @echo "=== 发布前检查全部通过 ==="
