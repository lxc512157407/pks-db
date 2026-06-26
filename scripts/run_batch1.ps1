﻿# Minimal test runner - just runs tests and appends raw output, no parsing
$env:CARGO_TARGET_DIR = 'D:\pks-cache\pks-db\target\plan0-integration'
$env:CARGO_INCREMENTAL = '0'
Set-Location 'f:\datachain\pks-db'

$tests = @(
    'cov_r7_entity',
    'cov_r8_storage',
    'cov_r9_cache',
    'cov_r10_error',
    'round1_bitcask_insert_tests',
    'round1_executor_insert_tests',
    'round1_sm3_tests',
    'round2_bitcask_boundary_tests',
    'round2_sm3_boundary_tests',
    'round3_filter_tests',
    'round4_protocol_tests',
    'round4_security_tests',
    'round4_update_tests',
    'round5_concurrent_tests',
    'round5_integration_tests',
    'round6_p0_core_tests',
    'round8_p2_security_tests',
    'round10_p4_utility_tests',
    'tokenizer_tests',
    'entity',
    'adversarial',
    'common_tests'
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
Write-Host "BATCH1_DONE"
