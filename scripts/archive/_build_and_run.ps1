Set-Location "F:\datachain\pks-db"
$env:CARGO_TARGET_DIR = "D:\pks-tmp\target-eb-rebuild"
$logFile = "F:\datachain\pks-db\tests\_eb_build2.txt"
cargo test --test engine_builder_coverage_tests --no-run *>&1 | Out-File -FilePath $logFile -Encoding utf8 -Width 4096
"BUILD_EXIT: $LASTEXITCODE" | Out-File -FilePath $logFile -Encoding utf8 -Append

if ($LASTEXITCODE -eq 0) {
    $exe = Get-ChildItem "D:\pks-tmp\target-eb-rebuild\debug\deps\engine_builder_coverage_tests-*.exe" | Select-Object -First 1
    $result = & $exe.FullName 2>&1 | Out-String
    $result | Out-File -FilePath "F:\datachain\pks-db\tests\_eb_run2.txt" -Encoding utf8
    "RUN_EXIT: $LASTEXITCODE" | Out-File -FilePath "F:\datachain\pks-db\tests\_eb_run2.txt" -Encoding utf8 -Append
    Write-Output "TESTS DONE: $LASTEXITCODE"
} else {
    Write-Output "BUILD FAILED"
}
