﻿$env:CARGO_TARGET_DIR = 'D:\pks-cache\pks-db\target\plan0-integration'
$env:CARGO_INCREMENTAL = '0'
Set-Location 'f:\datachain\pks-db'

$f = 'docs\test-baseline-raw-full.txt'

Write-Host '=== bench_02_dsqp ==='
$o = cargo test --test bench_02_dsqp --no-fail-fast 2>&1 | Out-String
Add-Content -Path $f -Value "`n========== bench_02_dsqp ==========`n$o" -Encoding UTF8
if ($o -match 'test result: (ok|FAILED)\.\s*(\d+) passed;\s*(\d+) failed') { Write-Host ("  " + $Matches[2] + "p/" + $Matches[3] + "f") } else { Write-Host "  no-result" }

Write-Host '=== bench_03_ai ==='
$o = cargo test --test bench_03_ai --no-fail-fast 2>&1 | Out-String
Add-Content -Path $f -Value "`n========== bench_03_ai ==========`n$o" -Encoding UTF8
if ($o -match 'test result: (ok|FAILED)\.\s*(\d+) passed;\s*(\d+) failed') { Write-Host ("  " + $Matches[2] + "p/" + $Matches[3] + "f") } else { Write-Host "  no-result" }

Write-Host '=== bench_04_pax ==='
$o = cargo test --test bench_04_pax --no-fail-fast 2>&1 | Out-String
Add-Content -Path $f -Value "`n========== bench_04_pax ==========`n$o" -Encoding UTF8
if ($o -match 'test result: (ok|FAILED)\.\s*(\d+) passed;\s*(\d+) failed') { Write-Host ("  " + $Matches[2] + "p/" + $Matches[3] + "f") } else { Write-Host "  no-result" }

Write-Host '=== bench_05_concurrent ==='
$o = cargo test --test bench_05_concurrent --no-fail-fast 2>&1 | Out-String
Add-Content -Path $f -Value "`n========== bench_05_concurrent ==========`n$o" -Encoding UTF8
if ($o -match 'test result: (ok|FAILED)\.\s*(\d+) passed;\s*(\d+) failed') { Write-Host ("  " + $Matches[2] + "p/" + $Matches[3] + "f") } else { Write-Host "  no-result" }

Write-Host '=== gpu_tests ==='
$o = cargo test --test gpu_tests --no-fail-fast 2>&1 | Out-String
Add-Content -Path $f -Value "`n========== gpu_tests ==========`n$o" -Encoding UTF8
if ($o -match 'test result: (ok|FAILED)\.\s*(\d+) passed;\s*(\d+) failed') { Write-Host ("  " + $Matches[2] + "p/" + $Matches[3] + "f") } else { Write-Host "  no-result" }

Write-Host 'DONE_BATCH_D'
