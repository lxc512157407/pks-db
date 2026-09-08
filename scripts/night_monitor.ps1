# Night monitor: log free memory + colleague executor-test status every 30s
$deadline = Get-Date "2026-09-09 09:30:00"
$markerWritten = $false
while ((Get-Date) -lt $deadline) {
    try {
        $os = Get-CimInstance Win32_OperatingSystem
        $freeGB = [math]::Round($os.FreePhysicalMemory/1MB, 2)
        $cargoTest = Get-Process -Id 28548 -ErrorAction SilentlyContinue
        $rustcCount = (Get-Process -Name rustc -ErrorAction SilentlyContinue | Measure-Object).Count
        $ts = Get-Date -Format "HH:mm:ss"
        if ($cargoTest) { $t = "ALIVE" } else { $t = "DONE" }
        Add-Content -Path "F:\datachain\pks-db\night_mem.log" -Value "$ts free=$freeGB rustc=$rustcCount executor_test=$t"
        if (-not $cargoTest -and -not $markerWritten) {
            Set-Content -Path "F:\datachain\pks-db\executor_done.marker" -Value "executor test PID 28548 finished at $ts"
            $markerWritten = $true
        }
    } catch { }
    Start-Sleep -Seconds 30
}
