﻿<#
.SYNOPSIS
    PKS-DB 覆盖率门禁检查（铁律 17：核心≥99% / 新增改动≥95% / 普通≥90%）。

.DESCRIPTION
    解析 cargo-llvm-cov 生成的 JSON 报告，按模块（路径前缀）聚合 lines 覆盖率，
    对照三类门禁判定 PASS/FAIL：

      1. 核心模块（Plan 0 定义）：99%
      2. 普通非核心模块：90%
      3. 新增/改动模块：95%（需 -ChangedSince 指定 git ref）

    任一核心模块未达标 → exit 1（阻断 CI / pre-commit）。

.PARAMETER Report
    llvm-cov JSON 报告路径，默认 coverage_report/llvm-cov-report.json。

.PARAMETER CoreThreshold
    核心模块门禁，默认 99.0。

.PARAMETER NormalThreshold
    普通非核心模块门禁，默认 90.0。

.PARAMETER ChangedThreshold
    新增/改动模块门禁，默认 95.0。

.PARAMETER ChangedSince
    若指定（如 "HEAD~1" 或 "origin/main"），则对这些文件使用 ChangedThreshold。
    需要在 git 仓库内运行。

.EXAMPLE
    .\scripts\check-coverage-threshold.ps1
    .\scripts\check-coverage-threshold.ps1 -ChangedSince origin/main
#>

[CmdletBinding()]
param(
    [string]$Report = "coverage_report/llvm-cov-report.json",
    [double]$CoreThreshold = 99.0,
    [double]$NormalThreshold = 90.0,
    [double]$Plan6Threshold = 95.0,
    [double]$ChangedThreshold = 95.0,
    [string]$ChangedSince
)

$ErrorActionPreference = "Stop"

# --- 核心模块清单（Plan 0 / Plan 13 §13.4 定义）---
# 路径前缀匹配（大小写不敏感），任一命中即视为核心模块
$CoreModulePrefixes = @(
    "src/crypto",
    "src/storage/bitcask",
    "src/storage/pax_backend",
    "src/storage/pax",
    "src/storage/wal",
    "src/executor",
    "src/protocol",
    "src/engine",
    "src/config",
    "src/error"
)

# Plan 6 P-S6.R3 专用门禁模块（95%，非 99%）
# 详见 plans/plan6.md P-S6.R3
$Plan6ModulePrefixes = @(
    "src/plugin"
)

# --- 工具函数 ---

function Test-CoreModule {
    param([string]$Path)
    foreach ($p in $CoreModulePrefixes) {
        if ($Path -like "$p/*" -or $Path -like "$p") { return $true }
    }
    return $false
}

function Test-Plan6Module {
    param([string]$Path)
    foreach ($p in $Plan6ModulePrefixes) {
        if ($Path -like "$p/*" -or $Path -like "$p") { return $true }
    }
    return $false
}

function Get-ChangedFiles {
    param([string]$Since)
    if (-not $Since) { return @() }
    try {
        $files = & git diff --name-only --relative $Since 2>$null
        return $files | Where-Object { $_ -like "src/*.rs" }
    } catch {
        Write-Host "[WARN] git diff 失败，忽略 -ChangedSince" -ForegroundColor Yellow
        return @()
    }
}

# --- 主流程 ---

Write-Host ""
Write-Host "=== Plan 13 覆盖率门禁检查 ===" -ForegroundColor Cyan
Write-Host "  报告: $Report"
Write-Host "  核心模块门禁: $CoreThreshold% (Plan 0 S0.12)"
Write-Host "  Plan6 模块门禁: $Plan6Threshold% (Plan 6 P-S6.R3)"
Write-Host "  普通模块门禁: $NormalThreshold%"
if ($ChangedSince) {
    Write-Host "  新增/改动门禁: $ChangedThreshold% (since $ChangedSince)"
}
Write-Host ""

if (-not (Test-Path $Report)) {
    Write-Host "[FAIL] 报告不存在: $Report" -ForegroundColor Red
    Write-Host "       先运行: .\scripts\run-coverage.ps1" -ForegroundColor Yellow
    exit 2
}

# --- 加载 JSON ---
$raw = Get-Content $Report -Raw -Encoding UTF8 | ConvertFrom-Json

# 验证报告有效性（铁律 13 诚实原则：coverage=null 视为无效）
if (-not $raw.data -or $raw.data.Count -eq 0) {
    Write-Host "[FAIL] 报告 data 字段为空" -ForegroundColor Red
    exit 2
}

$data = $raw.data[0]
if (-not $data.files) {
    Write-Host "[FAIL] 报告 files 字段为空" -ForegroundColor Red
    exit 2
}

# --- 聚合：按核心/普通分组，每类统计 lines.{count,covered} ---
$agg = @{}
function Get-Bucket {
    param([string]$Path, [array]$ChangedFiles)
    if (Test-CoreModule -Path $Path) { return "core" }
    if (Test-Plan6Module -Path $Path) { return "plan6" }
    if ($ChangedFiles -and ($ChangedFiles -contains $Path)) { return "changed" }
    return "normal"
}

$changedFiles = Get-ChangedFiles -Since $ChangedSince

# 先按路径前缀聚合（src/crypto/ 下的所有文件合到一起）
$moduleAgg = @{}

foreach ($f in $data.files) {
    # llvm-cov 可能返回绝对路径（Windows 下如 F:\...\src\crypto\xxx.rs），
    # 归一化为相对路径再匹配（用 Split-Path -NoRoot 去盘符 + 反斜杠转正斜杠）
    $rawPath = $f.filename
    $path = ($rawPath -replace '\\','/')
    # 截取 src/ 起的相对路径；若无 src/ 段则跳过（依赖/benches/tests）
    $srcIdx = $path.IndexOf('src/')
    if ($srcIdx -lt 0) { continue }
    $path = $path.Substring($srcIdx)

    # 只关心 src/ 下的 Rust 文件（铁律 16：测试代码与正式代码分离，不计 tests/）
    if ($path -notlike "src/*") { continue }
    if ($path -notlike "*.rs") { continue }

    # 防御：排除 src/ 内的内联测试文件（主力是 #[coverage(off)]；这里兜底拿旧报告/漏网文件跑门禁）
    if ($path -match '(_tests|_test|tests)\.rs$|/tests/|tests_|cov_r\d|_(diagnostic|bug_hunt)\.rs$|/round\d|bughunt\d') { continue }

    # llvm-cov 的 summary.lines.count/covered
    $lineCount = [int]$f.summary.lines.count
    $lineCovered = [int]$f.summary.lines.covered

    if ($lineCount -eq 0) { continue }  # 跳过空文件

    # 归入顶层模块（src/crypto/sm2/field.rs → src/crypto）
    $parts = $path -split "/"
    if ($parts.Length -ge 3) {
        $module = "$($parts[0])/$($parts[1])"
    } else {
        $module = $parts[0]  # src/lib.rs 之类
    }

    if (-not $moduleAgg.ContainsKey($module)) {
        $moduleAgg[$module] = @{ Count = 0; Covered = 0; Files = 0 }
    }
    $moduleAgg[$module].Count += $lineCount
    $moduleAgg[$module].Covered += $lineCovered
    $moduleAgg[$module].Files += 1
}

if ($moduleAgg.Count -eq 0) {
    Write-Host "[FAIL] 报告中未找到 src/ 下的 .rs 文件" -ForegroundColor Red
    exit 2
}

# --- 输出按模块统计 + 判定 ---
Write-Host ""
Write-Host ("{0,-28} {1,8} {2,10} {3,10} {4,-8}" -f "模块","覆盖率","门禁","类型","状态") -ForegroundColor White
Write-Host ("{0,-28} {1,8} {2,10} {3,10} {4,-8}" -f "----","------","------","------","------") -ForegroundColor DarkGray

$anyFail = $false
$corePass = $true  # 核心模块全部达标标记
$sorted = $moduleAgg.GetEnumerator() | Sort-Object Name
foreach ($entry in $sorted) {
    $name = $entry.Name
    $count = $entry.Value.Count
    $covered = $entry.Value.Covered
    $files = $entry.Value.Files
    $percent = if ($count -gt 0) { [math]::Round(($covered / $count) * 100, 2) } else { 0.0 }

    $bucket = Get-Bucket -Path $name -ChangedFiles $changedFiles
    switch ($bucket) {
        "core"    { $threshold = $CoreThreshold;    $typeLabel = "core"   }
        "plan6"   { $threshold = $Plan6Threshold;   $typeLabel = "plan6"  }
        "changed" { $threshold = $ChangedThreshold; $typeLabel = "changed" }
        default   { $threshold = $NormalThreshold;  $typeLabel = "normal" }
    }

    $pass = $percent -ge $threshold
    $status = if ($pass) { "PASS" } else { "FAIL" }
    $statusColor = if ($pass) { "Green" } else { "Red" }

    Write-Host ("{0,-28} {1,7}% {2,9}% {3,10} {4,-8}" -f $name, $percent, $threshold, $typeLabel, $status) -ForegroundColor $statusColor

    if (-not $pass) {
        $anyFail = $true
        if ($bucket -eq "core") { $corePass = $false }
    }
}

# --- 汇总 ---
$totalCount = 0
$totalCovered = 0
foreach ($entry in $moduleAgg.Values) {
    $totalCount += $entry.Count
    $totalCovered += $entry.Covered
}
$totalPercent = if ($totalCount -gt 0) { [math]::Round(($totalCovered / $totalCount) * 100, 2) } else { 0.0 }

Write-Host ""
Write-Host ("整体 src/ 覆盖率: {0}%  ({1}/{2} 行)" -f $totalPercent, $totalCovered, $totalCount) -ForegroundColor White

Write-Host ""
if ($anyFail) {
    Write-Host "[FAIL] 存在未达标模块（见上表）" -ForegroundColor Red
    if (-not $corePass) {
        Write-Host "       核心模块未达 $CoreThreshold%，违反 Plan 0 S0.12 门禁" -ForegroundColor Red
    }
    Write-Host "       补测脚本路径：tests/plan0_*_tests.rs" -ForegroundColor Yellow
    exit 1
} else {
    Write-Host "[PASS] 所有模块覆盖率达标" -ForegroundColor Green
    exit 0
}
