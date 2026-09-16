# wait_and_relay_chaos.ps1 - chaos r1 结束后自动起 r2
# 触发条件：没有 chaos_nemesis_tests 相关的 cargo test 进程
# 轮次：12×900s（3小时档）

$ErrorActionPreference = 'Continue'
Set-Location (Join-Path $PSScriptRoot '..')

Write-Host "[chaos-relay] start at $(Get-Date -Format 'HH:mm')"

while ($true) {
    $running = @(Get-CimInstance Win32_Process -Filter "Name='cargo.exe'" | Where-Object { $_.CommandLine -match 'chaos_nemesis_tests' })
    if ($running.Count -eq 0) {
        Write-Host "[$(Get-Date -Format 'HH:mm')] no chaos_nemesis_tests running, start r2"
        powershell -NoProfile -ExecutionPolicy Bypass -File benches/chaos_deep_run.ps1 -Rounds 12 -LoadSecs 900
        Write-Host "[$(Get-Date -Format 'HH:mm')] chaos r2 started, exit"
        break
    }
    Start-Sleep 30
}
