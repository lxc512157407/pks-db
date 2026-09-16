$ErrorActionPreference = 'Continue'
Set-Location (Join-Path $PSScriptRoot '..')
Write-Host "[chaos-loop] start $(Get-Date -Format 'HH:mm')"

# r3: 8x900s (~2.2h) 验证 rounds 修复；r4: 6x600s (~1.2h) 收尾
$plan = @(
    @{Rounds=8; LoadSecs=900},
    @{Rounds=6; LoadSecs=600}
)
foreach ($p in $plan) {
    if ((Get-Date).Hour -ge 12 -or ((Get-Date).Hour -eq 11 -and (Get-Date).Minute -ge 30)) {
        Write-Host "[chaos-loop] past 11:30, stop scheduling"
        break
    }
    $free = (Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory/1MB
    if ($free -lt 12) {
        Write-Host ("[chaos-loop] free {0:N1}GB < 12GB, skip this round" -f $free)
        continue
    }
    Write-Host ("[chaos-loop] launching rounds={0} load={1}s at {2}" -f $p.Rounds, $p.LoadSecs, (Get-Date -Format 'HH:mm'))
    powershell -NoProfile -ExecutionPolicy Bypass -File benches/chaos_deep_run.ps1 -Rounds $p.Rounds -LoadSecs $p.LoadSecs
    Write-Host ("[chaos-loop] round finished at {0}" -f (Get-Date -Format 'HH:mm'))
}
Write-Host "[chaos-loop] done $(Get-Date -Format 'HH:mm')"
