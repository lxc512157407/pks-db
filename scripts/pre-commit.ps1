﻿﻿<#
.SYNOPSIS
    PKS-DB pre-commit check (Windows compatible).
.DESCRIPTION
    Runs all gate checks before commit.
    覆盖铁律 2/16/18/24，以及 Plan 13 覆盖率门禁。
.USAGE
    .\scripts\pre-commit.ps1               # 快速预检（跳过测试与覆盖率）
    .\scripts\pre-commit.ps1 -Full         # 全量（测试 + clippy + 覆盖率门禁）
    .\scripts\pre-commit.ps1 -Full -SkipCoverage
#>

param(
    [switch]$Full,         # 全量预检（含 cargo test + clippy + 覆盖率）
    [switch]$SkipCoverage  # 配合 -Full：跑测试但不跑覆盖率
)

# -Full 与 -SkipTests 互斥（向后兼容旧参数 -SkipTests 时走快速路径）
$failed = $false

function Write-Step { param([string]$Title) Write-Host "" ; Write-Host "=== $Title ===" -ForegroundColor Cyan }
function Write-Pass { param([string]$Msg) Write-Host "  [PASS] $Msg" -ForegroundColor Green }
function Write-Fail { param([string]$Msg) Write-Host "  [FAIL] $Msg" -ForegroundColor Red ; $script:failed = $true }

# --- Step 1: 铁律 16 测试代码比例 ---
Write-Step "Step 1: Rule 16 - Test ratio check"
$output = & bash scripts/check-test-ratio.sh 2>&1
$output | ForEach-Object { Write-Host "  $_" }
if ($LASTEXITCODE -ne 0) { Write-Fail "check-test-ratio exit=$LASTEXITCODE" }
else { Write-Pass "All files compliant" }

# --- Step 2: 铁律 2 文件长度 ---
Write-Step "Step 2: Rule 2 - File length check"
$output = & bash scripts/check-file-length.sh 2>&1
$output | ForEach-Object { Write-Host "  $_" }
if ($LASTEXITCODE -ne 0) { Write-Fail "check-file-length exit=$LASTEXITCODE" }
else { Write-Pass "All files compliant" }

# --- Step 3: 铁律 18 格式化（cargo fmt --check）---
Write-Step "Step 3: Rule 18 - cargo fmt --check"
& cargo fmt --check 2>&1 | Out-Null
if ($LASTEXITCODE -ne 0) { Write-Fail "fmt exit=$LASTEXITCODE (run: cargo fmt)" }
else { Write-Pass "Formatting clean" }

# --- Step 4: 铁律 24 全量测试（仅 -Full）---
if ($Full) {
    Write-Step "Step 4: Rule 24 - Full test suite"
    $output = & cargo test --all-targets --no-fail-fast 2>&1
    $output | Select-String "test result:" | ForEach-Object { Write-Host "  $_" }
    if ($LASTEXITCODE -ne 0) { Write-Fail "cargo test exit=$LASTEXITCODE" }
    else { Write-Pass "All tests passed" }

    # --- Step 5: Clippy 零警告 ---
    Write-Step "Step 5: Clippy zero-warning"
    & cargo clippy --all-targets -- -D warnings 2>&1 | Out-Null
    if ($LASTEXITCODE -ne 0) { Write-Fail "clippy exit=$LASTEXITCODE" }
    else { Write-Pass "Clippy zero warning" }

    # --- Step 6: Plan 13 覆盖率门禁（P13.R5: Windows 自动跳过）---
    # cargo-llvm-cov 0.8.7 全量在 Windows MSVC 下触发 std 库进程管理 bug
    # 详见 docs/coverage-baseline-2026-06-19.md 阻塞 1
    if (-not $SkipCoverage) {
        $isWindows = ($PSVersionTable.Platform -ne 'Unix') -and ($PSVersionTable.OS -notmatch 'Linux|Darwin')
        if ($isWindows) {
            Write-Step "Step 6: Plan 13 - Coverage gate (SKIPPED on Windows)"
            Write-Host "  [SKIP] cargo-llvm-cov 全量在 Windows 会 panic（std 库 bug）" -ForegroundColor Yellow
            Write-Host "  [HINT] 覆盖率由 Linux CI 采集（ci.yml coverage job）" -ForegroundColor Yellow
            Write-Host "  [HINT] 或本地强制跳过：.\scripts\pre-commit.ps1 -Full -SkipCoverage" -ForegroundColor Yellow
        } else {
            Write-Step "Step 6: Plan 13 - Coverage gate (core≥99% / normal≥90%)"
            & .\scripts\run-coverage.ps1 -Format json
            if ($LASTEXITCODE -ne 0) {
                Write-Fail "run-coverage exit=$LASTEXITCODE"
            } else {
                & .\scripts\check-coverage-threshold.ps1
                if ($LASTEXITCODE -ne 0) {
                    Write-Fail "coverage threshold exit=$LASTEXITCODE"
                } else {
                    Write-Pass "Coverage gate passed"
                }
            }
        }
    } else {
        Write-Host "  [SKIP] Coverage step skipped (-SkipCoverage)" -ForegroundColor Yellow
    }
}

# --- 汇总 ---
Write-Host ""
if ($failed) {
    Write-Host "=== PRE-COMMIT CHECK FAILED ===" -ForegroundColor Red
    exit 1
} else {
    Write-Host "=== PRE-COMMIT CHECK PASSED ===" -ForegroundColor Green
    exit 0
}
