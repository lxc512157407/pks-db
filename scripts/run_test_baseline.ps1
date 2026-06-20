﻿# Test baseline collection script (Plan 0)
# Runs each integration test in tests/ one by one, collects passed/failed/failed names
# Skips known slow tests: pax_scan_bench, round5_vector_tests, vector_tests, diskann_tests

$ErrorActionPreference = 'Continue'
$env:CARGO_TARGET_DIR = 'D:\pks-cache\pks-db\target\plan0-integration'
$env:CARGO_INCREMENTAL = '0'

# Tests to run (must-run list from user)
$testsToRun = @(
    'error_tests',
    'basic_crud',
    'batch_insert',
    'transaction',
    'executor_tests',
    'executor_module_tests',
    'persistence_tests',
    'data_correctness_tests',
    'wal_tests',
    'namespaces',
    'kv_separation',
    'scan_range',
    'zone_map',
    'region',
    'field_index',
    'compact',
    'sm2_kat_tests',
    'sm3_kat_tests',
    'sm4_kat_tests',
    'sm9_kat_tests',
    'hmac_kat_tests',
    'kdf_kat_tests',
    'crypto_tests',
    'config_tests',
    'config_env_override_tests',
    'config_hierarchy_tests',
    'config_merge_tests',
    'config_migration_tests',
    'config_override_tests',
    'config_subconfigs_tests',
    'cov_r6_protocol',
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
    'common_tests',
    'multi_instance_tests',
    'binary_insert_test',
    'engine_tests',
    'generate_data',
    'debug_failures',
    'advanced_integration',
    'benchmark_test',
    'quick_perf_test',
    'bench_verify',
    'bench_02_dsqp',
    'bench_03_ai',
    'bench_04_pax',
    'bench_05_concurrent',
    'gpu_tests',
    'bm25_tests',
    'persistence'
)

# Output files
$rawLog = 'f:\datachain\pks-db\docs\test-baseline-raw-full.txt'
$resultCsv = 'f:\datachain\pks-db\docs\test-baseline-results.csv'

Set-Content -Path $rawLog -Value "" -Encoding UTF8
Set-Content -Path $resultCsv -Value "test_file,passed,failed,failed_names,status" -Encoding UTF8

Write-Host "=========================================="
Write-Host ("Total test files: " + $testsToRun.Count)
Write-Host "=========================================="

$totalPassed = 0
$totalFailed = 0
$idx = 0

foreach ($testName in $testsToRun) {
    $idx++
    Write-Host ""
    Write-Host ("[" + $idx + "/" + $testsToRun.Count + "] Running: " + $testName) -ForegroundColor Cyan

    $header = "`n`n========== [" + $idx + "/" + $testsToRun.Count + "] " + $testName + " =========="
    Add-Content -Path $rawLog -Value $header -Encoding UTF8

    # Run test in a job with 300s timeout
    $projectDir = 'f:\datachain\pks-db'
    $job = Start-Job -ScriptBlock {
        param($name, $dir)
        Set-Location $dir
        $env:CARGO_TARGET_DIR = 'D:\pks-cache\pks-db\target\plan0-integration'
        $env:CARGO_INCREMENTAL = '0'
        cargo test --test $name --no-fail-fast 2>&1
    } -ArgumentList $testName, $projectDir

    $output = ""
    $timedOut = $false
    try {
        if (Wait-Job $job -Timeout 300) {
            $output = Receive-Job $job
        } else {
            Stop-Job $job
            $timedOut = $true
            $output = "__TIMEOUT_AFTER_300S__"
            Write-Host "  TIMEOUT (>300s), stopped" -ForegroundColor Yellow
        }
    } finally {
        Remove-Job $job -Force
    }

    $outputStr = ($output | Out-String)
    Add-Content -Path $rawLog -Value $outputStr -Encoding UTF8

    # Parse "test result: ok. N passed; M failed; ..." line
    $passed = 0
    $failed = 0
    $status = "unknown"

    $resultLines = $outputStr -split "`n" | Where-Object { $_ -match 'test result:' }
    $resultLine = ($resultLines | Select-Object -Last 1)
    if ($resultLine -match '(\d+) passed;\s*(\d+) failed') {
        $passed = [int]$Matches[1]
        $failed = [int]$Matches[2]
    }

    if ($timedOut) {
        $status = "timeout"
    } elseif ($resultLine -match 'test result: ok') {
        $status = "passed"
    } elseif ($resultLine -match 'test result:') {
        $status = "failed"
    } elseif ($outputStr -match 'error\[' -or $outputStr -match 'error:') {
        $status = "compile_error"
    }

    # Extract failed test names
    $failedNames = @()
    $lines = $outputStr -split "`n"
    foreach ($line in $lines) {
        if ($line -match '^\s*test\s+(.+?)\s+\.\.\.\s*FAILED') {
            $failedNames += $Matches[1].Trim()
        }
    }

    $totalPassed += $passed
    $totalFailed += $failed

    $failedStr = ($failedNames -join '; ')
    if ($failedStr.Length -gt 250) { $failedStr = $failedStr.Substring(0,250) + "..." }

    # Escape quotes for CSV (double them) and wrap field in quotes
    $failedEscaped = $failedStr -replace '"', '""'
    $csvLine = $testName + "," + $passed + "," + $failed + ',"' + $failedEscaped + '",' + $status
    Add-Content -Path $resultCsv -Value $csvLine -Encoding UTF8

    $color = if ($status -eq 'passed') { 'Green' } else { 'Red' }
    Write-Host ("  result: passed=" + $passed + " failed=" + $failed + " status=" + $status) -ForegroundColor $color
    if ($failedNames.Count -gt 0) {
        Write-Host ("  failed: " + ($failedNames -join ', ')) -ForegroundColor Red
    }
}

Write-Host ""
Write-Host "=========================================="
Write-Host "Summary"
Write-Host "=========================================="
Write-Host ("Total passed: " + $totalPassed)
Write-Host ("Total failed: " + $totalFailed)
Write-Host ("Results CSV: " + $resultCsv)
Write-Host ("Raw log: " + $rawLog)
