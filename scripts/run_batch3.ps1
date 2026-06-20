﻿# Minimal test runner batch 3 (bench + gpu, potentially slower)
$env:CARGO_TARGET_DIR = 'D:\pks-cache\pks-db\target\plan0-integration'
$env:CARGO_INCREMENTAL = '0'
Set-Location 'f:\datachain\pks-db'

$tests = @(
    'bench_02_dsqp',
    'bench_03_ai',
    'bench_04_pax',
    'bench_05_concurrent',
    'gpu_tests'
)

$rawLog = 'f:\datachain\pks-db\docs\test-baseline-raw-full.txt'

foreach ($t in $tests) {
    Write-Host ("=== RUN " + $t + " ===")
    Add-Content -Path $rawLog -Value ("`n`n========== " + $t + " ==========") -Encoding UTF8
    $out = cargo test --test $t --no-fail-fast 2>&1 | Out-String
    Add-Content -Path $rawLog -Value $out -Encoding UTF8
    if ($out -match '(\d+) passed;\s*(\d+) failed') {
        Write-Host ("  " + $Matches[0])
    } else {
        Write-Host "  (no result line)"
    }
}
Write-Host "BATCH3_DONE"
