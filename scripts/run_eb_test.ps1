$ErrorActionPreference = 'Continue'
Push-Location f:\datachain\pks-db
$outputFile = "f:\datachain\pks-db\tests\_eb_test.txt"
cargo test --test engine_builder_coverage_tests 2>&1 | Out-File -FilePath $outputFile -Encoding UTF8 -Force
Write-Host "EXIT=$LASTEXITCODE"
Get-Content $outputFile -Tail 30
Pop-Location
