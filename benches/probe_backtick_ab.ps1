# Probe B (2026-09-04): A/B contrast for the tasks.json backtick bug.
# Case A = current tasks.json form (backtick) -> expect FAIL (already proven by smoke_preflight).
# Case B = no backtick -> expect B=[50] printed and env var actually set.
$ErrorActionPreference = 'Continue'
Write-Host "-- Case A: backtick (current tasks.json L104 form)"
$cmdA = '`$env:SMOKE_A=''50''; Write-Output "A=[$env:SMOKE_A]"'
Invoke-Expression $cmdA
Write-Host ("A_after=" + $env:SMOKE_A)

Write-Host "-- Case B: no backtick"
$cmdB = '$env:SMOKE_B=''50''; Write-Output "B=[$env:SMOKE_B]"'
Invoke-Expression $cmdB
Write-Host ("B_after=" + $env:SMOKE_B)

Remove-Item Env:SMOKE_A, Env:SMOKE_B -ErrorAction SilentlyContinue
