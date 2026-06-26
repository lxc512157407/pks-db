﻿# Test baseline collection script (Plan 0) - v3
# Uses Start-Process with file redirection for reliable per-test execution
# Skips first 7 tests (already done), runs remaining 62

$ErrorActionPreference = 'Continue'

# Set env vars in script scope; child processes (cargo) will inherit them
$env:CARGO_TARGET_DIR = 'D:\pks-cache\pks-db\target\plan0-integration'
$env:CARGO_INCREMENTAL = '0'

$projectDir = 'f:\datachain\pks-db'
$rawLog = Join-Path $projectDir 'docs\test-baseline-raw-full.txt'
$resultCsv = Join-Path $projectDir 'docs\test-baseline-results.csv'
$tmpOut = Join-Path $projectDir 'docs\_test_tmp_out.txt'
$tmpErr = Join-Path $projectDir 'docs\_test_tmp_err.txt'

# Reset CSV with first 7 already-known results
$known = @(
    @('error_tests', 29, 4, 'test_error_propagation_json_with_question_mark; test_from_serde_json_error; test_error_propagation_with_question_mark; test_from_io_error', 'failed'),
    @('basic_crud', 7, 0, '', 'passed'),
    @('batch_insert', 3, 0, '', 'passed'),
    @('transaction', 6, 1, 'test_transaction_rollback_delete', 'failed'),
    @('executor_tests', 20, 0, '', 'passed'),
    @('executor_module_tests', 13, 0, '', 'passed'),
    @('persistence_tests', 5, 0, '', 'passed')
)

"test_file,passed,failed,failed_names,status" | Out-File -FilePath $resultCsv -Encoding UTF8
foreach ($k in $known) {
    $fn = $k[4]
    $csvLine = $k[0] + "," + $k[1] + "," + $k[2] + ',"' + $k[3] + '",' + $fn
    Add-Content -Path $resultCsv -Value $csvLine -Encoding UTF8
}

$testsToRun = @(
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

Write-Host "=========================================="
Write-Host ("Total test files to run: " + $testsToRun.Count)
Write-Host "=========================================="

$totalPassed = 0
$totalFailed = 0
$idx = 0

foreach ($testName in $testsToRun) {
    $idx++
    Write-Host ""
    Write-Host ("[" + $idx + "/" + $testsToRun.Count + "] Running: " + $testName) -ForegroundColor Cyan

    $header = "`n`n========== " + $testName + " =========="
    Add-Content -Path $rawLog -Value $header -Encoding UTF8

    # Clean temp files
    if (Test-Path $tmpOut) { Remove-Item $tmpOut -Force }
    if (Test-Path $tmpErr) { Remove-Item $tmpErr -Force }

    # Start cargo process with output redirected to files
    $proc = Start-Process -FilePath 'cargo' `
        -ArgumentList @('test', '--test', $testName, '--no-fail-fast') `
        -WorkingDirectory $projectDir `
        -NoNewWindow `
        -PassThru `
        -RedirectStandardOutput $tmpOut `
        -RedirectStandardError $tmpErr

    $timedOut = $false
    if (-not $proc.WaitForExit(300000)) {
        $timedOut = $true
        try { $proc.Kill() } catch {}
        Start-Sleep -Seconds 2
        Write-Host "  TIMEOUT (>300s), killed" -ForegroundColor Yellow
    }

    # Read captured output
    $stdout = ""
    $stderr = ""
    if (Test-Path $tmpOut) { $stdout = Get-Content $tmpOut -Raw -ErrorAction SilentlyContinue }
    if (Test-Path $tmpErr) { $stderr = Get-Content $tmpErr -Raw -ErrorAction SilentlyContinue }

    $outputStr = ($stdout + "`n" + $stderr)
    if ($outputStr -eq $null) { $outputStr = "" }
    Add-Content -Path $rawLog -Value $outputStr -Encoding UTF8

    # Parse result line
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
    } elseif ($outputStr -match 'error\[') {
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
Write-Host ("Total passed: " + $totalPassed)
Write-Host ("Total failed: " + $totalFailed)
Write-Host ("Results: " + $resultCsv)
Write-Host "DONE"
