Get-ChildItem -Path 'F:\datachain\pks-db' -Filter '*.tmp' -File | ForEach-Object { Write-Host ($_.Name); Remove-Item $_.FullName -Force }
Get-ChildItem -Path 'F:\datachain\pks-db' -Filter 'check*.ps1' -File | ForEach-Object { Write-Host ($_.Name); Remove-Item $_.FullName -Force }
Write-Host 'cleanup done'
