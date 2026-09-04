# Smoke preflight (plan41 #9, 2026-09-04): verify preconditions before short-window watch smoke.
# 1. JSON backtick probe: tasks.json tpch command carries `$env:TPCH_SF='50' (backtick migrated
#    from old inline-PS-string context into JSON -- never validated under ConvertFrom-Json +
#    Invoke-Expression). Probe with a harmless variable.
# 2. fuzz targets exist. 3. toolchains. 4. memory/collisions. 5. python. 6. artifacts state.
$ErrorActionPreference = 'Continue'

Write-Host "== 1. JSON backtick probe =="
$m = Get-Content "$PSScriptRoot\tasks.json" -Raw -Encoding UTF8 | ConvertFrom-Json
$t = ($m.groups | Where-Object { $_.name -eq 'tpch' }).tasks[0].command
Write-Host "RAW=[$t]"
$probe = $t -replace 'TPCH_SF', 'SMOKE_TPCH' -replace 'cargo bench.*$', 'Write-Output "VAL=[$env:SMOKE_TPCH]"'
Write-Host "PROBE_CMD=[$probe]"
try {
  Invoke-Expression $probe
  Write-Host "PROBE_RESULT=[$env:SMOKE_TPCH]"
} catch { Write-Host "PROBE_ERROR=$_" }
Remove-Item Env:SMOKE_TPCH -ErrorAction SilentlyContinue

Write-Host "== 2. fuzz targets =="
Select-String -Path "$PSScriptRoot\..\fuzz\Cargo.toml" -Pattern 'pax_opseq|bitcask_opseq' | ForEach-Object { $_.Line.Trim() }

Write-Host "== 3. toolchains =="
rustup toolchain list

Write-Host "== 4. memory / collisions =="
$free = (Get-CimInstance Win32_OperatingSystem).FreePhysicalMemory / 1MB
Write-Host ("free_mem={0:N1}GB" -f $free)
$tp = Get-Process | Where-Object { $_.ProcessName -like 'tpch_bench*' }
Write-Host ("tpch_bench_procs=" + @($tp).Count)
$ext = Get-CimInstance Win32_Process | Where-Object { $_.Name -match 'cargo|rustc' }
Write-Host ("ext_cargo_procs=" + @($ext).Count)
$ext | ForEach-Object {
  $cl = ($_.CommandLine -replace '\s+', ' ')
  if ($cl -and $cl.Length -gt 110) { $cl = $cl.Substring(0, 110) }
  Write-Host ("  ext: " + $_.ProcessId + " | " + $cl)
}

Write-Host "== 5. python =="
python --version 2>&1

Write-Host "== 6. artifacts state =="
Get-Item "$PSScriptRoot\reports\tpch_sf05_baseline.json" | Select-Object LastWriteTime, Length
Get-Item "$PSScriptRoot\reports\tpch_report.md" | Select-Object LastWriteTime, Length
