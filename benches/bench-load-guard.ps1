# bench-load-guard.ps1
# 负载守卫：手动跑 bench 前检测是否有其他 cargo/test/nightly_watch 进程在跑。
# 用途：防止 bench 与夜巡/同事任务并发导致测量污染（第34轮⑤定性）。
# 放置： benches/ 目录，与 nightly_guard.ps1 同级。
# 用法：
#   1. 单独调用： ./bench-load-guard.ps1 || exit 1
#   2. 前置拦截： & ./bench-load-guard.ps1; if ($LASTEXITCODE -ne 0) { exit 1 }; cargo bench ...
#   3. 集成到 bench wrapper： 见 benches/tasks.json gate.skip_if_process 扩展
$ErrorActionPreference = 'Stop'

# 检测夜巡进程（防并发测量污染）
$watch = Get-Process | Where-Object {
    $_.ProcessName -match 'powershell|pwsh' -and $_.CommandLine -match 'nightly_watch'
}
if ($watch) {
    Write-Host "BLOCKED: nightly_watch is running (PID=$($watch.ProcessId))"
    Write-Host "Reason: Bench measurement will be polluted by concurrent fuzz/proptest load."
    exit 1
}

# 检测 cargo 家族进程（排除自己）
$blocking = Get-CimInstance Win32_Process | Where-Object {
    ($_.Name -match 'cargo|rustc|cargo-fuzz|test.*\.exe') -and
    $_.CommandLine -notmatch [regex]::Escape($PSCommandPath)
}
if ($blocking) {
    Write-Host "BLOCKED: Found $($blocking.Count) blocking cargo/test process(es):"
    $blocking | ForEach-Object {
        $cmd = $_.CommandLine
        if ($cmd.Length -gt 120) { $cmd = $cmd.Substring(0, 120) + "..." }
        Write-Host "  PID=$($_.ProcessId) $($_.Name): $cmd"
    }
    Write-Host "Reason: Concurrent cargo/test causes measurement pollution (see plan41 §34-round)."
    exit 1
}

# 空闲内存检查（可选门槛：bench 需要 ≥12GB 避免 OOM）
$freeGb = (Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1MB
if ($freeGb -lt 12) {
    Write-Host "BLOCKED: Free memory $($freeGb.ToString('0.0'))GB < 12GB"
    Write-Host "Reason: Bench may OOM under low memory."
    exit 1
}

Write-Host "PASS: No blocking processes, free memory $($freeGb.ToString('0.0'))GB"
exit 0
