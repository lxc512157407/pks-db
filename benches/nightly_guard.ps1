#!/usr/bin/env powershell
# plan41 W1 差距 5：nightly_watch 外层存活性守护（看门狗看守门狗）
# 检测：进程在/日志心跳新鲜/transcript mtime，停摆即告警
# 用法：.\nightly_guard.ps1 -WatchLogPath "benches/reports/watch_session.log" -CheckIntervalSec 300
param(
    [Parameter(Mandatory=$true)]
    [string]$WatchLogPath,
    [int]$CheckIntervalSec = 300,
    [int]$MaxStaleMinutes = 30,
    [switch]$DebugOutput
)

$ErrorActionPreference = 'Stop'

# 状态文件（记录最后心跳时间，供外部监控读取）
$stateFile = Join-Path $PSScriptRoot "nightly_guard_state.json"

function Get-TranscriptFreshness {
    param([string]$Path)
    if (-not (Test-Path $Path)) { return @{ status = "MISSING"; stale_minutes = -1 } }
    $item = Get-Item $Path
    $stale = (New-TimeSpan -Start $item.LastWriteTime -End (Get-Date)).TotalMinutes
    # FIX 2026-09-06: 哈希表值内联 if 在 WinPS 5.1 下取值恒 $null（所有判定分支失效→永远误报 "exited cleanly"），须 $() 包裹
    return @{ status = $(if ($stale -le $MaxStaleMinutes) { "FRESH" } else { "STALE" })
              stale_minutes = [math]::Round($stale, 1)
              last_write = $item.LastWriteTime }
}

function Test-WatchProcess {
    # 检查 powershell 进程是否在跑 nightly_watch.ps1
    $procs = Get-CimInstance Win32_Process | Where-Object {
        $_.Name -eq "powershell.exe" -and $_.CommandLine -match "nightly_watch"
    }
    return @{ status = $(if (@($procs).Count -gt 0) { "RUNNING" } else { "DEAD" })
              count = @($procs).Count
              pids = @($procs).ProcessId }
}

# ── 主循环 ───────────────────────────────────────────────────────────────
Write-Host "[nightly_guard] start: $(Get-Date -Format HH:mm:ss)"
Write-Host "[nightly_guard] watch_log=$WatchLogPath interval=${CheckIntervalSec}s stale_threshold=${MaxStaleMinutes}min"

while ($true) {
    $now = Get-Date
    $transcript = Get-TranscriptFreshness -Path $WatchLogPath
    $process = Test-WatchProcess

    # 判定规则（同 AGENTS.md 故障描述）：
    #   1. transcript STALE 且 process DEAD → 告警（watch 已死）
    #   2. transcript STALE 且 process RUNNING → 警告（可能 hang）
    #   3. transcript FRESH 且 process RUNNING → 健康
    #   4. transcript FRESH 且 process DEAD → 已退出（正常完成）
    $alert = $false
    $warn = $false
    if ($transcript.status -eq "STALE" -and $process.status -eq "DEAD") {
        $alert = $true
        $msg = "ALERT: watch dead + transcript stale ($($transcript.stale_minutes)min)"
    } elseif ($transcript.status -eq "STALE" -and $process.status -eq "RUNNING") {
        $warn = $true
        $msg = "WARN: watch running but transcript stale ($($transcript.stale_minutes)min) — possible hang"
    } elseif ($process.status -eq "RUNNING") {
        $msg = "OK: watch running, transcript fresh"
    } else {
        $msg = "OK: watch exited cleanly (transcript fresh)"
    }

    $state = @{
        timestamp = $now.ToString("yyyy-MM-ddTHH:mm:ss")
        watch_log = $WatchLogPath
        transcript_status = $transcript.status
        transcript_stale_minutes = $transcript.stale_minutes
        transcript_last_write = $transcript.last_write
        process_status = $process.status
        process_count = $process.count
        alert = $alert
        warn = $warn
        message = $msg
    }

    # 写状态文件（JSON）
    # FIX 2026-09-06: Set-Content/变量在此文件原编码（UTF-8 无 BOM）下会静默取 null（$state json_len=0 实证）——补 BOM + .NET 直写双保险
    $stateJson = $state | ConvertTo-Json
    [IO.File]::WriteAllText($stateFile, $stateJson, [Text.Encoding]::UTF8)

    # FIX 2026-09-06: -ForegroundColor 在部分宿主下绑定 ConsoleColor 报 Null（ParameterBindingException 杀死首轮探针，状态文件从未落盘）——着色纯装饰，去掉保契约
    Write-Host "[$($now.ToString('HH:mm:ss'))] $msg"

    if ($alert) {
        # 告警触发：Windows 弹窗 + 退出码 1（供外部监控捕获）
        # 实际部署时可替换为：发邮件 / 写 Windows 事件日志 / 调 webhook
        Write-Host "[nightly_guard] ALERT: exit code 1 for external monitor"
        exit 1
    }

    Start-Sleep -Seconds $CheckIntervalSec
}
