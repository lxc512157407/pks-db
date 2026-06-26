﻿# Minimal test runner batch 2
$env:CARGO_TARGET_DIR = 'D:\pks-cache\pks-db\target\plan0-integration'
$env:CARGO_INCREMENTAL = '0'
Set-Location 'f:\datachain\pks-db'

$tests = @(
    'multi_instance_tests',
    'binary_insert_test',
    'engine_tests',
    'generate_data',
    'debug_failures',
    'advanced_integration',
    'benchmark_test',
    'quick_perf_test',
    'bench_verify',
    'bm25_tests',
    'persistence'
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
Write-Host "BATCH2_DONE"
