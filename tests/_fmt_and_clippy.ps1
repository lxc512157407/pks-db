Set-Location "F:\datachain\pks-db"
$env:CARGO_TARGET_DIR = "D:\pks-tmp\target-eb-fmt"
$logFile = "F:\datachain\pks-db\tests\_eb_fmt.txt"

cargo fmt --check 2>&1 | Out-File -FilePath $logFile -Encoding utf8
"FMT_EXIT: $LASTEXITCODE" | Out-File -FilePath $logFile -Encoding utf8 -Append

cargo clippy --test engine_builder_coverage_tests -- -D warnings 2>&1 | Out-File -FilePath $logFile -Encoding utf8 -Append
"CLIPPY_EXIT: $LASTEXITCODE" | Out-File -FilePath $logFile -Encoding utf8 -Append
Write-Output "DONE"
