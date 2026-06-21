# PKS-DB 本地任务运行器（Plan 18 铁律 18 要求）
#
# 用法：
#   just           # 显示可用任务
#   just ci        # 完整本地预检（CI 等价）
#   just dudect    # 运行 dudect 时序泄露检测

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

# --- 本地 CI 预检（铁律 18：提交前必跑）---

# 完整本地预检（CI 等价命令组合）
ci: fmt clippy check test check-len check-test-ratio
    @echo "=== CI 预检全部通过 ==="
