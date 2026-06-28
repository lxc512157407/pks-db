<#
.SYNOPSIS
    Multi-window parallel test runner with isolated knowledge store.
.DESCRIPTION
    Each window gets its own knowledge-store dir and cargo target dir,
    so N windows can run different modules in parallel without conflict.
    Window tag is auto-generated (PID+timestamp), no manual numbering needed.
.PARAMETER Module
    Test module name without .rs, e.g. ttl_tests / zone_map_tests / sm3_kat_tests
.PARAMETER WindowTag
    Optional; auto-generated from PID+timestamp if omitted, guarantees uniqueness.
.PARAMETER IsolatedTarget
    Optional switch. By default this script reuses the shared cargo target at
    D:\pks-tmp\pks-target (already compiled), so windows only re-link and run
    fast. Cargo's own file lock serializes builds, so parallel windows are safe
    but queue on the lock. Pass -IsolatedTarget to give each window its own
    target dir (fully parallel builds, but first run recompiles everything).
.EXAMPLE
    # Terminal A (fast: reuses shared target)
    .\scripts\run-test-window.ps1 ttl_tests
.EXAMPLE
    # Terminal B (opened simultaneously, also fast)
    .\scripts\run-test-window.ps1 zone_map_tests
.EXAMPLE
    # Fully isolated build (slower first time)
    .\scripts\run-test-window.ps1 sm3_kat_tests -IsolatedTarget
#>
param(
    [Parameter(Mandatory = $true, Position = 0)]
    [string]$Module,

    [string]$WindowTag = "",

    [switch]$IsolatedTarget
)

# NOTE: use Continue, not Stop. Native commands (cargo.exe) write progress to
# stderr; under Stop mode PowerShell treats those as terminating errors.
$ErrorActionPreference = "Continue"

# Auto-generate unique window tag (PID + second-resolution timestamp)
if ([string]::IsNullOrEmpty($WindowTag)) {
    $ts = Get-Date -Format "HHmmss"
    $WindowTag = "w${PID}_${ts}"
}

# Fully isolated dirs per window (rule: no temp output on C: drive).
# Knowledge store is ALWAYS isolated per window (different DBs, no conflict).
# Cargo target is shared by default for speed; -IsolatedTarget splits it.
$kwDir = "D:\pks-tmp\kw-$WindowTag"
$env:PKS_TEST_KNOWLEDGE_DIR = $kwDir
if ($IsolatedTarget) {
    $targetDir = "D:\pks-tmp\target-$WindowTag"
    $env:CARGO_TARGET_DIR = $targetDir
} else {
    # Shared, already-compiled target. Cargo file lock serializes builds safely.
    $env:CARGO_TARGET_DIR = "D:\pks-tmp\pks-target"
    $targetDir = "(shared)"
}

Write-Host ""
Write-Host "===== Window $WindowTag =====" -ForegroundColor Cyan
Write-Host "  Module:   $Module"
Write-Host "  Store:    $kwDir"
Write-Host "  Target:   $targetDir"
Write-Host "=============================" -ForegroundColor Cyan
Write-Host ""

# cd to project root
Set-Location f:\datachain\pks-db

# ---- 1. Init isolated knowledge-store schema ----
Write-Host "[1/4] Init knowledge store..." -ForegroundColor Yellow
& cargo run --example test_knowledge_store -- init 2>&1 | Out-Null
if ($LASTEXITCODE -ne 0) {
    Write-Host "init failed (exit $LASTEXITCODE)" -ForegroundColor Red
    exit 1
}

# ---- 2. Run the specified test module, tee output to per-window log ----
Write-Host ""
Write-Host "[2/4] Running test $Module ..." -ForegroundColor Yellow
& cargo test --test $Module 2>&1 | Tee-Object -FilePath "$kwDir\run.log"
$testExit = $LASTEXITCODE

# ---- 3. Persist source_file record ----
Write-Host ""
Write-Host "[3/4] Persisting source_file..." -ForegroundColor Yellow
& cargo run --example test_knowledge_store -- add-source-file `
    --file-path "tests/$Module.rs" `
    --language rust 2>&1 | Select-String "OK|id="

# ---- 4. Print stats ----
Write-Host ""
Write-Host "[4/4] Knowledge store stats..." -ForegroundColor Yellow
& cargo run --example test_knowledge_store -- stats 2>&1 |
    Select-String "source_file|test_point|violation|total"

Write-Host ""
Write-Host "===== Done (window $WindowTag) =====" -ForegroundColor Green
Write-Host "  Test exit code: $testExit (0 = all green)"
Write-Host "  Store path: $kwDir" -ForegroundColor Green
Write-Host "  Log file:   $kwDir\run.log"
Write-Host ""
Write-Host "  To query later, set env first:" -ForegroundColor DarkGray
Write-Host "    `$env:PKS_TEST_KNOWLEDGE_DIR='$kwDir'" -ForegroundColor DarkGray
Write-Host "    cargo run --example test_knowledge_store -- stats" -ForegroundColor DarkGray
Write-Host ""

exit $testExit
