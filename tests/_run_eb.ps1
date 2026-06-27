$exe = "D:\pks-tmp\target-eb-testonly\debug\deps\engine_builder_coverage_tests-a7a8c55469898858.exe"
$out = & $exe 2>&1 | Out-String
$out | Out-File -FilePath "F:\datachain\pks-db\tests\_eb_test_output.txt" -Encoding utf8
Write-Output "DONE: $LASTEXITCODE"
