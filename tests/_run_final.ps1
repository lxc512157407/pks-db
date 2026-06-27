Set-Location "F:\datachain\pks-db"
$env:CARGO_TARGET_DIR = "D:\pks-tmp\target-eb-final"
$logFile = "F:\datachain\pks-db\tests\_eb_final.txt"
cargo test --test engine_builder_coverage_tests 2>&1 | Select-String -Pattern "running|test result|FAILED|panicked|error\[" | Out-File -FilePath $logFile -Encoding utf8
"EXIT: $LASTEXITCODE" | Out-File -FilePath $logFile -Encoding utf8 -Append
Write-Output "DONE: $LASTEXITCODE"
