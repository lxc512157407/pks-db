<#
.SYNOPSIS
    PKS-DB 覆盖率收集脚本（Windows，基于 cargo-llvm-cov）。

.DESCRIPTION
    解决 cargo-tarpaulin 在 Windows MSVC 下 traces 全空的问题（Plan 13 §13.3）。
    基于 LLVM 编译期插桩，原生支持 x86_64-pc-windows-msvc。

    生成产物：
      - JSON 报告（供 check-coverage-threshold.ps1 解析）
      - HTML 报告（可浏览）
      - Lcov 报告（供 CI 上传 codecov）

.PARAMETER OutputDir
    报告输出根目录，默认 coverage_report。

.PARAMETER Format
    报告格式：json | html | lcov | all。

.PARAMETER FailUnder
    若设置，整体覆盖率低于该值则退出码 1（供 CI 门禁用）。

.PARAMETER NoRun
    只解析已有报告，不重新跑覆盖率。

.EXAMPLE
    .\scripts\run-coverage.ps1
    .\scripts\run-coverage.ps1 -Format all
    .\scripts\run-coverage.ps1 -FailUnder 90
#>

[CmdletBinding()]
param(
    [string]$OutputDir = "coverage_report",
    [ValidateSet("json", "html", "lcov", "all")]
    [string]$Format = "json",
    [double]$FailUnder = -1,
    [switch]$NoRun,
    [switch]$SmokeTest
)

$ErrorActionPreference = "Stop"

# Windows MSVC 下临时目录兜底：默认 C:\Users\...\Temp 可能空间不足或路径过长
# 统一改到 D 盘缓存目录，避免编译/覆盖率产物堆积到 C 盘
$tmpDir = "D:\pks-cache\pks-db\tmp"
$targetDir = "D:\pks-cache\pks-db\target"
if (-not (Test-Path $tmpDir)) {
    New-Item -ItemType Directory -Path $tmpDir -Force | Out-Null
}
if (-not (Test-Path $targetDir)) {
    New-Item -ItemType Directory -Path $targetDir -Force | Out-Null
}
$env:TEMP = $tmpDir
$env:TMP = $tmpDir
# 必须显式覆盖（不能用 $null，PowerShell 会从系统/用户级环境重新加载）
# Plan 13 实测：CARGO_TARGET_DIR=target/plan4 残留导致 incremental 缓存状态不一致，
# 误报 cache_table_key / crc32 / find_storage_engine 等不存在的编译错误
$env:CARGO_TARGET_DIR = $targetDir

# 创建输出目录
if (-not (Test-Path $OutputDir)) {
    New-Item -ItemType Directory -Path $OutputDir -Force | Out-Null
}

# 排除 src/ 内的内联测试文件，不污染覆盖率分母。
# Invoke-Cov 统一追加 --ignore-filename-regex，排除命名规范的测试文件（*_tests.rs / tests.rs /
# tests_* / cov_r* / round* / bughunt* / *_diagnostic / *_bug_hunt 等）。
# 注意：cargo-llvm-cov --exclude 只接受 crate 名（不能按目录排除），故用 --ignore-filename-regex。
# tests/ 顶层集成测试本身不匹配该正则，仍正常参与采集（它们对 src/ 的覆盖才计入）。
# 说明：#[coverage(off)] 在 stable rustc 是 nightly-only（feature coverage_attribute），不可用，
# 故 stable 下只能靠文件级正则；生产文件内嵌的 mod tests（文件名是生产名）正则排不掉，残留。

function Invoke-Cov {
    param([string[]]$Args)
    # 排除 src/ 内的内联测试文件（命名规范的模式）；tests/ 顶层集成测试不匹配，仍参与采集。
    $ignorePattern = '(_tests|_test|tests)\.rs$|/tests/|tests_|cov_r\d|_(diagnostic|bug_hunt)\.rs$|/round\d|bughunt\d'
    $allArgs = @($Args) + @("--ignore-filename-regex", $ignorePattern)
    Write-Host "[run-coverage] cargo llvm-cov $($allArgs -join ' ')" -ForegroundColor DarkGray
    # PowerShell 5 对 native command 的 stderr 触发 NativeCommandError（即使 2>&1）
    # 必须在调用前临时切换 ErrorActionPreference=Continue，否则 cargo 的任何进度输出都会立即终止脚本
    $prevEAP = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    try {
        & cargo llvm-cov @allArgs 2>&1
    } finally {
        $ErrorActionPreference = $prevEAP
    }
    return $LASTEXITCODE
}

if (-not $NoRun) {
    # 烟雾排雷（可选，-SmokeTest 开启）：llvm-cov 插桩慢且崩溃难定位；先在非插桩模式跑一次
    # cargo test，若有测试崩溃/失败则在此中止，避免 llvm-cov 在插桩模式下崩溃（历史上反序列化
    # 畸形输入曾触发 OOM→STATUS_STACK_BUFFER_OVERRUN→蓝屏）。改了反序列化/编解码代码后建议开启。
    if ($SmokeTest) {
        Write-Host ""
        Write-Host "=== 烟雾排雷（cargo test，非插桩）===" -ForegroundColor Cyan
        $prevEAP = $ErrorActionPreference
        $ErrorActionPreference = "Continue"
        try {
            & cargo test --no-fail-fast 2>&1 | Select-Object -Last 40
        } finally {
            $ErrorActionPreference = $prevEAP
        }
        if ($LASTEXITCODE -ne 0) {
            Write-Host "[FAIL] 烟雾测试退出码 $LASTEXITCODE（可能有测试崩溃/失败）。先排查再收覆盖率。" -ForegroundColor Red
            exit $LASTEXITCODE
        }
        Write-Host "[PASS] 烟雾测试通过，继续收集覆盖率" -ForegroundColor Green
    }

    Write-Host ""
    Write-Host "=== 收集覆盖率（cargo-llvm-cov）===" -ForegroundColor Cyan
    Write-Host "  输出目录: $OutputDir"
    Write-Host "  格式: $Format"
    Write-Host ""

    $exit = 0

    if ($Format -eq "json" -or $Format -eq "all") {
        $jsonPath = "$OutputDir/llvm-cov-report.json"
        $exit = Invoke-Cov -Args @("--json", "--output-path", $jsonPath)
        if ($exit -eq 0) { Write-Host "[PASS] JSON 报告: $jsonPath" -ForegroundColor Green }
    }

    if ($exit -eq 0 -and ($Format -eq "html" -or $Format -eq "all")) {
        $htmlDir = "$OutputDir/html"
        if (Test-Path $htmlDir) { Remove-Item $htmlDir -Recurse -Force }
        $exit = Invoke-Cov -Args @("--html", "--output-dir", $htmlDir)
        if ($exit -eq 0) { Write-Host "[PASS] HTML 报告: $htmlDir/index.html" -ForegroundColor Green }
    }

    if ($exit -eq 0 -and ($Format -eq "lcov" -or $Format -eq "all")) {
        $lcovPath = "$OutputDir/llvm-cov.lcov"
        $exit = Invoke-Cov -Args @("--lcov", "--output-path", $lcovPath)
        if ($exit -eq 0) { Write-Host "[PASS] Lcov 报告: $lcovPath" -ForegroundColor Green }
    }

    if ($exit -ne 0) {
        Write-Host "[FAIL] cargo llvm-cov 退出码 = $exit" -ForegroundColor Red
        exit $exit
    }
}

# 若设置了 FailUnder，做一次 summary 检查
if ($FailUnder -ge 0) {
    Write-Host ""
    Write-Host "=== 门禁检查（整体覆盖率 ≥ $FailUnder%）===" -ForegroundColor Cyan
    $jsonPath = "$OutputDir/llvm-cov-report.json"
    if (-not (Test-Path $jsonPath)) {
        Write-Host "[FAIL] JSON 报告不存在: $jsonPath" -ForegroundColor Red
        exit 1
    }
    $raw = Get-Content $jsonPath -Raw | ConvertFrom-Json
    # llvm-cov JSON 结构：data[0].totals.lines.percent
    $percent = [math]::Round($raw.data[0].totals.lines.percent, 2)
    if ($percent -ge $FailUnder) {
        Write-Host "[PASS] 整体覆盖率 $percent% ≥ $FailUnder%" -ForegroundColor Green
        exit 0
    } else {
        Write-Host "[FAIL] 整体覆盖率 $percent% < $FailUnder%" -ForegroundColor Red
        exit 1
    }
}

Write-Host ""
Write-Host "[DONE] 覆盖率收集完成" -ForegroundColor Green
exit 0
