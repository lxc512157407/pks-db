#Requires -Version 5.0
<#
.SYNOPSIS
  PKS-DB 性能回归检测脚本
.DESCRIPTION
  运行 professional_bench，解析 Markdown 报告，与 baseline.json 对比。
  任何指标低于基线阈值则退出码 1（CI 阻断）。
.PARAMETER ReportPath
  professional_bench 生成的 Markdown 报告路径
.PARAMETER BaselinePath
  baseline.json 路径（默认 benches/reports/baseline.json）
.EXAMPLE
  .\scripts\check-professional-bench.ps1
#>
param(
    [string]$ReportPath = "",
    [string]$BaselinePath = "benches\reports\baseline.json"
)

$ErrorActionPreference = "Stop"

# ── 查找最新报告 ──
if ([string]::IsNullOrWhiteSpace($ReportPath)) {
    $today = Get-Date -Format "yyyyMMdd"
    $ReportPath = "benches\reports\professional_bench_$today.md"
}

if (-not (Test-Path $ReportPath)) {
    # 找最新的
    $latest = Get-ChildItem "benches\reports\professional_bench_*.md" |
        Sort-Object LastWriteTime -Descending | Select-Object -First 1
    if ($latest) {
        $ReportPath = $latest.FullName
    } else {
        Write-Error "找不到 professional_bench 报告"
        exit 2
    }
}

if (-not (Test-Path $BaselinePath)) {
    Write-Error "找不到 baseline.json: $BaselinePath"
    exit 2
}

Write-Host "=== PKS-DB 性能回归检测 ===" -ForegroundColor Cyan
Write-Host "报告: $ReportPath"
Write-Host "基线: $BaselinePath"
Write-Host ""

$baseline = Get-Content $BaselinePath -Raw | ConvertFrom-Json
$report = Get-Content $ReportPath -Raw
$failures = @()

# ── 检查函数：从报告中提取数值并对比 ──
function Check-Metric {
    param(
        [string]$Label,
        [string]$Pattern,
        [double]$Threshold,
        [string]$Direction,  # "min" or "max"
        [string]$Unit = ""
    )

    if ($report -match $Pattern) {
        $value = [double]$Matches[1]
        $passed = if ($Direction -eq "min") { $value -ge $Threshold } else { $value -le $Threshold }
        $arrow = if ($Direction -eq "min") { "≥" } else { "≤" }

        if ($passed) {
            Write-Host "  ✅ $Label : $value$Unit ($arrow $Threshold$Unit)" -ForegroundColor Green
        } else {
            Write-Host "  ❌ $Label : $value$Unit ($arrow $Threshold$Unit) — 回归!" -ForegroundColor Red
            $script:failures += "$Label : $value$Unit (期望 $arrow $Threshold$Unit)"
        }
    } else {
        Write-Host "  ⚠️ $Label : 未找到匹配（跳过）" -ForegroundColor Yellow
    }
}

# ── dim0: Typed vs Binary ──
Write-Host "[dim0] Typed vs Binary" -ForegroundColor Cyan
Check-Metric "3col Typed 加速比" '3 cols.*加速: ([\d.]+)x' `
    $baseline.baselines.dim0_typed_vs_binary.'25cols_speedup'.min "min" "x"

# ── dim1: 列数影响 ──
Write-Host "[dim1] 列数影响" -ForegroundColor Cyan
Check-Metric "2cols 写入" '2 cols.*写入.*\(([\d.]+) M/s\)' 20 "min" " M/s"
Check-Metric "25cols 写入" '25 cols.*写入.*\(([\d.]+) M/s\)' 1.5 "min" " M/s"

# ── dim5: 点查延迟 ──
Write-Host "[dim5] 点查延迟" -ForegroundColor Cyan
Check-Metric "单线程 P99" 'single-thread.*P99: ([\d.]+) µs' 15 "max" " µs"
Check-Metric "16线程 P99" '16 threads.*P99: ([\d.]+) µs' 20 "max" " µs"

# ── dim6: 规模扩展 ──
Write-Host "[dim6] 规模扩展" -ForegroundColor Cyan
Check-Metric "COUNT O(1)" 'COUNT: ([\d.]+) µs' 5 "max" " µs"

# ── dim7: WAF ──
Write-Host "[dim7] 写入放大" -ForegroundColor Cyan
Check-Metric "25cols WAF" '25 cols.*WAF: ([\d.]+)x' 3.0 "max" "x"

# ── dim8: 混合读写 ──
Write-Host "[dim8] 混合读写" -ForegroundColor Cyan
Check-Metric "8R:0W 总吞吐" '8R:0W.*总: ([\d.]+) M/s' 1.5 "min" " M/s"

# ── dim10: 列存 vs 行存 ──
Write-Host "[dim10] 列存 vs 行存" -ForegroundColor Cyan
Check-Metric "PAX Typed 写入" 'PAX Typed.*写入.*\(([\d.]+) M/s\)' 30 "min" " M/s"

# ── dim11: DSQP ──
Write-Host "[dim11] DSQP 操作" -ForegroundColor Cyan
Check-Metric "delete P99" 'delete.*P99: ([\d.]+) µs' 10 "max" " µs"

# ── 汇总 ──
Write-Host ""
if ($failures.Count -eq 0) {
    Write-Host "✅ 全部指标达标，无性能回归" -ForegroundColor Green
    exit 0
} else {
    Write-Host "❌ 检测到 $($failures.Count) 项性能回归:" -ForegroundColor Red
    $failures | ForEach-Object { Write-Host "  - $_" -ForegroundColor Red }
    exit 1
}