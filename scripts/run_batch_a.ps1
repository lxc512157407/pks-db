﻿$env:CARGO_TARGET_DIR = 'D:\pks-cache\pks-db\target\plan0-integration'
$env:CARGO_INCREMENTAL = '0'
Set-Location 'f:\datachain\pks-db'

$f = 'docs\test-baseline-raw-full.txt'

Write-Host '=== multi_instance_tests ==='
$o = cargo test --test multi_instance_tests --no-fail-fast 2>&1 | Out-String
Add-Content -Path $f -Value "`n========== multi_instance_tests ==========`n$o" -Encoding UTF8
Write-Host $o

Write-Host '=== binary_insert_test ==='
$o = cargo test --test binary_insert_test --no-fail-fast 2>&1 | Out-String
Add-Content -Path $f -Value "`n========== binary_insert_test ==========`n$o" -Encoding UTF8
Write-Host $o

Write-Host '=== bm25_tests ==='
$o = cargo test --test bm25_tests --no-fail-fast 2>&1 | Out-String
Add-Content -Path $f -Value "`n========== bm25_tests ==========`n$o" -Encoding UTF8
Write-Host $o

Write-Host 'DONE_BATCH_A'
