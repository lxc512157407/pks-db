﻿$env:CARGO_TARGET_DIR = 'D:\pks-cache\pks-db\target\plan0-integration'
$env:CARGO_INCREMENTAL = '0'
Set-Location 'f:\datachain\pks-db'

$f = 'docs\test-baseline-raw-full.txt'

Write-Host '=== benchmark_test ==='
$o = cargo test --test benchmark_test --no-fail-fast 2>&1 | Out-String
Add-Content -Path $f -Value "`n========== benchmark_test ==========`n$o" -Encoding UTF8
if ($o -match 'test result: (ok|FAILED)\.\s*(\d+) passed;\s*(\d+) failed') { Write-Host ("  " + $Matches[2] + "p/" + $Matches[3] + "f") } else { Write-Host "  no-result" }

Write-Host '=== quick_perf_test ==='
$o = cargo test --test quick_perf_test --no-fail-fast 2>&1 | Out-String
Add-Content -Path $f -Value "`n========== quick_perf_test ==========`n$o" -Encoding UTF8
if ($o -match 'test result: (ok|FAILED)\.\s*(\d+) passed;\s*(\d+) failed') { Write-Host ("  " + $Matches[2] + "p/" + $Matches[3] + "f") } else { Write-Host "  no-result" }

Write-Host '=== bench_verify ==='
$o = cargo test --test bench_verify --no-fail-fast 2>&1 | Out-String
Add-Content -Path $f -Value "`n========== bench_verify ==========`n$o" -Encoding UTF8
if ($o -match 'test result: (ok|FAILED)\.\s*(\d+) passed;\s*(\d+) failed') { Write-Host ("  " + $Matches[2] + "p/" + $Matches[3] + "f") } else { Write-Host "  no-result" }

Write-Host '=== persistence ==='
$o = cargo test --test persistence --no-fail-fast 2>&1 | Out-String
Add-Content -Path $f -Value "`n========== persistence ==========`n$o" -Encoding UTF8
if ($o -match 'test result: (ok|FAILED)\.\s*(\d+) passed;\s*(\d+) failed') { Write-Host ("  " + $Matches[2] + "p/" + $Matches[3] + "f") } else { Write-Host "  no-result" }

Write-Host 'DONE_BATCH_B'
