<#
.SYNOPSIS
    Batch rustfmt to bypass Windows CreateProcess 32767-char command-line limit.

.DESCRIPTION
    Root cause: cargo fmt packs 1300+ .rs file paths into a single rustfmt
    invocation. Total command-line length exceeds Windows 32767-char limit,
    causing "os error 206" (filename or extension too long).

    This script splits files into batches under a safe length threshold and
    invokes rustfmt once per batch.

.PARAMETER Mode
    check  - run rustfmt --check (CI / pre-commit)
    write  - actually format files in place

.PARAMETER Paths
    Directories to scan for .rs files. Default: src,tests,benches,examples,fuzz

.PARAMETER BatchLimit
    Max characters per batch command line. Default 30000 (leaves ~2KB headroom).

.EXAMPLE
    pwsh scripts/rustfmt-batch.ps1
    pwsh scripts/rustfmt-batch.ps1 -Mode write
    pwsh scripts/rustfmt-batch.ps1 -Paths src
#>
[CmdletBinding()]
param(
    [ValidateSet('check','write')]
    [string]$Mode = 'check',

    [string[]]$Paths = @('src','tests','benches','examples','fuzz'),

    [int]$BatchLimit = 30000
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3

$rustfmtArgs = @('--edition', '2024')
if ($Mode -eq 'check') { $rustfmtArgs += '--check' }

# 1. Enumerate .rs files
$allFiles = New-Object System.Collections.Generic.List[string]
foreach ($p in $Paths) {
    if (Test-Path $p) {
        Get-ChildItem -Path $p -Recurse -File -Filter *.rs |
            ForEach-Object { $allFiles.Add($_.FullName) }
    }
}
if ($allFiles.Count -eq 0) {
    Write-Host "No .rs files found (scanned: $($Paths -join ', '))" -ForegroundColor Yellow
    exit 1
}

$action = if ($Mode -eq 'check') { 'check' } else { 'format' }
Write-Host ("rustfmt batch {0}: {1} files, batch limit {2} chars" -f $action, $allFiles.Count, $BatchLimit)

# 2. Split into batches by cumulative command-line length
$batches = New-Object System.Collections.Generic.List[array]
$currentBatch = @()
$currentLen = 0
foreach ($f in $allFiles) {
    $argLen = $f.Length + 1   # path + space separator
    if (($currentLen + $argLen) -gt $BatchLimit -and $currentBatch.Count -gt 0) {
        $batches.Add($currentBatch)
        $currentBatch = @()
        $currentLen = 0
    }
    $currentBatch += $f
    $currentLen += $argLen
}
if ($currentBatch.Count -gt 0) { $batches.Add($currentBatch) }

Write-Host ("Split into {0} batches" -f $batches.Count)

# 3. Invoke rustfmt per batch
$exitCode = 0
for ($i = 0; $i -lt $batches.Count; $i++) {
    $batch = $batches[$i]
    $batchArgs = $rustfmtArgs + $batch
    Write-Host -NoNewline ("  [{0}/{1}] rustfmt on {2} files... " -f ($i+1), $batches.Count, $batch.Count)

    & rustfmt @batchArgs 2>&1 | Out-Null
    $batchExit = $LASTEXITCODE

    if ($batchExit -eq 0) {
        Write-Host "OK" -ForegroundColor Green
    } else {
        Write-Host "FAIL (exit $batchExit)" -ForegroundColor Red
        # Re-run to surface diff / errors
        & rustfmt @batchArgs 2>&1 | ForEach-Object { Write-Host "    $_" -ForegroundColor Yellow }
        $exitCode = $batchExit
    }
}

# 4. Summary
if ($exitCode -eq 0) {
    Write-Host ("=== All {0} files passed rustfmt {1} ===" -f $allFiles.Count, $action) -ForegroundColor Green
} else {
    Write-Host ("=== Failures detected (exit {0}) ===" -f $exitCode) -ForegroundColor Red
}
exit $exitCode