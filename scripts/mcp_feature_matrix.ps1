<#
.SYNOPSIS
    pks-mcp feature 矩阵统一测试入口（plan41.1 P2，2026-09-18）。

.DESCRIPTION
    pks-mcp 有 16 个 feature 门控，测试散落各 feature 下；裸跑 `cargo test --lib -p pks-mcp`
    得到 ~0% 覆盖假象（plan41.1 §4）。本脚本按统一入口逐组合跑 lib 测试，
    输出绿/红矩阵台账，落盘 benches/reports/task_logs/mcp_matrix_<时间戳>/。

    矩阵三档：
      quick   —— default + 4 个代表 solo（http-server / sql-compat / crypto-gm / vector-search）
      full    —— 全部 14 个 solo + default + all 联合（默认，约 1~2h，多为增量编译）
      solo:<name> —— 只跑指定 feature（可 -Only 组合筛选）

    ⚠️ 运行纪律（AGENTS.md Cargo 双门）：本脚本内建「已有 cargo test 进程则拒跑」
    保护 + 起跑前 free 内存检查；仍须使用者自行确认测试批次独占（不与其他
    测试批次/bench 并行）。脚本只跑 lib 测试（--test-threads=2），不含集成面。

.EXAMPLE
    .\scripts\mcp_feature_matrix.ps1 -List              # 只打印矩阵
    .\scripts\mcp_feature_matrix.ps1 -Group quick       # 快档
    .\scripts\mcp_feature_matrix.ps1                    # 全矩阵
    .\scripts\mcp_feature_matrix.ps1 -Only crypto-gm,tls

.PARAMETER Group
    quick | full（默认 full）。

.PARAMETER Only
    逗号分隔的 feature 名或保留字（default/all），只跑这些组合。

.PARAMETER List
    只列出矩阵不执行。

.PARAMETER Force
    跳过「已有 cargo 进程」保护（慎用）。
#>
[CmdletBinding()]
param(
    [ValidateSet("quick", "full")]
    [string]$Group = "full",
    [string]$Only = "",
    [switch]$List,
    [switch]$Force
)

$ErrorActionPreference = "Stop"

# ---- 矩阵定义（与 crates/pks-mcp/Cargo.toml [features] 一一对应） ----
$AllCombos = [ordered]@{
    "default"                = @("http-server", "distributed", "crypto-gm", "vector-search", "fulltext")
    "http-server"            = @("http-server")
    "mcp-sdk"                = @("mcp-sdk")
    "gpu"                    = @("gpu")
    "auth-oauth"             = @("auth-oauth")
    "sql-compat"             = @("sql-compat")
    "excel-export"           = @("excel-export")
    "datafusion-integration" = @("datafusion-integration")
    "crypto-gm"              = @("crypto-gm")
    "distributed"            = @("distributed")
    "object-store"           = @("object-store")
    "vector-search"          = @("vector-search")
    "fulltext"               = @("fulltext")
    "payload_formats"        = @("payload_formats")
    "tls"                    = @("tls")
    "all"                    = @("http-server", "mcp-sdk", "gpu", "auth-oauth", "sql-compat",
                                 "excel-export", "datafusion-integration", "crypto-gm",
                                 "distributed", "object-store", "vector-search", "fulltext",
                                 "payload_formats", "tls")
}
$QuickSet = @("default", "http-server", "sql-compat", "crypto-gm", "vector-search")

if ($List) {
    Write-Host "pks-mcp feature 测试矩阵（Group=$Group）"
    foreach ($k in $AllCombos.Keys) {
        if ($Group -eq "quick" -and $QuickSet -notcontains $k) { continue }
        $feats = ($AllCombos[$k] -join ",")
        if ($k -eq "all") { $feats = $AllCombos["all"] -join "," }
        $cargo_feats = if ($k -eq "default") { "" } else { "--features `"$feats`"" }
        Write-Host ("  {0,-24} -> cargo test --lib -p pks-mcp {1}" -f $k, $cargo_feats)
    }
    exit 0
}

# ---- 运行前保护：独占纪律 ----
if (-not $Force) {
    $running = Get-Process -Name cargo, cargo-llvm-cov, rustc -ErrorAction SilentlyContinue
    if ($running) {
        Write-Host "[matrix] 检测到其他 cargo/rustc 进程在跑（独占纪律），拒跑。可用 -Force 覆盖：" -ForegroundColor Red
        $running | Select-Object Id, ProcessName | Format-Table
        exit 2
    }
}
$freeGB = [math]::Round((Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1MB, 1)
if ($freeGB -lt 10) {
    Write-Host "[matrix] free 内存 ${freeGB}GB < 10GB 起跑线，拒跑（Cargo 双门⑥）。" -ForegroundColor Red
    exit 2
}
Write-Host "[matrix] free ${freeGB}GB，起跑。"

# ---- 选择组合 ----
$keys = @()
if ($Only -ne "") {
    $keys = $Only.Split(",") | ForEach-Object { $_.Trim() } | Where-Object { $_ -ne "" }
} elseif ($Group -eq "quick") {
    $keys = $QuickSet
} else {
    $keys = @($AllCombos.Keys)
}

$logDir = "benches/reports/task_logs/mcp_matrix_$(Get-Date -Format 'yyyyMMdd_HHmmss')"
New-Item -ItemType Directory -Path $logDir -Force | Out-Null

# ---- 逐组合跑 ----
$results = @()
foreach ($k in $keys) {
    if (-not $AllCombos.Contains($k)) {
        Write-Host "[matrix] 未知组合 '$k'，跳过（合法值见 -List）" -ForegroundColor Yellow
        continue
    }
    $featList = $AllCombos[$k]
    $featArgs = @()
    if ($k -ne "default") { $featArgs = @("--features", ($featList -join ",")) }

    Write-Host ("`n===== pks-mcp [{0}] start {1} =====" -f $k, (Get-Date -Format 'HH:mm:ss'))
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $logPath = Join-Path $logDir "$k.log"
    # cargo 进度走 stderr；PowerShell 下须经 cmd 合并流成文本（EAP=Stop 会把
    # ErrorRecord 当终止错误杀脚本——R16 首跑实测坑，勿改回裸 & cargo 2>&1 管道）
    $featArgStr = ""
    if ($k -ne "default") { $featArgStr = "--features " + ($AllCombos[$k] -join ",") }
    cmd /c "cargo test --lib -p pks-mcp $featArgStr -- --test-threads=2 > `"$logPath`" 2>&1"
    $code = $LASTEXITCODE
    Get-Content -Path $logPath -Encoding utf8 |
        Select-String -Pattern "^test result|^error|panicked" |
        ForEach-Object { Write-Host ("  [" + $k + "] " + $_.Line) }
    $sw.Stop()

    $results += [pscustomobject]@{
        Combo   = $k
        Status  = $(if ($code -eq 0) { "GREEN" } else { "RED" })
        Minutes = [math]::Round($sw.Elapsed.TotalMinutes, 1)
        Log     = (Join-Path $logDir "$k.log")
    }
}

# ---- 台账 ----
Write-Host "`n===== pks-mcp feature 测试矩阵台账 ====="
$results | Format-Table Combo, Status, Minutes -AutoSize
$reds = @($results | Where-Object { $_.Status -eq "RED" })
$summary = [pscustomobject]@{
    timestamp = (Get-Date -Format "yyyy-MM-dd HH:mm:ss")
    group     = $Group
    total     = $results.Count
    green     = ($results.Count - $reds.Count)
    red       = $reds.Count
    red_combos = ($reds | ForEach-Object { $_.Combo }) -join ","
}
$summaryPath = Join-Path $logDir "summary.json"
$summary | ConvertTo-Json | Out-File -FilePath $summaryPath -Encoding utf8
Write-Host "台账已落盘 $summaryPath"

if ($reds.Count -gt 0) { exit 1 } else { exit 0 }
