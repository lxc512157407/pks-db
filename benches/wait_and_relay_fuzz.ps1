$ErrorActionPreference = 'Continue'
Set-Location (Join-Path $PSScriptRoot '..')
Write-Host "[fuzz-relay] start at $(Get-Date -Format 'HH:mm')"

while ($true) {
    $running = @(Get-CimInstance Win32_Process -Filter "Name='powershell.exe'" | Where-Object { $_.CommandLine -match 'fuzz_deep_run' })
    if ($running.Count -eq 0) {
        Write-Host "[$(Get-Date -Format 'HH:mm')] no fuzz_deep_run, start r2"
        # 显式指定今天新灌 SLT 种子的 5 个 target（day-of-year 轮转选不中它们）
        # 注意：-File 传参时 a,b,c 是单个字符串，fuzz_deep_run.ps1 的数组参数
        # 收到的是单元素数组 ["a,b,c"]，须用 -Command 包裹让 PS 解析数组字面量
        powershell -NoProfile -ExecutionPolicy Bypass -Command "& benches/fuzz_deep_run.ps1 -Seconds 1800 -Targets @('sql_parse_fuzz','dsqp_json_fuzz','filter_parse_fuzz','fulltext_tokenize_fuzz','copy_rewrite_fuzz')"
        Write-Host "[$(Get-Date -Format 'HH:mm')] fuzz r2 started (new seed targets), exit"
        break
    }
    Start-Sleep 30
}
