$ErrorActionPreference = "Stop"
$files = Get-ChildItem -Path "D:\UGit\nnd-all\pks-db\src" -Filter "*.rs" -Recurse
$results = @()

foreach ($f in $files) {
    $c = Get-Content $f.FullName
    $total = $c.Count
    if ($total -lt 50) { continue }
    $cmt = 0
    $logic = 0
    foreach ($l in $c) {
        if ($l -match '^\s*(//|///|//!|/\*)|.*\*/') { $cmt++ }
        if ($l -notmatch '^\s*$' -and $l -notmatch '^\s*\}\s*$' -and $l -notmatch '^\s*;\s*$' -and $l -notmatch '^\s*#\[cfg\(test\)\]') { $logic++ }
    }
    $d = if ($logic -gt 0) { [math]::Round($cmt * 100 / $logic, 1) } else { 0 }
    $results += [PSCustomObject]@{File=$f.Name; Path=$f.Directory.Name; Lines=$total; Density=$d}
}

Write-Host "=== Comment density < 10% (excl. <50 lines) ==="
$low = $results | Where-Object { $_.Density -lt 10 } | Sort-Object Density
Write-Host "Count: $($low.Count)"
$low | Format-Table File, Path, Lines, Density -AutoSize
Write-Host ""
Write-Host "=== Summary ==="
$all = $results | Where-Object { $_.Density -ge 10 }
$avg = [math]::Round(($results | Measure-Object Density -Average).Average, 1)
Write-Host "Total files checked: $($results.Count)"
Write-Host "Files >= 10%: $($all.Count)"
Write-Host "Files < 10%: $($low.Count)"
Write-Host "Avg density: ${avg}%"
