<#
.SYNOPSIS
  PKS-DB disk space cleanup script.
  Cleans stray target dirs, cargo-mutants temp, coverage artifacts.

.DESCRIPTION
  Root cause of disk exhaustion: multiple agents create independent
  CARGO_TARGET_DIR directories (target-xxx) that each require a full
  ~5-10GB compile. This script finds and removes them.

  Run this BEFORE starting a test batch, and after cargo-mutants runs.

.PARAMETER DryRun
  Show what would be cleaned without deleting.

.PARAMETER Aggressive
  Also clean D:\pks-cache\pks-db\target\debug (keeps release).
  Use only when D disk is critically low (<50GB free).
#>
param(
  [switch]$DryRun,
  [switch]$Aggressive
)

$ErrorActionPreference = 'SilentlyContinue'
$utf8 = New-Object System.Text.UTF8Encoding($false)

function Get-DirSizeGB {
  param([string]$Path)
  if (-not (Test-Path $Path)) { return 0 }
  return [math]::Round((Get-ChildItem $Path -Recurse -ErrorAction SilentlyContinue |
    Measure-Object -Property Length -Sum).Sum / 1GB, 2)
}

function Remove-DirSafe {
  param([string]$Path, [string]$Label, [switch]$DryRun)
  if (-not (Test-Path $Path)) { return 0 }
  $sz = Get-DirSizeGB $Path
  if ($DryRun) {
    Write-Output "  [DRY] $Label : $sz GB"
    return $sz
  }
  try {
    [System.IO.Directory]::Delete($Path, $true)
    Write-Output "  [OK] $Label : $sz GB freed"
  } catch {
    # Rename then async delete (avoids blocking on locked files)
    try {
      $tmp = "$Path-DEL-$(Get-Random)"
      Rename-Item $Path $tmp -Force
      Start-Job { param($n) [System.IO.Directory]::Delete($n, $true) } -ArgumentList $tmp | Out-Null
      Write-Output "  [OK] $Label : $sz GB (marked for async delete)"
    } catch {
      Write-Output "  [FAIL] $Label : $($_.Exception.Message.Split([char]10)[0])"
      return 0
    }
  }
  return $sz
}

Write-Output "=========================================="
Write-Output " PKS-DB Disk Cleanup $(if ($DryRun) { '[DRY RUN]' } else { '[EXECUTE]' })"
Write-Output "=========================================="
Write-Output ""

# 1. Stray target-* dirs in project root (the #1 disk killer)
Write-Output "--- [1] Stray target-* dirs in F:\datachain\pks-db ---"
$stray = Get-ChildItem 'F:\datachain\pks-db' -Directory -Filter 'target*' -ErrorAction SilentlyContinue
$totalFreed = 0
foreach ($d in $stray) {
  # Keep the one matching .cargo/config.toml target-dir (D:/pks-cache/...)
  # F:\datachain\pks-db\target is NOT the configured one, safe to clean
  $totalFreed += Remove-DirSafe $d.FullName $d.Name -DryRun:$DryRun
}
if ($stray.Count -eq 0) { Write-Output "  (none)" }

# 2. Stray target-* dirs in D:\pks-tmp
Write-Output ""
Write-Output "--- [2] Stray target dirs in D:\pks-tmp ---"
$dtmpStrays = Get-ChildItem 'D:\pks-tmp' -Directory -Filter 'target*' -ErrorAction SilentlyContinue
foreach ($d in $dtmpStrays) {
  $totalFreed += Remove-DirSafe $d.FullName $d.Name -DryRun:$DryRun
}
if ($dtmpStrays.Count -eq 0) { Write-Output "  (none)" }

# 3. cargo-mutants temp (each run = 31GB)
Write-Output ""
Write-Output "--- [3] cargo-mutants temp ---"
$mutantTemp = Get-ChildItem 'D:\pks-cache\cargo-home\temp' -Directory -ErrorAction SilentlyContinue |
  Where-Object { $_.Name -like 'cargo-mutants-*' }
foreach ($d in $mutantTemp) {
  $totalFreed += Remove-DirSafe $d.FullName $d.Name -DryRun:$DryRun
}
if ($mutantTemp.Count -eq 0) { Write-Output "  (none)" }

# 4. mutants.out in project root (cargo-mutants output)
Write-Output ""
Write-Output "--- [4] mutants.out dirs ---"
$totalFreed += Remove-DirSafe 'F:\datachain\pks-db\mutants.out' 'mutants.out' -DryRun:$DryRun

# 5. Coverage artifacts in D:\pks-tmp
Write-Output ""
Write-Output "--- [5] Coverage artifacts (D:\pks-tmp\cov-*) ---"
$covDirs = Get-ChildItem 'D:\pks-tmp' -Directory -Filter 'cov-*' -ErrorAction SilentlyContinue
foreach ($d in $covDirs) {
  $totalFreed += Remove-DirSafe $d.FullName $d.Name -DryRun:$DryRun
}
if ($covDirs.Count -eq 0) { Write-Output "  (none)" }

# 6. Aggressive: clean debug build (keeps release)
if ($Aggressive) {
  Write-Output ""
  Write-Output "--- [6] AGGRESSIVE: D:\pks-cache\pks-db\target\debug ---"
  $totalFreed += Remove-DirSafe 'D:\pks-cache\pks-db\target\debug' 'target/debug' -DryRun:$DryRun
}

# 7. Renamed -DEL- dirs from previous runs
Write-Output ""
Write-Output "--- [7] Stale -DEL- dirs ---"
$stale = Get-ChildItem 'F:\datachain\pks-db','D:\pks-tmp' -Directory -Filter '*-DEL-*' -ErrorAction SilentlyContinue
foreach ($d in $stale) {
  $totalFreed += Remove-DirSafe $d.FullName $d.Name -DryRun:$DryRun
}
if ($stale.Count -eq 0) { Write-Output "  (none)" }

Write-Output ""
Write-Output "=========================================="
Write-Output " Total reclaimable: $([math]::Round($totalFreed,2)) GB"
Write-Output "=========================================="
Write-Output ""
Write-Output "Disk status:"
foreach ($drv in @('C','D','F')) {
  $info = Get-PSDrive $drv -ErrorAction SilentlyContinue
  if ($info) {
    Write-Output "  $drv : free $([math]::Round($info.Free/1GB,1)) GB / total $([math]::Round(($info.Used+$info.Free)/1GB,1)) GB"
  }
}
Write-Output ""
if (-not $DryRun) {
  Write-Output "Note: some dirs may be async-deleting in background."
  Write-Output "Re-run in 5 min to verify space is fully reclaimed."
}
