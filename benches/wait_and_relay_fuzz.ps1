$ErrorActionPreference = 'Continue'
Set-Location (Join-Path $PSScriptRoot '..')
Write-Host "[fuzz-relay] start at $(Get-Date -Format 'HH:mm')"

while ($true) {
    $running = @(Get-CimInstance Win32_Process -Filter "Name='powershell.exe'" | Where-Object { $_.CommandLine -match 'fuzz_deep_run' })
    if ($running.Count -eq 0) {
        Write-Host "[$(Get-Date -Format 'HH:mm')] no fuzz_deep_run, start r2"
        powershell -NoProfile -ExecutionPolicy Bypass -File benches/fuzz_deep_run.ps1 -Seconds 1800 -Targets sql_parse_fuzz,dsqp_json_fuzz,filter_parse_fuzz,fulltext_tokenize_fuzz,copy_rewrite_fuzz
        break
    }
    Start-Sleep 30
}
