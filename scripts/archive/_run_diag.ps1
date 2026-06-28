Set-Location "F:\datachain\pks-db"
$env:CARGO_TARGET_DIR = "D:\pks-tmp\target-eb-rebuild2"
$env:RUST_BACKTRACE = "1"
$logFile = "F:\datachain\pks-db\tests\_eb_run3.txt"
cargo test --test engine_builder_coverage_tests 2>&1 | Out-File -FilePath $logFile -Encoding utf8 -Width 4096
"EXIT: $LASTEXITCODE" | Out-File -FilePath $logFile -Encoding utf8 -Append
Write-Output "DONE: $LASTEXITCODE"
