# PKS-DB justfile — 一键命令
# 用法：just ci / just test / just clippy / just ratio

# 默认任务
default:
    @just --list

# CI 全量检查（等效 GitHub Actions）
ci:
    .\scripts\pre-commit.ps1

# CI 跳过测试（仅检查铁律 16/2，快速模式）
ci-fast:
    .\scripts\pre-commit.ps1 -SkipTests

# 全量测试
test:
    cargo test --all-targets --no-fail-fast

# lib 测试
test-lib:
    cargo test --lib

# Clippy
clippy:
    cargo clippy --all-targets -- -D warnings

# 铁律 16：测试比例检查
ratio:
    bash scripts/check-test-ratio.sh

# 铁律 2：文件长度检查
length:
    bash scripts/check-file-length.sh

# Golden test（Plan 0 功能保全）
golden:
    cargo test --test golden_tests

# Benchmark
bench:
    cargo bench --bench pax_benchmark
