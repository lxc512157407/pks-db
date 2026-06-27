$ErrorActionPreference = 'Continue'
Push-Location f:\datachain\pks-db
$outputFile = "f:\datachain\pks-db\tests\_eb_test2.txt"
cargo test --test engine_builder_coverage_tests persistent_builder_creates_backend 2>&1 | Out-File -FilePath $outputFile -Encoding UTF8 -Force
Write-Host "EXIT=$LASTEXITCODE"
Get-Content $outputFile -Tail 25
Pop-Location
