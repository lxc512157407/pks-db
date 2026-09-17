# fuzz_deep_run.ps1 - weekly rolling deep-fuzz slot (plan41 round 36: depth 1)
#
# Nightly watch runs each target 180s/300s. This script adds the deep tier:
# picks N targets per invocation on a deterministic day-of-year rotation and
# runs each for a long budget, closing the "cumulative hours" gap vs 24/7
# OSS-Fuzz style projects (31 targets * 180s/night is 3-4 orders of magnitude
# behind; deep slots cut that to ~1 order).
#
# 2026-09-17 default widened 2x3600 -> 4x1800 (same total wall time per
# invocation, double the target throughput; 31 targets now covered in ~8 days
# instead of ~16). Weekly total deep hours unchanged; tune -Count/-Seconds
# freely.
#
# Usage:
#   powershell -File benches/fuzz_deep_run.ps1 -ListOnly                 # show today's picks
#   powershell -File benches/fuzz_deep_run.ps1                           # 4 targets x 1800s
#   powershell -File benches/fuzz_deep_run.ps1 -Count 2 -Seconds 3600    # old default
#   powershell -File benches/fuzz_deep_run.ps1 -Targets fuzz_sql_parse   # explicit
#
# Gates (memory discipline, user 2026-09-07 rules): free mem >= 12GB
# (fuzz build+run counted as heavy task), skip if another cargo fuzz is running.
# Logs: benches/reports/fuzz_deep/logs/<target>_<timestamp>.log
#   -> parsed by scripts/fuzz_cov_trend.py for cov/ft trend entry.
#
# Known fixed-red targets (plan41 S11.14, non-regression): fuzz_spatial_pksr
# (OOM rss cap). They still get deep slots on purpose - boundary exploration
# is the point; exit 1 expected.
# 2026-09-17 FIXED: filter_parse_fuzz / sql_parse_fuzz crashes, root cause in
# BOTH cases is stacker::grow (auto stack-growth fiber) crashing under ASan on
# Windows (stack-buffer-underflow READ in fiber switch), not a plain stack
# overflow: filter crashes on deep [[[[ JSON (serde_json recursion + ASan fat
# frames triggers grow); sql crashes on UNBALANCED [[[ MSSQL-quote chains,
# peak depth 44-52 across 9 historical crashes (crash floor = 44). Fix = depth
# precheck in the fuzz targets (non-recursive linear scan: JSON >512,
# SQL (/[ combined >40 -> skip). Verified: filter 72K execs 0 crash
# cov 9560->9595; sql 9/9 historical crash files neutralized + 10-min soak.
# Both targets should now exit 0; if they red again it is a NEW bug, triage it.

param(
    [int]$Count = 4,
    [int]$Seconds = 1800,
    [string[]]$Targets = @(),
    [switch]$ListOnly
)

$ErrorActionPreference = 'SilentlyContinue'
Set-Location (Join-Path $PSScriptRoot '..')

# Same nails as tasks.json fuzz_env setup (LTO=false: nightly sancov + root
# release profile lto=true -> LLVM COMDAT assert; independent of watch).
$env:CARGO_PROFILE_RELEASE_LTO = "false"
$env:CARGO_PROFILE_RELEASE_STRIP = "none"
$env:CARGO_BUILD_JOBS = 4

# 1. Target universe from fuzz_targets/*.rs
$allTargets = Get-ChildItem 'fuzz/fuzz_targets/*_fuzz.rs' |
    ForEach-Object { $_.BaseName } | Sort-Object
if ($allTargets.Count -eq 0) { Write-Host 'no fuzz targets found'; exit 2 }

# 2. Selection: explicit, or deterministic day-of-year ring window
if ($Targets.Count -gt 0) {
    $picked = @($Targets | ForEach-Object { $_.Trim() } | Where-Object { $allTargets -contains $_ })
    if ($picked.Count -eq 0) { Write-Host 'no valid -Targets matched'; exit 2 }
}
else {
    $doy = (Get-Date).DayOfYear
    $start = ($doy * $Count) % $allTargets.Count
    $picked = @()
    for ($i = 0; $i -lt [Math]::Min($Count, $allTargets.Count); $i++) {
        $picked += $allTargets[($start + $i) % $allTargets.Count]
    }
}

Write-Host ("[fuzz-deep] day {0} of year -> {1} target(s), {2}s each" -f (Get-Date).DayOfYear, $picked.Count, $Seconds)
$picked | ForEach-Object { Write-Host "  - $_" }
if ($ListOnly) { exit 0 }

# 3. Gates: memory only (user 2026-09-17: "memory is enough to run in parallel").
#    The old fuzz-process collision gate was removed - other fuzz runs (e.g.
#    nightly watch targets) share only the fuzz/target build lock, which queues
#    harmlessly; different targets' corpora and processes don't interfere.
$freeGb = (Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1MB
if ($freeGb -lt 12) {
    Write-Host ("[fuzz-deep] free {0:N1}GB < 12GB gate, abort" -f $freeGb)
    exit 1
}

# 4. Run each pick, redirect stderr to deep log (libFuzzer stats lines are the
#    cov-trend input source; watch transcript cannot capture them)
# FIX 2026-09-13 (first smoke run, two bugs):
#  a) Tee/Out-File via PS pipeline captured NOTHING from the libFuzzer child
#     process (0-byte log, same root cause as watch transcript) -> use cmd-level
#     `>> log 2>&1` kernel redirection instead;
#  b) bare token `-max_total_time=$Seconds` does NOT expand $Seconds in PS 5.1
#     (process cmdline showed literal '$Seconds' -> unbounded fuzz run) -> the
#     argument must be a double-quoted string.
$logDir = Join-Path (Get-Location).Path 'benches/reports/fuzz_deep/logs'
New-Item -ItemType Directory -Force -Path $logDir | Out-Null
$stamp = Get-Date -Format 'yyyyMMdd_HHmmss'
$failed = @()

foreach ($t in $picked) {
    $log = Join-Path $logDir ("{0}_{1}.log" -f $t, $stamp)
    Write-Host ("=== [fuzz-deep] {0} start {1} ({2}s) -> {3}" -f $t, (Get-Date -Format HH:mm:ss), $Seconds, $log)
    $t0 = Get-Date
    Push-Location fuzz
    # cmd-level redirect: libFuzzer stderr straight into the log file; exit code
    # flows through cmd /c as the child's own
    cmd /c "cargo +nightly fuzz run $t -- ""-max_total_time=$Seconds"" >> ""$log"" 2>&1"
    $code = $LASTEXITCODE
    Pop-Location
    if (Test-Path $log) { Get-Content $log -Tail 5 | Write-Host }
    else { Write-Host "[fuzz-deep] WARN: log not written: $log" }
    $mins = ((Get-Date) - $t0).TotalMinutes
    Write-Host ("=== [fuzz-deep] {0} done exit={1} ({2:N1} min)" -f $t, $code, $mins)
    if ($code -ne 0) { $failed += $t }
    Start-Sleep -Seconds 30
}

if ($failed.Count -gt 0) {
    Write-Host ("[fuzz-deep] non-zero exits (see known-boundary note in header): {0}" -f ($failed -join ', '))
    exit 1
}
Write-Host '[fuzz-deep] all picks clean'
