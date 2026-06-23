$over = @()
Get-ChildItem -Path 'D:\UGit\nnd-all\pks-db\src' -Filter '*.rs' -Recurse | Where-Object { $_.FullName -notmatch '\\crypto\\' -and $_.FullName -notmatch '\\crypto$' } | ForEach-Object {
    $lines = (Get-Content $_.FullName | Measure-Object -Line).Lines
    $over += [PSCustomObject]@{File=$_.FullName; Lines=$lines}
}
$over | Sort-Object Lines -Descending | ForEach-Object {
    $rel = $_.File -replace '.*\\pks-db\\src\\', 'src/'
    "{0,6}  {1}" -f $_.Lines, $rel
}
Write-Host ""
Write-Host "=== Summary ==="
Write-Host "Total .rs files: $($over.Count)"
$gt400 = ($over | Where-Object { $_.Lines -gt 400 }).Count
$gt600 = ($over | Where-Object { $_.Lines -gt 600 }).Count
Write-Host "Files > 400: $gt400"
Write-Host "Files > 600: $gt600"
